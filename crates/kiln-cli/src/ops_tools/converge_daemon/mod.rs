//! Live zero-SSH pull-based fleet convergence daemon (`onixos-converged` / `kiln iroh-converge daemon`).
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core** ([`config`], [`validation`], [`ports`], [`reconcile`]):
//!   - [`ConvergeDaemonConfig`] with bounded poll/gossip/command/shutdown timeouts and fail-closed validation.
//!   - [`ManifestFleetReadiness`] deriving real Raft quorum majority and rollout-wave gating
//!     directly from verified live telemetry and `onix.iroh-fleet.v1` manifest peer roles/waves.
//!   - [`reconcile_convergence_tick`] enforcing strict fail-closed verification in order:
//!     1. Authority-signed [`kiln_adapter_iroh::SignedEnvelope<kiln_adapter_iroh::DesiredHostGeneration>`]
//!        and host-signed [`kiln_adapter_iroh::SignedEnvelope<kiln_adapter_iroh::LiveHostTelemetry>`]
//!        cryptographic and binding validation,
//!     2. Mandatory QEMU Gate 1–10 receipt validation via [`kiln_adapter_iroh::validate_verify_result`]
//!        when `require_qemu_receipt` is enabled (failing closed on missing, failed, tampered,
//!        or mismatched `generation_blake3`/`receipt_blake3`),
//!     3. [`kiln_adapter_iroh::plan_host_convergence`] (pre-ENOSPC disk headroom, Raft quorum,
//!        rollout-wave gating, staleness, future clock skew, monotonic replay watermark), plus
//!        canonical store-path convergence equality check,
//!     4. Exclusive `/nix/var/onixos/gc.lock` flock held across closure fetch + profile-set + detached
//!        `systemd-run` activation (with automatic rollback on failure) ONLY on
//!        [`kiln_adapter_iroh::ConvergenceAction::Converge`], emitting a structured deterministic
//!        [`ConvergeTickOutcome`].
//! - **Hexagonal ports** ([`ports`]):
//!   - [`ConvergeHostPort`] decouples convergence logic from host telemetry collection,
//!     exclusive GC lock acquisition, store closure fetching, generation activation, and
//!     QEMU receipt lookup.
//!   - [`ConvergeClock`] and [`FleetReadinessPort`] allow deterministic testing without
//!     ambient wall-clock coupling.
//! - **I/O & async Iroh shell** ([`persistence`], [`profile`], [`host_port`], [`daemon_loop`], [`cli`]):
//!   - [`run_convergence_daemon_on_mesh`] and [`run_convergence_daemon`] run the live
//!     pull-convergence loop over [`kiln_adapter_iroh::FleetStateMesh`], verifying secret-key-to-manifest
//!     identity binding at startup, persisting the monotonic replay watermark atomically across
//!     restarts, gossiping host-signed telemetry, syncing verified desired generations, and shutting
//!     down cleanly on `SIGINT`/`SIGTERM` within bounded timeouts.

mod cli;
mod config;
mod daemon_loop;
mod host_port;
mod persistence;
mod ports;
mod profile;
mod reconcile;
mod validation;

#[cfg(test)]
mod tests;

pub use self::cli::run_daemon_from_args;
pub use self::config::{
    CONVERGE_DAEMON_REPORT_SCHEMA, CONVERGE_TICK_OUTCOME_SCHEMA, ClosureFetchBackend,
    ConvergeDaemonConfig, ConvergeDaemonError, DEFAULT_COMMAND_TIMEOUT_MS,
    DEFAULT_FLEET_STATE_UDP_PORT, DEFAULT_GC_LOCK_PATH, DEFAULT_MESH_OP_TIMEOUT_MS,
    DEFAULT_NIX_STORE_DIR, DEFAULT_PENDING_SWITCH_PATH, DEFAULT_POLL_INTERVAL_MS,
    DEFAULT_ROLLBACK_TIMER_SECS, DEFAULT_SHUTDOWN_TIMEOUT_MS, DEFAULT_SYSTEM_PROFILE_NAME,
    DEFAULT_SYSTEM_PROFILE_PATH, DEFAULT_SYSTEM_PROFILES_DIR, MAX_ALLOWED_FUTURE_SKEW_MS,
    MAX_BOUNDED_TIMEOUT_MS, MAX_COLLECTED_FAILED_UNITS, MAX_COMMAND_TIMEOUT_MS,
    MAX_POLL_INTERVAL_MS, MAX_RECORDED_OUTCOMES, MAX_ROLLBACK_TIMER_SECS,
    MAX_VERIFY_RECEIPT_BYTES_U64, MIN_POLL_INTERVAL_MS, MIN_ROLLBACK_TIMER_SECS,
    PendingSwitchMarker, PendingSwitchOutcome, ProfileGenerationSwap, ProfileSwitchBackend,
    QuorumStatus, RaftQuorumPolicy, ReceiptEnforcement, WaveGateStatus,
};
pub use self::daemon_loop::{run_convergence_daemon, run_convergence_daemon_on_mesh};
pub use self::host_port::SystemConvergeHostPort;
pub use self::persistence::{
    ConvergenceLockGuard, clear_pending_switch_marker, load_local_raft_commit_index,
    load_pending_switch_marker, load_persisted_watermark, save_pending_switch_marker,
    save_persisted_watermark,
};
pub use self::ports::{
    ConvergeClock, ConvergeHostPort, FleetReadinessPort, ManifestFleetReadiness,
    SystemConvergeClock,
};
pub use self::profile::{
    rollback_profile_generation_atomic, switch_profile_generation_atomic,
    switch_profile_generation_atomic_in_store,
};
pub use self::reconcile::{
    ConvergeDaemonReport, ConvergeTickOutcome, ConvergeTickStatus, ReconcileTickInput,
    reconcile_convergence_tick,
};
pub use self::validation::{
    compute_generation_path_blake3, parse_profile_generation_link_name,
    parse_systemctl_failed_units, resolve_store_path_on_disk, validate_nix_copy_source_uri,
    validate_profile_name,
};
