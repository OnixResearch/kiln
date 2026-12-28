//! Pure domain configuration, policy enums, error types, and bounds for `converge_daemon`.

use std::fmt;
use std::path::PathBuf;

use kiln_adapter_iroh::{
    DEFAULT_MAX_FUTURE_SKEW_MS, DEFAULT_MAX_TELEMETRY_AGE_MS, DEFAULT_MIN_FREE_BYTES,
    FleetStateError, VerifyDispatchError, parse_ed25519_public_key_hex,
};
use serde::{Deserialize, Serialize};

use super::validation::{
    validate_nix_copy_source_uri, validate_profile_name, validate_safe_path_argument,
};

/// Schema identifier for one structured convergence tick outcome.
pub const CONVERGE_TICK_OUTCOME_SCHEMA: &str = "kiln.iroh-converge-tick.v1";
/// Schema identifier for a convergence daemon execution summary report.
pub const CONVERGE_DAEMON_REPORT_SCHEMA: &str = "kiln.iroh-converge-daemon.v1";
/// Default GC mutual-exclusion lock file shared with `onixos-gc`, `onixos-gc.ncl`, and `onix-onixos-deploy.sh`.
pub const DEFAULT_GC_LOCK_PATH: &str = "/nix/var/onixos/gc.lock";
/// Default NixOS system profile path updated before detached activation.
pub const DEFAULT_SYSTEM_PROFILE_PATH: &str = "/nix/var/nix/profiles/system";
/// Default NixOS system profiles directory used by [`ProfileSwitchBackend::NativeAtomicSymlink`].
pub const DEFAULT_SYSTEM_PROFILES_DIR: &str = "/nix/var/nix/profiles";
/// Default NixOS system profile name inside [`DEFAULT_SYSTEM_PROFILES_DIR`].
pub const DEFAULT_SYSTEM_PROFILE_NAME: &str = "system";
/// Default Nix store root directory on disk.
pub const DEFAULT_NIX_STORE_DIR: &str = "/nix/store";
/// Default symlink-safe pending-switch marker persisted before arming the dead-man rollback timer.
pub const DEFAULT_PENDING_SWITCH_PATH: &str = "/var/lib/onixos-converged/pending-switch.json";

/// Default polling/gossip interval for the convergence daemon (15 seconds).
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 15_000;
/// Minimum permitted polling interval (10 milliseconds).
pub const MIN_POLL_INTERVAL_MS: u64 = 10;
/// Maximum permitted polling interval (1 hour).
pub const MAX_POLL_INTERVAL_MS: u64 = 3_600_000;
/// Default bounded timeout for individual Iroh mesh operations (10 seconds).
pub const DEFAULT_MESH_OP_TIMEOUT_MS: u64 = 10_000;
/// Default bounded timeout for external host commands (`nix copy`, `nix-env`, `systemd-run`).
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 300_000;
/// Default bounded timeout for graceful Iroh mesh shutdown (5 seconds).
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;
/// Maximum permitted operation or shutdown timeout (5 minutes).
pub const MAX_BOUNDED_TIMEOUT_MS: u64 = 300_000;
/// Maximum permitted external command timeout (30 minutes).
pub const MAX_COMMAND_TIMEOUT_MS: u64 = 1_800_000;
/// Maximum permitted future clock skew (10 minutes).
pub const MAX_ALLOWED_FUTURE_SKEW_MS: u64 = 600_000;
/// Default Iroh fleet-state UDP port matching `onix.iroh-fleet.v1`.
pub const DEFAULT_FLEET_STATE_UDP_PORT: u16 = 9425;
/// Maximum number of tick outcomes retained in [`ConvergeDaemonReport`].
pub const MAX_RECORDED_OUTCOMES: u64 = 256;
/// Maximum serialized QEMU receipt size accepted by default (256 KiB).
pub const MAX_VERIFY_RECEIPT_BYTES_U64: u64 = 256 * 1024;

/// Default dead-man rollback timer window in seconds (3 minutes).
pub const DEFAULT_ROLLBACK_TIMER_SECS: u64 = 180;
/// Minimum permitted dead-man rollback timer window in seconds.
pub const MIN_ROLLBACK_TIMER_SECS: u64 = 30;
/// Maximum permitted dead-man rollback timer window in seconds (1 hour).
pub const MAX_ROLLBACK_TIMER_SECS: u64 = 3_600;
/// Maximum failed systemd units collected per host telemetry tick.
pub const MAX_COLLECTED_FAILED_UNITS: u64 = 128;

pub(super) const MAX_HOST_NAME_BYTES: u64 = 128;
pub(super) const MAX_AUTHORITY_KEYS: u64 = 64;
pub(super) const MAX_BOOTSTRAP_PEERS: usize = 256;
pub(super) const MAX_RECORDED_OUTCOMES_USIZE: usize = 256;
pub(super) const MAX_WATERMARK_FILE_BYTES: u64 = 4_096;
pub(super) const MAX_RAFT_STATUS_FILE_BYTES: u64 = 64 * 1024;
pub(super) const MAX_CMD_CAPTURE_BYTES: usize = 256 * 1024;
pub(super) const MAX_COLLECTED_FAILED_UNITS_USIZE: usize = 128;
pub(super) const BLAKE3_HEX_LEN: usize = 64;
pub(super) const MAX_URI_BYTES: usize = 1_024;
pub(super) const MAX_PROFILE_NAME_BYTES: usize = 64;
pub(super) const MAX_PROFILE_DIR_ENTRIES: usize = 4_096;
pub(super) const DEADMAN_ROLLBACK_UNIT: &str = "onixos-converged-rollback-deadman";

/// Fail-closed error type for the live pull-based convergence daemon.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConvergeDaemonError {
    InvalidConfig {
        reason: String,
    },
    Io {
        path: String,
        detail: String,
    },
    InputTooLarge {
        len: u64,
        max: u64,
    },
    InvalidJson {
        context: String,
        detail: String,
    },
    FleetState(FleetStateError),
    VerifyReceipt(VerifyDispatchError),
    MissingQemuReceipt {
        generation_blake3: String,
        expected_receipt_blake3: String,
    },
    ReceiptNotPassed {
        generation_blake3: String,
        receipt_blake3: String,
    },
    ReceiptDigestMismatch {
        expected: String,
        actual: String,
    },
    HostPort {
        stage: String,
        detail: String,
    },
    Timeout {
        operation: String,
        timeout_ms: u64,
    },
    Mesh {
        detail: String,
    },
}

impl fmt::Display for ConvergeDaemonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => {
                write!(f, "invalid convergence daemon config: {reason}")
            }
            Self::Io { path, detail } => write!(f, "I/O error on '{path}': {detail}"),
            Self::InputTooLarge { len, max } => {
                write!(f, "input length {len} bytes exceeds maximum {max} bytes")
            }
            Self::InvalidJson { context, detail } => {
                write!(f, "invalid JSON in {context}: {detail}")
            }
            Self::FleetState(err) => write!(f, "{err}"),
            Self::VerifyReceipt(err) => write!(f, "QEMU verification receipt rejected: {err}"),
            Self::MissingQemuReceipt {
                generation_blake3,
                expected_receipt_blake3,
            } => write!(
                f,
                "mandatory QEMU Gate 1-10 receipt missing for generation '{generation_blake3}' (expected receipt '{expected_receipt_blake3}')"
            ),
            Self::ReceiptNotPassed {
                generation_blake3,
                receipt_blake3,
            } => write!(
                f,
                "QEMU verification receipt '{receipt_blake3}' for generation '{generation_blake3}' reported passed=false"
            ),
            Self::ReceiptDigestMismatch { expected, actual } => write!(
                f,
                "QEMU receipt_blake3 '{actual}' does not match authority-signed desired receipt_blake3 '{expected}'"
            ),
            Self::HostPort { stage, detail } => {
                write!(f, "host convergence port failed at {stage}: {detail}")
            }
            Self::Timeout {
                operation,
                timeout_ms,
            } => write!(f, "operation '{operation}' timed out after {timeout_ms}ms"),
            Self::Mesh { detail } => write!(f, "Iroh fleet state mesh error: {detail}"),
        }
    }
}

impl std::error::Error for ConvergeDaemonError {}

impl From<FleetStateError> for ConvergeDaemonError {
    fn from(err: FleetStateError) -> Self {
        Self::FleetState(err)
    }
}

impl From<VerifyDispatchError> for ConvergeDaemonError {
    fn from(err: VerifyDispatchError) -> Self {
        Self::VerifyReceipt(err)
    }
}

/// Typed Raft quorum readiness signal for convergence ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuorumStatus {
    Healthy,
    Unhealthy,
}

/// Typed rollout-wave gating signal for convergence ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveGateStatus {
    Ready,
    EarlierWavesPending,
}

/// Explicit policy governing how [`ManifestFleetReadiness`] evaluates Raft voter quorum.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaftQuorumPolicy {
    /// Require a strict majority of manifest `raft_voter` peers with fresh, healthy
    /// telemetry (`failed_units.is_empty()`) AND a live `raft_commit_index: Some(_)`.
    RequireRaftCommitIndex,
    /// Require a strict majority of manifest `raft_voter` peers with fresh, healthy
    /// telemetry (`failed_units.is_empty()`), without requiring a local Raft commit index.
    PeerHealthMajorityOnly,
}

/// Typed policy controlling mandatory QEMU Gate 1–10 receipt enforcement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ReceiptEnforcement {
    Required { max_receipt_bytes: u64 },
    Optional,
}

/// Typed store-closure fetch backend for [`SystemConvergeHostPort`] (no raw `bool` flags).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum ClosureFetchBackend {
    /// Native Bao-verified `mantle-iroh-mesh` closure fetch (zero Nix daemon required).
    MantleIrohMesh {
        mantle_bin: PathBuf,
        fleet_config: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_endpoint: Option<String>,
    },
    /// Legacy verified `nix copy --from` fallback (never passes `--no-check-sigs`).
    NixCopy { source_uri: String },
}

impl ClosureFetchBackend {
    /// Validate backend executable/config/peer parameters fail-closed.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] on invalid paths, peer keys, or source URIs.
    pub fn validate(&self) -> Result<(), ConvergeDaemonError> {
        match self {
            Self::MantleIrohMesh {
                mantle_bin,
                fleet_config,
                peer_endpoint,
            } => {
                validate_safe_path_argument(mantle_bin, "mantle_bin")?;
                validate_safe_path_argument(fleet_config, "fleet_config")?;
                if let Some(peer_ep) = peer_endpoint {
                    let _vk = parse_ed25519_public_key_hex(peer_ep, "peer_endpoint")?;
                }
                Ok(())
            }
            Self::NixCopy { source_uri } => validate_nix_copy_source_uri(source_uri),
        }
    }
}

/// Typed system profile switch backend for [`SystemConvergeHostPort`] (no raw `bool` flags).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum ProfileSwitchBackend {
    /// Pure zero-Nix atomic symlink swap (`<profile>-<N>-link` + atomic rename onto `<profile>`).
    NativeAtomicSymlink {
        profile_dir: PathBuf,
        profile_name: String,
    },
    /// Legacy `nix-env -p <profile_path> --set <store_path>` profile mutation.
    NixEnvProfile {
        nix_env_bin: PathBuf,
        profile_path: PathBuf,
    },
}

impl ProfileSwitchBackend {
    /// Construct the default pure zero-Nix [`ProfileSwitchBackend::NativeAtomicSymlink`].
    #[must_use]
    pub fn default_native() -> Self {
        Self::NativeAtomicSymlink {
            profile_dir: PathBuf::from(DEFAULT_SYSTEM_PROFILES_DIR),
            profile_name: DEFAULT_SYSTEM_PROFILE_NAME.to_owned(),
        }
    }

    /// Validate profile switch backend parameters fail-closed.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] on invalid profile names or paths.
    pub fn validate(&self) -> Result<(), ConvergeDaemonError> {
        match self {
            Self::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                validate_safe_path_argument(profile_dir, "profile_dir")?;
                validate_profile_name(profile_name)
            }
            Self::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                validate_safe_path_argument(nix_env_bin, "nix_env_bin")?;
                validate_safe_path_argument(profile_path, "profile_path")
            }
        }
    }
}

/// Result of an atomic zero-Nix profile generation swap or rollback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProfileGenerationSwap {
    pub profile_dir: PathBuf,
    pub profile_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_gen_num: Option<u64>,
    pub new_gen_num: u64,
    pub new_gen_link_path: PathBuf,
    pub profile_link_path: PathBuf,
    pub target_gen_store_path: String,
}

/// Configuration for the live zero-SSH pull-based fleet convergence daemon.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConvergeDaemonConfig {
    pub host: String,
    pub fleet_manifest_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iroh_secret_key_path: Option<PathBuf>,
    #[serde(default)]
    pub trusted_authority_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raft_status_file: Option<PathBuf>,
    pub quorum_policy: RaftQuorumPolicy,
    pub rollback_timer_secs: u64,
    pub poll_interval_ms: u64,
    pub mesh_op_timeout_ms: u64,
    pub command_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
    pub min_free_bytes: u64,
    pub max_telemetry_age_ms: u64,
    pub max_future_skew_ms: u64,
    pub max_receipt_bytes: u64,
    pub require_qemu_receipt: bool,
    pub relay_enabled: bool,
    pub bind_loopback_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ticks: Option<u64>,
}

impl ConvergeDaemonConfig {
    /// Build a fail-closed default configuration targeting `host` and `fleet_manifest_path`.
    #[must_use]
    pub fn with_defaults(host: String, fleet_manifest_path: PathBuf) -> Self {
        Self {
            host,
            fleet_manifest_path,
            iroh_secret_key_path: None,
            trusted_authority_keys: Vec::new(),
            receipt_dir: None,
            watermark_path: None,
            raft_status_file: None,
            quorum_policy: RaftQuorumPolicy::RequireRaftCommitIndex,
            rollback_timer_secs: DEFAULT_ROLLBACK_TIMER_SECS,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            mesh_op_timeout_ms: DEFAULT_MESH_OP_TIMEOUT_MS,
            command_timeout_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            shutdown_timeout_ms: DEFAULT_SHUTDOWN_TIMEOUT_MS,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            require_qemu_receipt: true,
            relay_enabled: false,
            bind_loopback_only: false,
            max_ticks: None,
        }
    }

    /// Return the typed receipt enforcement policy implied by this config.
    #[must_use]
    pub fn receipt_enforcement(&self) -> ReceiptEnforcement {
        if self.require_qemu_receipt {
            ReceiptEnforcement::Required {
                max_receipt_bytes: self.max_receipt_bytes,
            }
        } else {
            ReceiptEnforcement::Optional
        }
    }

    /// Validate all configuration identifiers, keys, and timeout/size bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError::InvalidConfig`] on any invalid parameter.
    pub fn validate(&self) -> Result<(), ConvergeDaemonError> {
        let host_len =
            u64::try_from(self.host.len()).map_err(|_| ConvergeDaemonError::InvalidConfig {
                reason: "host length exceeds u64".to_owned(),
            })?;
        if self.host.is_empty()
            || host_len > MAX_HOST_NAME_BYTES
            || !self
                .host
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.' | b'_'))
        {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: "host is empty, oversized, or contains disallowed characters".to_owned(),
            });
        }
        if self.poll_interval_ms < MIN_POLL_INTERVAL_MS
            || self.poll_interval_ms > MAX_POLL_INTERVAL_MS
        {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "poll_interval_ms ({}) must be in [{MIN_POLL_INTERVAL_MS}, {MAX_POLL_INTERVAL_MS}]",
                    self.poll_interval_ms
                ),
            });
        }
        if self.mesh_op_timeout_ms == 0 || self.mesh_op_timeout_ms > MAX_BOUNDED_TIMEOUT_MS {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "mesh_op_timeout_ms ({}) must be in [1, {MAX_BOUNDED_TIMEOUT_MS}]",
                    self.mesh_op_timeout_ms
                ),
            });
        }
        if self.command_timeout_ms == 0 || self.command_timeout_ms > MAX_COMMAND_TIMEOUT_MS {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "command_timeout_ms ({}) must be in [1, {MAX_COMMAND_TIMEOUT_MS}]",
                    self.command_timeout_ms
                ),
            });
        }
        if self.shutdown_timeout_ms == 0 || self.shutdown_timeout_ms > MAX_BOUNDED_TIMEOUT_MS {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "shutdown_timeout_ms ({}) must be in [1, {MAX_BOUNDED_TIMEOUT_MS}]",
                    self.shutdown_timeout_ms
                ),
            });
        }
        if self.rollback_timer_secs < MIN_ROLLBACK_TIMER_SECS
            || self.rollback_timer_secs > MAX_ROLLBACK_TIMER_SECS
        {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "rollback_timer_secs ({}) must be in [{MIN_ROLLBACK_TIMER_SECS}, {MAX_ROLLBACK_TIMER_SECS}]",
                    self.rollback_timer_secs
                ),
            });
        }
        if self.min_free_bytes == 0 {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: "min_free_bytes must be > 0".to_owned(),
            });
        }
        if self.max_telemetry_age_ms == 0 {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: "max_telemetry_age_ms must be > 0".to_owned(),
            });
        }
        if self.max_future_skew_ms > MAX_ALLOWED_FUTURE_SKEW_MS {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "max_future_skew_ms ({}) exceeds maximum {MAX_ALLOWED_FUTURE_SKEW_MS}",
                    self.max_future_skew_ms
                ),
            });
        }
        if self.max_receipt_bytes == 0 || self.max_receipt_bytes > MAX_VERIFY_RECEIPT_BYTES_U64 {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "max_receipt_bytes ({}) must be in [1, {MAX_VERIFY_RECEIPT_BYTES_U64}]",
                    self.max_receipt_bytes
                ),
            });
        }
        let auth_len = u64::try_from(self.trusted_authority_keys.len()).map_err(|_| {
            ConvergeDaemonError::InvalidConfig {
                reason: "trusted_authority_keys length exceeds u64".to_owned(),
            }
        })?;
        if auth_len > MAX_AUTHORITY_KEYS {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "trusted_authority_keys count ({auth_len}) exceeds maximum {MAX_AUTHORITY_KEYS}"
                ),
            });
        }
        for key in &self.trusted_authority_keys {
            let _verifying_key = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
        }
        if self.max_ticks == Some(0) {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: "max_ticks must be >= 1 when specified".to_owned(),
            });
        }
        Ok(())
    }
}

/// Atomic symlink-safe pending-switch marker persisted BEFORE arming the dead-man rollback
/// timer so that if `switch-to-configuration` restarts `onixos-converged.service` mid-switch,
/// the restarted daemon verifies post-switch health, disarms the dead-man timer, persists the
/// replay watermark, and clears the marker (or quarantines and rolls back on failure).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingSwitchMarker {
    pub target_gen_store_path: String,
    pub generation_blake3: String,
    pub prev_gen_store_path: String,
    pub switch_unit: String,
    pub issued_ms: u64,
}

/// Outcome of inspecting and finalizing a persisted [`PendingSwitchMarker`] after restart.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PendingSwitchOutcome {
    /// Post-switch health succeeded (`/run/current-system` == target, `failed_units` empty,
    /// `switch_unit` not failed/activating): dead-man timer was disarmed and marker cleared.
    ConfirmedHealthy { marker: PendingSwitchMarker },
    /// Transient `switch_unit` is still actively running; wait for the next tick.
    StillSwitching { marker: PendingSwitchMarker },
    /// Switch failed, post-switch health failed, or generation already rolled back; caller
    /// must quarantine `(marker.issued_ms, marker.generation_blake3)` against retry loops.
    FailedOrRolledBack {
        marker: PendingSwitchMarker,
        reason: String,
    },
}
