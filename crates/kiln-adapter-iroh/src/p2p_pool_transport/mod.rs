//! Live Iroh ALPN P2P builder-pool transport, framed bi-stream RPC,
//! pluggable NAR build executors (`NixStoreBuildExecutor` and deterministic in-memory
//! test executor), and fail-closed `QuorumBuildCoordinator`.
//!
//! Builds directly on:
//! - [`crate::nat_dialer`] (`ResilientPeerDialer`, `relay_only_endpoint_addr`,
//!   `DeviceEnrollmentRegistry`)
//! - [`kiln_fleet_core::p2p_builder_pool`] (`LendingCapSpec`, `EquivocationQuarantine`,
//!   `PoolCreditLedger`, `QuorumCheckVerdict`)

use std::time::Duration;

mod bao;
mod client;
mod daemon_config;
mod daemon_handle;
mod daemon_hook_rpc;
mod daemon_runtime;
mod mantle_executor;
mod nix_executor;
mod protocol;
mod server;
mod state;
#[cfg(test)]
mod tests;

pub use bao::{
    BAO_BUILD_MANIFEST_SCHEMA, BAO_BUILD_RECEIPT_SCHEMA, BAO_CHUNK_BYTES, BaoBuildDispatchManifest,
    BaoBuildOutputManifest, BaoBuildUnitKind, BaoCasEntry, BaoManifestBuildResult,
    MAX_BAO_INLINE_PAYLOAD_BYTES, MAX_BAO_MANIFEST_INPUTS, MAX_BAO_MANIFEST_OUTPUTS,
    compute_bao_cas_entry, compute_bao_outboard_blake3,
};
pub use client::{
    P2pPoolClient, PeerDialTarget, PoolPeer, QuorumBuildCoordinator, QuorumBuildResult,
};
pub use daemon_config::{
    DEFAULT_P2P_POOL_NAME, DEFAULT_P2P_POOL_SOCKET, DEFAULT_PEER_PROBE_INTERVAL,
    DEFAULT_PEER_PROBE_TIMEOUT, IROH_SECRET_KEY_FILENAME, MAX_DAEMON_UNIX_RPC_BYTES,
    P2pPoolAdmissionMode, P2pPoolDaemonConfig, P2pPoolLendConfig, PeerCliSpec,
    load_iroh_secret_key_readonly, load_or_create_iroh_secret_key, parse_memory_mib,
};
pub use daemon_handle::{
    P2pPoolDaemonHandle, run_p2p_pool_daemon_blocking, start_p2p_pool_daemon,
    start_p2p_pool_daemon_with_executor,
};
pub use daemon_runtime::DaemonBuildDispatchReport;
pub use mantle_executor::{
    BaoManifestBuildExecutor, DeterministicBaoManifestExecutor, DeterministicMemoryBuildExecutor,
    ExecutedBaoManifestBuild, HybridBuildExecutor, MantleBuildExecutor,
};
pub use nix_executor::{
    ExecutedNarBuild, NarBuildExecutor, NixStoreBuildExecutor, P2pPoolExecutorKind,
    encode_canonical_nar,
};
pub use protocol::{
    BuildArtifact, LendingCapSnapshot, P2pPoolError, P2pPoolErrorCode, P2pPoolRequest,
    P2pPoolResponse, PeerStatusSnapshot, PoolStatusSnapshot, parse_blake3_hex, read_framed_message,
    write_framed_message,
};
pub use server::{P2pPoolProtocolHandler, spawn_p2p_pool_router};
pub use state::{P2pPoolState, PoolClock, RegisteredPeerRecord};

/// Dedicated Iroh ALPN for the Wave 15 zero-trust P2P builder-pool RPC protocol.
pub const P2P_BUILDER_POOL_ALPN: &[u8] = b"kiln/p2p-builder-pool/1";

/// Length-prefix header size in bytes (big-endian `u32`).
pub const P2P_POOL_FRAME_HEADER_BYTES: usize = 4;

/// Default maximum framed RPC payload size (16 MiB).
pub const DEFAULT_MAX_P2P_POOL_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Default RPC deadline per framed bi-stream exchange.
pub const DEFAULT_P2P_POOL_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Default maximum concurrent RPC streams accepted per pool server.
pub const DEFAULT_MAX_CONCURRENT_POOL_STREAMS: usize = 32;

/// Default maximum concurrent local Unix domain socket connections accepted by the daemon.
pub(super) const MAX_CONCURRENT_UNIX_SOCKET_CONNS: usize = 32;

/// Strict owner-only mode for the local daemon Unix domain socket.
pub(super) const DAEMON_UNIX_SOCKET_MODE: u32 = 0o600;

/// Default wall-clock timeout for a single local build subprocess (`nix-store` / `mantle`).
pub(super) const DEFAULT_BUILD_SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum stderr bytes captured from a build subprocess.
pub(super) const MAX_BUILD_STDERR_BYTES: usize = 64 * 1024;

/// Maximum stdout bytes captured from control subprocesses (`--import`, `--realise`, `mantle --json`).
pub(super) const MAX_BUILD_CONTROL_STDOUT_BYTES: usize = 1024 * 1024;

/// Maximum failed `EnrollRedeem` attempts allowed per peer within `ENROLL_RATE_WINDOW_SECS`.
pub(super) const MAX_ENROLL_FAILED_ATTEMPTS: u32 = 5;

/// Sliding window in seconds for per-peer `EnrollRedeem` failure rate limiting.
pub(super) const ENROLL_RATE_WINDOW_SECS: u64 = 60;

/// Maximum distinct peer entries tracked in the enrollment rate-limit table.
pub(super) const MAX_ENROLL_RATE_ENTRIES: usize = 1024;

/// Minimum distinct-owner builders required for fail-closed quorum admission.
pub const MIN_QUORUM_DISTINCT_OWNERS: usize = 2;
