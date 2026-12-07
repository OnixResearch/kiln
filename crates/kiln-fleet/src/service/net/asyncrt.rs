//! Async HTTP/1.1 + HTTP/2 server lifecycle and Tokio runtime spawning.

/// Running async HTTP/1.1 + HTTP/2 fleet API server backed by `kiln-http-shell`,
/// a bounded [`kiln_http_shell::blocking_pool::BlockingPool`] for synchronous
/// SQLite work, and a [`kiln_http_shell::watch_hub::WatchHub`] for lock-free
/// SSE watch fanout across all bound listeners.
#[derive(Debug)]
pub struct AsyncFleetServer {
    primary_addr: std::net::SocketAddr,
    local_addrs: Vec<std::net::SocketAddr>,
    handles: Vec<kiln_http_shell::async_server::AsyncServerHandle>,
    pool: kiln_http_shell::blocking_pool::BlockingPool,
    watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    sse_shutdown_tx: tokio::sync::watch::Sender<bool>,
    sse_tasks: super::tasks::SseTaskTracker,
}

impl AsyncFleetServer {
    /// Primary bound socket address of the async listener.
    #[must_use]
    pub const fn local_addr(&self) -> std::net::SocketAddr {
        self.primary_addr
    }

    /// All bound socket addresses sharing this server's runtime, pool, and `WatchHub`.
    #[must_use]
    pub fn local_addrs(&self) -> &[std::net::SocketAddr] {
        &self.local_addrs
    }

    /// Number of currently admitted live TCP connections across all listeners.
    #[must_use]
    pub fn active_connections(&self) -> u64 {
        let count: usize = self
            .handles
            .iter()
            .map(kiln_http_shell::async_server::AsyncServerHandle::active_connections)
            .sum();
        count.try_into().map_or(0, |converted| converted)
    }

    /// Broadcast watch / SSE fanout hub shared across all listeners and live subscribers.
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
        for handle in &self.handles {
            handle.trigger_shutdown();
        }
    }

    /// Stop accepting new connections, close live SSE streams, and gracefully
    /// drain active HTTP requests up to `AsyncHttpLimits::graceful_shutdown_timeout`.
    ///
    /// # Errors
    /// Returns a diagnostic if graceful drain times out or any accept task fails.
    pub async fn shutdown(mut self) -> Result<(), String> {
        self.watch_hub.close();
        super::tasks::signal_watch_stop(&self.sse_shutdown_tx);
        let mut first_error: Option<String> = None;
        for handle in self.handles.drain(..) {
            if let Err(error) = handle.shutdown().await
                && first_error.is_none()
            {
                first_error = Some(format!("async fleet server shutdown failed: {error}"));
            }
        }
        self.sse_tasks.drain().await;
        self.pool.close();
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Drop for AsyncFleetServer {
    fn drop(&mut self) {
        self.watch_hub.close();
        super::tasks::signal_watch_stop(&self.sse_shutdown_tx);
        self.sse_tasks.abort_all();
        for handle in &self.handles {
            handle.trigger_shutdown();
        }
        self.pool.close();
    }
}

pub(crate) fn default_pool_config() -> kiln_http_shell::blocking_pool::BlockingPoolConfig {
    kiln_http_shell::blocking_pool::BlockingPoolConfig {
        reader_permits: kiln_http_shell::blocking_pool::DEFAULT_READER_PERMITS,
        writer_permits: kiln_http_shell::blocking_pool::MAX_WRITERS,
        acquire_timeout: kiln_http_shell::blocking_pool::DEFAULT_ACQUIRE_TIMEOUT,
    }
}

pub(crate) fn default_watch_config() -> kiln_http_shell::watch_hub::WatchHubConfig {
    kiln_http_shell::watch_hub::WatchHubConfig {
        max_subscribers: kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS,
        broadcast_capacity: kiln_http_shell::watch_hub::WATCH_BROADCAST_CAPACITY,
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
    serve_async_with_config(
        address,
        service,
        limits,
        default_pool_config(),
        default_watch_config(),
    )
    .await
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
    serve_async_many_with_config(&[address], service, limits, pool_config, watch_config).await
}

/// Start serving the fleet API asynchronously across all `addresses` sharing a
/// single [`kiln_http_shell::blocking_pool::BlockingPool`], a single
/// [`kiln_http_shell::watch_hub::WatchHub`], and the caller's Tokio runtime.
///
/// # Errors
/// Returns a diagnostic if `addresses` is empty or any listener fails to bind or start.
// r[impl kiln.transport.fleet_shared_runtime_hub]
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async_many_with_config(
    addresses: &[std::net::SocketAddr],
    service: std::sync::Arc<crate::api::Service>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
    pool_config: kiln_http_shell::blocking_pool::BlockingPoolConfig,
    watch_config: kiln_http_shell::watch_hub::WatchHubConfig,
) -> Result<AsyncFleetServer, String> {
    if addresses.is_empty() {
        return Err("at least one listen address is required".to_owned());
    }
    let mut listeners = Vec::with_capacity(addresses.len());
    for address in addresses {
        let listener = tokio::net::TcpListener::bind(*address)
            .await
            .map_err(|error| format!("cannot listen on {address}: {error}"))?;
        let bound = listener
            .local_addr()
            .map_err(|error| format!("cannot inspect bound address for {address}: {error}"))?;
        crate::log::info(
            "api.listening_async",
            serde_json::json!({ "address": bound.to_string() }),
        );
        listeners.push((listener, bound));
    }

    let pool = kiln_http_shell::blocking_pool::BlockingPool::with_config(pool_config);
    let watch_hub = kiln_http_shell::watch_hub::WatchHub::with_config(watch_config);
    service.set_watch_hub(watch_hub.clone());
    let (sse_shutdown_tx, sse_shutdown_rx) = tokio::sync::watch::channel(false);
    let sse_tasks = super::tasks::SseTaskTracker::new();

    let ctx_template = super::dispatch::DispatchContext {
        service,
        pool: pool.clone(),
        watch_hub: watch_hub.clone(),
        sse_shutdown: sse_shutdown_rx,
        sse_tasks: sse_tasks.clone(),
    };

    let mut handles = Vec::with_capacity(listeners.len());
    let mut local_addrs = Vec::with_capacity(listeners.len());
    for (listener, bound) in listeners {
        let ctx_for_listener = ctx_template.clone();
        match kiln_http_shell::async_server::serve_async(
            listener,
            limits,
            move |http_req: kiln_http_shell::HttpRequest, peer: std::net::SocketAddr| {
                let ctx = ctx_for_listener.clone();
                async move { super::dispatch::route_async_request(ctx, http_req, peer).await }
            },
        )
        .await
        {
            Ok(handle) => {
                local_addrs.push(handle.local_addr());
                handles.push(handle);
            }
            Err(error) => {
                watch_hub.close();
                super::tasks::signal_watch_stop(&sse_shutdown_tx);
                for started in handles {
                    if let Err(shutdown_err) = started.shutdown().await {
                        crate::log::warn(
                            "server.shutdown_failed",
                            serde_json::json!({ "error": shutdown_err.to_string() }),
                        );
                    }
                }
                sse_tasks.drain().await;
                pool.close();
                return Err(format!("cannot start async fleet server on {bound}: {error}"));
            }
        }
    }

    let primary_addr = local_addrs
        .first()
        .copied()
        .ok_or_else(|| "at least one bound address is required".to_owned())?;

    Ok(AsyncFleetServer {
        primary_addr,
        local_addrs,
        handles,
        pool,
        watch_hub,
        sse_shutdown_tx,
        sse_tasks,
    })
}

/// Spawn ONE dedicated multi-threaded Tokio runtime serving all `addresses`
/// with a shared `BlockingPool` and shared `WatchHub` for synchronous callers.
///
/// # Errors
/// Returns a diagnostic if `addresses` is empty or the runtime thread, Tokio
/// runtime, or any listener fails to start.
// r[impl kiln.transport.fleet_shared_runtime_hub]
pub fn spawn_async_listeners(
    addresses: &[std::net::SocketAddr],
    service: std::sync::Arc<crate::api::Service>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
) -> Result<super::tasks::AsyncRuntimeHandle, String> {
    if addresses.is_empty() {
        return Err("at least one listen address is required".to_owned());
    }
    let addresses_owned = addresses.to_vec();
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
                match serve_async_many_with_config(
                    &addresses_owned,
                    service,
                    limits,
                    default_pool_config(),
                    default_watch_config(),
                )
                .await
                {
                    Ok(server) => {
                        let bound = server.local_addrs().to_vec();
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
    let bound_addrs = ready_rx
        .recv()
        .map_err(|error| format!("async fleet server exited before binding: {error}"))??;
    let primary_addr = bound_addrs
        .first()
        .copied()
        .ok_or_else(|| "async fleet server bound zero addresses".to_owned())?;
    Ok(super::tasks::AsyncRuntimeHandle::new(
        primary_addr,
        bound_addrs,
        stop_tx,
        thread,
    ))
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
    spawn_async_listeners(&[address], service, limits)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn test_wal_service(root: &std::path::Path) -> Result<std::sync::Arc<crate::api::Service>, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:0"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
            "wal_mode": true,
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        Ok(std::sync::Arc::new(crate::api::Service::new(config)?))
    }

    fn test_http_limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
        kiln_http_shell::async_server::AsyncHttpLimits {
            max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
            max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
            max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
            max_connections: kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS,
            header_read_timeout: std::time::Duration::from_millis(
                kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
            ),
            idle_timeout: std::time::Duration::from_millis(
                kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
            ),
            request_timeout: std::time::Duration::from_millis(
                kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
            ),
            graceful_shutdown_timeout: std::time::Duration::from_secs(2),
        }
    }

    async fn read_until_contains(
        stream: &mut tokio::net::TcpStream,
        buf: &mut String,
        needle: &str,
    ) -> Result<(), String> {
        let mut chunk = [0_u8; 2048];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !buf.contains(needle) {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .ok_or_else(|| format!("timed out waiting for `{needle}` in `{buf}`"))?;
            let read = tokio::time::timeout(remaining, stream.read(&mut chunk))
                .await
                .map_err(|_| format!("timed out reading `{needle}` from stream"))?
                .map_err(|err| err.to_string())?;
            if read == 0 {
                return Err(format!("stream closed before `{needle}` arrived: `{buf}`"));
            }
            if let Some(slice) = chunk.get(..read) {
                buf.push_str(&String::from_utf8_lossy(slice));
            }
        }
        Ok(())
    }

    fn extract_watch_events(sse_text: &str) -> Vec<kiln_fleet_core::watch::WatchEvent> {
        let mut events = Vec::new();
        let mut current_event: Option<&str> = None;
        for raw_line in sse_text.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() {
                current_event = None;
            } else if let Some(kind) = line.strip_prefix("event:") {
                current_event = Some(kind.trim());
            } else if let Some(data) = line.strip_prefix("data:")
                && current_event == Some("watch")
                && let Ok(parsed) =
                    serde_json::from_str::<kiln_fleet_core::watch::WatchEvent>(data.trim())
            {
                events.push(parsed);
            }
        }
        events
    }

    #[test]
    // r[verify kiln.transport.fleet_shared_runtime_hub]
    // r[verify kiln.fleet.watch_log_delta_stream]
    fn shared_runtime_and_watch_hub_deliver_typed_events_across_listeners_and_notify_watch()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_wal_service(dir.path())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;

        runtime.block_on(async {
            let addrs = [
                std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
                std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            ];
            let server = super::serve_async_many_with_config(
                &addrs,
                std::sync::Arc::clone(&service),
                test_http_limits(),
                super::default_pool_config(),
                super::default_watch_config(),
            )
            .await?;
            let bound = server.local_addrs().to_vec();
            let addr_a = bound.first().copied().ok_or("missing listener A")?;
            let addr_b = bound.get(1).copied().ok_or("missing listener B")?;
            assert_ne!(addr_a.port(), addr_b.port());

            // Subscribe SSE watcher on listener B.
            let mut sse_b = tokio::net::TcpStream::connect(addr_b)
                .await
                .map_err(|err| err.to_string())?;
            sse_b
                .write_all(
                    b"GET /v1/watch?since=0&format=sse&stream=live HTTP/1.1\r\nHost: localhost\r\n\r\n",
                )
                .await
                .map_err(|err| err.to_string())?;
            sse_b.flush().await.map_err(|err| err.to_string())?;
            let mut sse_buf = String::new();
            read_until_contains(&mut sse_b, &mut sse_buf, "event: bookmark").await?;

            // Perform HTTP mutation on listener A -> must deliver typed WatchEvent to listener B.
            let claim_body = serde_json::json!({
                "scope": "onix/kiln crates/kiln-fleet",
                "tool": "omp",
                "session": "cross-listener-test",
                "purpose": "verify shared WatchHub",
            })
            .to_string();
            let req = format!(
                "POST /v1/claims HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                claim_body.len(),
                claim_body
            );
            let mut client_a = tokio::net::TcpStream::connect(addr_a)
                .await
                .map_err(|err| err.to_string())?;
            client_a
                .write_all(req.as_bytes())
                .await
                .map_err(|err| err.to_string())?;
            client_a.flush().await.map_err(|err| err.to_string())?;
            let mut resp_a = Vec::new();
            client_a
                .read_to_end(&mut resp_a)
                .await
                .map_err(|err| err.to_string())?;
            assert!(
                String::from_utf8_lossy(&resp_a).starts_with("HTTP/1.1 201"),
                "{}",
                String::from_utf8_lossy(&resp_a)
            );

            read_until_contains(&mut sse_b, &mut sse_buf, "\"resource\":\"claim\"").await?;
            let events_after_http = extract_watch_events(&sse_buf);
            assert_eq!(events_after_http.len(), 1);
            let first = events_after_http.first().ok_or("missing HTTP WatchEvent")?;
            assert_eq!(first.rv, 1);
            assert_eq!(first.kind, kiln_fleet_core::watch::WatchEventKind::Added);
            assert_eq!(
                first.resource,
                kiln_fleet_core::watch::WatchResourceKind::Claim
            );
            assert!(
                !sse_buf.contains("\"/v1/claims\""),
                "dummy HTTP path JSON must not be emitted: {sse_buf}"
            );

            // Simulate a background Dispatcher mutation + `service.notify_watch()`.
            let mut coord = service.store.open_coordinator()?;
            let _spec = coord.fleet_set_machine_spec(
                &kiln_fleet_core::drift::SpecUpdateRequest {
                    machine: "britton-desktop".to_owned(),
                    target_rev: "rev-watch-2".to_owned(),
                    target_flake_ref: "github:onixcomputer/onix-core/rev-watch-2".to_owned(),
                    expected_generation: Some(0),
                },
                None,
                "britton-desktop",
                true,
                1_700_000_000_050,
            )?;
            drop(coord);
            service.notify_watch();

            read_until_contains(&mut sse_b, &mut sse_buf, "\"resource\":\"machine_drift\"").await?;
            let events_after_bg = extract_watch_events(&sse_buf);
            assert_eq!(events_after_bg.len(), 2);
            let second = events_after_bg.get(1).ok_or("missing background WatchEvent")?;
            assert_eq!(second.rv, 2);
            assert_eq!(second.kind, kiln_fleet_core::watch::WatchEventKind::Added);
            assert_eq!(
                second.resource,
                kiln_fleet_core::watch::WatchResourceKind::MachineDrift
            );
            assert_eq!(second.key, "britton-desktop");

            drop(sse_b);
            server.shutdown().await?;
            Ok::<_, String>(())
        })?;
        Ok(())
    }
}
