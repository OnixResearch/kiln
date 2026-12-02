//! Async HTTP/1.1 + HTTP/2 server lifecycle and Tokio runtime spawning.

/// Running async HTTP/1.1 + HTTP/2 fleet API server backed by `kiln-http-shell`,
/// a bounded [`kiln_http_shell::blocking_pool::BlockingPool`] for synchronous
/// SQLite work, and a [`kiln_http_shell::watch_hub::WatchHub`] for lock-free
/// SSE watch fanout.
#[derive(Debug)]
pub struct AsyncFleetServer {
    local_addr: std::net::SocketAddr,
    handle: Option<kiln_http_shell::async_server::AsyncServerHandle>,
    pool: kiln_http_shell::blocking_pool::BlockingPool,
    watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    sse_shutdown_tx: tokio::sync::watch::Sender<bool>,
    sse_tasks: super::tasks::SseTaskTracker,
}

impl AsyncFleetServer {
    /// Bound socket address of the async listener.
    #[must_use]
    pub const fn local_addr(&self) -> std::net::SocketAddr {
        self.local_addr
    }

    /// Number of currently admitted live TCP connections.
    #[must_use]
    pub fn active_connections(&self) -> u64 {
        let count = self.handle.as_ref().map_or(
            0,
            kiln_http_shell::async_server::AsyncServerHandle::active_connections,
        );
        count.try_into().map_or(0, |converted| converted)
    }

    /// Broadcast watch / SSE fanout hub shared across live subscribers.
    #[must_use]
    pub const fn watch_hub(&self) -> &kiln_http_shell::watch_hub::WatchHub<String> {
        &self.watch_hub
    }

    /// Bounded blocking pool isolating synchronous SQLite work from Tokio
    /// reactor threads.
    #[must_use]
    pub const fn blocking_pool(&self) -> &kiln_http_shell::blocking_pool::BlockingPool {
        &self.pool
    }

    /// Signal graceful shutdown without waiting for active connections to drain.
    pub fn trigger_shutdown(&self) {
        self.watch_hub.close();
        super::tasks::signal_watch_stop(&self.sse_shutdown_tx);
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
        super::tasks::signal_watch_stop(&self.sse_shutdown_tx);
        let result = match self.handle.take() {
            Some(handle) => handle
                .shutdown()
                .await
                .map_err(|error| format!("async fleet server shutdown failed: {error}")),
            None => Ok(()),
        };
        self.sse_tasks.drain().await;
        self.pool.close();
        result
    }
}

impl Drop for AsyncFleetServer {
    fn drop(&mut self) {
        self.watch_hub.close();
        super::tasks::signal_watch_stop(&self.sse_shutdown_tx);
        self.sse_tasks.abort_all();
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
        self.pool.close();
    }
}

/// Start serving the fleet API asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` using explicit default [`kiln_http_shell::blocking_pool::BlockingPoolConfig`]
/// and [`kiln_http_shell::watch_hub::WatchHubConfig`] bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async(
    address: std::net::SocketAddr,
    service: std::sync::Arc<crate::api::Service>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
) -> Result<AsyncFleetServer, String> {
    let pool_config = kiln_http_shell::blocking_pool::BlockingPoolConfig {
        reader_permits: kiln_http_shell::blocking_pool::DEFAULT_READER_PERMITS,
        writer_permits: kiln_http_shell::blocking_pool::MAX_WRITERS,
        acquire_timeout: kiln_http_shell::blocking_pool::DEFAULT_ACQUIRE_TIMEOUT,
    };
    let watch_config = kiln_http_shell::watch_hub::WatchHubConfig {
        max_subscribers: kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS,
        broadcast_capacity: kiln_http_shell::watch_hub::WATCH_BROADCAST_CAPACITY,
    };
    serve_async_with_config(address, service, limits, pool_config, watch_config).await
}

/// Start serving the fleet API asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` with explicit [`kiln_http_shell::blocking_pool::BlockingPoolConfig`]
/// and [`kiln_http_shell::watch_hub::WatchHubConfig`] bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async_with_config(
    address: std::net::SocketAddr,
    service: std::sync::Arc<crate::api::Service>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
    pool_config: kiln_http_shell::blocking_pool::BlockingPoolConfig,
    watch_config: kiln_http_shell::watch_hub::WatchHubConfig,
) -> Result<AsyncFleetServer, String> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| format!("cannot inspect bound address for {address}: {error}"))?;
    crate::log::info(
        "api.listening_async",
        serde_json::json!({ "address": bound.to_string() }),
    );

    let pool = kiln_http_shell::blocking_pool::BlockingPool::with_config(pool_config);
    let watch_hub = kiln_http_shell::watch_hub::WatchHub::with_config(watch_config);
    let (sse_shutdown_tx, sse_shutdown_rx) = tokio::sync::watch::channel(false);
    let sse_tasks = super::tasks::SseTaskTracker::new();

    let ctx_template = super::dispatch::DispatchContext {
        service,
        pool: pool.clone(),
        watch_hub: watch_hub.clone(),
        sse_shutdown: sse_shutdown_rx,
        sse_tasks: sse_tasks.clone(),
    };

    let handle = kiln_http_shell::async_server::serve_async(
        listener,
        limits,
        move |http_req: kiln_http_shell::HttpRequest, peer: std::net::SocketAddr| {
            let ctx = ctx_template.clone();
            async move { super::dispatch::route_async_request(ctx, http_req, peer).await }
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
        sse_tasks,
    })
}

/// Spawn a dedicated multi-threaded Tokio runtime running [`serve_async`] on
/// `address` for synchronous callers.
///
/// # Errors
/// Returns a diagnostic if the runtime thread, Tokio runtime, or listener fails
/// to start.
pub fn spawn_async_runtime(
    address: std::net::SocketAddr,
    service: std::sync::Arc<crate::api::Service>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
) -> Result<super::tasks::AsyncRuntimeHandle, String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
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
                        if ready_tx.send(Ok(bound)).is_err() {
                            return server.shutdown().await;
                        }
                        if stop_rx.wait_for(|is_stopped| *is_stopped).await.is_err() {
                            // Sender dropped; proceed to graceful shutdown.
                        }
                        server.shutdown().await
                    }
                    Err(error) => {
                        if ready_tx.send(Err(error.clone())).is_err() {
                            // Caller stopped waiting for startup status.
                        }
                        Err(error)
                    }
                }
            })
        })
        .map_err(|error| format!("cannot start async API thread: {error}"))?;
    let local_addr = ready_rx
        .recv()
        .map_err(|error| format!("async fleet server exited before binding: {error}"))??;
    Ok(super::tasks::AsyncRuntimeHandle::new(
        local_addr, stop_tx, thread,
    ))
}
