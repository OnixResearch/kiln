//! HTTP listeners for the fleet API:
//! - Synchronous fallback listeners ([`bind`], [`spawn`]): one accept thread
//!   per configured address and bounded worker threads for backward
//!   compatibility.
//! - Async HTTP/1.1 + HTTP/2 server ([`serve_async`], [`serve_async_with_config`],
//!   [`spawn_async_runtime`]): backed by `kiln-http-shell`'s `tokio` + `hyper`
//!   transport, bounded [`BlockingPool`] off-reactor SQLite execution, and
//!   [`WatchHub`] SSE watch fanout.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use kiln_http_shell::async_server::{
    AsyncHttpLimits, AsyncHttpResponse, AsyncServerHandle, SseStreamHandle,
    serve_async as shell_serve_async,
};
use kiln_http_shell::blocking_pool::{BlockingPool, BlockingPoolConfig};
use kiln_http_shell::watch_hub::{WatchHub, WatchHubConfig, WatchItem};
use kiln_http_shell::{HttpRequest, HttpResponse};
use serde_json::{Value, json};
use tokio::net::TcpListener as AsyncTcpListener;
use tokio::sync::watch as tokio_watch;

use crate::api::Service;
use crate::http::{Request, Response, serve_stream, write_response};
use crate::log;
use crate::pane_hub::{
    PANE_STREAM_KEEPALIVE_SECS, PaneStreamEvent, format_chunk_sse_data, format_fallback_sse_data,
};

/// Concurrent connections served by the sync fallback listener; more are
/// answered `503` at once.
pub const MAX_CONNECTIONS: usize = 32;
/// Read and write deadline of one synchronous connection.
pub const CONNECTION_TIMEOUT_MS: u64 = 10_000;
/// Bounded per-client SSE frame buffer for async `/v1/watch` streams.
pub const SSE_STREAM_CHANNEL_CAPACITY: usize = 64;

/// Running async HTTP/1.1 + HTTP/2 fleet API server backed by `kiln-http-shell`,
/// a bounded [`BlockingPool`] for synchronous SQLite work, and a [`WatchHub`]
/// for lock-free SSE watch fanout.
#[derive(Debug)]
pub struct AsyncFleetServer {
    local_addr: SocketAddr,
    handle: Option<AsyncServerHandle>,
    pool: BlockingPool,
    watch_hub: WatchHub<String>,
    sse_shutdown_tx: tokio_watch::Sender<bool>,
}

impl AsyncFleetServer {
    /// Bound socket address of the async listener.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Number of currently admitted live TCP connections.
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.handle
            .as_ref()
            .map_or(0, AsyncServerHandle::active_connections)
    }

    /// Broadcast watch / SSE fanout hub shared across live subscribers.
    #[must_use]
    pub const fn watch_hub(&self) -> &WatchHub<String> {
        &self.watch_hub
    }

    /// Bounded blocking pool isolating synchronous SQLite work from Tokio
    /// reactor threads.
    #[must_use]
    pub const fn blocking_pool(&self) -> &BlockingPool {
        &self.pool
    }

    /// Signal graceful shutdown without waiting for active connections to drain.
    pub fn trigger_shutdown(&self) {
        self.watch_hub.close();
        let _ = self.sse_shutdown_tx.send(true);
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
    }

    /// Stop accepting new connections, close live SSE streams, and gracefully
    /// drain active HTTP requests up to `AsyncHttpLimits::graceful_shutdown_timeout`.
    ///
    /// # Errors
    /// Returns a diagnostic if graceful drain times out or the accept task fails.
    pub async fn shutdown(mut self) -> Result<(), String> {
        self.watch_hub.close();
        let _ = self.sse_shutdown_tx.send(true);
        let result = match self.handle.take() {
            Some(handle) => handle
                .shutdown()
                .await
                .map_err(|error| format!("async fleet server shutdown failed: {error}")),
            None => Ok(()),
        };
        self.pool.close();
        result
    }
}

impl Drop for AsyncFleetServer {
    fn drop(&mut self) {
        self.watch_hub.close();
        let _ = self.sse_shutdown_tx.send(true);
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
        self.pool.close();
    }
}

/// Lifecycle handle for a background Tokio runtime serving [`serve_async`].
#[derive(Debug)]
pub struct AsyncRuntimeHandle {
    local_addr: SocketAddr,
    stop_tx: tokio_watch::Sender<bool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl AsyncRuntimeHandle {
    /// Bound socket address of the async listener.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signal the background runtime to begin graceful shutdown.
    pub fn trigger_shutdown(&self) {
        let _ = self.stop_tx.send(true);
    }

    /// Signal shutdown and wait for the background runtime thread to exit.
    ///
    /// # Errors
    /// Returns a diagnostic if graceful drain fails or the runtime thread panics.
    pub fn shutdown(mut self) -> Result<(), String> {
        let _ = self.stop_tx.send(true);
        match self.thread.take() {
            Some(thread) => thread
                .join()
                .map_err(|_| "async fleet runtime thread panicked".to_owned())?,
            None => Ok(()),
        }
    }
}

impl Drop for AsyncRuntimeHandle {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

/// Start serving the fleet API asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` using default [`BlockingPoolConfig`] and [`WatchHubConfig`] bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async(
    address: SocketAddr,
    service: Arc<Service>,
    limits: AsyncHttpLimits,
) -> Result<AsyncFleetServer, String> {
    serve_async_with_config(
        address,
        service,
        limits,
        BlockingPoolConfig::default(),
        WatchHubConfig::default(),
    )
    .await
}

/// Start serving the fleet API asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` with explicit [`BlockingPoolConfig`] and [`WatchHubConfig`] bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async_with_config(
    address: SocketAddr,
    service: Arc<Service>,
    limits: AsyncHttpLimits,
    pool_config: BlockingPoolConfig,
    watch_config: WatchHubConfig,
) -> Result<AsyncFleetServer, String> {
    let listener = AsyncTcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| format!("cannot inspect bound address for {address}: {error}"))?;
    log::info(
        "api.listening_async",
        json!({ "address": bound.to_string() }),
    );

    let pool = BlockingPool::with_config(pool_config);
    let watch_hub = WatchHub::with_config(watch_config);
    let (sse_shutdown_tx, sse_shutdown_rx) = tokio_watch::channel(false);

    let pool_for_handler = pool.clone();
    let hub_for_handler = watch_hub.clone();

    let handle = shell_serve_async(
        listener,
        limits,
        move |http_req: HttpRequest, peer: SocketAddr| {
            let service = Arc::clone(&service);
            let pool = pool_for_handler.clone();
            let watch_hub = hub_for_handler.clone();
            let sse_shutdown = sse_shutdown_rx.clone();
            async move {
                dispatch_async_request(service, pool, watch_hub, sse_shutdown, http_req, peer).await
            }
        },
    )
    .await
    .map_err(|error| format!("cannot start async fleet server on {bound}: {error}"))?;

    Ok(AsyncFleetServer {
        local_addr: handle.local_addr(),
        handle: Some(handle),
        pool,
        watch_hub,
        sse_shutdown_tx,
    })
}

/// Spawn a dedicated multi-threaded Tokio runtime running [`serve_async`] on
/// `address` for synchronous callers.
///
/// # Errors
/// Returns a diagnostic if the runtime thread, Tokio runtime, or listener fails
/// to start.
pub fn spawn_async_runtime(
    address: SocketAddr,
    service: Arc<Service>,
    limits: AsyncHttpLimits,
) -> Result<AsyncRuntimeHandle, String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let (stop_tx, mut stop_rx) = tokio_watch::channel(false);
    let thread = std::thread::Builder::new()
        .name("kiln-fleet-async".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|error| format!("cannot start tokio runtime: {error}"))?;
            runtime.block_on(async move {
                match serve_async(address, service, limits).await {
                    Ok(server) => {
                        let bound = server.local_addr();
                        let _ = ready_tx.send(Ok(bound));
                        let _ = stop_rx.wait_for(|stopped| *stopped).await;
                        server.shutdown().await
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.clone()));
                        Err(error)
                    }
                }
            })
        })
        .map_err(|error| format!("cannot start async API thread: {error}"))?;
    let local_addr = ready_rx
        .recv()
        .map_err(|error| format!("async fleet server exited before binding: {error}"))??;
    Ok(AsyncRuntimeHandle {
        local_addr,
        stop_tx,
        thread: Some(thread),
    })
}

async fn dispatch_async_request(
    service: Arc<Service>,
    pool: BlockingPool,
    watch_hub: WatchHub<String>,
    sse_shutdown: tokio_watch::Receiver<bool>,
    http_req: HttpRequest,
    peer: SocketAddr,
) -> AsyncHttpResponse {
    let request = Request::from(http_req);
    if is_live_sse_watch(&request) {
        return handle_live_sse_watch(service, pool, watch_hub, sse_shutdown, request, peer).await;
    }
    if let Some((machine, pane_id)) = parse_pane_stream_target(&request) {
        return handle_live_pane_stream(
            service,
            pool,
            sse_shutdown,
            request,
            peer,
            machine,
            pane_id,
        )
        .await;
    }

    let is_read = is_read_method(&request.method);
    let method = request.method.clone();
    let path = request.path.clone();
    let peer_ip = peer.ip();

    let outcome = if is_read {
        pool.read(move || service.handle(peer_ip, &request)).await
    } else {
        pool.write(move || service.handle(peer_ip, &request)).await
    };

    match outcome {
        Ok(response) => {
            if !is_read
                && (200..300).contains(&response.status)
                && watch_hub.active_subscribers() > 0
            {
                let payload = json!({
                    "method": method,
                    "path": path,
                    "status": response.status,
                })
                .to_string();
                let _ = watch_hub.publish(payload);
            }
            AsyncHttpResponse::Buffered(into_shell_response(response))
        }
        Err(pool_error) => AsyncHttpResponse::Buffered(pool_error.into_http_response()),
    }
}

async fn handle_live_sse_watch(
    service: Arc<Service>,
    pool: BlockingPool,
    watch_hub: WatchHub<String>,
    sse_shutdown: tokio_watch::Receiver<bool>,
    request: Request,
    peer: SocketAddr,
) -> AsyncHttpResponse {
    let mut subscription = match watch_hub.subscribe() {
        Ok(subscription) => subscription,
        Err(error) => return AsyncHttpResponse::Buffered(error.into_http_response()),
    };

    let replay_request = Request {
        method: request.method,
        path: request.path,
        query: request.query.as_deref().map(rewrite_watch_replay_query),
        body: request.body,
        authorization: request.authorization,
        if_none_match: request.if_none_match,
    };
    let peer_ip = peer.ip();

    let replay_response = match pool
        .read(move || service.handle(peer_ip, &replay_request))
        .await
    {
        Ok(response) => response,
        Err(pool_error) => return AsyncHttpResponse::Buffered(pool_error.into_http_response()),
    };

    if replay_response.status != 200 {
        return AsyncHttpResponse::Buffered(into_shell_response(replay_response));
    }

    let replay_events: Vec<String> = replay_response
        .body
        .get("events")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::to_string(item).ok())
                .collect()
        })
        .unwrap_or_default();
    let bookmark_json = replay_response
        .body
        .get("bookmark")
        .and_then(|value| serde_json::to_string(value).ok());

    let (sender, stream_handle) = SseStreamHandle::channel(SSE_STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        for event_json in replay_events {
            if sender.send_event(Some("watch"), &event_json).await.is_err() {
                return;
            }
        }
        if let Some(bookmark) = bookmark_json
            && sender
                .send_event(Some("bookmark"), &bookmark)
                .await
                .is_err()
        {
            return;
        }
        let mut shutdown = sse_shutdown;
        loop {
            let next_item = tokio::select! {
                biased;
                _ = shutdown.wait_for(|shutting_down| *shutting_down) => break,
                item = subscription.recv() => item,
            };
            match next_item {
                Some(WatchItem::Event(payload)) => {
                    if sender.send_event(Some("watch"), &payload).await.is_err() {
                        break;
                    }
                }
                Some(WatchItem::ResyncRequired { lagged_count }) => {
                    let resync = json!({
                        "code": "resync_required",
                        "lagged_count": lagged_count,
                    })
                    .to_string();
                    let _ = sender.send_event(Some("resync_required"), &resync).await;
                    break;
                }
                None => break,
            }
        }
    });

    AsyncHttpResponse::SseStream(stream_handle)
}

#[allow(clippy::result_large_err)]
async fn handle_live_pane_stream(
    service: Arc<Service>,
    pool: BlockingPool,
    sse_shutdown: tokio_watch::Receiver<bool>,
    request: Request,
    peer: SocketAddr,
    machine: String,
    pane_id: String,
) -> AsyncHttpResponse {
    let peer_ip = peer.ip();
    let svc_for_auth = Arc::clone(&service);
    let machine_for_auth = machine.clone();
    let pane_for_auth = pane_id.clone();

    let authorized = match pool
        .read(move || {
            svc_for_auth.authorize_pane_stream(peer_ip, &request, &machine_for_auth, &pane_for_auth)
        })
        .await
    {
        Ok(Ok(auth)) => auth,
        Ok(Err(err_resp)) => return AsyncHttpResponse::Buffered(into_shell_response(err_resp)),
        Err(pool_error) => return AsyncHttpResponse::Buffered(pool_error.into_http_response()),
    };

    let (sender, stream_handle) = SseStreamHandle::channel(SSE_STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let spec = match authorized.attach_spec {
            Ok(spec) => spec,
            Err(reason) => {
                let data = format_fallback_sse_data(&reason);
                let _ = sender.send_event(Some("fallback"), &data).await;
                return;
            }
        };
        let broker = service.pane_stream_broker();
        let mut subscription = match broker.subscribe_for(
            &authorized.connection_id,
            &authorized.machine,
            &authorized.pane_id,
            &spec,
        ) {
            Ok(sub) => sub,
            Err(reason) => {
                let data = format_fallback_sse_data(&reason);
                let _ = sender.send_event(Some("fallback"), &data).await;
                return;
            }
        };

        let mut shutdown = sse_shutdown;
        let mut keepalive = tokio::time::interval(Duration::from_secs(PANE_STREAM_KEEPALIVE_SECS));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = keepalive.tick().await;

        enum StreamStep {
            Shutdown,
            Keepalive,
            Event(Option<PaneStreamEvent>),
        }

        loop {
            let step = tokio::select! {
                biased;
                _ = shutdown.wait_for(|shutting_down| *shutting_down) => StreamStep::Shutdown,
                _ = keepalive.tick() => StreamStep::Keepalive,
                event = subscription.next_event() => StreamStep::Event(event),
            };
            match step {
                StreamStep::Shutdown => break,
                StreamStep::Keepalive => {
                    service.record_pane_observer(
                        &authorized.machine,
                        &authorized.pane_id,
                        &authorized.principal,
                    );
                    if sender.send_event(Some("keepalive"), "{}").await.is_err() {
                        break;
                    }
                }
                StreamStep::Event(Some(PaneStreamEvent::Chunk { seq, data })) => {
                    let payload = format_chunk_sse_data(seq, &data);
                    if sender.send_event(Some("chunk"), &payload).await.is_err() {
                        break;
                    }
                }
                StreamStep::Event(Some(PaneStreamEvent::Fallback { reason })) => {
                    let payload = format_fallback_sse_data(&reason);
                    let _ = sender.send_event(Some("fallback"), &payload).await;
                    break;
                }
                StreamStep::Event(Some(PaneStreamEvent::Closed) | None) => break,
            }
        }
    });

    AsyncHttpResponse::SseStream(stream_handle)
}

fn parse_pane_stream_target(request: &Request) -> Option<(String, String)> {
    if request.method != "GET" {
        return None;
    }
    let rest = request.path.strip_prefix("/v1/")?;
    if rest.ends_with('/') {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    match segments.as_slice() {
        ["machines", name, "windows", pane, "stream"] => {
            Some(((*name).to_owned(), (*pane).to_owned()))
        }
        _ => None,
    }
}

fn is_read_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD")
}

fn is_live_sse_watch(request: &Request) -> bool {
    if request.method != "GET" || request.path != "/v1/watch" {
        return false;
    }
    let Some(query) = request.query.as_deref() else {
        return false;
    };
    let mut sse = false;
    let mut live = false;
    for pair in query.split('&').filter(|part| !part.is_empty()) {
        if let Some((key, value)) = pair.split_once('=') {
            if key == "format" && value == "sse" {
                sse = true;
            } else if key == "stream" && value == "live" {
                live = true;
            }
        }
    }
    sse && live
}

fn rewrite_watch_replay_query(raw: &str) -> String {
    let mut parts = Vec::new();
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        match pair.split_once('=') {
            Some(("stream", "live") | ("wait_ms", _)) => {}
            Some(("format", "sse")) => parts.push("format=json"),
            _ => parts.push(pair),
        }
    }
    parts.join("&")
}

fn into_shell_response(response: Response) -> HttpResponse {
    response.to_shell()
}

/// Bind every address before serving any, so a bad address fails start-up.
///
/// # Errors
/// Returns the first bind failure.
pub fn bind(addresses: &[SocketAddr]) -> Result<Vec<TcpListener>, String> {
    addresses
        .iter()
        .map(|address| {
            TcpListener::bind(address)
                .map_err(|error| format!("cannot listen on {address}: {error}"))
        })
        .collect()
}

/// Serve every listener on its own thread.
///
/// # Errors
/// Returns a diagnostic when a thread cannot be started.
pub fn spawn(
    listeners: Vec<TcpListener>,
    service: &Arc<Service>,
) -> Result<Vec<JoinHandle<()>>, String> {
    let active = Arc::new(AtomicUsize::new(0));
    listeners
        .into_iter()
        .map(|listener| {
            let service = Arc::clone(service);
            let active = Arc::clone(&active);
            std::thread::Builder::new()
                .name("kiln-fleet-api".into())
                .spawn(move || serve(&listener, &service, &active))
                .map_err(|error| format!("cannot start an API thread: {error}"))
        })
        .collect()
}

fn serve(listener: &TcpListener, service: &Arc<Service>, active: &Arc<AtomicUsize>) {
    if let Ok(address) = listener.local_addr() {
        log::info("api.listening", json!({ "address": address.to_string() }));
    }
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            let _ = write_response(
                &mut stream,
                &Response::error(503, "fleet_busy", "too many concurrent connections"),
            );
            continue;
        }
        let service = Arc::clone(service);
        let counter = Arc::clone(active);
        let spawned = std::thread::Builder::new()
            .name("kiln-fleet-conn".into())
            .spawn(move || {
                connection(stream, &service);
                counter.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn connection(mut stream: TcpStream, service: &Service) {
    let timeout = Some(Duration::from_millis(CONNECTION_TIMEOUT_MS));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let Ok(peer) = stream.peer_addr() else {
        return;
    };
    serve_stream(&mut stream, true, |request| {
        service.handle(peer.ip(), request)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_sse_watch_detection_and_replay_query_rewriting() {
        let live = Request::new(
            "GET".into(),
            "/v1/watch".into(),
            Some("since=4&format=sse&stream=live&wait_ms=1000".into()),
            Vec::new(),
        );
        assert!(is_live_sse_watch(&live));
        assert_eq!(
            rewrite_watch_replay_query("since=4&format=sse&stream=live&wait_ms=1000"),
            "since=4&format=json"
        );

        let batch = Request::new(
            "GET".into(),
            "/v1/watch".into(),
            Some("since=4&format=sse".into()),
            Vec::new(),
        );
        assert!(!is_live_sse_watch(&batch));

        let post = Request::new(
            "POST".into(),
            "/v1/watch".into(),
            Some("format=sse&stream=live".into()),
            Vec::new(),
        );
        assert!(!is_live_sse_watch(&post));
        assert!(is_read_method("GET"));
        assert!(is_read_method("HEAD"));
        assert!(!is_read_method("POST"));
    }
}
