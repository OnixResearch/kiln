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
mod iroh;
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
pub(crate) use asyncrt::{
    DEFAULT_BLOCKING_KEEP_ALIVE_SECS, DEFAULT_RAFT_MAX_BLOCKING_THREADS,
    build_bounded_plane_runtime, default_pool_config, default_watch_config,
};
pub use iroh::{
    IROH_MAX_CONCURRENT_STREAMS, IROH_MAX_REQUEST_BYTES, IROH_MAX_RESPONSE_BYTES,
    IROH_STREAM_TIMEOUT_MS, IROH_URL_SCHEME, IrohFleetClient, IrohFleetServer, IrohHttpResponse,
    IrohRawHttpBounds, IrohRawHttpError, IrohServerConfig, endpoint_addr_from_parts,
    load_or_generate_secret_key, parse_iroh_endpoint_url,
};
pub use sync::{bind, spawn};
pub use tasks::AsyncRuntimeHandle;

// Unified control-plane supervisor and CI trigger shell, public through
// `kiln_fleet::server` so embedding programs and integration tests can drive
// webhook, poller, force and dependent deliveries in-process.
pub use crate::orchestrate::plane::{
    ComponentState, ControlPlaneStatus, PlaneComponent, PlanePhase, TriggerCounter, UnifiedPlan,
    run as run_unified,
};
pub use crate::orchestrate::triggers::{
    BlockReason, CONFIG_FILE_NAME as CI_TRIGGER_CONFIG_FILE, ForceAdmission, ForceRequest,
    GitRefObserver, ParentOutcome, ParentStatus, PollTarget, RefChange, RefObserver,
    STATE_FILE_NAME as CI_TRIGGER_STATE_FILE, StartDecision, StartSink, StartWork, StateFile,
    TickAdmission, TickReport, TriggerActor, TriggerCoordinator, TriggerError, TriggerHandle,
    TriggerRuntimeConfig, TriggerState, WorkTarget, run_poller, spawn_actor,
};
