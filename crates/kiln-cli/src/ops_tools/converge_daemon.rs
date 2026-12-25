//! Live zero-SSH pull-based fleet convergence daemon (`onixos-converged` / `kiln iroh-converge daemon`).
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core**:
//!   - [`ConvergeDaemonConfig`] with bounded poll/gossip/command/shutdown timeouts and fail-closed validation.
//!   - [`ManifestFleetReadiness`] deriving real Raft quorum majority and rollout-wave gating
//!     directly from verified live telemetry and `onix.iroh-fleet.v1` manifest peer roles/waves.
//!   - [`reconcile_convergence_tick`] enforcing strict fail-closed verification in order:
//!     1. Authority-signed [`SignedEnvelope<DesiredHostGeneration>`] and host-signed
//!        [`SignedEnvelope<LiveHostTelemetry>`] cryptographic and binding validation,
//!     2. Mandatory QEMU Gate 1–10 receipt validation via [`kiln_adapter_iroh::validate_verify_result`]
//!        when `require_qemu_receipt` is enabled (failing closed on missing, failed, tampered,
//!        or mismatched `generation_blake3`/`receipt_blake3`),
//!     3. [`kiln_adapter_iroh::plan_host_convergence`] (pre-ENOSPC disk headroom, Raft quorum,
//!        rollout-wave gating, staleness, future clock skew, monotonic replay watermark), plus
//!        canonical store-path convergence equality check,
//!     4. Exclusive `/nix/var/onixos/gc.lock` flock held across closure fetch + profile-set + detached
//!        `systemd-run` activation (with automatic rollback on failure) ONLY on
//!        [`ConvergenceAction::Converge`], emitting a structured deterministic [`ConvergeTickOutcome`].
//! - **Hexagonal ports**:
//!   - [`ConvergeHostPort`] decouples convergence logic from host telemetry collection,
//!     exclusive GC lock acquisition, store closure fetching, generation activation, and
//!     QEMU receipt lookup.
//!   - [`ConvergeClock`] and [`FleetReadinessPort`] allow deterministic testing without
//!     ambient wall-clock coupling.
//! - **Async Iroh shell**:
//!   - [`run_convergence_daemon_on_mesh`] and [`run_convergence_daemon`] run the live
//!     pull-convergence loop over [`FleetStateMesh`], verifying secret-key-to-manifest identity
//!     binding at startup, persisting the monotonic replay watermark atomically across restarts,
//!     gossiping host-signed telemetry, syncing verified desired generations, and shutting down
//!     cleanly on `SIGINT`/`SIGTERM` within bounded timeouts.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope,
};
use fs2::FileExt;
use iroh::{EndpointAddr, EndpointId};
use kiln_adapter_iroh::{
    ConvergenceAction, ConvergenceBlockReason, ConvergenceDeferReason, DEFAULT_KV_EXPIRY_HORIZON,
    DEFAULT_MAX_FUTURE_SKEW_MS, DEFAULT_MAX_TELEMETRY_AGE_MS, DEFAULT_MIN_FREE_BYTES,
    DesiredHostGeneration, DiskHealthReport, FleetStateError, FleetStateMesh, FleetStateMeshConfig,
    HostConvergenceInput, LIVE_HOST_TELEMETRY_SCHEMA, LiveHostTelemetry, SignedEnvelope,
    VerifyDispatchError, VerifyJobRequest, VerifyJobResult, default_fleet_state_topic_id,
    evaluate_disk_health, load_iroh_secret_key_readonly, parse_ed25519_public_key_hex,
    parse_endpoint_id, plan_host_convergence, validate_nix_store_path, validate_verify_result,
    verify_desired_generation, verify_live_telemetry,
};
use serde::{Deserialize, Serialize};
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use crate::ops_tools::iroh_converge::{
    DEFAULT_IROH_FLEET_CONFIG_PATH, IrohConvergeError, IrohFleetConfig, IrohFleetPeerConfig,
    load_iroh_fleet_config, next_arg, parse_authority_keys_content, parse_bool_flag,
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

const MAX_HOST_NAME_BYTES: u64 = 128;
const MAX_AUTHORITY_KEYS: u64 = 64;
const MAX_BOOTSTRAP_PEERS: usize = 256;
const MAX_RECORDED_OUTCOMES_USIZE: usize = 256;
const MAX_WATERMARK_FILE_BYTES: u64 = 4_096;
const MAX_RAFT_STATUS_FILE_BYTES: u64 = 64 * 1024;
const MAX_CMD_CAPTURE_BYTES: usize = 256 * 1024;
const MAX_COLLECTED_FAILED_UNITS_USIZE: usize = 128;
const BLAKE3_HEX_LEN: usize = 64;
const MAX_URI_BYTES: usize = 1_024;
const MAX_PROFILE_NAME_BYTES: usize = 64;
const MAX_PROFILE_DIR_ENTRIES: usize = 4_096;
const DEADMAN_ROLLBACK_UNIT: &str = "onixos-converged-rollback-deadman";

static WATERMARK_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static PROFILE_SWAP_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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

/// RAII guard holding an exclusive `flock` on the host's GC lock file (`/nix/var/onixos/gc.lock`)
/// across closure fetch and generation activation.
#[derive(Debug)]
pub struct ConvergenceLockGuard {
    file: File,
    path: PathBuf,
}

impl ConvergenceLockGuard {
    /// Acquire an exclusive non-blocking `flock` on `path`, rejecting symlinks fail-closed.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if `path` is a symlink, cannot be opened, or is already locked.
    pub fn acquire_exclusive(path: &Path) -> Result<Self, ConvergeDaemonError> {
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!("refusing symlink GC lock path '{}'", path.display()),
            });
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| ConvergeDaemonError::Io {
                path: parent.display().to_string(),
                detail: err.to_string(),
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|err| ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
        file.try_lock_exclusive()
            .map_err(|err| ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!(
                    "could not acquire exclusive GC lock '{}': {err}",
                    path.display()
                ),
            })?;
        // Re-check symlink_metadata after open+lock to fail closed on symlink swap races.
        let post_meta = fs::symlink_metadata(path).map_err(|err| ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
        if post_meta.file_type().is_symlink() || !post_meta.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!(
                    "GC lock path '{}' was swapped to a symlink or non-regular file",
                    path.display()
                ),
            });
        }
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    /// Return the locked file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConvergenceLockGuard {
    fn drop(&mut self) {
        if let Err(err) = self.file.unlock() {
            eprintln!(
                "onixos-converged: warning: failed to unlock GC lock '{}': {err}",
                self.path.display()
            );
        }
    }
}

/// Compute the canonical generation BLAKE3 identity for a validated `/nix/store/<32char>-<name>` path.
///
/// # Errors
/// Returns [`ConvergeDaemonError::FleetState`] if `gen_store_path` is not a valid Nix store path.
pub fn compute_generation_path_blake3(gen_store_path: &str) -> Result<String, ConvergeDaemonError> {
    validate_nix_store_path(gen_store_path, "gen_store_path")?;
    Ok(blake3::hash(gen_store_path.as_bytes()).to_hex().to_string())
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

/// Hexagonal host port decoupling convergence reconciliation from local host I/O.
pub trait ConvergeHostPort: Send + Sync + fmt::Debug {
    /// Collect current host operational telemetry (generation path/hash, disk headroom, failed units).
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if telemetry cannot be gathered fail-closed.
    fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError>;

    /// Fetch the target Nix/OnixOS store closure for `gen_store_path` / `gen_blake3`
    /// with signature verification enabled.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if closure fetch or signature/path verification fails.
    fn fetch_store_closure(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError>;

    /// Activate the fetched system generation `gen_store_path` / `gen_blake3` via boot
    /// profile update and detached systemd unit with rollback on failure.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if activation fails.
    fn activate_generation(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError>;

    /// Persist a symlink-safe pending-switch marker BEFORE arming the dead-man rollback
    /// timer so a self-restarted daemon can confirm health and disarm the timer.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if persisting the marker fails.
    fn record_pending_switch(
        &self,
        _marker: &PendingSwitchMarker,
    ) -> Result<(), ConvergeDaemonError> {
        Ok(())
    }

    /// Inspect any persisted [`PendingSwitchMarker`] (e.g., after a self-restart mid-switch),
    /// verify post-switch health, disarm the dead-man rollback timer if healthy, or roll back
    /// and report failure.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] on symlink/corrupt marker or I/O failure.
    fn finalize_pending_switch_if_present(
        &self,
    ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
        Ok(None)
    }

    /// Acquire an optional exclusive GC lock guard held across `fetch_store_closure`
    /// and `activate_generation` so GC cannot race generation staging/activation.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if lock acquisition fails.
    fn acquire_gc_lock(&self) -> Result<Option<ConvergenceLockGuard>, ConvergeDaemonError> {
        Ok(None)
    }

    /// Look up an optional signed QEMU Gate 1–10 verification receipt for the target generation.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if loading or parsing a receipt fails.
    fn load_qemu_receipt(
        &self,
        _gen_blake3: &str,
        _receipt_blake3: &str,
    ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
        Ok(None)
    }
}

/// Injectable clock port avoiding ambient wall-clock coupling inside pure/reconciler paths.
pub trait ConvergeClock: Send + Sync + fmt::Debug {
    /// Return current Unix timestamp in milliseconds.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if the clock precedes UNIX epoch or overflows `u64`.
    fn now_ms(&self) -> Result<u64, ConvergeDaemonError>;
}

/// Injectable fleet readiness port supplying Raft quorum and rollout-wave gating status.
pub trait FleetReadinessPort: Send + Sync + fmt::Debug {
    /// Assess whether fleet Raft quorum is healthy given replicated verified live telemetry.
    fn quorum_status(
        &self,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
    ) -> QuorumStatus;

    /// Assess whether all earlier rollout waves before `target_wave` have converged.
    fn wave_gate_status(
        &self,
        target_wave: u32,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
    ) -> WaveGateStatus;
}

/// System wall-clock implementation of [`ConvergeClock`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemConvergeClock;

impl ConvergeClock for SystemConvergeClock {
    fn now_ms(&self) -> Result<u64, ConvergeDaemonError> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: format!("system clock precedes UNIX epoch: {err}"),
            })?;
        u64::try_from(elapsed.as_millis()).map_err(|_| ConvergeDaemonError::InvalidConfig {
            reason: "system clock milliseconds overflow u64".to_owned(),
        })
    }
}

/// Fail-closed fleet readiness evaluator driven by `onix.iroh-fleet.v1` manifest peer
/// `raft_voter` / `rollout_wave` metadata and cryptographically verified live telemetry.
#[derive(Clone, Debug)]
pub struct ManifestFleetReadiness {
    raft_voter_endpoints: BTreeSet<String>,
    peer_waves: Vec<(String, u32)>,
    quorum_policy: RaftQuorumPolicy,
    max_telemetry_age_ms: u64,
    max_future_skew_ms: u64,
}

impl ManifestFleetReadiness {
    /// Build a fail-closed readiness evaluator from a validated [`IrohFleetConfig`].
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError::InvalidConfig`] if any peer endpoint ID is invalid.
    pub fn from_fleet_config(
        fleet: &IrohFleetConfig,
        quorum_policy: RaftQuorumPolicy,
        max_telemetry_age_ms: u64,
        max_future_skew_ms: u64,
    ) -> Result<Self, ConvergeDaemonError> {
        let mut raft_voter_endpoints = BTreeSet::new();
        let mut peer_waves = Vec::with_capacity(fleet.peers.len());
        for peer in &fleet.peers {
            let ep = peer
                .effective_endpoint_id()
                .map_err(|err| ConvergeDaemonError::InvalidConfig {
                    reason: err.to_string(),
                })?
                .to_owned();
            if peer.raft_voter {
                let _inserted = raft_voter_endpoints.insert(ep.clone());
            }
            if peer_waves.len() < MAX_BOOTSTRAP_PEERS {
                peer_waves.push((ep, peer.rollout_wave));
            }
        }
        Ok(Self {
            raft_voter_endpoints,
            peer_waves,
            quorum_policy,
            max_telemetry_age_ms,
            max_future_skew_ms,
        })
    }

    fn is_live_fresh_and_healthy(&self, live: &LiveHostTelemetry, now_ms: u64) -> bool {
        if !live.failed_units.is_empty() {
            return false;
        }
        if live.reported_ms > now_ms.saturating_add(self.max_future_skew_ms) {
            return false;
        }
        now_ms.saturating_sub(live.reported_ms) <= self.max_telemetry_age_ms
    }
}

impl FleetReadinessPort for ManifestFleetReadiness {
    fn quorum_status(
        &self,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
    ) -> QuorumStatus {
        let total_voters = self.raft_voter_endpoints.len();
        if total_voters == 0 {
            return QuorumStatus::Unhealthy;
        }
        let mut healthy_voters = 0usize;
        for voter_ep in &self.raft_voter_endpoints {
            let Some(env) = verified_live.get(voter_ep) else {
                continue;
            };
            let raft_ok = match self.quorum_policy {
                RaftQuorumPolicy::RequireRaftCommitIndex => env.payload.raft_commit_index.is_some(),
                RaftQuorumPolicy::PeerHealthMajorityOnly => true,
            };
            if raft_ok && self.is_live_fresh_and_healthy(&env.payload, now_ms) {
                healthy_voters = healthy_voters.saturating_add(1);
            }
        }
        if healthy_voters.saturating_mul(2) > total_voters {
            QuorumStatus::Healthy
        } else {
            QuorumStatus::Unhealthy
        }
    }

    fn wave_gate_status(
        &self,
        target_wave: u32,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
    ) -> WaveGateStatus {
        if target_wave == 0 {
            return WaveGateStatus::Ready;
        }
        for (peer_ep, peer_wave) in &self.peer_waves {
            if *peer_wave >= target_wave {
                continue;
            }
            let Some(live_env) = verified_live.get(peer_ep) else {
                return WaveGateStatus::EarlierWavesPending;
            };
            if !self.is_live_fresh_and_healthy(&live_env.payload, now_ms) {
                return WaveGateStatus::EarlierWavesPending;
            }
            // Fail closed if an earlier-wave peer's verified desired state has not yet
            // replicated or has not yet converged.
            let Some(desired_env) = verified_desired.get(peer_ep) else {
                return WaveGateStatus::EarlierWavesPending;
            };
            let converged = live_env.payload.current_gen_blake3
                == desired_env.payload.generation_blake3
                || live_env.payload.current_gen_store_path
                    == desired_env.payload.generation_store_path;
            if !converged {
                return WaveGateStatus::EarlierWavesPending;
            }
        }
        WaveGateStatus::Ready
    }
}

/// Pure typed input bundle for [`reconcile_convergence_tick`].
#[derive(Clone, Debug)]
pub struct ReconcileTickInput<'a> {
    pub tick: u64,
    pub self_endpoint_id: &'a str,
    pub trusted_authority_keys: &'a BTreeSet<String>,
    pub desired: &'a SignedEnvelope<DesiredHostGeneration>,
    pub live: &'a SignedEnvelope<LiveHostTelemetry>,
    pub qemu_receipt: Option<&'a VerifyJobResult>,
    pub receipt_enforcement: ReceiptEnforcement,
    pub quorum_status: QuorumStatus,
    pub wave_gate_status: WaveGateStatus,
    pub now_ms: u64,
    pub min_free_bytes: u64,
    pub min_issued_ms: Option<u64>,
    pub max_future_skew_ms: u64,
    pub max_telemetry_age_ms: u64,
}

/// Structured terminal status for a single convergence tick.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConvergeTickStatus {
    NoDesiredState,
    AlreadyConverged,
    Blocked {
        reason: ConvergenceBlockReason,
    },
    Deferred {
        reason: ConvergenceDeferReason,
    },
    Applied {
        generation_store_path: String,
        generation_blake3: String,
        receipt_blake3: String,
    },
    Quarantined {
        generation_blake3: String,
        issued_ms: u64,
        reason: String,
    },
}

/// Deterministic structured record emitted by [`reconcile_convergence_tick`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConvergeTickOutcome {
    pub schema: String,
    pub tick: u64,
    pub host: String,
    pub endpoint_id: String,
    pub evaluated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired_config_rev: Option<String>,
    pub live_gen_blake3: String,
    pub disk_health: DiskHealthReport,
    pub receipt_verified: bool,
    pub fetched_closure: bool,
    pub activated_generation: bool,
    pub status: ConvergeTickStatus,
}

/// Bounded summary emitted when [`run_convergence_daemon_on_mesh`] / [`run_convergence_daemon`] exits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConvergeDaemonReport {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub ticks_completed: u64,
    pub applied_count: u64,
    pub blocked_count: u64,
    pub deferred_count: u64,
    pub already_converged_count: u64,
    pub no_desired_count: u64,
    pub quarantined_count: u64,
    pub rejected_tick_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub outcomes: Vec<ConvergeTickOutcome>,
}

/// Pure single-tick convergence reconciler with fail-closed receipt and safety gating.
///
/// Enforces checks in strict order:
/// 1. Validates authority-signed [`SignedEnvelope<DesiredHostGeneration>`] and host-signed
///    [`SignedEnvelope<LiveHostTelemetry>`] signatures and host/endpoint bindings.
/// 2. Enforces mandatory QEMU Gate 1–10 receipt validation via [`validate_verify_result`]
///    when [`ReceiptEnforcement::Required`] is active, failing closed on missing receipt,
///    `passed == false`, mismatched `generation_blake3`, tampered canonical JSON, or
///    mismatched `receipt_blake3`.
/// 3. Runs [`plan_host_convergence`] (checking disk headroom, Raft quorum, rollout-wave
///    gating, staleness, future clock skew, and monotonic replay watermark) and canonical
///    store-path convergence equality (`current_gen_store_path == generation_store_path`).
/// 4. Acquires the exclusive GC lock, fetches closure, and activates generation ONLY on
///    [`ConvergenceAction::Converge`], returning a structured deterministic [`ConvergeTickOutcome`].
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on any cryptographic, binding, receipt, lock, or host-port failure.
pub fn reconcile_convergence_tick(
    input: &ReconcileTickInput<'_>,
    port: &dyn ConvergeHostPort,
) -> Result<ConvergeTickOutcome, ConvergeDaemonError> {
    // 1. Validate authority-signed DesiredHostGeneration and host-signed LiveHostTelemetry.
    let _verifying_key = parse_ed25519_public_key_hex(input.self_endpoint_id, "self_endpoint_id")?;
    verify_desired_generation(input.desired, input.trusted_authority_keys, input.now_ms)?;
    verify_live_telemetry(input.live)?;

    if input.desired.payload.endpoint_id != input.self_endpoint_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::EndpointMismatch {
                expected: input.self_endpoint_id.to_owned(),
                actual: input.desired.payload.endpoint_id.clone(),
            },
        ));
    }
    if input.live.payload.endpoint_id != input.self_endpoint_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::EndpointMismatch {
                expected: input.self_endpoint_id.to_owned(),
                actual: input.live.payload.endpoint_id.clone(),
            },
        ));
    }
    if input.desired.payload.host != input.live.payload.host {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::HostMismatch {
                desired_host: input.desired.payload.host.clone(),
                live_host: input.live.payload.host.clone(),
            },
        ));
    }

    // 2. Enforce mandatory QEMU Gate 1-10 receipt validation when required.
    let receipt_verified = match input.receipt_enforcement {
        ReceiptEnforcement::Optional => false,
        ReceiptEnforcement::Required { max_receipt_bytes } => {
            let Some(receipt) = input.qemu_receipt else {
                return Err(ConvergeDaemonError::MissingQemuReceipt {
                    generation_blake3: input.desired.payload.generation_blake3.clone(),
                    expected_receipt_blake3: input.desired.payload.receipt_blake3.clone(),
                });
            };
            let verify_request = VerifyJobRequest {
                host: input.desired.payload.host.clone(),
                generation_store_path: input.desired.payload.generation_store_path.clone(),
                generation_blake3: input.desired.payload.generation_blake3.clone(),
                from_gen_store_path: Some(input.live.payload.current_gen_store_path.clone()),
            };
            verify_request.validate()?;
            validate_verify_result(&verify_request, receipt, max_receipt_bytes)?;
            if !receipt.passed {
                return Err(ConvergeDaemonError::ReceiptNotPassed {
                    generation_blake3: receipt.generation_blake3.clone(),
                    receipt_blake3: receipt.receipt_blake3.clone(),
                });
            }
            if receipt.receipt_blake3 != input.desired.payload.receipt_blake3 {
                return Err(ConvergeDaemonError::ReceiptDigestMismatch {
                    expected: input.desired.payload.receipt_blake3.clone(),
                    actual: receipt.receipt_blake3.clone(),
                });
            }
            true
        }
    };

    // 3. Plan host convergence (ENOSPC disk headroom, quorum, wave gating, staleness, skew).
    let planned_action = plan_host_convergence(&HostConvergenceInput {
        self_endpoint_id: input.self_endpoint_id,
        trusted_authority_keys: input.trusted_authority_keys,
        desired: input.desired,
        live: &input.live.payload,
        raft_quorum_ok: matches!(input.quorum_status, QuorumStatus::Healthy),
        earlier_waves_converged: matches!(input.wave_gate_status, WaveGateStatus::Ready),
        now_ms: input.now_ms,
        min_free_bytes: input.min_free_bytes,
        min_issued_ms: input.min_issued_ms,
        max_future_skew_ms: input.max_future_skew_ms,
        max_telemetry_age_ms: input.max_telemetry_age_ms,
    })?;

    // Defense-in-depth against re-switching onto the identical content-addressed Nix store path
    // even if authority metadata hashing differs from path hashing.
    let action = if input.live.payload.current_gen_store_path
        == input.desired.payload.generation_store_path
    {
        ConvergenceAction::AlreadyConverged
    } else {
        planned_action
    };

    let disk_health = evaluate_disk_health(
        input.live.payload.disk_free_bytes,
        input.live.payload.disk_total_bytes,
        input.min_free_bytes,
    );

    // 4. Acquire exclusive GC lock, fetch closure, and activate ONLY on ConvergenceAction::Converge.
    let (fetched_closure, activated_generation, status) = match action {
        ConvergenceAction::AlreadyConverged => (false, false, ConvergeTickStatus::AlreadyConverged),
        ConvergenceAction::Blocked { reason } => {
            (false, false, ConvergeTickStatus::Blocked { reason })
        }
        ConvergenceAction::Deferred { reason } => {
            (false, false, ConvergeTickStatus::Deferred { reason })
        }
        ConvergenceAction::Converge {
            generation_store_path,
            generation_blake3,
            receipt_blake3,
        } => {
            let _gc_lock = port.acquire_gc_lock()?;
            port.fetch_store_closure(&generation_store_path, &generation_blake3)?;
            let short_id = generation_blake3.get(..12).unwrap_or("target");
            let pending_marker = PendingSwitchMarker {
                target_gen_store_path: generation_store_path.clone(),
                generation_blake3: generation_blake3.clone(),
                prev_gen_store_path: input.live.payload.current_gen_store_path.clone(),
                switch_unit: format!("onixos-converged-switch-{short_id}"),
                issued_ms: input.desired.payload.issued_ms,
            };
            port.record_pending_switch(&pending_marker)?;
            port.activate_generation(&generation_store_path, &generation_blake3)?;
            (
                true,
                true,
                ConvergeTickStatus::Applied {
                    generation_store_path,
                    generation_blake3,
                    receipt_blake3,
                },
            )
        }
    };

    Ok(ConvergeTickOutcome {
        schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
        tick: input.tick,
        host: input.live.payload.host.clone(),
        endpoint_id: input.self_endpoint_id.to_owned(),
        evaluated_at_ms: input.now_ms,
        desired_config_rev: Some(input.desired.payload.config_rev.clone()),
        live_gen_blake3: input.live.payload.current_gen_blake3.clone(),
        disk_health,
        receipt_verified,
        fetched_closure,
        activated_generation,
        status,
    })
}

/// Persisted monotonic replay watermark payload stored atomically across restarts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedWatermark {
    min_issued_ms: u64,
}

/// Load a persisted monotonic replay watermark (`min_issued_ms`) fail-closed.
///
/// Returns `Ok(None)` if the watermark file does not yet exist; fails closed if
/// the path is a symlink, oversized, or contains malformed JSON.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, I/O, size, or JSON parse failure.
pub fn load_persisted_watermark(path: &Path) -> Result<Option<u64>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_persisted_watermark".to_owned(),
            detail: format!(
                "refusing symlink or non-regular watermark '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_WATERMARK_FILE_BYTES)?;
    let parsed: PersistedWatermark =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    if parsed.min_issued_ms == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "persisted watermark '{}' has invalid min_issued_ms=0",
                path.display()
            ),
        });
    }
    Ok(Some(parsed.min_issued_ms))
}

/// Atomically write JSON bytes to `path` using `create_new(true)` + `sync_all` + `rename`
/// + parent-directory `sync_all`, rejecting symlink targets fail-closed.
fn write_atomic_json_file(
    path: &Path,
    payload: &str,
    stage: &str,
) -> Result<(), ConvergeDaemonError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!("refusing symlink path '{}'", path.display()),
        });
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| ConvergeDaemonError::Io {
        path: parent.display().to_string(),
        detail: err.to_string(),
    })?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state.json".to_owned());
    let nonce = WATERMARK_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{nonce}", std::process::id()));
    let mut tmp = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| ConvergeDaemonError::Io {
            path: tmp_path.display().to_string(),
            detail: err.to_string(),
        })?;
    if let Err(err) = tmp
        .write_all(payload.as_bytes())
        .and_then(|()| tmp.sync_all())
    {
        drop(tmp);
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove temp '{}': {rm_err}",
                tmp_path.display()
            );
        }
        return Err(ConvergeDaemonError::Io {
            path: tmp_path.display().to_string(),
            detail: err.to_string(),
        });
    }
    drop(tmp);
    fs::rename(&tmp_path, path).map_err(|err| {
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove temp '{}': {rm_err}",
                tmp_path.display()
            );
        }
        ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        }
    })?;
    if let Ok(parent_dir) = File::open(parent)
        && let Err(err) = parent_dir.sync_all()
    {
        return Err(ConvergeDaemonError::Io {
            path: parent.display().to_string(),
            detail: format!("failed to fsync parent directory: {err}"),
        });
    }
    Ok(())
}

/// Atomically persist the monotonic replay watermark `min_issued_ms` (temp file in same
/// directory + `sync_all` + `rename` + parent fsync), rejecting symlink targets fail-closed.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid value, symlink target, or I/O failure.
pub fn save_persisted_watermark(
    path: &Path,
    min_issued_ms: u64,
) -> Result<(), ConvergeDaemonError> {
    if min_issued_ms == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "watermark min_issued_ms must be > 0".to_owned(),
        });
    }
    let payload = serde_json::to_string(&PersistedWatermark { min_issued_ms }).map_err(|err| {
        ConvergeDaemonError::InvalidJson {
            context: "watermark".to_owned(),
            detail: err.to_string(),
        }
    })?;
    write_atomic_json_file(path, &payload, "save_persisted_watermark")
}

/// Atomically persist a [`PendingSwitchMarker`] before arming the dead-man rollback timer.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid fields, symlink target, or I/O failure.
pub fn save_pending_switch_marker(
    path: &Path,
    marker: &PendingSwitchMarker,
) -> Result<(), ConvergeDaemonError> {
    validate_nix_store_path(&marker.target_gen_store_path, "target_gen_store_path")?;
    validate_nix_store_path(&marker.prev_gen_store_path, "prev_gen_store_path")?;
    validate_canonical_blake3_hex(&marker.generation_blake3, "generation_blake3")?;
    if marker.issued_ms == 0 || marker.switch_unit.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "pending switch marker must have non-zero issued_ms and non-empty switch_unit"
                .to_owned(),
        });
    }
    let payload =
        serde_json::to_string(marker).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: "pending_switch_marker".to_owned(),
            detail: err.to_string(),
        })?;
    write_atomic_json_file(path, &payload, "save_pending_switch_marker")
}

/// Load a persisted [`PendingSwitchMarker`] fail-closed (`Ok(None)` if absent).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, non-regular file, oversized, or corrupt JSON.
pub fn load_pending_switch_marker(
    path: &Path,
) -> Result<Option<PendingSwitchMarker>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_pending_switch_marker".to_owned(),
            detail: format!(
                "refusing symlink or non-regular pending switch marker '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_WATERMARK_FILE_BYTES)?;
    let marker: PendingSwitchMarker =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    validate_nix_store_path(&marker.target_gen_store_path, "target_gen_store_path")?;
    validate_nix_store_path(&marker.prev_gen_store_path, "prev_gen_store_path")?;
    validate_canonical_blake3_hex(&marker.generation_blake3, "generation_blake3")?;
    if marker.issued_ms == 0 || marker.switch_unit.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "pending switch marker '{}' has invalid issued_ms or switch_unit",
                path.display()
            ),
        });
    }
    Ok(Some(marker))
}

/// Remove a persisted [`PendingSwitchMarker`] if present (rejecting symlinks fail-closed).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink target or removal failure.
pub fn clear_pending_switch_marker(path: &Path) -> Result<(), ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "clear_pending_switch_marker".to_owned(),
            detail: format!(
                "refusing symlink pending switch marker '{}'",
                path.display()
            ),
        });
    }
    fs::remove_file(path).map_err(|err| ConvergeDaemonError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    Ok(())
}

/// Run the live pull-based convergence loop over an already-bound [`FleetStateMesh`].
///
/// Loads any persisted monotonic replay watermark, gossips host-signed [`LiveHostTelemetry`],
/// syncs verified [`DesiredHostGeneration`] envelopes, reconciles via
/// [`reconcile_convergence_tick`], advances and atomically persists the replay watermark ONLY
/// after successful activation, and exits cleanly on `max_ticks` or `shutdown` signal.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid config, corrupt watermark, unrecoverable
/// clock/telemetry/mesh failures, or empty trusted authority set.
pub async fn run_convergence_daemon_on_mesh(
    mesh: &FleetStateMesh,
    config: &ConvergeDaemonConfig,
    trusted_authority_keys: &BTreeSet<String>,
    port: &dyn ConvergeHostPort,
    clock: &dyn ConvergeClock,
    readiness: &dyn FleetReadinessPort,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<ConvergeDaemonReport, ConvergeDaemonError> {
    config.validate()?;
    if trusted_authority_keys.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "trusted_authority_keys must not be empty".to_owned(),
        });
    }
    for key in trusted_authority_keys {
        let _verifying_key = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
    }

    let mut min_issued_ms = match &config.watermark_path {
        Some(wm_path) => load_persisted_watermark(wm_path)?,
        None => None,
    };

    let self_endpoint_id = mesh.endpoint_id_hex();
    let op_timeout = Duration::from_millis(config.mesh_op_timeout_ms);
    let poll_interval = Duration::from_millis(config.poll_interval_ms);
    let receipt_enforcement = config.receipt_enforcement();

    let mut report = ConvergeDaemonReport {
        schema: CONVERGE_DAEMON_REPORT_SCHEMA.to_owned(),
        host: config.host.clone(),
        endpoint_id: self_endpoint_id.clone(),
        ticks_completed: 0,
        applied_count: 0,
        blocked_count: 0,
        deferred_count: 0,
        already_converged_count: 0,
        no_desired_count: 0,
        quarantined_count: 0,
        rejected_tick_count: 0,
        last_error: None,
        outcomes: Vec::new(),
    };
    let mut quarantined_failure: Option<(u64, String, String)> = None;

    loop {
        if *shutdown.borrow() {
            break;
        }
        let tick = report.ticks_completed.saturating_add(1);
        let now_ms = clock.now_ms()?;

        // Finalize any pending switch persisted before a self-restart mid-switch:
        // verifies post-switch health, disarms the dead-man rollback timer, and persists
        // the replay watermark (or quarantines on failure).
        let pending_still_switching = match port.finalize_pending_switch_if_present()? {
            Some(PendingSwitchOutcome::ConfirmedHealthy { marker }) => {
                let next_wm =
                    min_issued_ms.map_or(marker.issued_ms, |prev| prev.max(marker.issued_ms));
                if let Some(wm_path) = &config.watermark_path {
                    save_persisted_watermark(wm_path, next_wm)?;
                }
                min_issued_ms = Some(next_wm);
                false
            }
            Some(PendingSwitchOutcome::StillSwitching { .. }) => true,
            Some(PendingSwitchOutcome::FailedOrRolledBack { marker, reason }) => {
                quarantined_failure =
                    Some((marker.issued_ms, marker.generation_blake3, reason.clone()));
                report.last_error = Some(reason);
                false
            }
            None => false,
        };

        let live = port.collect_live_telemetry()?;
        let signed_live = timeout(op_timeout, mesh.publish_live_telemetry(live))
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "publish_live_telemetry".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        let desired_map = timeout(op_timeout, mesh.verified_desired_generations_at(now_ms))
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "verified_desired_generations_at".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        let verified_live = timeout(op_timeout, mesh.verified_live_telemetry())
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "verified_live_telemetry".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        if pending_still_switching {
            report.deferred_count = report.deferred_count.saturating_add(1);
        } else if let Some(desired) = desired_map.get(&self_endpoint_id) {
            let is_quarantined =
                quarantined_failure
                    .as_ref()
                    .is_some_and(|(q_issued, q_gen, _)| {
                        *q_issued == desired.payload.issued_ms
                            && *q_gen == desired.payload.generation_blake3
                    });
            if is_quarantined {
                let reason = quarantined_failure
                    .as_ref()
                    .map(|(_, _, r)| r.clone())
                    .unwrap_or_else(|| "previous convergence attempt failed".to_owned());
                let disk_health = evaluate_disk_health(
                    signed_live.payload.disk_free_bytes,
                    signed_live.payload.disk_total_bytes,
                    config.min_free_bytes,
                );
                report.quarantined_count = report.quarantined_count.saturating_add(1);
                if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                    report.outcomes.push(ConvergeTickOutcome {
                        schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
                        tick,
                        host: signed_live.payload.host.clone(),
                        endpoint_id: self_endpoint_id.clone(),
                        evaluated_at_ms: now_ms,
                        desired_config_rev: Some(desired.payload.config_rev.clone()),
                        live_gen_blake3: signed_live.payload.current_gen_blake3.clone(),
                        disk_health,
                        receipt_verified: false,
                        fetched_closure: false,
                        activated_generation: false,
                        status: ConvergeTickStatus::Quarantined {
                            generation_blake3: desired.payload.generation_blake3.clone(),
                            issued_ms: desired.payload.issued_ms,
                            reason,
                        },
                    });
                }
            } else {
                let loaded_receipt = port.load_qemu_receipt(
                    &desired.payload.generation_blake3,
                    &desired.payload.receipt_blake3,
                );
                let tick_result = match loaded_receipt {
                    Ok(receipt_opt) => {
                        let quorum_status = readiness.quorum_status(now_ms, &verified_live);
                        let wave_gate_status = readiness.wave_gate_status(
                            desired.payload.rollout_wave,
                            now_ms,
                            &verified_live,
                            &desired_map,
                        );
                        reconcile_convergence_tick(
                            &ReconcileTickInput {
                                tick,
                                self_endpoint_id: &self_endpoint_id,
                                trusted_authority_keys,
                                desired,
                                live: &signed_live,
                                qemu_receipt: receipt_opt.as_ref(),
                                receipt_enforcement,
                                quorum_status,
                                wave_gate_status,
                                now_ms,
                                min_free_bytes: config.min_free_bytes,
                                min_issued_ms,
                                max_future_skew_ms: config.max_future_skew_ms,
                                max_telemetry_age_ms: config.max_telemetry_age_ms,
                            },
                            port,
                        )
                    }
                    Err(err) => Err(err),
                };

                match tick_result {
                    Ok(outcome) => {
                        match &outcome.status {
                            ConvergeTickStatus::Applied { .. } => {
                                report.applied_count = report.applied_count.saturating_add(1);
                                let next_wm = desired.payload.issued_ms;
                                if let Some(wm_path) = &config.watermark_path {
                                    save_persisted_watermark(wm_path, next_wm)?;
                                }
                                min_issued_ms = Some(next_wm);
                                quarantined_failure = None;
                            }
                            ConvergeTickStatus::Blocked { .. } => {
                                report.blocked_count = report.blocked_count.saturating_add(1);
                            }
                            ConvergeTickStatus::Deferred { .. } => {
                                report.deferred_count = report.deferred_count.saturating_add(1);
                            }
                            ConvergeTickStatus::AlreadyConverged => {
                                report.already_converged_count =
                                    report.already_converged_count.saturating_add(1);
                            }
                            ConvergeTickStatus::NoDesiredState => {
                                report.no_desired_count = report.no_desired_count.saturating_add(1);
                            }
                            ConvergeTickStatus::Quarantined { .. } => {
                                report.quarantined_count =
                                    report.quarantined_count.saturating_add(1);
                            }
                        }
                        if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                            report.outcomes.push(outcome);
                        }
                    }
                    Err(err) => {
                        let detail = err.to_string();
                        if matches!(
                            err,
                            ConvergeDaemonError::HostPort { .. }
                                | ConvergeDaemonError::Timeout { .. }
                        ) {
                            quarantined_failure = Some((
                                desired.payload.issued_ms,
                                desired.payload.generation_blake3.clone(),
                                detail.clone(),
                            ));
                        }
                        report.rejected_tick_count = report.rejected_tick_count.saturating_add(1);
                        report.last_error = Some(detail);
                    }
                }
            }
        } else {
            let disk_health = evaluate_disk_health(
                signed_live.payload.disk_free_bytes,
                signed_live.payload.disk_total_bytes,
                config.min_free_bytes,
            );
            report.no_desired_count = report.no_desired_count.saturating_add(1);
            if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                report.outcomes.push(ConvergeTickOutcome {
                    schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
                    tick,
                    host: signed_live.payload.host.clone(),
                    endpoint_id: self_endpoint_id.clone(),
                    evaluated_at_ms: now_ms,
                    desired_config_rev: None,
                    live_gen_blake3: signed_live.payload.current_gen_blake3.clone(),
                    disk_health,
                    receipt_verified: false,
                    fetched_closure: false,
                    activated_generation: false,
                    status: ConvergeTickStatus::NoDesiredState,
                });
            }
        }

        report.ticks_completed = tick;
        if let Some(limit) = config.max_ticks
            && report.ticks_completed >= limit
        {
            break;
        }

        tokio::select! {
            () = sleep(poll_interval) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }

    Ok(report)
}

/// Bind a live [`FleetStateMesh`] from `config`, verify that `--iroh-secret-key` matches
/// the manifest's `self_endpoint_id` fail-closed, execute [`run_convergence_daemon_on_mesh`],
/// and shut down the mesh cleanly within `config.shutdown_timeout_ms` without discarding
/// run errors.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] if config/manifest/key binding, mesh bind, loop execution,
/// or bounded shutdown fails.
pub async fn run_convergence_daemon(
    config: &ConvergeDaemonConfig,
    port: &dyn ConvergeHostPort,
    clock: &dyn ConvergeClock,
    readiness: &dyn FleetReadinessPort,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<ConvergeDaemonReport, ConvergeDaemonError> {
    config.validate()?;
    let Some(key_path) = &config.iroh_secret_key_path else {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "iroh_secret_key_path is required so host signing key is bound to manifest self endpoint_id".to_owned(),
        });
    };

    let fleet = load_iroh_fleet_config(&config.fleet_manifest_path).map_err(|err| {
        ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        }
    })?;
    let manifest_self_id =
        fleet
            .resolve_self_endpoint_id()
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
    let secret_key =
        load_iroh_secret_key_readonly(key_path).map_err(|err| ConvergeDaemonError::Io {
            path: key_path.display().to_string(),
            detail: err.to_string(),
        })?;
    let key_public_hex = secret_key.public().to_string();
    if key_public_hex != manifest_self_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::SignerEndpointMismatch {
                signer: key_public_hex,
                endpoint_id: manifest_self_id,
            },
        ));
    }

    let trusted_authority_keys = fleet
        .resolved_authority_set(&config.trusted_authority_keys)
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        })?;

    let (allowed_peers, bootstrap_addrs) = build_allowlist_and_bootstrap(&fleet)?;
    let mesh_config = FleetStateMeshConfig {
        topic_id: default_fleet_state_topic_id(),
        trusted_authority_keys: trusted_authority_keys.clone(),
        allowed_peers,
        relay_enabled: config.relay_enabled,
        bind_loopback_only: config.bind_loopback_only,
        anti_entropy_interval: Duration::from_millis(config.poll_interval_ms.clamp(200, 30_000)),
        fast_anti_entropy_interval: Duration::from_millis(config.poll_interval_ms.clamp(40, 5_000)),
        kv_expiry_horizon: DEFAULT_KV_EXPIRY_HORIZON,
    };

    let op_timeout = Duration::from_millis(config.mesh_op_timeout_ms);
    let mesh = timeout(
        op_timeout,
        FleetStateMesh::bind_with_secret_key(secret_key, mesh_config, &bootstrap_addrs),
    )
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "FleetStateMesh::bind_with_secret_key".to_owned(),
        timeout_ms: config.mesh_op_timeout_ms,
    })??;

    let run_res = run_convergence_daemon_on_mesh(
        &mesh,
        config,
        &trusted_authority_keys,
        port,
        clock,
        readiness,
        shutdown,
    )
    .await;

    let shutdown_timeout = Duration::from_millis(config.shutdown_timeout_ms);
    let shutdown_res = match timeout(shutdown_timeout, mesh.shutdown()).await {
        Ok(res) => res.map_err(ConvergeDaemonError::FleetState),
        Err(_) => Err(ConvergeDaemonError::Timeout {
            operation: "FleetStateMesh::shutdown".to_owned(),
            timeout_ms: config.shutdown_timeout_ms,
        }),
    };

    // Never discard an underlying run error if shutdown also fails or times out.
    let report = run_res?;
    shutdown_res?;
    Ok(report)
}

fn build_allowlist_and_bootstrap(
    fleet: &IrohFleetConfig,
) -> Result<(BTreeSet<EndpointId>, Vec<EndpointAddr>), ConvergeDaemonError> {
    let self_endpoint_hex =
        fleet
            .resolve_self_endpoint_id()
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
    let mut allowed = BTreeSet::new();
    let self_id = parse_endpoint_id(&self_endpoint_hex, "self_endpoint_id")?;
    let _inserted = allowed.insert(self_id);

    let mut bootstrap = Vec::new();
    for peer in &fleet.peers {
        let ep_hex =
            peer.effective_endpoint_id()
                .map_err(|err| ConvergeDaemonError::InvalidConfig {
                    reason: err.to_string(),
                })?;
        let ep_id = parse_endpoint_id(ep_hex, "peer.endpoint_id")?;
        if allowed.len() >= MAX_BOOTSTRAP_PEERS && !allowed.contains(&ep_id) {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!("fleet peer count exceeds maximum {MAX_BOOTSTRAP_PEERS}"),
            });
        }
        let _inserted = allowed.insert(ep_id);
        if ep_id == self_id {
            continue;
        }
        if let Some(sock_addr) = resolve_peer_fleet_state_socket(peer)?
            && bootstrap.len() < MAX_BOOTSTRAP_PEERS
        {
            bootstrap.push(EndpointAddr::new(ep_id).with_ip_addr(sock_addr));
        }
    }

    Ok((allowed, bootstrap))
}

fn resolve_peer_fleet_state_socket(
    peer: &IrohFleetPeerConfig,
) -> Result<Option<SocketAddr>, ConvergeDaemonError> {
    if let Some(endpoints) = &peer.endpoints
        && let Some(raw_uri) = endpoints.get("fleet_state")
    {
        let Some((_, host_port)) = raw_uri.split_once('@') else {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "peer '{}' has malformed endpoints.fleet_state URI '{raw_uri}'",
                    peer.host
                ),
            });
        };
        let sock =
            host_port
                .parse::<SocketAddr>()
                .map_err(|err| ConvergeDaemonError::InvalidConfig {
                    reason: format!(
                        "peer '{}' has invalid endpoints.fleet_state socket '{host_port}': {err}",
                        peer.host
                    ),
                })?;
        return Ok(Some(sock));
    }
    let Some(ip_str) = peer.lan_ipv4.as_deref() else {
        return Ok(None);
    };
    let ip: IpAddr = ip_str
        .parse()
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "peer '{}' has invalid lan_ipv4 '{ip_str}': {err}",
                peer.host
            ),
        })?;
    let port = peer.iroh_port.unwrap_or(DEFAULT_FLEET_STATE_UDP_PORT);
    Ok(Some(SocketAddr::new(ip, port)))
}

/// Validate a `--nix-copy-from` URI fail-closed (no leading `-`, no whitespace/controls).
///
/// # Errors
/// Returns [`ConvergeDaemonError::InvalidConfig`] on any disallowed URI.
pub fn validate_nix_copy_source_uri(uri: &str) -> Result<(), ConvergeDaemonError> {
    if uri.is_empty()
        || uri.len() > MAX_URI_BYTES
        || uri.starts_with('-')
        || uri
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "invalid --nix-copy-from URI '{uri}': must be non-empty, <= {MAX_URI_BYTES} bytes, not start with '-', and contain no whitespace/control chars"
            ),
        });
    }
    Ok(())
}

fn validate_safe_path_argument(path: &Path, field: &str) -> Result<(), ConvergeDaemonError> {
    let raw = path.to_string_lossy();
    if raw.is_empty()
        || raw.len() > MAX_URI_BYTES
        || raw.starts_with('-')
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "invalid {field} '{}': must be non-empty, <= {MAX_URI_BYTES} bytes, not start with '-', and contain no whitespace or control characters",
                path.display()
            ),
        });
    }
    Ok(())
}

/// Validate a NixOS profile name (e.g. `"system"`) fail-closed against traversal, flags, or controls.
///
/// # Errors
/// Returns [`ConvergeDaemonError::InvalidConfig`] if `profile_name` is invalid.
pub fn validate_profile_name(profile_name: &str) -> Result<(), ConvergeDaemonError> {
    if profile_name.is_empty()
        || profile_name.len() > MAX_PROFILE_NAME_BYTES
        || profile_name.starts_with('-')
        || profile_name.starts_with('.')
        || profile_name.contains("..")
        || !profile_name
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.'))
    {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "invalid profile_name '{profile_name}': must be 1..={MAX_PROFILE_NAME_BYTES} chars of [A-Za-z0-9._-], not starting with '-' or '.', and contain no '..'"
            ),
        });
    }
    Ok(())
}

/// Parse a strict `<profile_name>-<N>-link` entry name where `<N>` is a positive canonical decimal integer.
#[must_use]
pub fn parse_profile_generation_link_name(profile_name: &str, entry_name: &str) -> Option<u64> {
    let prefix = format!("{profile_name}-");
    let rest = entry_name.strip_prefix(&prefix)?;
    let digits = rest.strip_suffix("-link")?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|n| *n > 0)
}

/// Resolve a validated `/mantle/store/<32char>-<name>` or `/nix/store/<32char>-<name>`
/// path on disk fail-closed.
///
/// When `store_root` is the default host store (`/nix/store`) and `gen_store_path`
/// targets `/mantle/store/<leaf>`, resolves directly under `/mantle/store/<leaf>`
/// so pure `/mantle/store` generations work alongside legacy `/nix/store` hosts.
/// When a test or custom `store_root` is supplied, resolves strictly under `store_root`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] if `gen_store_path` is not a valid canonical store path.
pub fn resolve_store_path_on_disk(
    store_root: &Path,
    gen_store_path: &str,
) -> Result<PathBuf, ConvergeDaemonError> {
    validate_nix_store_path(gen_store_path, "gen_store_path")?;
    if let Some(leaf) =
        gen_store_path.strip_prefix(onix_fleet_wire_core::store_path::MANTLE_STORE_PREFIX)
    {
        if store_root == Path::new(DEFAULT_NIX_STORE_DIR) {
            return Ok(Path::new("/mantle/store").join(leaf));
        }
        return Ok(store_root.join(leaf));
    }
    let Some(leaf) =
        gen_store_path.strip_prefix(onix_fleet_wire_core::store_path::NIX_STORE_PREFIX)
    else {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "generation store path '{gen_store_path}' missing /mantle/store/ or /nix/store/ prefix"
            ),
        });
    };
    Ok(store_root.join(leaf))
}

fn ensure_non_symlink_profile_dir(
    profile_dir: &Path,
    stage: &str,
) -> Result<PathBuf, ConvergeDaemonError> {
    let meta = fs::symlink_metadata(profile_dir).map_err(|err| ConvergeDaemonError::Io {
        path: profile_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!(
                "refusing symlink or non-directory profile_dir '{}'",
                profile_dir.display()
            ),
        });
    }
    if profile_dir.is_absolute() {
        Ok(profile_dir.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|err| ConvergeDaemonError::Io {
            path: profile_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok(cwd.join(profile_dir))
    }
}

fn create_symlink_atomic(
    abs_dir: &Path,
    target: &str,
    dest_path: &Path,
    stage: &str,
    timeout_ms: u64,
) -> Result<(), ConvergeDaemonError> {
    let ln_bin = resolve_executable_path("ln").ok_or_else(|| ConvergeDaemonError::HostPort {
        stage: stage.to_owned(),
        detail: "required executable 'ln' not found on PATH".to_owned(),
    })?;
    let dest_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ConvergeDaemonError::InvalidConfig {
            reason: format!("invalid symlink destination '{}'", dest_path.display()),
        })?;
    let nonce = PROFILE_SWAP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = abs_dir.join(format!(".{dest_name}.tmp.{}.{nonce}", std::process::id()));
    let tmp_str = tmp_path.to_string_lossy().into_owned();

    let limits = ExecutionLimits {
        timeout_ms: timeout_ms.max(1_000),
        stdin_max_bytes: 4_096,
        stdout_max_bytes: MAX_CMD_CAPTURE_BYTES,
        stderr_max_bytes: MAX_CMD_CAPTURE_BYTES,
        poll_interval_ms: 25,
        teardown_timeout_ms: 5_000,
    };
    let outcome_policy = OutcomePolicy::new(vec![0], true, true).map_err(|err| {
        ConvergeDaemonError::InvalidConfig {
            reason: format!("invalid bounded-exec outcome policy: {err:?}"),
        }
    })?;
    let output = bounded_exec::run(RunRequest {
        command: CommandSpec {
            program: ln_bin,
            args: vec![
                OsString::from("-s"),
                OsString::from("--"),
                OsString::from(target),
                OsString::from(&tmp_str),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment: pinned_tool_environment(),
            input: Input::Null,
        },
        limits,
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    })
    .map_err(|err| ConvergeDaemonError::HostPort {
        stage: stage.to_owned(),
        detail: format!("failed to run 'ln -s' for '{}': {err}", dest_path.display()),
    })?;

    match output.disposition {
        Disposition::Succeeded => {}
        Disposition::TimedOut => {
            if let Err(rm_err) = fs::remove_file(&tmp_path)
                && rm_err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "onixos-converged: warning: failed to remove timed-out tmp link '{}': {rm_err}",
                    tmp_path.display()
                );
            }
            return Err(ConvergeDaemonError::Timeout {
                operation: format!("{stage}:ln"),
                timeout_ms,
            });
        }
        Disposition::ExitFailed | Disposition::Cancelled | Disposition::OutputLimitExceeded(_) => {
            if let Err(rm_err) = fs::remove_file(&tmp_path)
                && rm_err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "onixos-converged: warning: failed to remove failed tmp link '{}': {rm_err}",
                    tmp_path.display()
                );
            }
            let stderr = String::from_utf8_lossy(&output.stderr.bytes);
            return Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!(
                    "'ln -s' failed (exit={:?}): {}",
                    output.exit_code,
                    stderr.trim()
                ),
            });
        }
    }

    if let Err(err) = fs::rename(&tmp_path, dest_path) {
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove tmp link '{}' after rename error: {rm_err}",
                tmp_path.display()
            );
        }
        return Err(ConvergeDaemonError::Io {
            path: dest_path.display().to_string(),
            detail: err.to_string(),
        });
    }

    if let Ok(dir_handle) = File::open(abs_dir)
        && let Err(err) = dir_handle.sync_all()
    {
        return Err(ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: format!("failed to fsync profile directory: {err}"),
        });
    }
    Ok(())
}

fn read_active_profile_generation_num(
    profile_dir: &Path,
    profile_name: &str,
    stage: &str,
) -> Result<Option<u64>, ConvergeDaemonError> {
    let profile_link_path = profile_dir.join(profile_name);
    let meta = match fs::symlink_metadata(&profile_link_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: profile_link_path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if !meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!(
                "refusing non-symlink profile path '{}'",
                profile_link_path.display()
            ),
        });
    }
    let link_target = fs::read_link(&profile_link_path).map_err(|err| ConvergeDaemonError::Io {
        path: profile_link_path.display().to_string(),
        detail: err.to_string(),
    })?;
    let Some(target_name) = link_target.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    Ok(parse_profile_generation_link_name(
        profile_name,
        target_name,
    ))
}

fn find_profile_generation_num_for_store_path(
    profile_dir: &Path,
    profile_name: &str,
    store_path: &str,
) -> Result<Option<u64>, ConvergeDaemonError> {
    validate_profile_name(profile_name)?;
    validate_nix_store_path(store_path, "store_path")?;
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, "find_profile_generation")?;
    let mut best_num: Option<u64> = None;
    let mut entry_count: usize = 0;

    let read_dir = fs::read_dir(&abs_dir).map_err(|err| ConvergeDaemonError::Io {
        path: abs_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    for entry_res in read_dir {
        entry_count = entry_count.saturating_add(1);
        if entry_count > MAX_PROFILE_DIR_ENTRIES {
            let max_u64 = u64::try_from(MAX_PROFILE_DIR_ENTRIES).map_err(|_| {
                ConvergeDaemonError::InvalidConfig {
                    reason: "MAX_PROFILE_DIR_ENTRIES overflow".to_owned(),
                }
            })?;
            return Err(ConvergeDaemonError::InputTooLarge {
                len: max_u64.saturating_add(1),
                max: max_u64,
            });
        }
        let entry = entry_res.map_err(|err| ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(gen_num) = parse_profile_generation_link_name(profile_name, &name_str) else {
            continue;
        };
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if !meta.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if target.to_string_lossy() == store_path {
            best_num = Some(best_num.map_or(gen_num, |prev| prev.max(gen_num)));
        }
    }
    Ok(best_num)
}

/// Pure zero-Nix atomic profile generation swap against `/nix/store`.
///
/// Scans `profile_dir` (bounded to 4,096 entries) for `<profile_name>-<N>-link` symlinks,
/// computes `next_gen = max_n.checked_add(1)`, validates `target_gen_store_path` via
/// [`validate_nix_store_path`] and confirms it exists on disk, atomically creates
/// `<profile_name>-<next_gen>-link`, and atomically flips `<profile_name>` via temp symlink
/// + `rename` + directory fsync (zero `std::os::unix`, zero `nix-env`!).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid profile name/store path, symlinked `profile_dir`,
/// non-symlink profile collision, missing store target, or I/O error.
pub fn switch_profile_generation_atomic(
    profile_dir: &Path,
    profile_name: &str,
    target_gen_store_path: &str,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    switch_profile_generation_atomic_in_store(
        profile_dir,
        profile_name,
        target_gen_store_path,
        Path::new(DEFAULT_NIX_STORE_DIR),
    )
}

/// Pure zero-Nix atomic profile generation swap validating target existence under `store_root`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on validation, symlink-safety, existence, or atomic swap failure.
pub fn switch_profile_generation_atomic_in_store(
    profile_dir: &Path,
    profile_name: &str,
    target_gen_store_path: &str,
    store_root: &Path,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    const STAGE: &str = "switch_profile_generation_atomic";
    validate_profile_name(profile_name)?;
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, STAGE)?;
    let disk_target = resolve_store_path_on_disk(store_root, target_gen_store_path)?;
    let target_meta =
        fs::symlink_metadata(&disk_target).map_err(|err| ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "target generation store path '{}' does not exist on disk at '{}': {err}",
                target_gen_store_path,
                disk_target.display()
            ),
        })?;
    if target_meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "refusing symlink target generation store path '{}'",
                disk_target.display()
            ),
        });
    }

    let mut max_n: Option<u64> = None;
    let mut entry_count: usize = 0;
    let read_dir = fs::read_dir(&abs_dir).map_err(|err| ConvergeDaemonError::Io {
        path: abs_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    for entry_res in read_dir {
        entry_count = entry_count.saturating_add(1);
        if entry_count > MAX_PROFILE_DIR_ENTRIES {
            let max_u64 = u64::try_from(MAX_PROFILE_DIR_ENTRIES).map_err(|_| {
                ConvergeDaemonError::InvalidConfig {
                    reason: "MAX_PROFILE_DIR_ENTRIES overflow".to_owned(),
                }
            })?;
            return Err(ConvergeDaemonError::InputTooLarge {
                len: max_u64.saturating_add(1),
                max: max_u64,
            });
        }
        let entry = entry_res.map_err(|err| ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(gen_num) = parse_profile_generation_link_name(profile_name, &name_str) else {
            continue;
        };
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if !meta.file_type().is_symlink() {
            return Err(ConvergeDaemonError::HostPort {
                stage: STAGE.to_owned(),
                detail: format!(
                    "refusing non-symlink generation entry '{}'",
                    entry_path.display()
                ),
            });
        }
        max_n = Some(max_n.map_or(gen_num, |prev| prev.max(gen_num)));
    }

    let prev_gen_num = read_active_profile_generation_num(&abs_dir, profile_name, STAGE)?;
    let new_gen_num = match max_n {
        Some(n) => n
            .checked_add(1)
            .ok_or_else(|| ConvergeDaemonError::InvalidConfig {
                reason: "profile generation number overflowed u64".to_owned(),
            })?,
        None => 1,
    };

    let new_gen_link_name = format!("{profile_name}-{new_gen_num}-link");
    let new_gen_link_path = abs_dir.join(&new_gen_link_name);
    let profile_link_path = abs_dir.join(profile_name);

    create_symlink_atomic(
        &abs_dir,
        target_gen_store_path,
        &new_gen_link_path,
        STAGE,
        30_000,
    )?;
    create_symlink_atomic(
        &abs_dir,
        &new_gen_link_name,
        &profile_link_path,
        STAGE,
        30_000,
    )?;

    Ok(ProfileGenerationSwap {
        profile_dir: abs_dir,
        profile_name: profile_name.to_owned(),
        prev_gen_num,
        new_gen_num,
        new_gen_link_path,
        profile_link_path,
        target_gen_store_path: target_gen_store_path.to_owned(),
    })
}

/// Pure zero-Nix atomic rollback flipping `<profile_name>` back to an existing
/// `<profile_name>-<prev_gen_num>-link` symlink without invoking `nix-env`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid profile name/gen number, missing or non-symlink
/// target generation link, invalid target store path, or atomic rename failure.
pub fn rollback_profile_generation_atomic(
    profile_dir: &Path,
    profile_name: &str,
    prev_gen_num: u64,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    const STAGE: &str = "rollback_profile_generation_atomic";
    validate_profile_name(profile_name)?;
    if prev_gen_num == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "prev_gen_num must be >= 1".to_owned(),
        });
    }
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, STAGE)?;
    let target_link_name = format!("{profile_name}-{prev_gen_num}-link");
    let target_link_path = abs_dir.join(&target_link_name);
    let target_meta =
        fs::symlink_metadata(&target_link_path).map_err(|err| ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "rollback target link '{}' not found: {err}",
                target_link_path.display()
            ),
        })?;
    if !target_meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "refusing non-symlink rollback target '{}'",
                target_link_path.display()
            ),
        });
    }
    let resolved_store_target =
        fs::read_link(&target_link_path).map_err(|err| ConvergeDaemonError::Io {
            path: target_link_path.display().to_string(),
            detail: err.to_string(),
        })?;
    let target_gen_store_path = resolved_store_target.to_string_lossy().into_owned();
    validate_nix_store_path(&target_gen_store_path, "rollback_gen_store_path")?;

    let rolled_from = read_active_profile_generation_num(&abs_dir, profile_name, STAGE)?;
    let profile_link_path = abs_dir.join(profile_name);
    create_symlink_atomic(
        &abs_dir,
        &target_link_name,
        &profile_link_path,
        STAGE,
        30_000,
    )?;

    Ok(ProfileGenerationSwap {
        profile_dir: abs_dir,
        profile_name: profile_name.to_owned(),
        prev_gen_num: rolled_from,
        new_gen_num: prev_gen_num,
        new_gen_link_path: target_link_path,
        profile_link_path,
        target_gen_store_path,
    })
}

fn parse_mantle_fetch_stdout_verified(
    stdout: &str,
    expected_store_path: &str,
    expected_gen_blake3: &str,
) -> Result<(), ConvergeDaemonError> {
    let parsed: serde_json::Value =
        serde_json::from_str(stdout.trim()).map_err(|err| ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: format!("mantle-iroh-mesh stdout is not valid verification JSON: {err}"),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh verification JSON must be a top-level object".to_owned(),
        });
    };
    if let Some(verified_val) = obj.get("verified")
        && verified_val.as_bool() != Some(true)
    {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh reported verified != true".to_owned(),
        });
    }
    if let Some(store_val) = obj.get("store_path") {
        let Some(actual_store) = store_val.as_str() else {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure.mantle_verify".to_owned(),
                detail: "mantle-iroh-mesh store_path field must be a string".to_owned(),
            });
        };
        if actual_store != expected_store_path {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure.mantle_verify".to_owned(),
                detail: format!(
                    "mantle-iroh-mesh returned store_path '{actual_store}', expected '{expected_store_path}'"
                ),
            });
        }
    }
    let actual_b3 = obj
        .get("generation_blake3")
        .or_else(|| obj.get("blake3"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh verification JSON missing 'generation_blake3'/'blake3'"
                .to_owned(),
        })?;
    if actual_b3 != expected_gen_blake3 {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: format!(
                "mantle-iroh-mesh generation_blake3 '{actual_b3}' does not match expected '{expected_gen_blake3}'"
            ),
        });
    }
    Ok(())
}

/// Parse `systemctl --failed --no-legend --plain --no-pager` stdout into a bounded list of
/// failed unit names.
#[must_use]
pub fn parse_systemctl_failed_units(stdout: &str) -> Vec<String> {
    let mut failed = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(unit) = trimmed.split_whitespace().next() else {
            continue;
        };
        if !unit.is_empty()
            && unit.len() <= 128
            && !unit.bytes().any(|b| b.is_ascii_control())
            && failed.len() < MAX_COLLECTED_FAILED_UNITS_USIZE
        {
            failed.push(unit.to_owned());
        }
    }
    failed
}

/// Read an optional local Raft status JSON file containing `{"raft_commit_index": u64}`
/// (or `{"commit_index": u64}`), rejecting symlinks and malformed JSON fail-closed.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, I/O, size, or JSON validation failure.
pub fn load_local_raft_commit_index(path: &Path) -> Result<Option<u64>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_local_raft_commit_index".to_owned(),
            detail: format!(
                "refusing symlink or non-regular raft status file '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_RAFT_STATUS_FILE_BYTES)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: "expected a JSON object".to_owned(),
        });
    };
    if let Some(val) = obj
        .get("raft_commit_index")
        .or_else(|| obj.get("commit_index"))
    {
        if val.is_null() {
            return Ok(None);
        }
        let idx = val
            .as_u64()
            .ok_or_else(|| ConvergeDaemonError::InvalidJson {
                context: path.display().to_string(),
                detail: "raft_commit_index must be an unsigned integer".to_owned(),
            })?;
        return Ok(Some(idx));
    }
    Ok(None)
}

/// Real local-host adapter implementing [`ConvergeHostPort`] with:
/// - exclusive `/nix/var/onixos/gc.lock` `flock` across fetch -> activate,
/// - live failed-unit telemetry (`systemctl --failed`) and optional local Raft status file,
/// - pluggable [`ClosureFetchBackend`] (native Bao-verified `mantle-iroh-mesh` OR verified `nix copy --from`),
/// - pluggable [`ProfileSwitchBackend`] (pure zero-Nix [`ProfileSwitchBackend::NativeAtomicSymlink`] OR legacy `nix-env`),
/// - bounded subprocess execution via `bounded-exec`,
/// - dead-man `systemd-run --on-active` rollback timer armed BEFORE profile mutation and
///   disarmed ONLY after detached oneshot switch + post-switch health check succeed,
/// - detached `--service-type=oneshot` activation bounded by `TimeoutStartSec` + `RuntimeMaxSec`,
/// - explicit `systemctl stop` of the forward switch unit before immediate rollback on failure.
#[derive(Clone, Debug)]
pub struct SystemConvergeHostPort {
    pub host: String,
    pub endpoint_id: String,
    pub current_system_link: PathBuf,
    pub store_root: PathBuf,
    pub closure_fetch_backend: Option<ClosureFetchBackend>,
    pub profile_switch_backend: ProfileSwitchBackend,
    pub gc_lock_path: PathBuf,
    pub pending_switch_path: PathBuf,
    pub root_fs_path: PathBuf,
    pub receipt_dir: Option<PathBuf>,
    pub raft_status_file: Option<PathBuf>,
    pub max_receipt_bytes: u64,
    pub command_timeout_ms: u64,
    pub rollback_timer_secs: u64,
}

impl SystemConvergeHostPort {
    fn run_bounded_tool_capture(
        &self,
        stage: &str,
        program_name: &str,
        args: &[&str],
    ) -> Result<String, ConvergeDaemonError> {
        let program =
            resolve_executable_path(program_name).ok_or_else(|| ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("required executable '{program_name}' not found on PATH"),
            })?;
        let limits = ExecutionLimits {
            timeout_ms: self.command_timeout_ms,
            stdin_max_bytes: 4_096,
            stdout_max_bytes: MAX_CMD_CAPTURE_BYTES,
            stderr_max_bytes: MAX_CMD_CAPTURE_BYTES,
            poll_interval_ms: 25,
            teardown_timeout_ms: 5_000,
        };
        let outcome_policy = OutcomePolicy::new(vec![0], true, true).map_err(|err| {
            ConvergeDaemonError::InvalidConfig {
                reason: format!("invalid bounded-exec outcome policy: {err:?}"),
            }
        })?;
        let output = bounded_exec::run(RunRequest {
            command: CommandSpec {
                program,
                args: args.iter().map(OsString::from).collect(),
                current_dir: PathBuf::from("/"),
                environment_mode: EnvironmentMode::Clear,
                environment: pinned_tool_environment(),
                input: Input::Null,
            },
            limits,
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy,
        })
        .map_err(|err| ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!("failed to run '{program_name}': {err}"),
        })?;

        match output.disposition {
            Disposition::Succeeded => {
                Ok(String::from_utf8_lossy(&output.stdout.bytes).into_owned())
            }
            Disposition::TimedOut => Err(ConvergeDaemonError::Timeout {
                operation: format!("{stage}:{program_name}"),
                timeout_ms: self.command_timeout_ms,
            }),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                Err(ConvergeDaemonError::HostPort {
                    stage: stage.to_owned(),
                    detail: format!(
                        "'{program_name}' failed (exit={:?}): {}",
                        output.exit_code,
                        stderr.trim()
                    ),
                })
            }
            Disposition::Cancelled => Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("'{program_name}' cancelled"),
            }),
            Disposition::OutputLimitExceeded(_) => Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("'{program_name}' exceeded bounded output capture limit"),
            }),
        }
    }

    fn run_bounded_tool(
        &self,
        stage: &str,
        program_name: &str,
        args: &[&str],
    ) -> Result<(), ConvergeDaemonError> {
        let _stdout = self.run_bounded_tool_capture(stage, program_name, args)?;
        Ok(())
    }

    fn collect_failed_units(&self) -> Result<Vec<String>, ConvergeDaemonError> {
        let stdout = self.run_bounded_tool_capture(
            "collect_live_telemetry.failed_units",
            "systemctl",
            &["--failed", "--no-legend", "--plain", "--no-pager"],
        )?;
        Ok(parse_systemctl_failed_units(&stdout))
    }

    fn apply_profile_switch(&self, gen_store_path: &str) -> Result<(), ConvergeDaemonError> {
        self.profile_switch_backend.validate()?;
        match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let _swap = switch_profile_generation_atomic_in_store(
                    profile_dir,
                    profile_name,
                    gen_store_path,
                    &self.store_root,
                )?;
                Ok(())
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let profile_str = profile_path.to_string_lossy().into_owned();
                self.run_bounded_tool(
                    "activate_generation.profile_set",
                    &nix_env_str,
                    &["-p", &profile_str, "--set", gen_store_path],
                )
            }
        }
    }

    fn rollback_profile_switch(
        &self,
        stage: &str,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
    ) -> Result<(), ConvergeDaemonError> {
        self.profile_switch_backend.validate()?;
        match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let target_num = match prev_gen_num {
                    Some(num) => Some(num),
                    None => find_profile_generation_num_for_store_path(
                        profile_dir,
                        profile_name,
                        prev_gen_path,
                    )?,
                };
                if let Some(gen_num) = target_num {
                    let _swap =
                        rollback_profile_generation_atomic(profile_dir, profile_name, gen_num)?;
                    Ok(())
                } else {
                    let _swap = switch_profile_generation_atomic_in_store(
                        profile_dir,
                        profile_name,
                        prev_gen_path,
                        &self.store_root,
                    )?;
                    Ok(())
                }
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let profile_str = profile_path.to_string_lossy().into_owned();
                self.run_bounded_tool(
                    stage,
                    &nix_env_str,
                    &["-p", &profile_str, "--set", prev_gen_path],
                )
            }
        }
    }

    fn arm_deadman_rollback_timer(
        &self,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
    ) -> Result<(), ConvergeDaemonError> {
        let prev_disk = resolve_store_path_on_disk(&self.store_root, prev_gen_path)?;
        let prev_switch_bin = prev_disk.join("bin/switch-to-configuration");
        if !prev_switch_bin.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "activate_generation.arm_deadman".to_owned(),
                detail: format!(
                    "previous generation activation binary '{}' missing; refusing unrecoverable switch",
                    prev_switch_bin.display()
                ),
            });
        }
        let exec_pre = match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let ln_bin =
                    resolve_executable_path("ln").ok_or_else(|| ConvergeDaemonError::HostPort {
                        stage: "activate_generation.arm_deadman".to_owned(),
                        detail: "required executable 'ln' not found on PATH".to_owned(),
                    })?;
                let profile_link = profile_dir.join(profile_name);
                let link_target = match prev_gen_num {
                    Some(num) => format!("{profile_name}-{num}-link"),
                    None => prev_gen_path.to_owned(),
                };
                format!(
                    "--property=ExecStartPre={} -sfn -- {link_target} {}",
                    ln_bin.display(),
                    profile_link.display()
                )
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let resolved = resolve_executable_path(&nix_env_str).ok_or_else(|| {
                    ConvergeDaemonError::HostPort {
                        stage: "activate_generation.arm_deadman".to_owned(),
                        detail: format!("required executable '{nix_env_str}' not found on PATH"),
                    }
                })?;
                format!(
                    "--property=ExecStartPre={} -p {} --set {prev_gen_path}",
                    resolved.display(),
                    profile_path.display()
                )
            }
        };
        // Clear any stale dead-man timer/service before arming.
        let timer_unit = format!("{DEADMAN_ROLLBACK_UNIT}.timer");
        let service_unit = format!("{DEADMAN_ROLLBACK_UNIT}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.clear_deadman",
            "systemctl",
            &["stop", &timer_unit],
        ) {
            eprintln!("onixos-converged: note: stopping prior deadman timer: {err}");
        }
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_deadman",
            "systemctl",
            &["reset-failed", &timer_unit, &service_unit],
        ) {
            eprintln!("onixos-converged: note: resetting prior deadman unit: {err}");
        }

        let on_active = format!("--on-active={}s", self.rollback_timer_secs);
        let unit_arg = format!("--unit={DEADMAN_ROLLBACK_UNIT}");
        let prev_switch_str = prev_switch_bin.to_string_lossy().into_owned();
        self.run_bounded_tool(
            "activate_generation.arm_deadman",
            "systemd-run",
            &[
                &on_active,
                &unit_arg,
                "--timer-property=AccuracySec=1s",
                "--service-type=oneshot",
                "--property=StandardInput=null",
                "--property=StandardOutput=journal",
                "--property=StandardError=journal",
                &exec_pre,
                &prev_switch_str,
                "switch",
            ],
        )
    }

    fn disarm_deadman_rollback_timer(&self) -> Result<(), ConvergeDaemonError> {
        let timer_unit = format!("{DEADMAN_ROLLBACK_UNIT}.timer");
        let service_unit = format!("{DEADMAN_ROLLBACK_UNIT}.service");
        self.run_bounded_tool(
            "activate_generation.disarm_deadman",
            "systemctl",
            &["stop", &timer_unit],
        )?;
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_deadman",
            "systemctl",
            &["reset-failed", &timer_unit, &service_unit],
        ) {
            eprintln!("onixos-converged: note: reset-failed after disarming deadman timer: {err}");
        }
        Ok(())
    }

    fn stop_transient_switch_unit(&self, unit_name: &str) {
        let service_unit = format!("{unit_name}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.stop_switch",
            "systemctl",
            &["stop", &service_unit],
        ) {
            eprintln!("onixos-converged: warning: failed to stop '{service_unit}': {err}");
        }
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_switch",
            "systemctl",
            &["reset-failed", &service_unit],
        ) {
            eprintln!("onixos-converged: warning: failed to reset-failed '{service_unit}': {err}");
        }
    }

    fn run_detached_switch(
        &self,
        stage: &str,
        unit_name: &str,
        gen_store_path: &str,
    ) -> Result<(), ConvergeDaemonError> {
        let disk_gen = resolve_store_path_on_disk(&self.store_root, gen_store_path)?;
        let switch_bin = disk_gen.join("bin/switch-to-configuration");
        if !switch_bin.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("missing activation binary '{}'", switch_bin.display()),
            });
        }
        // Reset any leftover failed state on the transient unit name before starting.
        let service_unit = format!("{unit_name}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_before_switch",
            "systemctl",
            &["reset-failed", &service_unit],
        ) {
            eprintln!("onixos-converged: note: pre-switch reset-failed '{service_unit}': {err}");
        }
        let unit_arg = format!("--unit={unit_name}");
        let timeout_secs = self.command_timeout_ms.div_ceil(1_000).max(1);
        let timeout_prop = format!("--property=TimeoutStartSec={timeout_secs}");
        let runtime_prop = format!("--property=RuntimeMaxSec={timeout_secs}");
        let switch_bin_str = switch_bin.to_string_lossy().into_owned();
        self.run_bounded_tool(
            stage,
            "systemd-run",
            &[
                "--wait",
                "--pipe",
                "--service-type=oneshot",
                &unit_arg,
                "--property=StandardInput=null",
                &timeout_prop,
                &runtime_prop,
                &switch_bin_str,
                "switch",
            ],
        )
    }

    fn query_unit_active_state(&self, unit_name: &str) -> Result<String, ConvergeDaemonError> {
        let service_unit = format!("{unit_name}.service");
        let out = self.run_bounded_tool_capture(
            "finalize_pending_switch.unit_state",
            "systemctl",
            &["show", "-p", "ActiveState", "--value", &service_unit],
        )?;
        Ok(out.trim().to_owned())
    }

    fn execute_immediate_rollback(
        &self,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
        switch_unit: &str,
        rollback_unit: &str,
    ) -> String {
        self.stop_transient_switch_unit(switch_unit);
        let rb_profile = self.rollback_profile_switch(
            "activate_generation.rollback_profile",
            prev_gen_path,
            prev_gen_num,
        );
        let rb_switch = self.run_detached_switch(
            "activate_generation.rollback_switch",
            rollback_unit,
            prev_gen_path,
        );
        match (rb_profile, rb_switch) {
            (Ok(()), Ok(())) => {
                if let Err(disarm_err) = self.disarm_deadman_rollback_timer() {
                    eprintln!(
                        "onixos-converged: warning: failed to disarm deadman timer after rollback: {disarm_err}"
                    );
                }
                if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                    eprintln!(
                        "onixos-converged: warning: failed to clear pending switch marker after rollback: {clear_err}"
                    );
                }
                "immediate rollback to previous generation succeeded".to_owned()
            }
            (Err(e), _) | (_, Err(e)) => {
                format!("immediate rollback failed ({e}); dead-man rollback timer remains armed")
            }
        }
    }
}

impl ConvergeHostPort for SystemConvergeHostPort {
    fn acquire_gc_lock(&self) -> Result<Option<ConvergenceLockGuard>, ConvergeDaemonError> {
        let guard = ConvergenceLockGuard::acquire_exclusive(&self.gc_lock_path)?;
        Ok(Some(guard))
    }

    fn record_pending_switch(
        &self,
        marker: &PendingSwitchMarker,
    ) -> Result<(), ConvergeDaemonError> {
        save_pending_switch_marker(&self.pending_switch_path, marker)
    }

    fn finalize_pending_switch_if_present(
        &self,
    ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
        let Some(marker) = load_pending_switch_marker(&self.pending_switch_path)? else {
            return Ok(None);
        };
        let unit_state = self.query_unit_active_state(&marker.switch_unit)?;
        if unit_state == "activating" || unit_state == "active" {
            return Ok(Some(PendingSwitchOutcome::StillSwitching { marker }));
        }

        let short_id = marker.generation_blake3.get(..12).unwrap_or("target");
        let rollback_unit = format!("onixos-converged-rollback-{short_id}");

        if unit_state == "failed" {
            let note = self.execute_immediate_rollback(
                &marker.prev_gen_store_path,
                None,
                &marker.switch_unit,
                &rollback_unit,
            );
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!("detached switch unit entered failed state after restart; {note}"),
            }));
        }

        let current_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let current_gen = current_target.to_string_lossy().into_owned();
        if current_gen != marker.target_gen_store_path {
            if let Err(err) = self.rollback_profile_switch(
                "finalize_pending_switch.restore_profile",
                &marker.prev_gen_store_path,
                None,
            ) {
                eprintln!(
                    "onixos-converged: warning: failed to restore boot profile after aborted switch: {err}"
                );
            }
            if let Err(err) = self.disarm_deadman_rollback_timer() {
                eprintln!(
                    "onixos-converged: note: disarming deadman timer after aborted/rolled-back switch: {err}"
                );
            }
            clear_pending_switch_marker(&self.pending_switch_path)?;
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!(
                    "post-restart /run/current-system points to '{current_gen}' instead of target (restored boot profile / already rolled back)"
                ),
            }));
        }

        let failed_units = self.collect_failed_units()?;
        if !failed_units.is_empty() {
            let note = self.execute_immediate_rollback(
                &marker.prev_gen_store_path,
                None,
                &marker.switch_unit,
                &rollback_unit,
            );
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!(
                    "post-restart failed units detected ({}); {note}",
                    failed_units.join(", ")
                ),
            }));
        }

        // Healthy post-restart convergence: disarm dead-man rollback timer and clear marker!
        self.disarm_deadman_rollback_timer()?;
        clear_pending_switch_marker(&self.pending_switch_path)?;
        Ok(Some(PendingSwitchOutcome::ConfirmedHealthy { marker }))
    }

    fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError> {
        let current_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let current_gen_store_path = current_target.to_string_lossy().into_owned();
        let current_gen_blake3 = compute_generation_path_blake3(&current_gen_store_path)?;

        let disk_free_bytes =
            fs2::available_space(&self.root_fs_path).map_err(|err| ConvergeDaemonError::Io {
                path: self.root_fs_path.display().to_string(),
                detail: err.to_string(),
            })?;
        let disk_total_bytes =
            fs2::total_space(&self.root_fs_path).map_err(|err| ConvergeDaemonError::Io {
                path: self.root_fs_path.display().to_string(),
                detail: err.to_string(),
            })?;
        let failed_units = self.collect_failed_units()?;
        let raft_commit_index = match &self.raft_status_file {
            Some(status_path) => load_local_raft_commit_index(status_path)?,
            None => None,
        };
        let reported_ms = SystemConvergeClock.now_ms()?;

        Ok(LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: self.host.clone(),
            endpoint_id: self.endpoint_id.clone(),
            current_gen_store_path,
            current_gen_blake3,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes,
            disk_total_bytes,
            failed_units,
            raft_commit_index,
            reported_ms,
        })
    }

    fn fetch_store_closure(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        validate_nix_store_path(gen_store_path, "gen_store_path")?;
        validate_canonical_blake3_hex(gen_blake3, "gen_blake3")?;

        let disk_path = resolve_store_path_on_disk(&self.store_root, gen_store_path)?;
        if fs::metadata(&disk_path).is_ok() {
            return Ok(());
        }
        let Some(backend) = &self.closure_fetch_backend else {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure".to_owned(),
                detail: format!(
                    "generation '{gen_store_path}' is not present locally and no closure fetch backend was configured"
                ),
            });
        };
        backend.validate()?;

        match backend {
            ClosureFetchBackend::MantleIrohMesh {
                mantle_bin,
                fleet_config,
                peer_endpoint,
            } => {
                if !fleet_config.is_file() {
                    return Err(ConvergeDaemonError::HostPort {
                        stage: "fetch_store_closure.mantle_iroh_mesh".to_owned(),
                        detail: format!(
                            "fleet_config '{}' does not exist or is not a file",
                            fleet_config.display()
                        ),
                    });
                }
                let mantle_bin_str = mantle_bin.to_string_lossy().into_owned();
                let fleet_cfg_str = fleet_config.to_string_lossy().into_owned();
                let mut argv: Vec<&str> = vec![
                    "fetch",
                    "--fleet-config",
                    &fleet_cfg_str,
                    "--store-path",
                    gen_store_path,
                    "--expected-blake3",
                    gen_blake3,
                    "--json",
                ];
                if let Some(peer_ep) = peer_endpoint.as_deref() {
                    argv.push("--peer");
                    argv.push(peer_ep);
                }
                let stdout = self.run_bounded_tool_capture(
                    "fetch_store_closure.mantle_iroh_mesh",
                    &mantle_bin_str,
                    &argv,
                )?;
                parse_mantle_fetch_stdout_verified(&stdout, gen_store_path, gen_blake3)?;
            }
            ClosureFetchBackend::NixCopy { source_uri } => {
                // Enforce Nix trusted-public-keys signature verification (NEVER pass --no-check-sigs).
                self.run_bounded_tool(
                    "fetch_store_closure",
                    "nix",
                    &["copy", "--from", source_uri.as_str(), gen_store_path],
                )?;
            }
        }

        if fs::metadata(&disk_path).is_err() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure".to_owned(),
                detail: format!(
                    "generation path '{gen_store_path}' missing at '{}' after closure fetch completed",
                    disk_path.display()
                ),
            });
        }
        Ok(())
    }

    fn activate_generation(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        validate_nix_store_path(gen_store_path, "gen_store_path")?;
        validate_canonical_blake3_hex(gen_blake3, "gen_blake3")?;

        // Snapshot current generation before mutating the system profile so we can roll back.
        let prev_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let prev_gen_path = prev_target.to_string_lossy().into_owned();
        validate_nix_store_path(&prev_gen_path, "previous_gen_store_path")?;

        let prev_gen_num = match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => read_active_profile_generation_num(
                profile_dir,
                profile_name,
                "activate_generation.snapshot_profile",
            )?,
            ProfileSwitchBackend::NixEnvProfile { .. } => None,
        };

        let short_id = gen_blake3.get(..12).unwrap_or("target");
        let switch_unit = format!("onixos-converged-switch-{short_id}");
        let rollback_unit = format!("onixos-converged-rollback-{short_id}");

        // 1. Arm a dead-man rollback timer BEFORE mutating the boot profile so even if
        //    switch-to-configuration restarts onixos-converged mid-flight, systemd restores
        //    both the boot profile and previous generation automatically.
        if let Err(arm_err) = self.arm_deadman_rollback_timer(&prev_gen_path, prev_gen_num) {
            if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                eprintln!(
                    "onixos-converged: warning: failed to clear pending switch marker after arm_deadman error: {clear_err}"
                );
            }
            return Err(arm_err);
        }

        // 2. Update boot profile so the generation persists across reboots (zero-Nix native or nix-env).
        if let Err(profile_err) = self.apply_profile_switch(gen_store_path) {
            if let Err(disarm_err) = self.disarm_deadman_rollback_timer() {
                eprintln!(
                    "onixos-converged: warning: failed to disarm deadman timer after profile error: {disarm_err}"
                );
            }
            if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                eprintln!(
                    "onixos-converged: warning: failed to clear pending switch marker after profile error: {clear_err}"
                );
            }
            return Err(profile_err);
        }

        // 3. Run detached oneshot systemd-run switch bounded by TimeoutStartSec + RuntimeMaxSec.
        let switch_res = self.run_detached_switch(
            "activate_generation.detached_switch",
            &switch_unit,
            gen_store_path,
        );

        // 4. Post-switch health gate: verify zero failed systemd units and active generation link.
        let post_check_res = match switch_res {
            Ok(()) => match self.collect_failed_units() {
                Ok(failed) if !failed.is_empty() => Err(ConvergeDaemonError::HostPort {
                    stage: "activate_generation.post_switch_health".to_owned(),
                    detail: format!("post-switch failed units detected: {}", failed.join(", ")),
                }),
                Ok(_) => match fs::read_link(&self.current_system_link) {
                    Ok(link_target) if link_target.to_string_lossy() == gen_store_path => Ok(()),
                    Ok(link_target) => Err(ConvergeDaemonError::HostPort {
                        stage: "activate_generation.post_switch_health".to_owned(),
                        detail: format!(
                            "/run/current-system points to '{}' instead of '{gen_store_path}'",
                            link_target.display()
                        ),
                    }),
                    Err(err) => Err(ConvergeDaemonError::Io {
                        path: self.current_system_link.display().to_string(),
                        detail: err.to_string(),
                    }),
                },
                Err(err) => Err(err),
            },
            Err(err) => Err(err),
        };

        if let Err(activate_err) = post_check_res {
            // Stop the forward transient switch unit first so rollback can never race it.
            let rollback_note = self.execute_immediate_rollback(
                &prev_gen_path,
                prev_gen_num,
                &switch_unit,
                &rollback_unit,
            );
            return Err(ConvergeDaemonError::HostPort {
                stage: "activate_generation".to_owned(),
                detail: format!("activation failed ({activate_err}); {rollback_note}"),
            });
        }

        // 5. Post-switch health check passed: disarm dead-man rollback timer and clear marker.
        self.disarm_deadman_rollback_timer()?;
        clear_pending_switch_marker(&self.pending_switch_path)?;
        Ok(())
    }

    fn load_qemu_receipt(
        &self,
        _gen_blake3: &str,
        receipt_blake3: &str,
    ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
        validate_canonical_blake3_hex(receipt_blake3, "receipt_blake3")?;
        let Some(dir) = &self.receipt_dir else {
            return Ok(None);
        };
        let candidate = dir.join(format!("{receipt_blake3}.json"));
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(ConvergeDaemonError::Io {
                    path: candidate.display().to_string(),
                    detail: err.to_string(),
                });
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "load_qemu_receipt".to_owned(),
                detail: format!(
                    "refusing non-regular or symlink receipt path '{}'",
                    candidate.display()
                ),
            });
        }
        let raw = read_bounded_utf8(&candidate, self.max_receipt_bytes)?;
        let parsed: VerifyJobResult =
            serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
                context: candidate.display().to_string(),
                detail: err.to_string(),
            })?;
        Ok(Some(parsed))
    }
}

const PINNED_SYSTEM_BIN_DIRS: &[&str] = &["/run/current-system/sw/bin", "/usr/bin", "/bin"];
const PINNED_SYSTEM_PATH_ENV: &str = "/run/current-system/sw/bin:/usr/bin:/bin";

fn pinned_tool_environment() -> Vec<(OsString, OsString)> {
    vec![
        (
            OsString::from("PATH"),
            OsString::from(PINNED_SYSTEM_PATH_ENV),
        ),
        (OsString::from("LC_ALL"), OsString::from("C")),
    ]
}

fn resolve_executable_path(program: &str) -> Option<PathBuf> {
    if program.is_empty() || program.contains('\0') {
        return None;
    }
    let direct = Path::new(program);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_owned());
    }
    // Reject relative paths containing path separators (e.g. `./systemctl`, `../bin/ln`).
    if program.contains('/') || program.contains('\\') || program == "." || program == ".." {
        return None;
    }
    for dir in PINNED_SYSTEM_BIN_DIRS {
        let candidate = Path::new(dir).join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn validate_canonical_blake3_hex(hex: &str, field: &str) -> Result<(), ConvergeDaemonError> {
    if hex.len() != BLAKE3_HEX_LEN
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::InvalidDigest {
                field: field.to_owned(),
            },
        ));
    }
    Ok(())
}

fn read_bounded_utf8(path: &Path, max_bytes: u64) -> Result<String, ConvergeDaemonError> {
    let file = File::open(path).map_err(|err| ConvergeDaemonError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let limit = max_bytes.saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let len = u64::try_from(bytes.len()).map_err(|_| ConvergeDaemonError::InputTooLarge {
        len: u64::MAX,
        max: max_bytes,
    })?;
    if len > max_bytes {
        return Err(ConvergeDaemonError::InputTooLarge {
            len,
            max: max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| ConvergeDaemonError::InvalidJson {
        context: path.display().to_string(),
        detail: format!("non-UTF-8 content: {err}"),
    })
}

const DAEMON_HELP_TEXT: &str = "\
usage: kiln iroh-converge daemon [options]
       kiln iroh-converge daemon verify-serve [options]
       kiln iroh-converge daemon verify-dispatch [options]

Run the live zero-SSH pull-based fleet convergence daemon (onixos-converged).

options:
  --fleet <path>                 Fleet manifest path (default: /etc/kiln/iroh-fleet.json)
  --host <name>                  Override host name (defaults to manifest host)
  --iroh-secret-key <path>       Path to Ed25519 Iroh secret key file (required; must match manifest self endpoint_id)
  --authority-key <64-hex>       Trusted Ed25519 authority public key (repeatable)
  --authority-keys-file <path>   File containing trusted authority keys
  --receipt-dir <path>           Directory holding QEMU Gate 1-10 VerifyJobResult JSON receipts
  --require-qemu-receipt <bool>  Require verified Gate 1-10 receipt before apply (default: true)
  --watermark-file <path>        Persistent monotonic replay watermark file
  --pending-switch-file <path>   Persistent pending-switch marker path (default: /var/lib/onixos-converged/pending-switch.json)
  --gc-lock <path>               GC mutual-exclusion lock path (default: /nix/var/onixos/gc.lock)
  --raft-status-file <path>      Optional local JSON file exposing {\"raft_commit_index\": u64}
  --quorum-policy <policy>       Quorum policy: require-raft-commit (default) or peer-health-majority
  --rollback-timer-secs <u64>    Dead-man rollback timer window in seconds (default: 180)
  --poll-interval-ms <u64>       Poll/gossip tick interval in milliseconds (default: 15000)
  --mesh-op-timeout-ms <u64>     Per-operation Iroh mesh timeout in ms (default: 10000)
  --command-timeout-ms <u64>     External command timeout in ms (default: 300000)
  --shutdown-timeout-ms <u64>    Graceful shutdown timeout in ms (default: 5000)
  --min-free-bytes <u64>         Minimum free root disk bytes before apply
  --max-ticks <u64>              Stop cleanly after N ticks (omit to run until SIGINT/SIGTERM)
  --relay-enabled <bool>         Enable Iroh relay fallback (default: false)
  --loopback-only <bool>         Bind Iroh endpoint on 127.0.0.1 only (default: false)
  --closure-backend <kind>       Closure fetch backend: mantle or nix-copy
  --mantle-bin <path>            Path to mantle-iroh-mesh executable (for --closure-backend mantle)
  --mantle-peer <64-hex>         Optional pinned peer Ed25519 endpoint ID for mantle fetch
  --nix-copy-from <uri>          Optional nix copy --from URI for missing store closures (verified)
  --profile-backend <kind>       Profile switch backend: native (default, zero-Nix) or nix-env
  --profile-dir <path>           System profile directory (default: /nix/var/nix/profiles)
  --profile-name <name>          System profile name (default: system)
  --nix-env-bin <path>           Path to nix-env executable (for --profile-backend nix-env)
  -h, --help";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CliClosureBackendChoice {
    Mantle,
    NixCopy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CliProfileBackendChoice {
    Native,
    NixEnv,
}

/// Execute the `kiln iroh-converge daemon` CLI subcommand (plus `verify-serve` / `verify-dispatch`)
/// and return JSON output.
///
/// # Errors
/// Returns [`IrohConvergeError`] on invalid arguments, config/manifest rejection, key mismatch,
/// or daemon failure.
pub fn run_daemon_from_args(args: &[String]) -> Result<String, IrohConvergeError> {
    if let Some((first, rest)) = args.split_first() {
        match first.as_str() {
            "verify-serve" => {
                return crate::ops_tools::verify_runner::run_verify_serve_from_args(rest);
            }
            "verify-dispatch" => {
                return crate::ops_tools::verify_runner::run_verify_dispatch_from_args(rest);
            }
            _ => {}
        }
    }

    let mut fleet_path = PathBuf::from(DEFAULT_IROH_FLEET_CONFIG_PATH);
    let mut host_override: Option<String> = None;
    let mut secret_key_path: Option<PathBuf> = None;
    let mut extra_authority_keys: Vec<String> = Vec::new();
    let mut authority_keys_file: Option<PathBuf> = None;
    let mut receipt_dir: Option<PathBuf> = None;
    let mut watermark_path: Option<PathBuf> = None;
    let mut pending_switch_path = PathBuf::from(DEFAULT_PENDING_SWITCH_PATH);
    let mut gc_lock_path = PathBuf::from(DEFAULT_GC_LOCK_PATH);
    let mut raft_status_file: Option<PathBuf> = None;
    let mut quorum_policy = RaftQuorumPolicy::RequireRaftCommitIndex;
    let mut rollback_timer_secs = DEFAULT_ROLLBACK_TIMER_SECS;
    let mut require_qemu_receipt = true;
    let mut poll_interval_ms = DEFAULT_POLL_INTERVAL_MS;
    let mut mesh_op_timeout_ms = DEFAULT_MESH_OP_TIMEOUT_MS;
    let mut command_timeout_ms = DEFAULT_COMMAND_TIMEOUT_MS;
    let mut shutdown_timeout_ms = DEFAULT_SHUTDOWN_TIMEOUT_MS;
    let mut min_free_bytes_override: Option<u64> = None;
    let mut max_ticks: Option<u64> = None;
    let mut relay_enabled = false;
    let mut bind_loopback_only = false;
    let mut closure_backend_choice: Option<CliClosureBackendChoice> = None;
    let mut mantle_bin: Option<PathBuf> = None;
    let mut mantle_peer: Option<String> = None;
    let mut nix_copy_from: Option<String> = None;
    let mut profile_backend_choice = CliProfileBackendChoice::Native;
    let mut profile_dir = PathBuf::from(DEFAULT_SYSTEM_PROFILES_DIR);
    let mut profile_name = DEFAULT_SYSTEM_PROFILE_NAME.to_owned();
    let mut nix_env_bin = PathBuf::from("nix-env");

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(DAEMON_HELP_TEXT.to_owned()),
            "--fleet" => {
                fleet_path = PathBuf::from(next_arg(args, &mut idx, "--fleet")?);
            }
            "--host" => {
                host_override = Some(next_arg(args, &mut idx, "--host")?);
            }
            "--iroh-secret-key" => {
                secret_key_path = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--iroh-secret-key",
                )?));
            }
            "--authority-key" => {
                let cap = usize::try_from(MAX_AUTHORITY_KEYS).map_err(|_| {
                    IrohConvergeError::InvalidArgs {
                        reason: "MAX_AUTHORITY_KEYS exceeds platform usize".to_owned(),
                    }
                })?;
                if extra_authority_keys.len() >= cap {
                    return Err(IrohConvergeError::InvalidArgs {
                        reason: format!(
                            "too many --authority-key flags (max {MAX_AUTHORITY_KEYS})"
                        ),
                    });
                }
                extra_authority_keys.push(next_arg(args, &mut idx, "--authority-key")?);
            }
            "--authority-keys-file" => {
                authority_keys_file = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--authority-keys-file",
                )?));
            }
            "--receipt-dir" => {
                receipt_dir = Some(PathBuf::from(next_arg(args, &mut idx, "--receipt-dir")?));
            }
            "--watermark-file" => {
                watermark_path = Some(PathBuf::from(next_arg(args, &mut idx, "--watermark-file")?));
            }
            "--pending-switch-file" => {
                pending_switch_path =
                    PathBuf::from(next_arg(args, &mut idx, "--pending-switch-file")?);
            }
            "--gc-lock" => {
                gc_lock_path = PathBuf::from(next_arg(args, &mut idx, "--gc-lock")?);
            }
            "--raft-status-file" => {
                raft_status_file = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--raft-status-file",
                )?));
            }
            "--quorum-policy" => {
                let raw = next_arg(args, &mut idx, "--quorum-policy")?;
                quorum_policy = match raw.as_str() {
                    "require-raft-commit" => RaftQuorumPolicy::RequireRaftCommitIndex,
                    "peer-health-majority" => RaftQuorumPolicy::PeerHealthMajorityOnly,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --quorum-policy '{other}' (expected 'require-raft-commit' or 'peer-health-majority')"
                            ),
                        });
                    }
                };
            }
            "--rollback-timer-secs" => {
                let raw = next_arg(args, &mut idx, "--rollback-timer-secs")?;
                rollback_timer_secs = parse_daemon_u64("--rollback-timer-secs", &raw)?;
            }
            "--require-qemu-receipt" => {
                let raw = next_arg(args, &mut idx, "--require-qemu-receipt")?;
                require_qemu_receipt = parse_bool_flag("--require-qemu-receipt", &raw)?;
            }
            "--poll-interval-ms" => {
                let raw = next_arg(args, &mut idx, "--poll-interval-ms")?;
                poll_interval_ms = parse_daemon_u64("--poll-interval-ms", &raw)?;
            }
            "--mesh-op-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--mesh-op-timeout-ms")?;
                mesh_op_timeout_ms = parse_daemon_u64("--mesh-op-timeout-ms", &raw)?;
            }
            "--command-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--command-timeout-ms")?;
                command_timeout_ms = parse_daemon_u64("--command-timeout-ms", &raw)?;
            }
            "--shutdown-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--shutdown-timeout-ms")?;
                shutdown_timeout_ms = parse_daemon_u64("--shutdown-timeout-ms", &raw)?;
            }
            "--min-free-bytes" => {
                let raw = next_arg(args, &mut idx, "--min-free-bytes")?;
                min_free_bytes_override = Some(parse_daemon_u64("--min-free-bytes", &raw)?);
            }
            "--max-ticks" => {
                let raw = next_arg(args, &mut idx, "--max-ticks")?;
                max_ticks = Some(parse_daemon_u64("--max-ticks", &raw)?);
            }
            "--relay-enabled" => {
                let raw = next_arg(args, &mut idx, "--relay-enabled")?;
                relay_enabled = parse_bool_flag("--relay-enabled", &raw)?;
            }
            "--loopback-only" => {
                let raw = next_arg(args, &mut idx, "--loopback-only")?;
                bind_loopback_only = parse_bool_flag("--loopback-only", &raw)?;
            }
            "--closure-backend" => {
                let raw = next_arg(args, &mut idx, "--closure-backend")?;
                closure_backend_choice = Some(match raw.as_str() {
                    "mantle" => CliClosureBackendChoice::Mantle,
                    "nix-copy" => CliClosureBackendChoice::NixCopy,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --closure-backend '{other}' (expected 'mantle' or 'nix-copy')"
                            ),
                        });
                    }
                });
            }
            "--mantle-bin" => {
                mantle_bin = Some(PathBuf::from(next_arg(args, &mut idx, "--mantle-bin")?));
            }
            "--mantle-peer" => {
                let peer = next_arg(args, &mut idx, "--mantle-peer")?;
                let _vk = parse_ed25519_public_key_hex(&peer, "--mantle-peer")?;
                mantle_peer = Some(peer);
            }
            "--nix-copy-from" => {
                let uri = next_arg(args, &mut idx, "--nix-copy-from")?;
                validate_nix_copy_source_uri(&uri).map_err(|err| {
                    IrohConvergeError::InvalidArgs {
                        reason: err.to_string(),
                    }
                })?;
                nix_copy_from = Some(uri);
            }
            "--profile-backend" => {
                let raw = next_arg(args, &mut idx, "--profile-backend")?;
                profile_backend_choice = match raw.as_str() {
                    "native" => CliProfileBackendChoice::Native,
                    "nix-env" => CliProfileBackendChoice::NixEnv,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --profile-backend '{other}' (expected 'native' or 'nix-env')"
                            ),
                        });
                    }
                };
            }
            "--profile-dir" => {
                profile_dir = PathBuf::from(next_arg(args, &mut idx, "--profile-dir")?);
            }
            "--profile-name" => {
                let name = next_arg(args, &mut idx, "--profile-name")?;
                validate_profile_name(&name).map_err(|err| IrohConvergeError::InvalidArgs {
                    reason: err.to_string(),
                })?;
                profile_name = name;
            }
            "--nix-env-bin" => {
                nix_env_bin = PathBuf::from(next_arg(args, &mut idx, "--nix-env-bin")?);
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected daemon argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    if secret_key_path.is_none() {
        return Err(IrohConvergeError::InvalidArgs {
            reason: "missing required --iroh-secret-key <path>".to_owned(),
        });
    }
    if quorum_policy == RaftQuorumPolicy::RequireRaftCommitIndex && raft_status_file.is_none() {
        return Err(IrohConvergeError::InvalidArgs {
            reason: "--quorum-policy require-raft-commit requires --raft-status-file <path> (or explicitly pass --quorum-policy peer-health-majority)".to_owned(),
        });
    }

    let has_mantle_flags = mantle_bin.is_some() || mantle_peer.is_some();
    let closure_fetch_backend = match closure_backend_choice {
        Some(CliClosureBackendChoice::Mantle) => {
            if nix_copy_from.is_some() {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: "cannot combine --closure-backend mantle with --nix-copy-from"
                        .to_owned(),
                });
            }
            Some(ClosureFetchBackend::MantleIrohMesh {
                mantle_bin: mantle_bin.unwrap_or_else(|| PathBuf::from("mantle-iroh-mesh")),
                fleet_config: fleet_path.clone(),
                peer_endpoint: mantle_peer,
            })
        }
        Some(CliClosureBackendChoice::NixCopy) => {
            if has_mantle_flags {
                return Err(IrohConvergeError::InvalidArgs {
                    reason:
                        "cannot combine --closure-backend nix-copy with --mantle-bin/--mantle-peer"
                            .to_owned(),
                });
            }
            let uri = nix_copy_from.ok_or_else(|| IrohConvergeError::InvalidArgs {
                reason: "--closure-backend nix-copy requires --nix-copy-from <uri>".to_owned(),
            })?;
            Some(ClosureFetchBackend::NixCopy { source_uri: uri })
        }
        None => {
            if has_mantle_flags && nix_copy_from.is_some() {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: "cannot combine --mantle-bin/--mantle-peer with --nix-copy-from"
                        .to_owned(),
                });
            }
            if has_mantle_flags {
                Some(ClosureFetchBackend::MantleIrohMesh {
                    mantle_bin: mantle_bin.unwrap_or_else(|| PathBuf::from("mantle-iroh-mesh")),
                    fleet_config: fleet_path.clone(),
                    peer_endpoint: mantle_peer,
                })
            } else {
                nix_copy_from.map(|source_uri| ClosureFetchBackend::NixCopy { source_uri })
            }
        }
    };
    if let Some(ref backend) = closure_fetch_backend {
        backend
            .validate()
            .map_err(|err| IrohConvergeError::InvalidArgs {
                reason: err.to_string(),
            })?;
    }

    let profile_switch_backend = match profile_backend_choice {
        CliProfileBackendChoice::Native => ProfileSwitchBackend::NativeAtomicSymlink {
            profile_dir,
            profile_name,
        },
        CliProfileBackendChoice::NixEnv => ProfileSwitchBackend::NixEnvProfile {
            nix_env_bin,
            profile_path: profile_dir.join(profile_name),
        },
    };
    profile_switch_backend
        .validate()
        .map_err(|err| IrohConvergeError::InvalidArgs {
            reason: err.to_string(),
        })?;

    if let Some(trust_file) = authority_keys_file {
        let trust_raw =
            read_bounded_utf8(&trust_file, MAX_VERIFY_RECEIPT_BYTES_U64).map_err(|err| {
                IrohConvergeError::InvalidConfig {
                    reason: err.to_string(),
                }
            })?;
        let parsed_keys = parse_authority_keys_content(&trust_raw)?;
        let cap =
            usize::try_from(MAX_AUTHORITY_KEYS).map_err(|_| IrohConvergeError::InvalidArgs {
                reason: "MAX_AUTHORITY_KEYS exceeds platform usize".to_owned(),
            })?;
        for key in parsed_keys {
            if extra_authority_keys.len() >= cap {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!("authority keys exceed maximum {MAX_AUTHORITY_KEYS}"),
                });
            }
            extra_authority_keys.push(key);
        }
    }

    let fleet = load_iroh_fleet_config(&fleet_path)?;
    let self_endpoint_id = fleet.resolve_self_endpoint_id()?;
    let effective_host = host_override.unwrap_or_else(|| fleet.host.clone());
    let mut config = ConvergeDaemonConfig::with_defaults(effective_host.clone(), fleet_path);
    config.iroh_secret_key_path = secret_key_path;
    config.trusted_authority_keys = extra_authority_keys;
    config.receipt_dir = receipt_dir.clone();
    config.watermark_path = watermark_path;
    config.raft_status_file = raft_status_file.clone();
    config.quorum_policy = quorum_policy;
    config.rollback_timer_secs = rollback_timer_secs;
    config.require_qemu_receipt = require_qemu_receipt;
    config.poll_interval_ms = poll_interval_ms;
    config.mesh_op_timeout_ms = mesh_op_timeout_ms;
    config.command_timeout_ms = command_timeout_ms;
    config.shutdown_timeout_ms = shutdown_timeout_ms;
    config.min_free_bytes = min_free_bytes_override.unwrap_or(fleet.min_free_bytes);
    config.max_ticks = max_ticks;
    config.relay_enabled = relay_enabled;
    config.bind_loopback_only = bind_loopback_only;
    config
        .validate()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: err.to_string(),
        })?;

    let readiness = ManifestFleetReadiness::from_fleet_config(
        &fleet,
        config.quorum_policy,
        config.max_telemetry_age_ms,
        config.max_future_skew_ms,
    )
    .map_err(|err| IrohConvergeError::InvalidConfig {
        reason: err.to_string(),
    })?;

    let host_port = SystemConvergeHostPort {
        host: effective_host,
        endpoint_id: self_endpoint_id,
        current_system_link: PathBuf::from("/run/current-system"),
        store_root: PathBuf::from(DEFAULT_NIX_STORE_DIR),
        closure_fetch_backend,
        profile_switch_backend,
        gc_lock_path,
        pending_switch_path,
        root_fs_path: PathBuf::from("/"),
        receipt_dir,
        raft_status_file,
        max_receipt_bytes: config.max_receipt_bytes,
        command_timeout_ms: config.command_timeout_ms,
        rollback_timer_secs: config.rollback_timer_secs,
    };

    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut sig_ids = Vec::with_capacity(2);
    for sig in [SIGINT, SIGTERM] {
        let sig_id = signal_hook::flag::register(sig, Arc::clone(&stop_flag)).map_err(|err| {
            IrohConvergeError::InvalidConfig {
                reason: format!("failed to register signal handler for signal {sig}: {err}"),
            }
        })?;
        sig_ids.push(sig_id);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: format!("failed to build tokio runtime: {err}"),
        })?;

    let run_result = runtime.block_on(async move {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let flag_ref = Arc::clone(&stop_flag);
        let _watcher = tokio::spawn(async move {
            loop {
                if flag_ref.load(Ordering::Relaxed) {
                    if let Err(err) = shutdown_tx.send(true) {
                        eprintln!(
                            "onixos-converged: shutdown channel already closed on signal: {err}"
                        );
                    }
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        });
        let clock = SystemConvergeClock;
        run_convergence_daemon(&config, &host_port, &clock, &readiness, &mut shutdown_rx).await
    });

    for sig_id in sig_ids {
        let _unregistered = signal_hook::low_level::unregister(sig_id);
    }

    let report = run_result.map_err(|err| IrohConvergeError::InvalidConfig {
        reason: err.to_string(),
    })?;

    serde_json::to_string_pretty(&report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "convergence daemon report".to_owned(),
        detail: err.to_string(),
    })
}

fn parse_daemon_u64(flag: &str, raw: &str) -> Result<u64, IrohConvergeError> {
    raw.parse::<u64>()
        .map_err(|_| IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' expects an unsigned integer, got '{raw}'"),
        })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use iroh::SecretKey;
    use kiln_adapter_iroh::{
        DESIRED_HOST_GENERATION_SCHEMA, DiskHealthStatus, compute_canonical_receipt_blake3,
        ed25519_public_key_hex_from_seed, ed25519_signing_key_from_iroh,
        sign_desired_generation_from_seed, sign_live_telemetry,
    };

    use super::*;
    use crate::ops_tools::common::test_helpers::ScopedTempDir;
    use crate::ops_tools::iroh_converge::parse_iroh_fleet_config;

    const CURRENT_GEN_PATH: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const TARGET_GEN_PATH: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    #[derive(Clone, Debug)]
    struct TestStaticReadiness {
        quorum: QuorumStatus,
        wave_gate: WaveGateStatus,
    }

    impl Default for TestStaticReadiness {
        fn default() -> Self {
            Self {
                quorum: QuorumStatus::Healthy,
                wave_gate: WaveGateStatus::Ready,
            }
        }
    }

    impl FleetReadinessPort for TestStaticReadiness {
        fn quorum_status(
            &self,
            _now_ms: u64,
            _verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        ) -> QuorumStatus {
            self.quorum
        }

        fn wave_gate_status(
            &self,
            _target_wave: u32,
            _now_ms: u64,
            _verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
            _verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
        ) -> WaveGateStatus {
            self.wave_gate
        }
    }

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn build_valid_qemu_receipt(
        host: &str,
        gen_blake3: &str,
        passed: bool,
    ) -> Result<VerifyJobResult, ConvergeDaemonError> {
        let mut obj = serde_json::json!({
            "schema": "onix.verify-host-boot-login.v1",
            "host": host,
            "generation_store_path": TARGET_GEN_PATH,
            "generation_blake3": gen_blake3,
            "gates": {
                "gate_1_kernel_boot": true,
                "gate_10_login_shell_closure": passed
            },
            "passed": passed
        });
        let raw_without = obj.to_string();
        let receipt_b3 = compute_canonical_receipt_blake3(&raw_without)?;
        if let Some(map) = obj.as_object_mut() {
            let _prev = map.insert(
                "receipt_blake3".to_owned(),
                serde_json::Value::String(receipt_b3.clone()),
            );
        }
        Ok(VerifyJobResult {
            passed,
            receipt_blake3: receipt_b3,
            generation_blake3: gen_blake3.to_owned(),
            receipt_json: obj.to_string(),
        })
    }

    #[derive(Debug)]
    struct FixedClock {
        now_ms: u64,
    }

    impl ConvergeClock for FixedClock {
        fn now_ms(&self) -> Result<u64, ConvergeDaemonError> {
            Ok(self.now_ms)
        }
    }

    #[derive(Debug)]
    struct MockHostState {
        current_gen_store_path: String,
        current_gen_blake3: String,
        disk_free_bytes: u64,
        disk_total_bytes: u64,
        fail_activate: bool,
        receipts: BTreeMap<String, VerifyJobResult>,
        fetched: Vec<(String, String)>,
        activated: Vec<(String, String)>,
        recorded_pending: Vec<PendingSwitchMarker>,
        pending_outcome: Option<PendingSwitchOutcome>,
        finalize_calls: u64,
    }

    #[derive(Debug)]
    struct MockConvergeHostPort {
        host: String,
        endpoint_id: String,
        reported_ms: u64,
        state: Mutex<MockHostState>,
    }

    impl MockConvergeHostPort {
        fn new(
            host: &str,
            endpoint_id: &str,
            current_gen_blake3: String,
            disk_free_bytes: u64,
            disk_total_bytes: u64,
            reported_ms: u64,
        ) -> Self {
            Self {
                host: host.to_owned(),
                endpoint_id: endpoint_id.to_owned(),
                reported_ms,
                state: Mutex::new(MockHostState {
                    current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                    current_gen_blake3,
                    disk_free_bytes,
                    disk_total_bytes,
                    fail_activate: false,
                    receipts: BTreeMap::new(),
                    fetched: Vec::new(),
                    activated: Vec::new(),
                    recorded_pending: Vec::new(),
                    pending_outcome: None,
                    finalize_calls: 0,
                }),
            }
        }

        fn set_current_gen_path(&self, path: String) -> Result<(), String> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            guard.current_gen_store_path = path;
            Ok(())
        }

        fn set_pending_outcome(&self, outcome: Option<PendingSwitchOutcome>) -> Result<(), String> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            guard.pending_outcome = outcome;
            Ok(())
        }

        fn finalize_calls(&self) -> Result<u64, String> {
            let guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            Ok(guard.finalize_calls)
        }

        fn recorded_pending_count(&self) -> Result<u64, String> {
            let guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            u64::try_from(guard.recorded_pending.len())
                .map_err(|_| "recorded pending count overflow".to_owned())
        }

        fn set_fail_activate(&self, should_fail: bool) -> Result<(), String> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            guard.fail_activate = should_fail;
            Ok(())
        }

        fn insert_receipt(
            &self,
            receipt_key: String,
            receipt: VerifyJobResult,
        ) -> Result<(), String> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            let _prev = guard.receipts.insert(receipt_key, receipt);
            Ok(())
        }

        fn counts(&self) -> Result<(u64, u64), String> {
            let guard = self
                .state
                .lock()
                .map_err(|_| "mock state mutex poisoned".to_owned())?;
            let fetched = u64::try_from(guard.fetched.len())
                .map_err(|_| "fetched count overflow".to_owned())?;
            let activated = u64::try_from(guard.activated.len())
                .map_err(|_| "activated count overflow".to_owned())?;
            Ok((fetched, activated))
        }
    }

    impl ConvergeHostPort for MockConvergeHostPort {
        fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError> {
            let guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "collect_live_telemetry".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            Ok(LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: self.host.clone(),
                endpoint_id: self.endpoint_id.clone(),
                current_gen_store_path: guard.current_gen_store_path.clone(),
                current_gen_blake3: guard.current_gen_blake3.clone(),
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: guard.disk_free_bytes,
                disk_total_bytes: guard.disk_total_bytes,
                failed_units: Vec::new(),
                raft_commit_index: Some(42),
                reported_ms: self.reported_ms,
            })
        }

        fn fetch_store_closure(
            &self,
            gen_store_path: &str,
            gen_blake3: &str,
        ) -> Result<(), ConvergeDaemonError> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "fetch_store_closure".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            if guard.fetched.len() < 64 {
                guard
                    .fetched
                    .push((gen_store_path.to_owned(), gen_blake3.to_owned()));
            }
            Ok(())
        }

        fn activate_generation(
            &self,
            gen_store_path: &str,
            gen_blake3: &str,
        ) -> Result<(), ConvergeDaemonError> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "activate_generation".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            if guard.fail_activate {
                return Err(ConvergeDaemonError::HostPort {
                    stage: "activate_generation".to_owned(),
                    detail: "simulated switch failure".to_owned(),
                });
            }
            if guard.activated.len() < 64 {
                guard
                    .activated
                    .push((gen_store_path.to_owned(), gen_blake3.to_owned()));
            }
            guard.current_gen_store_path = gen_store_path.to_owned();
            guard.current_gen_blake3 = gen_blake3.to_owned();
            Ok(())
        }

        fn record_pending_switch(
            &self,
            marker: &PendingSwitchMarker,
        ) -> Result<(), ConvergeDaemonError> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "record_pending_switch".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            if guard.recorded_pending.len() < 64 {
                guard.recorded_pending.push(marker.clone());
            }
            Ok(())
        }

        fn finalize_pending_switch_if_present(
            &self,
        ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "finalize_pending_switch_if_present".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            guard.finalize_calls = guard.finalize_calls.saturating_add(1);
            match &guard.pending_outcome {
                Some(PendingSwitchOutcome::StillSwitching { marker }) => {
                    Ok(Some(PendingSwitchOutcome::StillSwitching {
                        marker: marker.clone(),
                    }))
                }
                Some(_) => Ok(guard.pending_outcome.take()),
                None => Ok(None),
            }
        }

        fn load_qemu_receipt(
            &self,
            _gen_blake3: &str,
            receipt_blake3: &str,
        ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
            let guard = self
                .state
                .lock()
                .map_err(|_| ConvergeDaemonError::HostPort {
                    stage: "load_qemu_receipt".to_owned(),
                    detail: "mock state mutex poisoned".to_owned(),
                })?;
            Ok(guard.receipts.get(receipt_blake3).cloned())
        }
    }

    fn make_desired_envelope_with_issued(
        endpoint_id: &str,
        gen_blake3: &str,
        receipt_blake3: &str,
        authority_seed: &[u8; 32],
        issued_ms: u64,
        expires_ms: u64,
    ) -> Result<SignedEnvelope<DesiredHostGeneration>, ConvergeDaemonError> {
        let env = sign_desired_generation_from_seed(
            DesiredHostGeneration {
                schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: endpoint_id.to_owned(),
                config_rev: "rev-2026-12-19".to_owned(),
                generation_store_path: TARGET_GEN_PATH.to_owned(),
                generation_blake3: gen_blake3.to_owned(),
                receipt_blake3: receipt_blake3.to_owned(),
                rollout_wave: 1,
                issued_ms,
                expires_ms,
            },
            authority_seed,
        )?;
        Ok(env)
    }

    fn make_desired_envelope(
        endpoint_id: &str,
        gen_blake3: &str,
        receipt_blake3: &str,
        authority_seed: &[u8; 32],
        now_ms: u64,
    ) -> Result<SignedEnvelope<DesiredHostGeneration>, ConvergeDaemonError> {
        make_desired_envelope_with_issued(
            endpoint_id,
            gen_blake3,
            receipt_blake3,
            authority_seed,
            now_ms.saturating_sub(2_000),
            now_ms.saturating_add(120_000),
        )
    }

    fn make_signed_live(
        host_secret: &SecretKey,
        gen_blake3: String,
        disk_free_bytes: u64,
        disk_total_bytes: u64,
        reported_ms: u64,
    ) -> Result<SignedEnvelope<LiveHostTelemetry>, ConvergeDaemonError> {
        let signing_key = ed25519_signing_key_from_iroh(host_secret);
        let endpoint_id = host_secret.public().to_string();
        let env = sign_live_telemetry(
            LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id,
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3: gen_blake3,
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes,
                disk_total_bytes,
                failed_units: Vec::new(),
                raft_commit_index: Some(99),
                reported_ms,
            },
            &signing_key,
        )?;
        Ok(env)
    }

    fn daemon_config_for_test(max_ticks: u64) -> ConvergeDaemonConfig {
        let mut cfg = ConvergeDaemonConfig::with_defaults(
            "aspen1".to_owned(),
            PathBuf::from("/etc/kiln/iroh-fleet.json"),
        );
        cfg.poll_interval_ms = 25;
        cfg.mesh_op_timeout_ms = 5_000;
        cfg.shutdown_timeout_ms = 5_000;
        cfg.require_qemu_receipt = true;
        cfg.bind_loopback_only = true;
        cfg.relay_enabled = false;
        cfg.max_ticks = Some(max_ticks);
        cfg
    }

    #[test]
    fn reconcile_tick_happy_path_and_fail_closed_receipt_and_enospc_gates()
    -> Result<(), ConvergeDaemonError> {
        let auth_seed = [31u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let host_secret = SecretKey::from_bytes(&[32u8; 32]);
        let host_id = host_secret.public().to_string();
        let now_ms = 1_760_000_000_000u64;
        let gib = DEFAULT_MIN_FREE_BYTES;

        let target_gen_b3 = hash_of("target-gen-v10");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
        let desired = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        let live_ok = make_signed_live(
            &host_secret,
            hash_of("old-gen-v9"),
            40 * gib,
            100 * gib,
            now_ms,
        )?;
        let port = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen-v9"),
            40 * gib,
            100 * gib,
            now_ms,
        );

        // 1. Missing QEMU receipt fails closed (0 fetches, 0 activations).
        let missing_res = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 1,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: None,
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        );
        assert!(matches!(
            missing_res,
            Err(ConvergeDaemonError::MissingQemuReceipt { .. })
        ));
        assert_eq!(port.counts().ok(), Some((0, 0)));

        // 2. Spoofed / tampered receipt JSON fails closed with ReceiptBlake3Mismatch.
        let mut tampered_receipt = valid_receipt.clone();
        tampered_receipt.receipt_json = tampered_receipt
            .receipt_json
            .replace("gate_1_kernel_boot", "gate_1_tampered");
        let tampered_res = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 2,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: Some(&tampered_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        );
        assert!(matches!(
            tampered_res,
            Err(ConvergeDaemonError::VerifyReceipt(
                VerifyDispatchError::ReceiptBlake3Mismatch { .. }
            ))
        ));
        assert_eq!(port.counts().ok(), Some((0, 0)));

        // 3. Receipt with passed == false fails closed even when receipt_blake3 matches.
        let failed_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, false)?;
        let desired_failed = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &failed_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        let failed_res = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 3,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired_failed,
                live: &live_ok,
                qemu_receipt: Some(&failed_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        );
        assert!(matches!(
            failed_res,
            Err(ConvergeDaemonError::ReceiptNotPassed { .. })
        ));
        assert_eq!(port.counts().ok(), Some((0, 0)));

        // 4. ENOSPC disk headroom (92% used) blocks without fetching or activating.
        let live_enospc = make_signed_live(
            &host_secret,
            hash_of("old-gen-v9"),
            8 * gib,
            100 * gib,
            now_ms,
        )?;
        let blocked = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 4,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_enospc,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        )?;
        assert_eq!(
            blocked.disk_health.status,
            DiskHealthStatus::CriticalEnospcRisk
        );
        assert!(!blocked.fetched_closure);
        assert!(!blocked.activated_generation);
        assert!(matches!(
            blocked.status,
            ConvergeTickStatus::Blocked {
                reason: ConvergenceBlockReason::DiskHeadroomInsufficient { used_pct: 92, .. }
            }
        ));
        assert_eq!(port.counts().ok(), Some((0, 0)));

        // 5. Same store path is AlreadyConverged even if generation hash differs (no re-switch loop).
        let live_same_path = sign_live_telemetry(
            LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: host_id.clone(),
                current_gen_store_path: TARGET_GEN_PATH.to_owned(),
                current_gen_blake3: hash_of("different-hash-convention"),
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: 40 * gib,
                disk_total_bytes: 100 * gib,
                failed_units: Vec::new(),
                raft_commit_index: Some(99),
                reported_ms: now_ms,
            },
            &ed25519_signing_key_from_iroh(&host_secret),
        )?;
        let same_path_outcome = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 5,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_same_path,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        )?;
        assert_eq!(
            same_path_outcome.status,
            ConvergeTickStatus::AlreadyConverged
        );
        assert_eq!(port.counts().ok(), Some((0, 0)));

        // 6. Happy path with healthy disk + verified QEMU Gate 1-10 receipt -> Applied!
        let applied = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 6,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        )?;
        assert!(applied.receipt_verified);
        assert!(applied.fetched_closure);
        assert!(applied.activated_generation);
        assert_eq!(
            applied.status,
            ConvergeTickStatus::Applied {
                generation_store_path: TARGET_GEN_PATH.to_owned(),
                generation_blake3: target_gen_b3,
                receipt_blake3: valid_receipt.receipt_blake3,
            }
        );
        assert_eq!(port.counts().ok(), Some((1, 1)));
        assert_eq!(port.recorded_pending_count().ok(), Some(1));
        Ok(())
    }

    #[test]
    fn manifest_fleet_readiness_enforces_raft_quorum_majority_and_wave_gating()
    -> Result<(), ConvergeDaemonError> {
        let k1 = SecretKey::from_bytes(&[91u8; 32]);
        let k2 = SecretKey::from_bytes(&[92u8; 32]);
        let k3 = SecretKey::from_bytes(&[93u8; 32]);
        let e1 = k1.public().to_string();
        let e2 = k2.public().to_string();
        let e3 = k3.public().to_string();
        let auth_seed = [94u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let now_ms = 1_760_000_500_000u64;
        let gib = DEFAULT_MIN_FREE_BYTES;

        let manifest_json = serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "host": "aspen2",
            "trusted_authority_keys": [auth_pub],
            "peers": [
                { "host": "aspen1", "endpoint_id": e1, "raft_voter": true, "rollout_wave": 0 },
                { "host": "aspen2", "endpoint_id": e2, "raft_voter": true, "rollout_wave": 1 },
                { "host": "aspen3", "endpoint_id": e3, "raft_voter": true, "rollout_wave": 2 }
            ]
        })
        .to_string();
        let fleet = parse_iroh_fleet_config(&manifest_json).map_err(|err| {
            ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            }
        })?;
        let readiness_strict = ManifestFleetReadiness::from_fleet_config(
            &fleet,
            RaftQuorumPolicy::RequireRaftCommitIndex,
            DEFAULT_MAX_TELEMETRY_AGE_MS,
            DEFAULT_MAX_FUTURE_SKEW_MS,
        )?;
        let readiness_health_only = ManifestFleetReadiness::from_fleet_config(
            &fleet,
            RaftQuorumPolicy::PeerHealthMajorityOnly,
            DEFAULT_MAX_TELEMETRY_AGE_MS,
            DEFAULT_MAX_FUTURE_SKEW_MS,
        )?;

        let mut live_map = BTreeMap::new();
        let desired_empty = BTreeMap::new();
        // 0/3 voters -> Unhealthy.
        assert_eq!(
            readiness_strict.quorum_status(now_ms, &live_map),
            QuorumStatus::Unhealthy
        );
        // Wave 1 blocked because wave-0 peer aspen1 has no live telemetry.
        assert_eq!(
            readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_empty),
            WaveGateStatus::EarlierWavesPending
        );

        let live1 = make_signed_live(&k1, hash_of("g1"), 50 * gib, 100 * gib, now_ms)?;
        let _prev = live_map.insert(e1.clone(), live1);
        // 1/3 voters -> still Unhealthy (not a strict majority).
        assert_eq!(
            readiness_strict.quorum_status(now_ms, &live_map),
            QuorumStatus::Unhealthy
        );

        let live2 = make_signed_live(&k2, hash_of("g1"), 50 * gib, 100 * gib, now_ms)?;
        let _prev = live_map.insert(e2.clone(), live2);
        // 2/3 voters healthy with commit index -> Healthy!
        assert_eq!(
            readiness_strict.quorum_status(now_ms, &live_map),
            QuorumStatus::Healthy
        );
        // Earlier-wave peer aspen1 with NO verified_desired entry fails closed (EarlierWavesPending)!
        assert_eq!(
            readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_empty),
            WaveGateStatus::EarlierWavesPending
        );

        // When wave-0 peer aspen1 has a verified_desired matching its live gen -> Wave 1 Ready!
        let mut desired_converged = BTreeMap::new();
        let d1_same =
            make_desired_envelope(&e1, &hash_of("g1"), &hash_of("r1"), &auth_seed, now_ms)?;
        let _prev = desired_converged.insert(e1.clone(), d1_same);
        assert_eq!(
            readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_converged),
            WaveGateStatus::Ready
        );

        // If wave-0 peer aspen1 has a newer desired generation not yet converged -> Wave 1 Pending!
        let mut desired_pending = BTreeMap::new();
        let d1 =
            make_desired_envelope(&e1, &hash_of("g2-new"), &hash_of("r2"), &auth_seed, now_ms)?;
        let _prev = desired_pending.insert(e1.clone(), d1);
        assert_eq!(
            readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_pending),
            WaveGateStatus::EarlierWavesPending
        );

        // Feed SystemConvergeHostPort-shaped telemetry (raft_commit_index: None and failed_units parsed
        // from systemctl --failed) into both quorum policies!
        let mut no_raft_live = BTreeMap::new();
        let sys_live1 = sign_live_telemetry(
            LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: e1.clone(),
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: 50 * gib,
                disk_total_bytes: 100 * gib,
                failed_units: parse_systemctl_failed_units(""),
                raft_commit_index: None,
                reported_ms: now_ms,
            },
            &ed25519_signing_key_from_iroh(&k1),
        )?;
        let sys_live2 = sign_live_telemetry(
            LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "aspen2".to_owned(),
                endpoint_id: e2.clone(),
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: 50 * gib,
                disk_total_bytes: 100 * gib,
                failed_units: parse_systemctl_failed_units(""),
                raft_commit_index: None,
                reported_ms: now_ms,
            },
            &ed25519_signing_key_from_iroh(&k2),
        )?;
        let _p1 = no_raft_live.insert(e1, sys_live1);
        let _p2 = no_raft_live.insert(e2.clone(), sys_live2);
        // RequireRaftCommitIndex blocks when raft_commit_index is None; PeerHealthMajorityOnly passes!
        assert_eq!(
            readiness_strict.quorum_status(now_ms, &no_raft_live),
            QuorumStatus::Unhealthy
        );
        assert_eq!(
            readiness_health_only.quorum_status(now_ms, &no_raft_live),
            QuorumStatus::Healthy
        );

        // If a voter reports a failed unit via systemctl --failed, even PeerHealthMajorityOnly drops quorum!
        let parsed_failed = parse_systemctl_failed_units(
            "onixos-boot-bless.service loaded failed failed OnixOS Boot Blessing\n",
        );
        assert_eq!(parsed_failed, vec!["onixos-boot-bless.service".to_owned()]);
        let unhealthy_live2 = sign_live_telemetry(
            LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "aspen2".to_owned(),
                endpoint_id: e2.clone(),
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: 50 * gib,
                disk_total_bytes: 100 * gib,
                failed_units: parsed_failed,
                raft_commit_index: Some(100),
                reported_ms: now_ms,
            },
            &ed25519_signing_key_from_iroh(&k2),
        )?;
        let _p3 = no_raft_live.insert(e2, unhealthy_live2);
        assert_eq!(
            readiness_health_only.quorum_status(now_ms, &no_raft_live),
            QuorumStatus::Unhealthy
        );
        Ok(())
    }

    #[test]
    fn system_port_gc_lock_receipt_loader_watermark_and_cli_validation_fail_closed()
    -> Result<(), ConvergeDaemonError> {
        let dir = ScopedTempDir::new("kiln-converged-sysport", "unit").map_err(|detail| {
            ConvergeDaemonError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;

        // 1. Exclusive GC lock mutual exclusion.
        let lock_path = dir.path.join("onix-gc.lock");
        let guard1 = ConvergenceLockGuard::acquire_exclusive(&lock_path)?;
        assert!(matches!(
            ConvergenceLockGuard::acquire_exclusive(&lock_path),
            Err(ConvergeDaemonError::HostPort { .. })
        ));
        drop(guard1);
        let guard2 = ConvergenceLockGuard::acquire_exclusive(&lock_path)?;
        drop(guard2);

        // 2. Watermark atomic persistence, reload, and corrupt/zero rejection.
        let wm_path = dir.path.join("watermark.json");
        assert_eq!(load_persisted_watermark(&wm_path)?, None);
        save_persisted_watermark(&wm_path, 1_760_000_001_000)?;
        assert_eq!(load_persisted_watermark(&wm_path)?, Some(1_760_000_001_000));
        let bad_wm = dir.path.join("bad-wm.json");
        fs::write(&bad_wm, "{corrupt").map_err(|err| ConvergeDaemonError::Io {
            path: bad_wm.display().to_string(),
            detail: err.to_string(),
        })?;
        assert!(matches!(
            load_persisted_watermark(&bad_wm),
            Err(ConvergeDaemonError::InvalidJson { .. })
        ));

        // 3. SystemConvergeHostPort::load_qemu_receipt (valid, missing, oversized, bad hex).
        let receipt_dir = dir.path.join("receipts");
        fs::create_dir_all(&receipt_dir).map_err(|err| ConvergeDaemonError::Io {
            path: receipt_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let gen_b3 = hash_of("sysport-gen");
        let receipt = build_valid_qemu_receipt("aspen1", &gen_b3, true)?;
        let receipt_file = receipt_dir.join(format!("{}.json", receipt.receipt_blake3));
        let receipt_json =
            serde_json::to_string(&receipt).map_err(|err| ConvergeDaemonError::InvalidJson {
                context: "receipt".to_owned(),
                detail: err.to_string(),
            })?;
        fs::write(&receipt_file, &receipt_json).map_err(|err| ConvergeDaemonError::Io {
            path: receipt_file.display().to_string(),
            detail: err.to_string(),
        })?;

        let raft_file = dir.path.join("raft-status.json");
        fs::write(&raft_file, r#"{"raft_commit_index": 777}"#).map_err(|err| {
            ConvergeDaemonError::Io {
                path: raft_file.display().to_string(),
                detail: err.to_string(),
            }
        })?;
        assert_eq!(load_local_raft_commit_index(&raft_file)?, Some(777));

        let pending_path = dir.path.join("pending-switch.json");
        assert_eq!(load_pending_switch_marker(&pending_path)?, None);
        let marker = PendingSwitchMarker {
            target_gen_store_path: TARGET_GEN_PATH.to_owned(),
            generation_blake3: gen_b3.clone(),
            prev_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            switch_unit: "onixos-converged-switch-test".to_owned(),
            issued_ms: 1_760_000_002_000,
        };
        save_pending_switch_marker(&pending_path, &marker)?;
        assert_eq!(load_pending_switch_marker(&pending_path)?, Some(marker));
        clear_pending_switch_marker(&pending_path)?;
        assert_eq!(load_pending_switch_marker(&pending_path)?, None);
        let bad_pending = dir.path.join("bad-pending.json");
        fs::write(&bad_pending, "{corrupt").map_err(|err| ConvergeDaemonError::Io {
            path: bad_pending.display().to_string(),
            detail: err.to_string(),
        })?;
        assert!(matches!(
            load_pending_switch_marker(&bad_pending),
            Err(ConvergeDaemonError::InvalidJson { .. })
        ));

        let port = SystemConvergeHostPort {
            host: "aspen1".to_owned(),
            endpoint_id: ed25519_public_key_hex_from_seed(&[1u8; 32]),
            current_system_link: dir.path.join("current-system"),
            store_root: dir.path.join("nix-store"),
            closure_fetch_backend: None,
            profile_switch_backend: ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir: dir.path.join("profiles"),
                profile_name: "system".to_owned(),
            },
            gc_lock_path: lock_path,
            pending_switch_path: pending_path,
            root_fs_path: dir.path.clone(),
            receipt_dir: Some(receipt_dir.clone()),
            raft_status_file: Some(raft_file),
            max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            command_timeout_ms: 5_000,
            rollback_timer_secs: DEFAULT_ROLLBACK_TIMER_SECS,
        };
        assert_eq!(
            port.load_qemu_receipt(&gen_b3, &receipt.receipt_blake3)?,
            Some(receipt)
        );
        assert_eq!(port.load_qemu_receipt(&gen_b3, &hash_of("missing"))?, None);
        assert!(matches!(
            port.load_qemu_receipt(&gen_b3, "../escape"),
            Err(ConvergeDaemonError::FleetState(
                FleetStateError::InvalidDigest { .. }
            ))
        ));

        // 4. CLI validation: missing --iroh-secret-key, require-raft-commit without --raft-status-file,
        // and leading '-' --nix-copy-from fail closed.
        assert!(run_daemon_from_args(&["--max-ticks".to_owned(), "1".to_owned()]).is_err());
        assert!(
            run_daemon_from_args(&[
                "--iroh-secret-key".to_owned(),
                dir.path.join("k").display().to_string(),
                "--quorum-policy".to_owned(),
                "require-raft-commit".to_owned(),
            ])
            .is_err()
        );
        assert!(
            run_daemon_from_args(&[
                "--iroh-secret-key".to_owned(),
                dir.path.join("k").display().to_string(),
                "--nix-copy-from".to_owned(),
                "--evil-flag".to_owned(),
            ])
            .is_err()
        );
        assert!(validate_nix_copy_source_uri("-bad").is_err());
        assert!(validate_nix_copy_source_uri("https://cache.nixos.org").is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_daemon_rejects_mismatched_key_untrusted_authority_replay_and_failed_activation()
    -> Result<(), ConvergeDaemonError> {
        let dir = ScopedTempDir::new("kiln-converged-replay", "loopback").map_err(|detail| {
            ConvergeDaemonError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let auth_seed = [41u8; 32];
        let rogue_auth_seed = [42u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub.clone());

        // A. Startup key mismatch fails closed in run_convergence_daemon.
        let expected_key = SecretKey::generate();
        let wrong_key = SecretKey::generate();
        let wrong_key_path = dir.path.join("wrong.key");
        fs::write(&wrong_key_path, wrong_key.to_bytes()).map_err(|err| {
            ConvergeDaemonError::Io {
                path: wrong_key_path.display().to_string(),
                detail: err.to_string(),
            }
        })?;
        let fleet_path = dir.path.join("fleet.json");
        let fleet_json = serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "host": "aspen1",
            "trusted_authority_keys": [auth_pub],
            "peers": [
                {
                    "host": "aspen1",
                    "endpoint_id": expected_key.public().to_string(),
                    "raft_voter": true,
                    "rollout_wave": 0
                }
            ]
        })
        .to_string();
        fs::write(&fleet_path, fleet_json).map_err(|err| ConvergeDaemonError::Io {
            path: fleet_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let mut mismatch_cfg = ConvergeDaemonConfig::with_defaults("aspen1".to_owned(), fleet_path);
        mismatch_cfg.iroh_secret_key_path = Some(wrong_key_path);
        mismatch_cfg.max_ticks = Some(1);
        let dummy_port = MockConvergeHostPort::new(
            "aspen1",
            &expected_key.public().to_string(),
            hash_of("g0"),
            50 * DEFAULT_MIN_FREE_BYTES,
            100 * DEFAULT_MIN_FREE_BYTES,
            1_760_000_600_000,
        );
        let (_tx0, mut rx0) = watch::channel(false);
        assert!(matches!(
            run_convergence_daemon(
                &mismatch_cfg,
                &dummy_port,
                &FixedClock {
                    now_ms: 1_760_000_600_000,
                },
                &TestStaticReadiness::default(),
                &mut rx0,
            )
            .await,
            Err(ConvergeDaemonError::FleetState(
                FleetStateError::SignerEndpointMismatch { .. }
            ))
        ));

        // B. Untrusted authority, activation failure (watermark NOT advanced), and persisted replay rejection.
        let coord_key = SecretKey::generate();
        let host_key = SecretKey::generate();
        let mut allowed = BTreeSet::new();
        let _ins = allowed.insert(coord_key.public());
        let _ins = allowed.insert(host_key.public());
        let topic = default_fleet_state_topic_id();

        let coord_mesh = FleetStateMesh::bind_with_secret_key(
            coord_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
            &[],
        )
        .await?;
        let host_mesh = FleetStateMesh::bind_with_secret_key(
            host_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
            &[coord_mesh.endpoint_addr()],
        )
        .await?;

        let now_ms = 1_760_000_600_000u64;
        let host_id = host_mesh.endpoint_id_hex();
        let target_gen = hash_of("wm-target-gen");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen, true)?;

        // Untrusted authority desired generation is rejected by publish_desired_generation.
        let rogue_desired = make_desired_envelope(
            &host_id,
            &target_gen,
            &valid_receipt.receipt_blake3,
            &rogue_auth_seed,
            now_ms,
        )?;
        assert!(matches!(
            coord_mesh
                .publish_desired_generation(&rogue_desired, now_ms)
                .await,
            Err(FleetStateError::UntrustedAuthority { .. })
        ));

        // Publish valid desired generation with issued_ms = now_ms - 5000.
        let issued_v1 = now_ms.saturating_sub(5_000);
        let desired_v1 = make_desired_envelope_with_issued(
            &host_id,
            &target_gen,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            issued_v1,
            now_ms.saturating_add(120_000),
        )?;
        coord_mesh
            .publish_desired_generation(&desired_v1, now_ms)
            .await?;
        timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(m) = host_mesh.verified_desired_generations_at(now_ms).await
                    && m.contains_key(&host_id)
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| ConvergeDaemonError::Timeout {
            operation: "wait_desired_wm".to_owned(),
            timeout_ms: 5_000,
        })?;

        let wm_path = dir.path.join("daemon-watermark.json");
        let mut cfg = daemon_config_for_test(3);
        cfg.watermark_path = Some(wm_path.clone());

        // Activation failure must NOT advance applied_count or persist watermark,
        // AND must quarantine (issued_ms, gen) so ticks 2 & 3 do NOT retry-storm!
        let port = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            50 * DEFAULT_MIN_FREE_BYTES,
            100 * DEFAULT_MIN_FREE_BYTES,
            now_ms,
        );
        port.insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt.clone())
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        port.set_fail_activate(true)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;

        let (_tx1, mut rx1) = watch::channel(false);
        let fail_report = run_convergence_daemon_on_mesh(
            &host_mesh,
            &cfg,
            &trusted,
            &port,
            &FixedClock { now_ms },
            &TestStaticReadiness::default(),
            &mut rx1,
        )
        .await?;
        assert_eq!(fail_report.applied_count, 0);
        assert_eq!(fail_report.rejected_tick_count, 1);
        assert_eq!(fail_report.quarantined_count, 2);
        assert_eq!(port.counts().ok(), Some((1, 0)));
        assert_eq!(load_persisted_watermark(&wm_path)?, None);

        // Now persist a newer watermark (issued_v1 + 1000) simulating a restarted daemon
        // receiving an older unexpired envelope -> replay/downgrade must be rejected!
        cfg.max_ticks = Some(1);
        save_persisted_watermark(&wm_path, issued_v1.saturating_add(1_000))?;
        port.set_fail_activate(false)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        let (_tx2, mut rx2) = watch::channel(false);
        let replay_report = run_convergence_daemon_on_mesh(
            &host_mesh,
            &cfg,
            &trusted,
            &port,
            &FixedClock { now_ms },
            &TestStaticReadiness::default(),
            &mut rx2,
        )
        .await?;
        assert_eq!(replay_report.applied_count, 0);
        assert_eq!(replay_report.rejected_tick_count, 1);
        assert!(
            replay_report
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("watermark"))
        );

        host_mesh.shutdown().await?;
        coord_mesh.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_two_node_iroh_happy_path_convergence_and_receipt_verification()
    -> Result<(), ConvergeDaemonError> {
        let auth_seed = [51u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let coord_key = SecretKey::generate();
        let host_key = SecretKey::generate();
        let mut allowed = BTreeSet::new();
        let _ins = allowed.insert(coord_key.public());
        let _ins = allowed.insert(host_key.public());

        let topic = default_fleet_state_topic_id();
        let coord_mesh = FleetStateMesh::bind_with_secret_key(
            coord_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
            &[],
        )
        .await?;
        let host_mesh = FleetStateMesh::bind_with_secret_key(
            host_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
            &[coord_mesh.endpoint_addr()],
        )
        .await?;

        let now_ms = 1_760_000_100_000u64;
        let host_id = host_mesh.endpoint_id_hex();
        let target_gen_b3 = hash_of("loopback-target-gen");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
        let desired = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        coord_mesh
            .publish_desired_generation(&desired, now_ms)
            .await?;

        let gib = DEFAULT_MIN_FREE_BYTES;
        let port = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("loopback-old-gen"),
            50 * gib,
            100 * gib,
            now_ms,
        );
        port.insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;

        let clock = FixedClock { now_ms };
        let readiness = TestStaticReadiness::default();
        let config = daemon_config_for_test(40);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let daemon_handle = tokio::spawn({
            let coord_ref_host_id = host_id.clone();
            async move {
                let wait_outcome = timeout(Duration::from_secs(5), async {
                    loop {
                        if let Ok(live_map) = coord_mesh.verified_live_telemetry().await
                            && let Some(env) = live_map.get(&coord_ref_host_id)
                            && env.payload.current_gen_blake3 == target_gen_b3
                        {
                            if shutdown_tx.send(true).is_err() {
                                return false;
                            }
                            return true;
                        }
                        sleep(Duration::from_millis(25)).await;
                    }
                })
                .await;
                (coord_mesh, wait_outcome.is_ok())
            }
        });

        let report = run_convergence_daemon_on_mesh(
            &host_mesh,
            &config,
            &trusted,
            &port,
            &clock,
            &readiness,
            &mut shutdown_rx,
        )
        .await?;

        let (coord_mesh, observed_convergence) =
            daemon_handle
                .await
                .map_err(|err| ConvergeDaemonError::Mesh {
                    detail: format!("coordinator task failed: {err}"),
                })?;
        assert!(observed_convergence);
        let replicated_live = coord_mesh.verified_live_telemetry().await?;

        assert_eq!(report.applied_count, 1);
        assert_eq!(report.rejected_tick_count, 0);
        assert_eq!(port.counts().ok(), Some((1, 1)));
        assert!(replicated_live.contains_key(&host_id));

        host_mesh.shutdown().await?;
        coord_mesh.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_two_node_iroh_fail_closed_on_missing_and_spoofed_receipt()
    -> Result<(), ConvergeDaemonError> {
        let auth_seed = [61u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let coord_key = SecretKey::generate();
        let host_key = SecretKey::generate();
        let mut allowed = BTreeSet::new();
        let _ins = allowed.insert(coord_key.public());
        let _ins = allowed.insert(host_key.public());

        let topic = default_fleet_state_topic_id();
        let coord_mesh = FleetStateMesh::bind_with_secret_key(
            coord_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
            &[],
        )
        .await?;
        let host_mesh = FleetStateMesh::bind_with_secret_key(
            host_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
            &[coord_mesh.endpoint_addr()],
        )
        .await?;

        let now_ms = 1_760_000_200_000u64;
        let host_id = host_mesh.endpoint_id_hex();
        let target_gen_b3 = hash_of("spoof-target-gen");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
        let desired = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        coord_mesh
            .publish_desired_generation(&desired, now_ms)
            .await?;

        timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(map) = host_mesh.verified_desired_generations_at(now_ms).await
                    && map.contains_key(&host_id)
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| ConvergeDaemonError::Timeout {
            operation: "wait_for_desired_replication".to_owned(),
            timeout_ms: 5_000,
        })?;

        let gib = DEFAULT_MIN_FREE_BYTES;
        let clock = FixedClock { now_ms };
        let readiness = TestStaticReadiness::default();
        let config = daemon_config_for_test(2);

        // Case A: Missing receipt fails closed.
        let port_missing = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            50 * gib,
            100 * gib,
            now_ms,
        );
        let (_tx1, mut rx1) = watch::channel(false);
        let report_missing = run_convergence_daemon_on_mesh(
            &host_mesh,
            &config,
            &trusted,
            &port_missing,
            &clock,
            &readiness,
            &mut rx1,
        )
        .await?;
        assert_eq!(report_missing.applied_count, 0);
        assert_eq!(report_missing.rejected_tick_count, 2);
        assert_eq!(port_missing.counts().ok(), Some((0, 0)));

        // Case B: Spoofed receipt JSON fails closed.
        let port_spoofed = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            50 * gib,
            100 * gib,
            now_ms,
        );
        let mut spoofed = valid_receipt.clone();
        spoofed.receipt_json = spoofed.receipt_json.replace("aspen1", "spoofed-host");
        port_spoofed
            .insert_receipt(valid_receipt.receipt_blake3.clone(), spoofed)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        let (_tx2, mut rx2) = watch::channel(false);
        let report_spoofed = run_convergence_daemon_on_mesh(
            &host_mesh,
            &config,
            &trusted,
            &port_spoofed,
            &clock,
            &readiness,
            &mut rx2,
        )
        .await?;
        assert_eq!(report_spoofed.applied_count, 0);
        assert_eq!(report_spoofed.rejected_tick_count, 2);
        assert_eq!(port_spoofed.counts().ok(), Some((0, 0)));

        host_mesh.shutdown().await?;
        coord_mesh.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_two_node_iroh_fail_closed_on_enospc_and_unallowlisted_peer()
    -> Result<(), ConvergeDaemonError> {
        let auth_seed = [71u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let coord_key = SecretKey::generate();
        let host_key = SecretKey::generate();
        let rogue_key = SecretKey::generate();

        let mut allowed_ab = BTreeSet::new();
        let _ins = allowed_ab.insert(coord_key.public());
        let _ins = allowed_ab.insert(host_key.public());

        let topic = default_fleet_state_topic_id();
        let coord_mesh = FleetStateMesh::bind_with_secret_key(
            coord_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab.clone()),
            &[],
        )
        .await?;
        let host_mesh = FleetStateMesh::bind_with_secret_key(
            host_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab),
            &[coord_mesh.endpoint_addr()],
        )
        .await?;

        // Rogue peer bootstraps directly to host_mesh (host_mesh does NOT allow rogue_key).
        let mut allowed_rogue = BTreeSet::new();
        let _ins = allowed_rogue.insert(host_mesh.endpoint_id());
        let _ins = allowed_rogue.insert(rogue_key.public());
        let rogue_mesh = FleetStateMesh::bind_with_secret_key(
            rogue_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_rogue),
            &[host_mesh.endpoint_addr()],
        )
        .await?;

        // Host mesh explicitly rejects joining unallowlisted peer.
        assert!(matches!(
            host_mesh.join_peer(rogue_mesh.endpoint_addr()).await,
            Err(FleetStateError::PeerNotAllowlisted { .. })
        ));

        let now_ms = 1_760_000_300_000u64;
        let host_id = host_mesh.endpoint_id_hex();
        let rogue_id = rogue_mesh.endpoint_id_hex();
        let target_gen_b3 = hash_of("enospc-target-gen");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
        let desired = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        coord_mesh
            .publish_desired_generation(&desired, now_ms)
            .await?;

        let gib = DEFAULT_MIN_FREE_BYTES;
        let _rogue_env = rogue_mesh
            .publish_live_telemetry(LiveHostTelemetry {
                schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                host: "rogue".to_owned(),
                endpoint_id: rogue_id.clone(),
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3: hash_of("rogue-gen"),
                running_pid_exe_hashes: BTreeMap::new(),
                disk_free_bytes: 50 * gib,
                disk_total_bytes: 100 * gib,
                failed_units: Vec::new(),
                raft_commit_index: None,
                reported_ms: now_ms,
            })
            .await?;

        timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(map) = host_mesh.verified_desired_generations_at(now_ms).await
                    && map.contains_key(&host_id)
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| ConvergeDaemonError::Timeout {
            operation: "wait_for_enospc_desired".to_owned(),
            timeout_ms: 5_000,
        })?;

        let port_enospc = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            7 * gib,
            100 * gib,
            now_ms,
        );
        port_enospc
            .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;

        let clock = FixedClock { now_ms };
        let readiness = TestStaticReadiness::default();
        let config = daemon_config_for_test(2);
        let (_tx, mut rx) = watch::channel(false);

        let report = run_convergence_daemon_on_mesh(
            &host_mesh,
            &config,
            &trusted,
            &port_enospc,
            &clock,
            &readiness,
            &mut rx,
        )
        .await?;

        assert_eq!(report.applied_count, 0);
        assert_eq!(report.blocked_count, 2);
        assert_eq!(port_enospc.counts().ok(), Some((0, 0)));

        let host_live_view = host_mesh.verified_live_telemetry().await?;
        let coord_live_view = coord_mesh.verified_live_telemetry().await?;
        assert!(!host_live_view.contains_key(&rogue_id));
        assert!(!coord_live_view.contains_key(&rogue_id));

        rogue_mesh.shutdown().await?;
        host_mesh.shutdown().await?;
        coord_mesh.shutdown().await?;
        Ok(())
    }

    #[test]
    fn reconcile_tick_rejects_mismatched_receipt_or_gen_and_defers_on_quorum_and_wave()
    -> Result<(), ConvergeDaemonError> {
        let auth_seed = [81u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let host_secret = SecretKey::from_bytes(&[82u8; 32]);
        let host_id = host_secret.public().to_string();
        let now_ms = 1_760_000_400_000u64;
        let gib = DEFAULT_MIN_FREE_BYTES;

        let target_gen_b3 = hash_of("gen-a");
        let other_gen_b3 = hash_of("gen-b");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
        let other_gen_receipt = build_valid_qemu_receipt("aspen1", &other_gen_b3, true)?;
        let desired = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            now_ms,
        )?;
        let live_ok = make_signed_live(
            &host_secret,
            hash_of("old-gen"),
            40 * gib,
            100 * gib,
            now_ms,
        )?;
        let port = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            40 * gib,
            100 * gib,
            now_ms,
        );

        let wrong_gen_res = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 1,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: Some(&other_gen_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        );
        assert!(matches!(
            wrong_gen_res,
            Err(ConvergeDaemonError::VerifyReceipt(
                VerifyDispatchError::GenerationBlake3Mismatch { .. }
            ))
        ));

        let desired_other_receipt = make_desired_envelope(
            &host_id,
            &target_gen_b3,
            &hash_of("some-other-receipt-digest"),
            &auth_seed,
            now_ms,
        )?;
        let wrong_digest_res = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 2,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired_other_receipt,
                live: &live_ok,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        );
        assert!(matches!(
            wrong_digest_res,
            Err(ConvergeDaemonError::ReceiptDigestMismatch { .. })
        ));

        let deferred_quorum = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 3,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Unhealthy,
                wave_gate_status: WaveGateStatus::Ready,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        )?;
        assert_eq!(
            deferred_quorum.status,
            ConvergeTickStatus::Deferred {
                reason: ConvergenceDeferReason::RaftQuorumUnhealthy,
            }
        );
        assert_eq!(port.counts().ok(), Some((0, 0)));

        let deferred_wave = reconcile_convergence_tick(
            &ReconcileTickInput {
                tick: 4,
                self_endpoint_id: &host_id,
                trusted_authority_keys: &trusted,
                desired: &desired,
                live: &live_ok,
                qemu_receipt: Some(&valid_receipt),
                receipt_enforcement: ReceiptEnforcement::Required {
                    max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
                },
                quorum_status: QuorumStatus::Healthy,
                wave_gate_status: WaveGateStatus::EarlierWavesPending,
                now_ms,
                min_free_bytes: gib,
                min_issued_ms: None,
                max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
                max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
            },
            &port,
        )?;
        assert_eq!(
            deferred_wave.status,
            ConvergeTickStatus::Deferred {
                reason: ConvergenceDeferReason::EarlierWavesPending { rollout_wave: 1 },
            }
        );
        assert_eq!(port.counts().ok(), Some((0, 0)));

        let help = crate::ops_tools::iroh_converge::run_from_args(&[
            "daemon".to_owned(),
            "--help".to_owned(),
        ])
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        })?;
        assert!(help.contains("onixos-converged"));
        assert!(help.contains("--require-qemu-receipt"));
        assert!(help.contains("--watermark-file"));
        assert!(help.contains("--pending-switch-file"));
        assert!(help.contains("--nix-copy-from"));
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_post_restart_pending_switch_disarms_and_persists_watermark()
    -> Result<(), ConvergeDaemonError> {
        let dir = ScopedTempDir::new("kiln-converged-pending", "loopback").map_err(|detail| {
            ConvergeDaemonError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let auth_seed = [88u8; 32];
        let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
        let mut trusted = BTreeSet::new();
        let _ins = trusted.insert(auth_pub);

        let coord_key = SecretKey::generate();
        let host_key = SecretKey::generate();
        let mut allowed = BTreeSet::new();
        let _ins = allowed.insert(coord_key.public());
        let _ins = allowed.insert(host_key.public());

        let topic = default_fleet_state_topic_id();
        let coord_mesh = FleetStateMesh::bind_with_secret_key(
            coord_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
            &[],
        )
        .await?;
        let host_mesh = FleetStateMesh::bind_with_secret_key(
            host_key,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
            &[coord_mesh.endpoint_addr()],
        )
        .await?;

        let now_ms = 1_760_000_700_000u64;
        let issued_v1 = now_ms.saturating_sub(2_000);
        let host_id = host_mesh.endpoint_id_hex();
        let target_gen = hash_of("self-restart-target-gen");
        let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen, true)?;
        let desired = make_desired_envelope_with_issued(
            &host_id,
            &target_gen,
            &valid_receipt.receipt_blake3,
            &auth_seed,
            issued_v1,
            now_ms.saturating_add(120_000),
        )?;
        coord_mesh
            .publish_desired_generation(&desired, now_ms)
            .await?;
        timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(m) = host_mesh.verified_desired_generations_at(now_ms).await
                    && m.contains_key(&host_id)
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| ConvergeDaemonError::Timeout {
            operation: "wait_desired_pending".to_owned(),
            timeout_ms: 5_000,
        })?;

        let marker = PendingSwitchMarker {
            target_gen_store_path: TARGET_GEN_PATH.to_owned(),
            generation_blake3: target_gen.clone(),
            prev_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            switch_unit: "onixos-converged-switch-selfrestart".to_owned(),
            issued_ms: issued_v1,
        };
        let gib = DEFAULT_MIN_FREE_BYTES;
        let clock = FixedClock { now_ms };
        let readiness = TestStaticReadiness::default();

        // Case 1: StillSwitching -> defers tick without disarming or re-applying.
        let wm_still = dir.path.join("wm-still.json");
        let mut cfg_still = daemon_config_for_test(1);
        cfg_still.watermark_path = Some(wm_still.clone());
        let port_still = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            50 * gib,
            100 * gib,
            now_ms,
        );
        port_still
            .set_pending_outcome(Some(PendingSwitchOutcome::StillSwitching {
                marker: marker.clone(),
            }))
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        let (_tx1, mut rx1) = watch::channel(false);
        let still_report = run_convergence_daemon_on_mesh(
            &host_mesh,
            &cfg_still,
            &trusted,
            &port_still,
            &clock,
            &readiness,
            &mut rx1,
        )
        .await?;
        assert_eq!(still_report.deferred_count, 1);
        assert_eq!(still_report.applied_count, 0);
        assert_eq!(port_still.counts().ok(), Some((0, 0)));
        assert_eq!(port_still.finalize_calls().ok(), Some(1));
        assert_eq!(load_persisted_watermark(&wm_still)?, None);

        // Case 2: ConfirmedHealthy after mid-switch self-restart -> finalizes pending switch
        // (disarming dead-man timer), persists watermark, and converges cleanly without re-switch.
        let wm_ok = dir.path.join("wm-ok.json");
        let mut cfg_ok = daemon_config_for_test(1);
        cfg_ok.watermark_path = Some(wm_ok.clone());
        let port_ok = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            target_gen.clone(),
            50 * gib,
            100 * gib,
            now_ms,
        );
        port_ok
            .set_current_gen_path(TARGET_GEN_PATH.to_owned())
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        port_ok
            .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt.clone())
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        port_ok
            .set_pending_outcome(Some(PendingSwitchOutcome::ConfirmedHealthy {
                marker: marker.clone(),
            }))
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        let (_tx2, mut rx2) = watch::channel(false);
        let ok_report = run_convergence_daemon_on_mesh(
            &host_mesh, &cfg_ok, &trusted, &port_ok, &clock, &readiness, &mut rx2,
        )
        .await?;
        assert_eq!(ok_report.already_converged_count, 1);
        assert_eq!(ok_report.applied_count, 0);
        assert_eq!(ok_report.rejected_tick_count, 0);
        assert_eq!(port_ok.counts().ok(), Some((0, 0)));
        assert_eq!(port_ok.finalize_calls().ok(), Some(1));
        assert_eq!(load_persisted_watermark(&wm_ok)?, Some(issued_v1));

        // Case 3: FailedOrRolledBack after restart -> quarantines (issued_ms, gen) so daemon
        // does not retry-storm and does not advance watermark.
        let wm_fail = dir.path.join("wm-fail.json");
        let mut cfg_fail = daemon_config_for_test(2);
        cfg_fail.watermark_path = Some(wm_fail.clone());
        let port_fail = MockConvergeHostPort::new(
            "aspen1",
            &host_id,
            hash_of("old-gen"),
            50 * gib,
            100 * gib,
            now_ms,
        );
        port_fail
            .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        port_fail
            .set_pending_outcome(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: "post-restart failed units detected".to_owned(),
            }))
            .map_err(|detail| ConvergeDaemonError::HostPort {
                stage: "test_setup".to_owned(),
                detail,
            })?;
        let (_tx3, mut rx3) = watch::channel(false);
        let fail_report = run_convergence_daemon_on_mesh(
            &host_mesh, &cfg_fail, &trusted, &port_fail, &clock, &readiness, &mut rx3,
        )
        .await?;
        assert_eq!(fail_report.quarantined_count, 2);
        assert_eq!(fail_report.applied_count, 0);
        assert_eq!(port_fail.counts().ok(), Some((0, 0)));
        assert_eq!(load_persisted_watermark(&wm_fail)?, None);

        host_mesh.shutdown().await?;
        coord_mesh.shutdown().await?;
        Ok(())
    }

    #[derive(Clone, Copy)]
    enum MantleStubBehavior {
        MaterializeAndVerify,
        SkipMaterialize,
        WrongBlake3,
        NonZeroExit,
    }

    fn compile_mantle_fetch_stub(
        dir: &Path,
        name: &str,
        store_root: &Path,
        expected_peer: &str,
        behavior: MantleStubBehavior,
    ) -> Result<PathBuf, ConvergeDaemonError> {
        let store_root_esc = store_root
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let expected_peer_esc = expected_peer.replace('\\', "\\\\").replace('"', "\\\"");
        let materialize_flag = matches!(
            behavior,
            MantleStubBehavior::MaterializeAndVerify | MantleStubBehavior::WrongBlake3
        );
        let corrupt_b3 = matches!(behavior, MantleStubBehavior::WrongBlake3);
        let exit_code = match behavior {
            MantleStubBehavior::NonZeroExit => 17,
            _ => 0,
        };

        let rs_path = dir.join(format!("{name}.rs"));
        let bin_path = dir.join(name);
        let source = format!(
            r#"
use std::env;
use std::fs;
use std::path::Path;
use std::process;

fn main() {{
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) != Some("fetch") {{
        eprintln!("expected fetch subcommand");
        process::exit(2);
    }}
    let mut store_path = String::new();
    let mut expected_b3 = String::new();
    let mut peer = String::new();
    let mut saw_fleet = false;
    let mut saw_json = false;
    let mut i = 2usize;
    while i < args.len() {{
        match args[i].as_str() {{
            "--fleet-config" => {{
                i += 1;
                if args.get(i).is_some() {{ saw_fleet = true; }}
            }}
            "--store-path" => {{
                i += 1;
                if let Some(v) = args.get(i) {{ store_path = v.clone(); }}
            }}
            "--expected-blake3" => {{
                i += 1;
                if let Some(v) = args.get(i) {{ expected_b3 = v.clone(); }}
            }}
            "--peer" => {{
                i += 1;
                if let Some(v) = args.get(i) {{ peer = v.clone(); }}
            }}
            "--json" => saw_json = true,
            other => {{
                eprintln!("unexpected flag: {{other}}");
                process::exit(3);
            }}
        }}
        i += 1;
    }}
    if !saw_fleet || !saw_json || store_path.is_empty() || expected_b3.is_empty() {{
        eprintln!("missing required flags");
        process::exit(4);
    }}
    if !"{expected_peer_esc}".is_empty() && peer != "{expected_peer_esc}" {{
        eprintln!("peer mismatch: got '{{peer}}'");
        process::exit(5);
    }}
    if {materialize_flag} {{
        if let Some(leaf) = store_path
            .strip_prefix("/mantle/store/")
            .or_else(|| store_path.strip_prefix("/nix/store/"))
        {{
            let dest = Path::new("{store_root_esc}").join(leaf);
            if fs::create_dir_all(&dest).is_err() {{
                process::exit(6);
            }}
        }}
    }}
    let reported_b3 = if {corrupt_b3} {{
        "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
    }} else {{
        expected_b3.as_str()
    }};
    println!(
        "{{{{ \"store_path\": \"{{}}\", \"generation_blake3\": \"{{}}\", \"verified\": true }}}}",
        store_path, reported_b3
    );
    process::exit({exit_code});
}}
"#
        );
        fs::write(&rs_path, source).map_err(|err| ConvergeDaemonError::Io {
            path: rs_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let out = std::process::Command::new("rustc")
            .arg(&rs_path)
            .arg("-o")
            .arg(&bin_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
            .map_err(|err| ConvergeDaemonError::Io {
                path: bin_path.display().to_string(),
                detail: format!("rustc failed: {err}"),
            })?;
        if !out.status.success() {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!(
                    "failed to compile mantle stub: {}",
                    String::from_utf8_lossy(&out.stderr)
                ),
            });
        }
        Ok(bin_path)
    }

    #[test]
    fn native_atomic_profile_swap_advances_flips_rolls_back_and_rejects_corrupt_inputs_without_nix_env()
    -> Result<(), ConvergeDaemonError> {
        let dir = ScopedTempDir::new("kiln-converged-profile", "atomic").map_err(|detail| {
            ConvergeDaemonError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let profile_dir = dir.path.join("profiles");
        let store_root = dir.path.join("nix-store");
        fs::create_dir_all(&profile_dir).map_err(|err| ConvergeDaemonError::Io {
            path: profile_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let gen702_disk = resolve_store_path_on_disk(&store_root, CURRENT_GEN_PATH)?;
        let gen703_disk = resolve_store_path_on_disk(&store_root, TARGET_GEN_PATH)?;
        fs::create_dir_all(&gen702_disk).map_err(|err| ConvergeDaemonError::Io {
            path: gen702_disk.display().to_string(),
            detail: err.to_string(),
        })?;
        fs::create_dir_all(&gen703_disk).map_err(|err| ConvergeDaemonError::Io {
            path: gen703_disk.display().to_string(),
            detail: err.to_string(),
        })?;

        // Seed existing system-702-link -> CURRENT_GEN_PATH and system -> system-702-link.
        let link_702 = profile_dir.join("system-702-link");
        let link_system = profile_dir.join("system");
        create_symlink_atomic(
            &profile_dir,
            CURRENT_GEN_PATH,
            &link_702,
            "test_seed",
            5_000,
        )?;
        create_symlink_atomic(
            &profile_dir,
            "system-702-link",
            &link_system,
            "test_seed",
            5_000,
        )?;

        // 1. Advance system-702-link -> system-703-link and atomically flip `system` (ZERO nix-env!).
        let swap = switch_profile_generation_atomic_in_store(
            &profile_dir,
            "system",
            TARGET_GEN_PATH,
            &store_root,
        )?;
        assert_eq!(swap.prev_gen_num, Some(702));
        assert_eq!(swap.new_gen_num, 703);
        assert_eq!(swap.new_gen_link_path, profile_dir.join("system-703-link"));
        assert_eq!(swap.profile_link_path, link_system);
        assert_eq!(
            fs::read_link(&swap.new_gen_link_path)
                .map_err(|err| ConvergeDaemonError::Io {
                    path: swap.new_gen_link_path.display().to_string(),
                    detail: err.to_string(),
                })?
                .to_string_lossy(),
            TARGET_GEN_PATH
        );
        assert_eq!(
            fs::read_link(&link_system)
                .map_err(|err| ConvergeDaemonError::Io {
                    path: link_system.display().to_string(),
                    detail: err.to_string(),
                })?
                .to_string_lossy(),
            "system-703-link"
        );

        // 2. Roll back atomically to 702 without nix-env!
        let rolled = rollback_profile_generation_atomic(&profile_dir, "system", 702)?;
        assert_eq!(rolled.prev_gen_num, Some(703));
        assert_eq!(rolled.new_gen_num, 702);
        assert_eq!(rolled.target_gen_store_path, CURRENT_GEN_PATH);
        assert_eq!(
            fs::read_link(&link_system)
                .map_err(|err| ConvergeDaemonError::Io {
                    path: link_system.display().to_string(),
                    detail: err.to_string(),
                })?
                .to_string_lossy(),
            "system-702-link"
        );

        // 3. Reject corrupt / traversal / flag-like profile names fail-closed.
        for bad_name in [
            "",
            "../escape",
            "foo/bar",
            "-system",
            ".hidden",
            "a..b",
            "a b",
        ] {
            assert!(
                switch_profile_generation_atomic_in_store(
                    &profile_dir,
                    bad_name,
                    TARGET_GEN_PATH,
                    &store_root,
                )
                .is_err(),
                "expected invalid profile name '{bad_name}' to be rejected"
            );
        }

        // 4. Reject nonexistent target store path (including direct switch_profile_generation_atomic).
        let missing_gen = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-nixos-system-missing-25.05";
        assert!(
            switch_profile_generation_atomic_in_store(
                &profile_dir,
                "system",
                missing_gen,
                &store_root,
            )
            .is_err()
        );
        assert!(switch_profile_generation_atomic(&profile_dir, "system", missing_gen).is_err());

        // 5. Reject symlinked profile_dir and non-symlink generation collision fail-closed.
        let symlink_dir = dir.path.join("profiles-symlink");
        create_symlink_atomic(
            &dir.path,
            &profile_dir.to_string_lossy(),
            &symlink_dir,
            "test_symlink_dir",
            5_000,
        )?;
        assert!(
            switch_profile_generation_atomic_in_store(
                &symlink_dir,
                "system",
                TARGET_GEN_PATH,
                &store_root,
            )
            .is_err()
        );

        let poison_entry = profile_dir.join("system-704-link");
        fs::write(&poison_entry, b"not-a-symlink").map_err(|err| ConvergeDaemonError::Io {
            path: poison_entry.display().to_string(),
            detail: err.to_string(),
        })?;
        assert!(
            switch_profile_generation_atomic_in_store(
                &profile_dir,
                "system",
                TARGET_GEN_PATH,
                &store_root,
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn closure_fetch_mantle_iroh_mesh_validates_invokes_argv_only_and_fails_closed()
    -> Result<(), ConvergeDaemonError> {
        let dir = ScopedTempDir::new("kiln-converged-mantle", "fetch").map_err(|detail| {
            ConvergeDaemonError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let store_root = dir.path.join("nix-store");
        fs::create_dir_all(&store_root).map_err(|err| ConvergeDaemonError::Io {
            path: store_root.display().to_string(),
            detail: err.to_string(),
        })?;
        let fleet_cfg_path = dir.path.join("iroh-fleet.json");
        fs::write(&fleet_cfg_path, r#"{"schema":"onix.iroh-fleet.v1"}"#).map_err(|err| {
            ConvergeDaemonError::Io {
                path: fleet_cfg_path.display().to_string(),
                detail: err.to_string(),
            }
        })?;

        let peer_ep = ed25519_public_key_hex_from_seed(&[7u8; 32]);
        let gen_b3 = hash_of("mantle-target-gen");

        let make_port = |backend: ClosureFetchBackend| SystemConvergeHostPort {
            host: "aspen1".to_owned(),
            endpoint_id: ed25519_public_key_hex_from_seed(&[1u8; 32]),
            current_system_link: dir.path.join("current-system"),
            store_root: store_root.clone(),
            closure_fetch_backend: Some(backend),
            profile_switch_backend: ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir: dir.path.join("profiles"),
                profile_name: "system".to_owned(),
            },
            gc_lock_path: dir.path.join("gc.lock"),
            pending_switch_path: dir.path.join("pending.json"),
            root_fs_path: dir.path.clone(),
            receipt_dir: None,
            raft_status_file: None,
            max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            command_timeout_ms: 10_000,
            rollback_timer_secs: DEFAULT_ROLLBACK_TIMER_SECS,
        };

        // 1. Invalid peer endpoint or invalid store path fails closed BEFORE spawning anything.
        let bad_peer_port = make_port(ClosureFetchBackend::MantleIrohMesh {
            mantle_bin: dir.path.join("nonexistent"),
            fleet_config: fleet_cfg_path.clone(),
            peer_endpoint: Some("not-hex-peer".to_owned()),
        });
        assert!(
            bad_peer_port
                .fetch_store_closure(TARGET_GEN_PATH, &gen_b3)
                .is_err()
        );
        assert!(
            bad_peer_port
                .fetch_store_closure("/tmp/not-a-nix-store-path", &gen_b3)
                .is_err()
        );

        // 2. Stub exits 0 without materializing target store path -> fails closed!
        let missing_stub = compile_mantle_fetch_stub(
            &dir.path,
            "mantle-skip",
            &store_root,
            &peer_ep,
            MantleStubBehavior::SkipMaterialize,
        )?;
        let missing_port = make_port(ClosureFetchBackend::MantleIrohMesh {
            mantle_bin: missing_stub,
            fleet_config: fleet_cfg_path.clone(),
            peer_endpoint: Some(peer_ep.clone()),
        });
        assert!(matches!(
            missing_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3),
            Err(ConvergeDaemonError::HostPort { .. })
        ));

        // 3. Stub exits non-zero -> fails closed!
        let fail_stub = compile_mantle_fetch_stub(
            &dir.path,
            "mantle-fail",
            &store_root,
            &peer_ep,
            MantleStubBehavior::NonZeroExit,
        )?;
        let fail_port = make_port(ClosureFetchBackend::MantleIrohMesh {
            mantle_bin: fail_stub,
            fleet_config: fleet_cfg_path.clone(),
            peer_endpoint: Some(peer_ep.clone()),
        });
        assert!(matches!(
            fail_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3),
            Err(ConvergeDaemonError::HostPort { .. })
        ));

        // 4. Stub emits wrong generation_blake3 -> fails closed!
        let wrong_b3_gen = "/nix/store/11111111111111111111111111111111-nixos-system-wrongb3-25.05";
        let wrong_b3_stub = compile_mantle_fetch_stub(
            &dir.path,
            "mantle-wrong-b3",
            &store_root,
            &peer_ep,
            MantleStubBehavior::WrongBlake3,
        )?;
        let wrong_b3_port = make_port(ClosureFetchBackend::MantleIrohMesh {
            mantle_bin: wrong_b3_stub,
            fleet_config: fleet_cfg_path.clone(),
            peer_endpoint: Some(peer_ep.clone()),
        });
        assert!(matches!(
            wrong_b3_port.fetch_store_closure(wrong_b3_gen, &gen_b3),
            Err(ConvergeDaemonError::HostPort { .. })
        ));

        // 5. Happy path: stub validates argv-only flags, materializes store path, emits verified blake3!
        let good_stub = compile_mantle_fetch_stub(
            &dir.path,
            "mantle-good",
            &store_root,
            &peer_ep,
            MantleStubBehavior::MaterializeAndVerify,
        )?;
        let good_port = make_port(ClosureFetchBackend::MantleIrohMesh {
            mantle_bin: good_stub,
            fleet_config: fleet_cfg_path,
            peer_endpoint: Some(peer_ep),
        });
        good_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3)?;
        let expected_disk = resolve_store_path_on_disk(&store_root, TARGET_GEN_PATH)?;
        assert!(expected_disk.is_dir());

        // 6. CLI subcommand wiring + conflicting backend flags fail closed!
        let serve_help = run_daemon_from_args(&["verify-serve".to_owned(), "--help".to_owned()])
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
        assert!(serve_help.contains("--onix-bin"));
        let dispatch_help =
            run_daemon_from_args(&["verify-dispatch".to_owned(), "--help".to_owned()]).map_err(
                |err| ConvergeDaemonError::InvalidConfig {
                    reason: err.to_string(),
                },
            )?;
        assert!(dispatch_help.contains("--generation-blake3"));
        assert!(
            run_daemon_from_args(&[
                "--iroh-secret-key".to_owned(),
                dir.path.join("k").display().to_string(),
                "--quorum-policy".to_owned(),
                "peer-health-majority".to_owned(),
                "--closure-backend".to_owned(),
                "mantle".to_owned(),
                "--nix-copy-from".to_owned(),
                "https://cache.nixos.org".to_owned(),
            ])
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn resolve_executable_path_pins_system_dirs_and_rejects_relative_or_unpinned_names() {
        assert!(resolve_executable_path("").is_none());
        assert!(resolve_executable_path("./ln").is_none());
        assert!(resolve_executable_path("../bin/ln").is_none());
        assert!(resolve_executable_path("ln\0evil").is_none());
        assert!(resolve_executable_path("nonexistent-ambient-path-hijack-tool-9999").is_none());
        if let Some(resolved) = resolve_executable_path("ln") {
            let parent = resolved
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or_default();
            assert!(
                PINNED_SYSTEM_BIN_DIRS.contains(&parent),
                "resolved tool must live under PINNED_SYSTEM_BIN_DIRS, got {}",
                resolved.display()
            );
        }
        let env = pinned_tool_environment();
        assert!(env.iter().any(|(k, v)| {
            k == &OsString::from("PATH") && v == &OsString::from(PINNED_SYSTEM_PATH_ENV)
        }));
    }

    #[test]
    fn resolve_store_path_on_disk_supports_mantle_and_nix_stores() -> Result<(), ConvergeDaemonError>
    {
        let mantle_gen = "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2";
        let resolved_default =
            resolve_store_path_on_disk(Path::new(DEFAULT_NIX_STORE_DIR), mantle_gen)?;
        assert_eq!(resolved_default, PathBuf::from(mantle_gen));

        let custom_root = Path::new("/tmp/custom-store-root");
        let resolved_custom = resolve_store_path_on_disk(custom_root, mantle_gen)?;
        assert_eq!(
            resolved_custom,
            custom_root.join("faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2")
        );

        let nix_gen = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-onixos-system-aspen1";
        let resolved_nix = resolve_store_path_on_disk(Path::new(DEFAULT_NIX_STORE_DIR), nix_gen)?;
        assert_eq!(resolved_nix, PathBuf::from(nix_gen));
        Ok(())
    }
}
