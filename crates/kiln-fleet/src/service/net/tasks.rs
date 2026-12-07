//! Bounded SSE task tracker and dedicated background Tokio runtime handle.

const MAX_TRACKED_SSE_TASKS: usize = kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS;

/// Bounded tracker for background SSE streaming tasks so join handles are never
/// dropped silently and graceful shutdown can drain them.
#[derive(Clone, Debug)]
pub(super) struct SseTaskTracker {
    handles: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl SseTaskTracker {
    pub(super) fn new() -> Self {
        Self {
            handles: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    pub(super) fn track(&self, handle: tokio::task::JoinHandle<()>) {
        let Ok(mut guard) = self.handles.lock() else {
            handle.abort();
            return;
        };
        guard.retain(|existing| !existing.is_finished());
        if guard.len() < MAX_TRACKED_SSE_TASKS {
            guard.push(handle);
        } else {
            handle.abort();
        }
    }

    pub(super) fn abort_all(&self) {
        let Ok(mut guard) = self.handles.lock() else {
            return;
        };
        for handle in guard.drain(..) {
            handle.abort();
        }
    }

    pub(super) async fn drain(&self) {
        let handles: Vec<tokio::task::JoinHandle<()>> = match self.handles.lock() {
            Ok(mut guard) => guard.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        for handle in handles {
            if handle.await.is_err() {
                // Task was aborted or exited early during shutdown.
            }
        }
    }
}

/// Lifecycle handle for a background Tokio runtime serving [`super::serve_async`]
/// or [`super::serve_async_many_with_config`].
#[derive(Debug)]
pub struct AsyncRuntimeHandle {
    primary_addr: std::net::SocketAddr,
    local_addrs: Vec<std::net::SocketAddr>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    thread: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl AsyncRuntimeHandle {
    pub(super) const fn new(
        primary_addr: std::net::SocketAddr,
        local_addrs: Vec<std::net::SocketAddr>,
        stop_tx: tokio::sync::watch::Sender<bool>,
        thread: std::thread::JoinHandle<Result<(), String>>,
    ) -> Self {
        Self {
            primary_addr,
            local_addrs,
            stop_tx,
            thread: Some(thread),
        }
    }

    /// Primary bound socket address of the async listener.
    #[must_use]
    pub const fn local_addr(&self) -> std::net::SocketAddr {
        self.primary_addr
    }

    /// All bound socket addresses served by this shared async runtime.
    #[must_use]
    pub fn local_addrs(&self) -> &[std::net::SocketAddr] {
        &self.local_addrs
    }

    /// Signal the background runtime to begin graceful shutdown.
    pub fn trigger_shutdown(&self) {
        signal_watch_stop(&self.stop_tx);
    }

    /// Signal shutdown and wait for the background runtime thread to exit.
    ///
    /// # Errors
    /// Returns a diagnostic if graceful drain fails or the runtime thread panics.
    pub fn shutdown(mut self) -> Result<(), String> {
        signal_watch_stop(&self.stop_tx);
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
        signal_watch_stop(&self.stop_tx);
    }
}

pub(super) fn signal_watch_stop(tx: &tokio::sync::watch::Sender<bool>) {
    if tx.send(true).is_err() {
        // All receivers have already exited.
    }
}
