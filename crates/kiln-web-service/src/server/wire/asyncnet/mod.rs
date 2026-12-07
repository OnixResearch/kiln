pub(crate) mod convert;

/// Running async HTTP/1.1 + HTTP/2 web service backed by `kiln-http-shell`,
/// a bounded `BlockingPool` for off-reactor SQLite/disk work, and a `WatchHub`
/// for lock-free SSE fanout.
#[derive(Debug)]
pub struct AsyncWeb {
    local_addr: std::net::SocketAddr,
    handle: Option<kiln_http_shell::async_server::AsyncServerHandle>,
    pool: kiln_http_shell::blocking_pool::BlockingPool,
    watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    sse_shutdown_tx: tokio::sync::watch::Sender<bool>,
    sse_tasks: std::sync::Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
}

impl AsyncWeb {
    /// Bound socket address of the async HTTP listener.
    #[must_use]
    pub const fn local_addr(&self) -> std::net::SocketAddr {
        self.local_addr
    }

    /// Number of currently admitted live TCP connections.
    #[must_use]
    pub fn active_connections(&self) -> u64 {
        self.handle
            .as_ref()
            .map_or(0_u64, |handle| handle.active_connections() as u64)
    }

    /// Broadcast watch / SSE fanout hub shared across live `/api/events` and
    /// `/api/fleet/watch` subscribers.
    #[must_use]
    pub const fn watch_hub(&self) -> &kiln_http_shell::watch_hub::WatchHub<String> {
        &self.watch_hub
    }

    /// Bounded blocking pool isolating synchronous engine and repository I/O
    /// from Tokio reactor threads.
    #[must_use]
    pub const fn blocking_pool(&self) -> &kiln_http_shell::blocking_pool::BlockingPool {
        &self.pool
    }

    /// Signal graceful shutdown without waiting for active connections to drain.
    pub fn trigger_shutdown(&self) {
        self.watch_hub.close();
        if self.sse_shutdown_tx.send(true).is_err() {
            // No active SSE receivers remain.
        }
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
        if self.sse_shutdown_tx.send(true).is_err() {
            // No active SSE receivers remain.
        }
        let result = match self.handle.take() {
            Some(handle) => handle
                .shutdown()
                .await
                .map_err(|error| format!("async web server shutdown failed: {error}")),
            None => Ok(()),
        };
        let mut tasks = self.sse_tasks.lock().await;
        tasks.shutdown().await;
        self.pool.close();
        result
    }
}

impl Drop for AsyncWeb {
    fn drop(&mut self) {
        self.watch_hub.close();
        if self.sse_shutdown_tx.send(true).is_err() {
            // No active SSE receivers remain.
        }
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
        if let Ok(mut tasks) = self.sse_tasks.try_lock() {
            tasks.abort_all();
        }
        self.pool.close();
    }
}

/// Start serving `kiln-web-service` asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` using default `BlockingPoolConfig` and `WatchHubConfig` bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async_http(
    address: std::net::SocketAddr,
    context: std::sync::Arc<super::state::ServiceContext>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
) -> Result<AsyncWeb, String> {
    serve_async_http_with_config(
        address,
        context,
        limits,
        kiln_http_shell::blocking_pool::BlockingPoolConfig {
            reader_permits: kiln_http_shell::blocking_pool::DEFAULT_READER_PERMITS,
            writer_permits: kiln_http_shell::blocking_pool::MAX_WRITERS,
            acquire_timeout: kiln_http_shell::blocking_pool::DEFAULT_ACQUIRE_TIMEOUT,
        },
        kiln_http_shell::watch_hub::WatchHubConfig {
            max_subscribers: kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS,
            broadcast_capacity: kiln_http_shell::watch_hub::WATCH_BROADCAST_CAPACITY,
        },
    )
    .await
}

/// Start serving `kiln-web-service` asynchronously over TLS 1.3 + HTTP/1.1 + HTTP/2
/// on `address` using default `BlockingPoolConfig` and `WatchHubConfig` bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async TLS listener fails.
// r[impl kiln.transport.web_async_cutover]
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.watch_fanout]
pub(crate) async fn serve_async_https(
    address: std::net::SocketAddr,
    tls: std::sync::Arc<rustls::ServerConfig>,
    context: std::sync::Arc<super::state::ServiceContext>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
) -> Result<AsyncWeb, String> {
    serve_async_inner(
        address,
        Some(tls),
        context,
        limits,
        kiln_http_shell::blocking_pool::BlockingPoolConfig {
            reader_permits: kiln_http_shell::blocking_pool::DEFAULT_READER_PERMITS,
            writer_permits: kiln_http_shell::blocking_pool::MAX_WRITERS,
            acquire_timeout: kiln_http_shell::blocking_pool::DEFAULT_ACQUIRE_TIMEOUT,
        },
        kiln_http_shell::watch_hub::WatchHubConfig {
            max_subscribers: kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS,
            broadcast_capacity: kiln_http_shell::watch_hub::WATCH_BROADCAST_CAPACITY,
        },
    )
    .await
}

/// Start serving `kiln-web-service` asynchronously over HTTP/1.1 + HTTP/2 on
/// `address` with explicit blocking-pool and watch-hub bounds.
///
/// # Errors
/// Returns a diagnostic if binding `address` or starting the async listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.watch_fanout]
pub async fn serve_async_http_with_config(
    address: std::net::SocketAddr,
    context: std::sync::Arc<super::state::ServiceContext>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
    pool_config: kiln_http_shell::blocking_pool::BlockingPoolConfig,
    watch_config: kiln_http_shell::watch_hub::WatchHubConfig,
) -> Result<AsyncWeb, String> {
    serve_async_inner(address, None, context, limits, pool_config, watch_config).await
}

async fn serve_async_inner(
    address: std::net::SocketAddr,
    tls: Option<std::sync::Arc<rustls::ServerConfig>>,
    context: std::sync::Arc<super::state::ServiceContext>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
    pool_config: kiln_http_shell::blocking_pool::BlockingPoolConfig,
    watch_config: kiln_http_shell::watch_hub::WatchHubConfig,
) -> Result<AsyncWeb, String> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| format!("cannot inspect bound address for {address}: {error}"))?;

    let pool = kiln_http_shell::blocking_pool::BlockingPool::with_config(pool_config);
    let watch_hub = kiln_http_shell::watch_hub::WatchHub::with_config(watch_config);
    let (sse_shutdown_tx, sse_shutdown_rx) = tokio::sync::watch::channel(false);
    let sse_tasks = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::task::JoinSet::new()));

    let shared = convert::AsyncDispatchState {
        context,
        pool: pool.clone(),
        watch_hub: watch_hub.clone(),
        sse_shutdown: sse_shutdown_rx,
        sse_tasks: std::sync::Arc::clone(&sse_tasks),
    };

    let handler = move |http_req: kiln_http_shell::HttpRequest, _peer: std::net::SocketAddr| {
        let state = shared.clone();
        async move { convert::dispatch_async_web_request(state, http_req).await }
    };

    let handle = match tls {
        Some(tls_config) => {
            kiln_http_shell::async_server::serve_async_tls(listener, tls_config, limits, handler)
                .await
        }
        None => kiln_http_shell::async_server::serve_async(listener, limits, handler).await,
    }
    .map_err(|error| format!("cannot start async web server on {bound}: {error}"))?;

    Ok(AsyncWeb {
        local_addr: handle.local_addr(),
        handle: Some(handle),
        pool,
        watch_hub,
        sse_shutdown_tx,
        sse_tasks,
    })
}
