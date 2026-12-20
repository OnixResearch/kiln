//! Static zero-store OnixOS rescue daemon speaking `/onix/rescue/1` over Iroh QUIC.
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - [`protocol`]: Pure fail-closed wire contract (`RescueRequest`, `RescueResponse`,
//!   `BlessedGenerationState`, `RollbackAttemptsState`, and constants).
//! - [`allowlist`]: Symlink-safe, bounded Ed25519 allowlist and Iroh secret-key loaders.
//! - [`host`]: Hexagonal [`RescueHostPort`] trait, pure [`RescueService`] orchestration,
//!   and live [`SystemRescueHostPort`] (`fs2` non-blocking GC lock, `bounded-exec`,
//!   symlink-safe atomic rollback guard, and real GRUB/bootctl entry verification).
//! - [`transport`]: Bounded 4-byte length-prefixed JSON framing (64 KiB cap, incremental
//!   reads, slowloris per-stream timeout, bounded concurrency semaphore), [`RescueServer`]
//!   (`iroh::protocol::ProtocolHandler`, close code 403 on unallowlisted peer), and
//!   [`RescueClient`].

//! - [`probe`]: Direct-LAN Ed25519-authenticated `/onix/rescue/1` `Status` probe client
//!   emitting Rising-Tide `cross_host_live` JSON observations with explicit `non_claims`.

#![forbid(unsafe_code)]

pub mod allowlist;
pub mod host;
pub mod probe;
pub mod protocol;
pub mod transport;

pub use allowlist::{
    RescueAllowlistV1, generate_and_write_secret_key, load_allowlist_from_file,
    load_secret_key_from_file, parse_allowlist_json, parse_secret_key_bytes,
    read_regular_bytes_bounded,
};
pub use host::{
    BootEntryMatch, ExecutionMode, GcExecOutcome, HostStatusSnapshot, RescueHostPort,
    RescueService, SystemRescueHostConfig, SystemRescueHostPort,
};
pub use probe::{
    CrossHostLiveObservation, DEFAULT_PROBE_TIMEOUT_SECS, MAX_PROBE_TIMEOUT_SECS,
    PROBE_TRANSPORT_IROH_QUIC_DIRECT, PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE,
    RESCUE_PROBE_NON_CLAIMS, RESCUE_PROBE_REPORT_SCHEMA, RescueProbeConfig, RescueProbeErrorReport,
    RescueProbeReport, build_probe_error_report, build_probe_report, execute_rescue_probe,
    is_peer_denied_error, parse_target_endpoint_id, validate_direct_addr, verify_status_response,
};
pub use protocol::{
    BlessedGenerationState, DEFAULT_ALLOWLIST_PATH, DEFAULT_BLESSED_GENERATION_PATH,
    DEFAULT_BOOT_ENTRIES_DIR, DEFAULT_CURRENT_SYSTEM_PATH, DEFAULT_GC_LOCK_PATH,
    DEFAULT_GRUB_CFG_PATH, DEFAULT_IDLE_CONNECTION_TIMEOUT_SECS, DEFAULT_MAX_CONCURRENT_STREAMS,
    DEFAULT_REQUEST_READ_TIMEOUT_SECS, DEFAULT_RESCUE_UDP_PORT, DEFAULT_ROLLBACK_ATTEMPTS_PATH,
    DEFAULT_RPC_TIMEOUT_SECS, DEFAULT_SECRET_KEY_PATH, DEFAULT_SYSTEM_PROFILE_NAME,
    DEFAULT_SYSTEM_PROFILES_DIR, FORBIDDEN_RESCUE_HTTP_PORT, MAX_ALLOWLIST_FILE_BYTES,
    MAX_ALLOWLIST_PEERS, MAX_BOOT_CFG_BYTES, MAX_BOOT_ENTRY_FILES, MAX_PROFILE_LINKS,
    MAX_RESCUE_FRAME_BYTES, MAX_ROLLBACK_ATTEMPTS, MAX_STATE_FILE_BYTES, PEER_DENIED_CLOSE_CODE,
    RESCUE_ALLOWLIST_V1_SCHEMA, RESCUE_ALPN, RESCUE_ALPN_STR, RESCUE_TRANSPORT_POLICY_IROH_ONLY,
    RescueError, RescueGcPayload, RescueRebootPayload, RescueRequest, RescueResponse,
    RescueRollbackPayload, RescueStatusPayload, RollbackAttemptsState,
};
pub use transport::{RescueClient, RescueServer, RescueServerConfig, spawn_rescue_router};
