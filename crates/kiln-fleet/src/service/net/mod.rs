//! HTTP listeners for the fleet API:
//! - Synchronous fallback listeners ([`bind`], [`spawn`]): one accept thread
//!   per configured address and bounded worker threads for backward
//!   compatibility.
//! - Async HTTP/1.1 + HTTP/2 server ([`serve_async`], [`serve_async_with_config`],
//!   [`spawn_async_runtime`]): backed by `kiln-http-shell`'s `tokio` + `hyper`
//!   transport, bounded [`kiln_http_shell::blocking_pool::BlockingPool`]
//!   off-reactor SQLite execution, and
//!   [`kiln_http_shell::watch_hub::WatchHub`] SSE watch fanout.

mod asyncrt;
mod dispatch;
mod pane;
mod query;
mod sync;
mod tasks;

/// Concurrent connections served by the sync fallback listener; more are
/// answered `503` at once.
pub const MAX_CONNECTIONS: usize = 32;
/// Read and write deadline of one synchronous connection.
pub const CONNECTION_TIMEOUT_MS: u64 = 10_000;
/// Bounded per-client SSE frame buffer for async `/v1/watch` streams.
pub const SSE_STREAM_CHANNEL_CAPACITY: usize = 64;

pub use asyncrt::{
    AsyncFleetServer, serve_async, serve_async_many_with_config, serve_async_with_config,
    spawn_async_listeners, spawn_async_runtime,
};
pub use sync::{bind, spawn};
pub use tasks::AsyncRuntimeHandle;
