//! Live `/onix/verify/1` remote QEMU/KVM verification runner and Iroh dispatch shell.
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core**:
//!   - [`OnixVerifyVmRunnerConfig`], [`VerifyServeConfig`], and [`VerifyDispatchParams`]
//!     with typed policy enums ([`VerifyRelayPolicy`], [`VerifyBindScope`]) and fail-closed bounds.
//!   - [`parse_and_validate_verify_receipt_file`] enforcing symlink-safe bounded reads,
//!     `onixos.boot-login-gate.v2` schema, canonical `receipt_blake3`, exact `generation_blake3`,
//!     and `passed == true` via [`kiln_adapter_iroh::validate_verify_result`].
//!   - [`build_verify_allowlist_from_fleet`] and [`resolve_verify_peer_addrs_from_fleet`]
//!     deriving Ed25519 allowlists and `/onix/verify/1` UDP peer addresses from `onix.iroh-fleet.v1`.
//! - **Hexagonal runner adapter**:
//!   - [`OnixVerifyVmRunner`] implementing [`kiln_adapter_iroh::VerifyRunnerPort`], invoking
//!     `onix verify-vm --run-qemu --host <host> --generation <store_path> --output <receipt_tmp> --json`
//!     with argv-only execution, strict wall-clock deadlines, RAII job-directory cleanup,
//!     and bounded line-by-line serial log streaming onto `log_tx`.
//! - **Async Iroh shell**:
//!   - [`start_verify_dispatch_server`] / [`serve_verify_dispatch`] binding an Ed25519-verified
//!     Iroh [`Endpoint`] + allowlisted [`VerifyDispatchServer`] on `/onix/verify/1` with graceful
//!     `watch::Receiver<bool>` shutdown.
//!   - [`dispatch_verify_to_best_peer`] selecting the healthiest KVM peer with highest store
//!     overlap via [`select_best_kvm_verifier`], dialing `/onix/verify/1` via
//!     [`VerifyDispatchClient`], streaming serial logs, and verifying the returned receipt.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, Watcher};
use kiln_adapter_iroh::{
    DEFAULT_MIN_FREE_BYTES, FleetStateError, SelectedKvmVerifier, VerifierPeerCandidate,
    VerifyDispatchClient, VerifyDispatchError, VerifyDispatchOutcome, VerifyDispatchServer,
    VerifyJobRequest, VerifyJobResult, VerifyRunnerFuture, VerifyRunnerPort,
    compute_canonical_receipt_blake3, load_iroh_secret_key_readonly, parse_ed25519_public_key_hex,
    parse_endpoint_id, select_best_kvm_verifier, spawn_verify_dispatch_router,
    validate_verify_result,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};

use crate::ops_tools::iroh_converge::{
    DEFAULT_IROH_FLEET_CONFIG_PATH, IrohConvergeError, IrohFleetConfig, IrohFleetPeerConfig,
    load_iroh_fleet_config, next_arg, parse_bool_flag,
};

/// Required schema identifier for QEMU boot-login gate receipts.
pub const VERIFY_RECEIPT_SCHEMA_V2: &str = "onixos.boot-login-gate.v2";
/// Schema identifier for `verify-serve` lifecycle summary output.
pub const VERIFY_SERVE_REPORT_SCHEMA: &str = "kiln.iroh-verify-serve.v1";
/// Schema identifier for `verify-dispatch` CLI JSON output.
pub const VERIFY_DISPATCH_REPORT_SCHEMA: &str = "kiln.iroh-verify-dispatch.v1";

/// Default UDP port for `/onix/verify/1` matching `onix.iroh-fleet.v1`.
pub const DEFAULT_VERIFY_UDP_PORT: u16 = 9428;
/// Default `onix verify-vm` subprocess wall-clock timeout (5 minutes).
pub const DEFAULT_VERIFY_COMMAND_TIMEOUT_MS: u64 = 300_000;
/// Minimum permitted `onix verify-vm` subprocess timeout (1 second).
pub const MIN_VERIFY_COMMAND_TIMEOUT_MS: u64 = 1_000;
/// Maximum permitted `onix verify-vm` subprocess timeout (30 minutes).
pub const MAX_VERIFY_COMMAND_TIMEOUT_MS: u64 = 1_800_000;
/// Default single serial log chunk byte cap (8 KiB).
pub const DEFAULT_VERIFY_LOG_CHUNK_BYTES: u64 = 8_192;
/// Minimum single serial log chunk byte cap (256 bytes).
pub const MIN_VERIFY_LOG_CHUNK_BYTES: u64 = 256;
/// Maximum single serial log chunk byte cap (64 KiB).
pub const MAX_VERIFY_LOG_CHUNK_BYTES: u64 = 65_536;
/// Default graceful shutdown timeout for `/onix/verify/1` server (5 seconds).
pub const DEFAULT_VERIFY_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;
/// Maximum bounded operation/shutdown timeout (5 minutes).
pub const MAX_VERIFY_BOUNDED_TIMEOUT_MS: u64 = 300_000;
/// Default maximum single `/onix/verify/1` JSON frame size (1 MiB).
pub const DEFAULT_VERIFY_FRAME_BYTES_U64: u64 = 1_048_576;
/// Default maximum aggregate streamed serial log size (2 MiB).
pub const DEFAULT_VERIFY_LOG_BYTES_U64: u64 = 2_097_152;
/// Default maximum serialized receipt JSON size (256 KiB).
pub const DEFAULT_VERIFY_RECEIPT_BYTES_U64: u64 = 262_144;
/// Default working directory for temporary verification job directories.
pub const DEFAULT_VERIFY_WORK_DIR: &str = "/var/lib/onixos-verify";

const MAX_VERIFY_PEERS: usize = 256;
const MAX_REQUIRED_STORE_ROOTS: usize = 4_096;
const PIPE_READ_BUFFER_BYTES: usize = 4_096;
const CHILD_POLL_INTERVAL_MS: u64 = 20;
const ENDPOINT_ADDR_WAIT_TIMEOUT_MS: u64 = 10_000;

static VERIFY_JOB_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Typed relay policy for `/onix/verify/1` Iroh endpoints (no raw `bool` parameters).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyRelayPolicy {
    #[default]
    Disabled,
    Enabled,
}

/// Typed socket bind scope for `/onix/verify/1` Iroh endpoints (no raw `bool` parameters).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum VerifyBindScope {
    LoopbackOnly,
    Socket { addr: SocketAddr },
    AnyInterface,
}

/// Fail-closed error type for `/onix/verify/1` runner, server, and client dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyRunnerError {
    InvalidConfig {
        reason: String,
    },
    Io {
        path: String,
        detail: String,
    },
    Dispatch(VerifyDispatchError),
    FleetState(FleetStateError),
    SignerEndpointMismatch {
        signer: String,
        endpoint_id: String,
    },
    PeerAddressUnavailable {
        endpoint_id: String,
    },
    VerificationFailed {
        host: String,
        generation_blake3: String,
        receipt_blake3: String,
    },
    Timeout {
        operation: String,
        timeout_ms: u64,
    },
}

impl fmt::Display for VerifyRunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => write!(f, "invalid verify runner config: {reason}"),
            Self::Io { path, detail } => write!(f, "I/O error on '{path}': {detail}"),
            Self::Dispatch(err) => write!(f, "{err}"),
            Self::FleetState(err) => write!(f, "{err}"),
            Self::SignerEndpointMismatch {
                signer,
                endpoint_id,
            } => write!(
                f,
                "verify server secret key public ID '{signer}' does not match manifest self endpoint_id '{endpoint_id}'"
            ),
            Self::PeerAddressUnavailable { endpoint_id } => write!(
                f,
                "no reachable /onix/verify/1 EndpointAddr configured for selected verifier '{endpoint_id}'"
            ),
            Self::VerificationFailed {
                host,
                generation_blake3,
                receipt_blake3,
            } => write!(
                f,
                "verification receipt '{receipt_blake3}' for host '{host}' generation '{generation_blake3}' reported passed=false"
            ),
            Self::Timeout {
                operation,
                timeout_ms,
            } => write!(f, "operation '{operation}' timed out after {timeout_ms}ms"),
        }
    }
}

impl std::error::Error for VerifyRunnerError {}

impl From<VerifyDispatchError> for VerifyRunnerError {
    fn from(err: VerifyDispatchError) -> Self {
        Self::Dispatch(err)
    }
}

impl From<FleetStateError> for VerifyRunnerError {
    fn from(err: FleetStateError) -> Self {
        Self::FleetState(err)
    }
}

/// Configuration for [`OnixVerifyVmRunner`] invoking `onix verify-vm --run-qemu`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OnixVerifyVmRunnerConfig {
    pub onix_bin: PathBuf,
    pub work_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_image: Option<PathBuf>,
    pub command_timeout_ms: u64,
    pub max_log_chunk_bytes: u64,
    pub max_total_log_bytes: u64,
    pub max_receipt_bytes: u64,
}

impl OnixVerifyVmRunnerConfig {
    /// Construct fail-closed default runner configuration writing temporary job state under `work_dir`.
    #[must_use]
    pub fn with_defaults(work_dir: PathBuf) -> Self {
        Self {
            onix_bin: PathBuf::from("onix"),
            work_dir,
            base_image: None,
            command_timeout_ms: DEFAULT_VERIFY_COMMAND_TIMEOUT_MS,
            max_log_chunk_bytes: DEFAULT_VERIFY_LOG_CHUNK_BYTES,
            max_total_log_bytes: DEFAULT_VERIFY_LOG_BYTES_U64,
            max_receipt_bytes: DEFAULT_VERIFY_RECEIPT_BYTES_U64,
        }
    }

    /// Validate executable, working directory, and byte/timeout bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`VerifyRunnerError::InvalidConfig`] on any invalid bound or path.
    pub fn validate(&self) -> Result<(), VerifyRunnerError> {
        validate_path_arg(&self.onix_bin, "onix_bin")?;
        validate_path_arg(&self.work_dir, "work_dir")?;
        if let Some(base_img) = &self.base_image {
            validate_path_arg(base_img, "base_image")?;
        }
        if self.command_timeout_ms < MIN_VERIFY_COMMAND_TIMEOUT_MS
            || self.command_timeout_ms > MAX_VERIFY_COMMAND_TIMEOUT_MS
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "command_timeout_ms ({}) must be in [{MIN_VERIFY_COMMAND_TIMEOUT_MS}, {MAX_VERIFY_COMMAND_TIMEOUT_MS}]",
                    self.command_timeout_ms
                ),
            });
        }
        if self.max_log_chunk_bytes < MIN_VERIFY_LOG_CHUNK_BYTES
            || self.max_log_chunk_bytes > MAX_VERIFY_LOG_CHUNK_BYTES
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "max_log_chunk_bytes ({}) must be in [{MIN_VERIFY_LOG_CHUNK_BYTES}, {MAX_VERIFY_LOG_CHUNK_BYTES}]",
                    self.max_log_chunk_bytes
                ),
            });
        }
        if self.max_total_log_bytes < self.max_log_chunk_bytes
            || self.max_total_log_bytes > DEFAULT_VERIFY_LOG_BYTES_U64
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "max_total_log_bytes ({}) must be in [{}, {DEFAULT_VERIFY_LOG_BYTES_U64}]",
                    self.max_total_log_bytes, self.max_log_chunk_bytes
                ),
            });
        }
        if self.max_receipt_bytes == 0 || self.max_receipt_bytes > DEFAULT_VERIFY_RECEIPT_BYTES_U64
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "max_receipt_bytes ({}) must be in [1, {DEFAULT_VERIFY_RECEIPT_BYTES_U64}]",
                    self.max_receipt_bytes
                ),
            });
        }
        Ok(())
    }
}

/// Live [`VerifyRunnerPort`] adapter invoking `onix verify-vm --run-qemu` with strict
/// argv-only execution, bounded line-by-line serial log streaming, timeout enforcement,
/// RAII temp cleanup, and fail-closed `onixos.boot-login-gate.v2` receipt validation.
#[derive(Clone, Debug)]
pub struct OnixVerifyVmRunner {
    config: OnixVerifyVmRunnerConfig,
}

impl OnixVerifyVmRunner {
    /// Construct a validated [`OnixVerifyVmRunner`].
    ///
    /// # Errors
    /// Returns [`VerifyRunnerError::InvalidConfig`] if `config` fails validation.
    pub fn new(config: OnixVerifyVmRunnerConfig) -> Result<Self, VerifyRunnerError> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Inspect the immutable runner configuration.
    #[must_use]
    pub fn config(&self) -> &OnixVerifyVmRunnerConfig {
        &self.config
    }
}

struct TempJobDirGuard {
    path: PathBuf,
}

impl Drop for TempJobDirGuard {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!(
                "onixos-verify: warning: failed to clean temp job dir '{}': {err}",
                self.path.display()
            );
        }
    }
}

struct CancelOnDrop {
    cancel: Arc<AtomicBool>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

fn stream_pipe_lines<R: Read>(
    mut reader: R,
    log_tx: mpsc::Sender<String>,
    max_chunk_bytes: usize,
    max_total_log_bytes: u64,
    total_log_bytes: Arc<AtomicU64>,
    log_overflow: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) {
    let mut read_buf = [0u8; PIPE_READ_BUFFER_BYTES];
    let mut pending = Vec::with_capacity(max_chunk_bytes.min(PIPE_READ_BUFFER_BYTES));

    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let bytes_read = match reader.read(&mut read_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let Some(slice) = read_buf.get(..bytes_read) else {
            break;
        };
        for &byte in slice {
            if pending.len() < max_chunk_bytes {
                pending.push(byte);
            }
            if (byte == b'\n' || pending.len() >= max_chunk_bytes)
                && !emit_bounded_log_chunk(
                    &mut pending,
                    &log_tx,
                    max_total_log_bytes,
                    &total_log_bytes,
                    &log_overflow,
                    &cancel,
                )
            {
                return;
            }
        }
    }

    if !pending.is_empty() && !cancel.load(Ordering::SeqCst) {
        let _sent = emit_bounded_log_chunk(
            &mut pending,
            &log_tx,
            max_total_log_bytes,
            &total_log_bytes,
            &log_overflow,
            &cancel,
        );
    }
}

fn emit_bounded_log_chunk(
    pending: &mut Vec<u8>,
    log_tx: &mpsc::Sender<String>,
    max_total_log_bytes: u64,
    total_log_bytes: &AtomicU64,
    log_overflow: &AtomicBool,
    cancel: &AtomicBool,
) -> bool {
    let raw = std::mem::take(pending);
    let chunk = String::from_utf8_lossy(&raw).into_owned();
    let chunk_len = match u64::try_from(chunk.len()) {
        Ok(n) => n,
        Err(_) => {
            log_overflow.store(true, Ordering::SeqCst);
            cancel.store(true, Ordering::SeqCst);
            return false;
        }
    };
    let prev = total_log_bytes.fetch_add(chunk_len, Ordering::SeqCst);
    let next_total = prev.saturating_add(chunk_len);
    if next_total > max_total_log_bytes {
        log_overflow.store(true, Ordering::SeqCst);
        cancel.store(true, Ordering::SeqCst);
        return false;
    }
    log_tx.blocking_send(chunk).is_ok()
}

fn execute_onix_verify_vm_blocking(
    config: &OnixVerifyVmRunnerConfig,
    request: &VerifyJobRequest,
    log_tx: mpsc::Sender<String>,
    cancel: Arc<AtomicBool>,
) -> Result<VerifyJobResult, VerifyDispatchError> {
    request.validate()?;
    let resolved_bin = resolve_executable_path_buf(&config.onix_bin).ok_or_else(|| {
        VerifyDispatchError::RunnerFailed {
            message: format!(
                "configured onix binary '{}' not found or not a regular file",
                config.onix_bin.display()
            ),
        }
    })?;

    ensure_non_symlink_directory(&config.work_dir)?;
    let nonce = VERIFY_JOB_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let job_dir = config
        .work_dir
        .join(format!("verify-job-{}-{nonce}", std::process::id()));
    fs::create_dir(&job_dir).map_err(|err| VerifyDispatchError::RunnerFailed {
        message: format!(
            "failed to create isolated verify job dir '{}': {err}",
            job_dir.display()
        ),
    })?;
    let _job_guard = TempJobDirGuard {
        path: job_dir.clone(),
    };
    let receipt_tmp = job_dir.join("receipt.json");
    let receipt_tmp_str = receipt_tmp.to_string_lossy().into_owned();

    let mut cmd = Command::new(&resolved_bin);
    cmd.arg("verify-vm")
        .arg("--run-qemu")
        .arg("--host")
        .arg(&request.host)
        .arg("--generation")
        .arg(&request.generation_store_path)
        .arg("--output")
        .arg(&receipt_tmp_str)
        .arg("--json");
    if let Some(from_gen) = &request.from_gen_store_path {
        cmd.arg("--from-gen").arg(from_gen);
    }
    if let Some(base_img) = &config.base_image {
        cmd.arg("--base-image").arg(base_img);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|err| VerifyDispatchError::RunnerFailed {
            message: format!("failed to spawn '{}': {err}", resolved_bin.display()),
        })?;

    let max_chunk_usize = usize::try_from(config.max_log_chunk_bytes).map_err(|_| {
        VerifyDispatchError::InvalidBounds {
            reason: "max_log_chunk_bytes exceeds platform usize".to_owned(),
        }
    })?;
    let total_log_bytes = Arc::new(AtomicU64::new(0));
    let log_overflow = Arc::new(AtomicBool::new(false));

    let stdout_handle = child.stdout.take().map(|stdout| {
        let tx = log_tx.clone();
        let total = Arc::clone(&total_log_bytes);
        let overflow = Arc::clone(&log_overflow);
        let cancel_ref = Arc::clone(&cancel);
        let max_total = config.max_total_log_bytes;
        thread::spawn(move || {
            stream_pipe_lines(
                stdout,
                tx,
                max_chunk_usize,
                max_total,
                total,
                overflow,
                cancel_ref,
            );
        })
    });
    let stderr_handle = child.stderr.take().map(|stderr| {
        let tx = log_tx.clone();
        let total = Arc::clone(&total_log_bytes);
        let overflow = Arc::clone(&log_overflow);
        let cancel_ref = Arc::clone(&cancel);
        let max_total = config.max_total_log_bytes;
        thread::spawn(move || {
            stream_pipe_lines(
                stderr,
                tx,
                max_chunk_usize,
                max_total,
                total,
                overflow,
                cancel_ref,
            );
        })
    });
    drop(log_tx);

    let deadline = Instant::now() + Duration::from_millis(config.command_timeout_ms);
    let mut timed_out = false;
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if log_overflow.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                    if let Err(err) = child.kill() {
                        eprintln!("onixos-verify: note: child.kill on cancel/overflow: {err}");
                    }
                    if let Err(err) = child.wait() {
                        eprintln!("onixos-verify: note: child.wait on cancel/overflow: {err}");
                    }
                    break None;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    cancel.store(true, Ordering::SeqCst);
                    if let Err(err) = child.kill() {
                        eprintln!("onixos-verify: note: child.kill on timeout: {err}");
                    }
                    if let Err(err) = child.wait() {
                        eprintln!("onixos-verify: note: child.wait on timeout: {err}");
                    }
                    break None;
                }
                thread::sleep(Duration::from_millis(CHILD_POLL_INTERVAL_MS));
            }
            Err(err) => {
                cancel.store(true, Ordering::SeqCst);
                if let Err(kill_err) = child.kill() {
                    eprintln!("onixos-verify: note: child.kill after wait error: {kill_err}");
                }
                if let Err(wait_err) = child.wait() {
                    eprintln!("onixos-verify: note: child.wait after wait error: {wait_err}");
                }
                join_reader_thread(stdout_handle);
                join_reader_thread(stderr_handle);
                return Err(VerifyDispatchError::RunnerFailed {
                    message: format!("failed polling verify-vm child process: {err}"),
                });
            }
        }
    };

    join_reader_thread(stdout_handle);
    join_reader_thread(stderr_handle);

    if log_overflow.load(Ordering::SeqCst) {
        let received = usize::try_from(total_log_bytes.load(Ordering::SeqCst)).map_err(|_| {
            VerifyDispatchError::InvalidBounds {
                reason: "streamed log byte count exceeds platform usize".to_owned(),
            }
        })?;
        let max = usize::try_from(config.max_total_log_bytes).map_err(|_| {
            VerifyDispatchError::InvalidBounds {
                reason: "max_total_log_bytes exceeds platform usize".to_owned(),
            }
        })?;
        return Err(VerifyDispatchError::LogLimitExceeded { received, max });
    }
    if timed_out {
        return Err(VerifyDispatchError::Deadline);
    }
    let Some(status) = exit_status else {
        return Err(VerifyDispatchError::RunnerFailed {
            message: "verify-vm child cancelled before completion".to_owned(),
        });
    };
    if !status.success() {
        return Err(VerifyDispatchError::RunnerFailed {
            message: format!("onix verify-vm exited with non-zero status: {status}"),
        });
    }

    parse_and_validate_verify_receipt_file(&receipt_tmp, request, config.max_receipt_bytes)
}

fn join_reader_thread(handle: Option<thread::JoinHandle<()>>) {
    if let Some(h) = handle
        && let Err(_panic) = h.join()
    {
        eprintln!("onixos-verify: warning: serial log reader thread panicked");
    }
}

impl VerifyRunnerPort for OnixVerifyVmRunner {
    fn run_verify<'a>(
        &'a self,
        request: VerifyJobRequest,
        log_tx: mpsc::Sender<String>,
    ) -> VerifyRunnerFuture<'a> {
        let config = self.config.clone();
        Box::pin(async move {
            let cancel = Arc::new(AtomicBool::new(false));
            let _cancel_guard = CancelOnDrop {
                cancel: Arc::clone(&cancel),
            };
            let handle = tokio::task::spawn_blocking(move || {
                execute_onix_verify_vm_blocking(&config, &request, log_tx, cancel)
            });
            handle
                .await
                .map_err(|err| VerifyDispatchError::RunnerFailed {
                    message: format!("verify-vm blocking task failed: {err}"),
                })?
        })
    }
}

/// Read an `onixos.boot-login-gate.v2` receipt file symlink-safely with strict byte bounds,
/// compute and verify `receipt_blake3` and `generation_blake3` via [`validate_verify_result`],
/// and fail closed if `passed != true`.
///
/// # Errors
/// Returns [`VerifyDispatchError`] on symlink/non-regular file, oversized receipt, malformed JSON,
/// wrong schema, tampered `receipt_blake3`, mismatched `generation_blake3`, or `passed == false`.
pub fn parse_and_validate_verify_receipt_file(
    receipt_path: &Path,
    request: &VerifyJobRequest,
    max_receipt_bytes: u64,
) -> Result<VerifyJobResult, VerifyDispatchError> {
    request.validate()?;
    let meta =
        fs::symlink_metadata(receipt_path).map_err(|err| VerifyDispatchError::InvalidReceipt {
            reason: format!(
                "cannot stat receipt file '{}': {err}",
                receipt_path.display()
            ),
        })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: format!(
                "refusing symlink or non-regular receipt path '{}'",
                receipt_path.display()
            ),
        });
    }

    let raw = read_bounded_receipt_utf8(receipt_path, max_receipt_bytes)?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|err| VerifyDispatchError::InvalidReceipt {
            reason: format!("receipt JSON parse failed: {err}"),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt JSON must be a top-level object".to_owned(),
        });
    };

    let Some(schema) = obj.get("schema").and_then(Value::as_str) else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: format!(
                "receipt JSON missing string field 'schema' (expected '{VERIFY_RECEIPT_SCHEMA_V2}')"
            ),
        });
    };
    if schema != VERIFY_RECEIPT_SCHEMA_V2 {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: format!(
                "receipt schema '{schema}' does not match expected '{VERIFY_RECEIPT_SCHEMA_V2}'"
            ),
        });
    }

    let Some(passed) = obj.get("passed").and_then(Value::as_bool) else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt JSON missing boolean field 'passed'".to_owned(),
        });
    };
    let Some(generation_blake3) = obj.get("generation_blake3").and_then(Value::as_str) else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt JSON missing string field 'generation_blake3'".to_owned(),
        });
    };

    let receipt_blake3 = match obj.get("receipt_blake3") {
        Some(val) => {
            let Some(claimed) = val.as_str() else {
                return Err(VerifyDispatchError::InvalidReceipt {
                    reason: "receipt JSON field 'receipt_blake3' must be a string".to_owned(),
                });
            };
            claimed.to_owned()
        }
        None => compute_canonical_receipt_blake3(&raw)?,
    };

    let result = VerifyJobResult {
        passed,
        receipt_blake3,
        generation_blake3: generation_blake3.to_owned(),
        receipt_json: raw,
    };
    validate_verify_result(request, &result, max_receipt_bytes)?;
    if !result.passed {
        return Err(VerifyDispatchError::RunnerFailed {
            message: format!(
                "verification receipt '{}' for generation '{}' reported passed=false",
                result.receipt_blake3, result.generation_blake3
            ),
        });
    }
    Ok(result)
}

fn read_bounded_receipt_utf8(path: &Path, max_bytes: u64) -> Result<String, VerifyDispatchError> {
    let file = File::open(path).map_err(|err| VerifyDispatchError::InvalidReceipt {
        reason: format!("cannot open receipt '{}': {err}", path.display()),
    })?;
    let limit = max_bytes.saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(|err| {
        VerifyDispatchError::InvalidReceipt {
            reason: format!("cannot read receipt '{}': {err}", path.display()),
        }
    })?;
    let len = u64::try_from(bytes.len()).map_err(|_| VerifyDispatchError::ReceiptTooLarge {
        len: u64::MAX,
        max: max_bytes,
    })?;
    if len > max_bytes {
        return Err(VerifyDispatchError::ReceiptTooLarge {
            len,
            max: max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| VerifyDispatchError::InvalidReceipt {
        reason: format!("receipt '{}' is not valid UTF-8: {err}", path.display()),
    })
}

/// Configuration for serving `/onix/verify/1` via [`start_verify_dispatch_server`] /
/// [`serve_verify_dispatch`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifyServeConfig {
    pub fleet_manifest_path: PathBuf,
    pub iroh_secret_key_path: PathBuf,
    pub runner_config: OnixVerifyVmRunnerConfig,
    pub relay_policy: VerifyRelayPolicy,
    pub bind_scope: VerifyBindScope,
    pub max_frame_bytes: u64,
    pub max_log_bytes: u64,
    pub max_receipt_bytes: u64,
    pub rpc_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
}

impl VerifyServeConfig {
    /// Construct fail-closed default server configuration.
    #[must_use]
    pub fn with_defaults(
        fleet_manifest_path: PathBuf,
        iroh_secret_key_path: PathBuf,
        work_dir: PathBuf,
    ) -> Self {
        Self {
            fleet_manifest_path,
            iroh_secret_key_path,
            runner_config: OnixVerifyVmRunnerConfig::with_defaults(work_dir),
            relay_policy: VerifyRelayPolicy::Disabled,
            bind_scope: VerifyBindScope::AnyInterface,
            max_frame_bytes: DEFAULT_VERIFY_FRAME_BYTES_U64,
            max_log_bytes: DEFAULT_VERIFY_LOG_BYTES_U64,
            max_receipt_bytes: DEFAULT_VERIFY_RECEIPT_BYTES_U64,
            rpc_timeout_ms: DEFAULT_VERIFY_COMMAND_TIMEOUT_MS,
            shutdown_timeout_ms: DEFAULT_VERIFY_SHUTDOWN_TIMEOUT_MS,
        }
    }

    /// Validate all server paths, runner config, and protocol bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`VerifyRunnerError::InvalidConfig`] on any invalid field.
    pub fn validate(&self) -> Result<(), VerifyRunnerError> {
        validate_path_arg(&self.fleet_manifest_path, "fleet_manifest_path")?;
        validate_path_arg(&self.iroh_secret_key_path, "iroh_secret_key_path")?;
        self.runner_config.validate()?;
        if self.max_frame_bytes == 0 || self.max_log_bytes == 0 || self.max_receipt_bytes == 0 {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: "max_frame_bytes, max_log_bytes, and max_receipt_bytes must be > 0"
                    .to_owned(),
            });
        }
        if self.max_receipt_bytes >= self.max_frame_bytes {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "max_receipt_bytes ({}) must be strictly less than max_frame_bytes ({})",
                    self.max_receipt_bytes, self.max_frame_bytes
                ),
            });
        }
        if self.rpc_timeout_ms < MIN_VERIFY_COMMAND_TIMEOUT_MS
            || self.rpc_timeout_ms > MAX_VERIFY_COMMAND_TIMEOUT_MS
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "rpc_timeout_ms ({}) must be in [{MIN_VERIFY_COMMAND_TIMEOUT_MS}, {MAX_VERIFY_COMMAND_TIMEOUT_MS}]",
                    self.rpc_timeout_ms
                ),
            });
        }
        if self.shutdown_timeout_ms == 0 || self.shutdown_timeout_ms > MAX_VERIFY_BOUNDED_TIMEOUT_MS
        {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "shutdown_timeout_ms ({}) must be in [1, {MAX_VERIFY_BOUNDED_TIMEOUT_MS}]",
                    self.shutdown_timeout_ms
                ),
            });
        }
        Ok(())
    }
}

/// Structured summary returned when [`serve_verify_dispatch`] shuts down cleanly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifyServeReport {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub allowed_peer_count: u64,
}

/// Live handle to a bound `/onix/verify/1` Iroh router started by
/// [`start_verify_dispatch_server`].
pub struct VerifyDispatchServerHandle {
    router: Router,
    addr: EndpointAddr,
    endpoint_id: String,
    host: String,
    allowed_peer_count: u64,
}

impl fmt::Debug for VerifyDispatchServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyDispatchServerHandle")
            .field("host", &self.host)
            .field("endpoint_id", &self.endpoint_id)
            .field("allowed_peer_count", &self.allowed_peer_count)
            .finish_non_exhaustive()
    }
}

impl VerifyDispatchServerHandle {
    /// Return the bound [`EndpointAddr`] peers can dial on `/onix/verify/1`.
    #[must_use]
    pub fn addr(&self) -> EndpointAddr {
        self.addr.clone()
    }

    /// Return the canonical 64-hex Ed25519 endpoint ID of this verify server.
    #[must_use]
    pub fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }

    /// Return the number of allowlisted peer endpoint IDs.
    #[must_use]
    pub fn allowed_peer_count(&self) -> u64 {
        self.allowed_peer_count
    }

    /// Gracefully shut down the underlying Iroh [`Router`] within `shutdown_timeout_ms`.
    ///
    /// # Errors
    /// Returns [`VerifyRunnerError::Timeout`] or [`VerifyRunnerError::Dispatch`] on failure.
    pub async fn shutdown(
        self,
        shutdown_timeout_ms: u64,
    ) -> Result<VerifyServeReport, VerifyRunnerError> {
        let host = self.host;
        let endpoint_id = self.endpoint_id;
        let allowed_peer_count = self.allowed_peer_count;
        let res = timeout(
            Duration::from_millis(shutdown_timeout_ms),
            self.router.shutdown(),
        )
        .await
        .map_err(|_| VerifyRunnerError::Timeout {
            operation: "VerifyDispatchServer::shutdown".to_owned(),
            timeout_ms: shutdown_timeout_ms,
        })?;
        res.map_err(|err| {
            VerifyRunnerError::Dispatch(VerifyDispatchError::Transport {
                detail: format!("verify router shutdown failed: {err}"),
            })
        })?;
        Ok(VerifyServeReport {
            schema: VERIFY_SERVE_REPORT_SCHEMA.to_owned(),
            host,
            endpoint_id,
            allowed_peer_count,
        })
    }
}

/// Build the Ed25519 peer allowlist from an `onix.iroh-fleet.v1` manifest fail-closed.
///
/// Rejects empty or oversized peer sets.
///
/// # Errors
/// Returns [`VerifyRunnerError::InvalidConfig`] if no valid peers are present or cap exceeded.
pub fn build_verify_allowlist_from_fleet(
    fleet: &IrohFleetConfig,
) -> Result<BTreeSet<EndpointId>, VerifyRunnerError> {
    let mut allowed = BTreeSet::new();
    for peer in &fleet.peers {
        let ep_hex =
            peer.effective_endpoint_id()
                .map_err(|err| VerifyRunnerError::InvalidConfig {
                    reason: err.to_string(),
                })?;
        let ep_id = parse_endpoint_id(ep_hex, "peer.endpoint_id")?;
        if allowed.len() >= MAX_VERIFY_PEERS && !allowed.contains(&ep_id) {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!("fleet peer count exceeds maximum {MAX_VERIFY_PEERS}"),
            });
        }
        let _inserted = allowed.insert(ep_id);
    }
    if allowed.is_empty() {
        return Err(VerifyRunnerError::InvalidConfig {
            reason: "verify dispatch allowlist must not be empty".to_owned(),
        });
    }
    Ok(allowed)
}

/// Resolve `/onix/verify/1` [`EndpointAddr`] entries for peers in an `onix.iroh-fleet.v1`
/// manifest (using `endpoints["verify"]` or `lan_ipv4` + [`DEFAULT_VERIFY_UDP_PORT`]).
///
/// # Errors
/// Returns [`VerifyRunnerError::InvalidConfig`] on malformed endpoint URIs or IP addresses.
pub fn resolve_verify_peer_addrs_from_fleet(
    fleet: &IrohFleetConfig,
) -> Result<BTreeMap<String, EndpointAddr>, VerifyRunnerError> {
    let mut addrs = BTreeMap::new();
    for peer in &fleet.peers {
        if addrs.len() >= MAX_VERIFY_PEERS {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!("fleet peer count exceeds maximum {MAX_VERIFY_PEERS}"),
            });
        }
        let ep_hex =
            peer.effective_endpoint_id()
                .map_err(|err| VerifyRunnerError::InvalidConfig {
                    reason: err.to_string(),
                })?;
        let ep_id = parse_endpoint_id(ep_hex, "peer.endpoint_id")?;
        if let Some(sock) = resolve_peer_verify_socket(peer)? {
            let _prev = addrs.insert(
                ep_hex.to_owned(),
                EndpointAddr::new(ep_id).with_ip_addr(sock),
            );
        }
    }
    Ok(addrs)
}

fn resolve_peer_verify_socket(
    peer: &IrohFleetPeerConfig,
) -> Result<Option<SocketAddr>, VerifyRunnerError> {
    if let Some(endpoints) = &peer.endpoints
        && let Some(raw_uri) = endpoints.get("verify")
    {
        let Some((_, host_port)) = raw_uri.split_once('@') else {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "peer '{}' has malformed endpoints.verify URI '{raw_uri}'",
                    peer.host
                ),
            });
        };
        let sock =
            host_port
                .parse::<SocketAddr>()
                .map_err(|err| VerifyRunnerError::InvalidConfig {
                    reason: format!(
                        "peer '{}' has invalid endpoints.verify socket '{host_port}': {err}",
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
        .map_err(|err| VerifyRunnerError::InvalidConfig {
            reason: format!(
                "peer '{}' has invalid lan_ipv4 '{ip_str}': {err}",
                peer.host
            ),
        })?;
    Ok(Some(SocketAddr::new(ip, DEFAULT_VERIFY_UDP_PORT)))
}

/// Bind an Iroh [`Endpoint`] with explicit [`SecretKey`], [`VerifyRelayPolicy`], and
/// [`VerifyBindScope`], waiting until its local address is initialized within `op_timeout_ms`.
///
/// # Errors
/// Returns [`VerifyRunnerError`] on bind failure or initialization timeout.
pub async fn bind_verify_endpoint(
    secret_key: SecretKey,
    relay_policy: VerifyRelayPolicy,
    bind_scope: VerifyBindScope,
    op_timeout_ms: u64,
) -> Result<Endpoint, VerifyRunnerError> {
    let relay_mode = match relay_policy {
        VerifyRelayPolicy::Disabled => RelayMode::Disabled,
        VerifyRelayPolicy::Enabled => RelayMode::Default,
    };
    let builder = Endpoint::builder(presets::Minimal)
        .relay_mode(relay_mode)
        .secret_key(secret_key);
    let builder = match bind_scope {
        VerifyBindScope::LoopbackOnly => {
            let loopback = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            builder.bind_addr(loopback).map_err(|err| {
                VerifyRunnerError::Dispatch(VerifyDispatchError::Transport {
                    detail: format!("bind_addr loopback failed: {err}"),
                })
            })?
        }
        VerifyBindScope::Socket { addr } => builder.bind_addr(addr).map_err(|err| {
            VerifyRunnerError::Dispatch(VerifyDispatchError::Transport {
                detail: format!("bind_addr '{addr}' failed: {err}"),
            })
        })?,
        VerifyBindScope::AnyInterface => builder,
    };

    let endpoint = builder.bind().await.map_err(|err| {
        VerifyRunnerError::Dispatch(VerifyDispatchError::Transport {
            detail: format!("endpoint bind failed: {err}"),
        })
    })?;

    let mut watcher = endpoint.watch_addr();
    timeout(Duration::from_millis(op_timeout_ms), async {
        loop {
            if !watcher.get().addrs.is_empty() {
                return Ok::<(), VerifyRunnerError>(());
            }
            if watcher.updated().await.is_err() {
                return Err(VerifyRunnerError::Dispatch(
                    VerifyDispatchError::Transport {
                        detail: "endpoint address watcher closed before init".to_owned(),
                    },
                ));
            }
        }
    })
    .await
    .map_err(|_| VerifyRunnerError::Timeout {
        operation: "Endpoint::watch_addr".to_owned(),
        timeout_ms: op_timeout_ms,
    })??;

    Ok(endpoint)
}

/// Bind an Ed25519-verified Iroh [`Endpoint`] and start serving `/onix/verify/1` backed by
/// [`OnixVerifyVmRunner`].
///
/// Enforces startup Ed25519 key-to-manifest `self_endpoint_id` identity binding and a non-empty
/// peer allowlist fail-closed before accepting any connections.
///
/// # Errors
/// Returns [`VerifyRunnerError`] on config/manifest error, key mismatch, empty allowlist, or bind error.
pub async fn start_verify_dispatch_server(
    config: &VerifyServeConfig,
) -> Result<VerifyDispatchServerHandle, VerifyRunnerError> {
    config.validate()?;
    let fleet = load_iroh_fleet_config(&config.fleet_manifest_path).map_err(|err| {
        VerifyRunnerError::InvalidConfig {
            reason: err.to_string(),
        }
    })?;
    let manifest_self_id =
        fleet
            .resolve_self_endpoint_id()
            .map_err(|err| VerifyRunnerError::InvalidConfig {
                reason: err.to_string(),
            })?;
    let secret_key =
        load_iroh_secret_key_readonly(&config.iroh_secret_key_path).map_err(|err| {
            VerifyRunnerError::Io {
                path: config.iroh_secret_key_path.display().to_string(),
                detail: err.to_string(),
            }
        })?;
    let key_public_hex = secret_key.public().to_string();
    if key_public_hex != manifest_self_id {
        return Err(VerifyRunnerError::SignerEndpointMismatch {
            signer: key_public_hex,
            endpoint_id: manifest_self_id,
        });
    }

    let allowed_peers = build_verify_allowlist_from_fleet(&fleet)?;
    let allowed_peer_count =
        u64::try_from(allowed_peers.len()).map_err(|_| VerifyRunnerError::InvalidConfig {
            reason: "allowed_peers count overflow".to_owned(),
        })?;
    let runner = Arc::new(OnixVerifyVmRunner::new(config.runner_config.clone())?);
    let server = VerifyDispatchServer::new(allowed_peers, runner).with_bounds(
        config.max_frame_bytes,
        config.max_log_bytes,
        config.max_receipt_bytes,
        Duration::from_millis(config.rpc_timeout_ms),
    )?;

    let endpoint = bind_verify_endpoint(
        secret_key,
        config.relay_policy,
        config.bind_scope,
        ENDPOINT_ADDR_WAIT_TIMEOUT_MS,
    )
    .await?;
    let addr = endpoint.addr();
    let router = spawn_verify_dispatch_router(endpoint, server);

    Ok(VerifyDispatchServerHandle {
        router,
        addr,
        endpoint_id: key_public_hex,
        host: fleet.host,
        allowed_peer_count,
    })
}

/// Bind and serve `/onix/verify/1` with startup Ed25519 key-to-manifest verification and
/// allowlisted [`VerifyDispatchServer`], notifying `ready_tx` (if provided) once bound and
/// shutting down gracefully when `shutdown` signals `true` or closes.
///
/// # Errors
/// Returns [`VerifyRunnerError`] on startup failure or shutdown timeout/error.
pub async fn serve_verify_dispatch(
    config: &VerifyServeConfig,
    ready_tx: Option<oneshot::Sender<EndpointAddr>>,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<VerifyServeReport, VerifyRunnerError> {
    let handle = start_verify_dispatch_server(config).await?;
    if let Some(tx) = ready_tx
        && let Err(_unsent) = tx.send(handle.addr())
    {
        eprintln!(
            "onixos-verify: note: ready_tx receiver dropped before server ready notification"
        );
    }

    while !*shutdown.borrow() {
        if shutdown.changed().await.is_err() {
            break;
        }
    }

    handle.shutdown(config.shutdown_timeout_ms).await
}

/// Parameters for [`dispatch_verify_to_best_peer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyDispatchParams {
    pub candidates: Vec<VerifierPeerCandidate>,
    pub required_store_roots: BTreeSet<String>,
    pub min_free_bytes: u64,
    pub peer_addrs: BTreeMap<String, EndpointAddr>,
    pub request: VerifyJobRequest,
    pub max_frame_bytes: u64,
    pub max_log_bytes: u64,
    pub max_receipt_bytes: u64,
    pub rpc_timeout_ms: u64,
}

impl VerifyDispatchParams {
    /// Construct dispatch parameters with default protocol bounds.
    #[must_use]
    pub fn with_default_bounds(
        candidates: Vec<VerifierPeerCandidate>,
        required_store_roots: BTreeSet<String>,
        min_free_bytes: u64,
        peer_addrs: BTreeMap<String, EndpointAddr>,
        request: VerifyJobRequest,
    ) -> Self {
        Self {
            candidates,
            required_store_roots,
            min_free_bytes,
            peer_addrs,
            request,
            max_frame_bytes: DEFAULT_VERIFY_FRAME_BYTES_U64,
            max_log_bytes: DEFAULT_VERIFY_LOG_BYTES_U64,
            max_receipt_bytes: DEFAULT_VERIFY_RECEIPT_BYTES_U64,
            rpc_timeout_ms: DEFAULT_VERIFY_COMMAND_TIMEOUT_MS,
        }
    }
}

/// Select the healthiest KVM peer with highest store overlap via [`select_best_kvm_verifier`],
/// dial `/onix/verify/1` via [`VerifyDispatchClient`], stream serial logs to `on_log`,
/// enforce `passed == true` + verified `receipt_blake3` / `generation_blake3`, and return
/// both the selected verifier and the verified [`VerifyDispatchOutcome`].
///
/// # Errors
/// Returns [`VerifyRunnerError`] on invalid request, no eligible KVM verifier, missing peer
/// address, transport/RPC failure, tampered receipt, or `passed == false`.
pub async fn dispatch_verify_to_best_peer_with_selection<F>(
    endpoint: Endpoint,
    params: &VerifyDispatchParams,
    on_log: F,
) -> Result<(SelectedKvmVerifier, VerifyDispatchOutcome), VerifyRunnerError>
where
    F: FnMut(&str),
{
    params.request.validate()?;
    let selected = select_best_kvm_verifier(
        &params.candidates,
        &params.required_store_roots,
        params.min_free_bytes,
    )?;
    let Some(peer_addr) = params.peer_addrs.get(&selected.endpoint_id).cloned() else {
        return Err(VerifyRunnerError::PeerAddressUnavailable {
            endpoint_id: selected.endpoint_id,
        });
    };

    let client = VerifyDispatchClient::new(endpoint).with_bounds(
        params.max_frame_bytes,
        params.max_log_bytes,
        params.max_receipt_bytes,
        Duration::from_millis(params.rpc_timeout_ms),
    )?;
    let outcome = client
        .dispatch_verify(peer_addr, &params.request, on_log)
        .await?;
    if !outcome.result.passed {
        return Err(VerifyRunnerError::VerificationFailed {
            host: params.request.host.clone(),
            generation_blake3: outcome.result.generation_blake3,
            receipt_blake3: outcome.result.receipt_blake3,
        });
    }
    Ok((selected, outcome))
}

/// Select the healthiest KVM peer with highest store overlap via [`select_best_kvm_verifier`],
/// dial `/onix/verify/1` via [`VerifyDispatchClient`], stream serial logs to `on_log`, and
/// return the verified [`VerifyDispatchOutcome`].
///
/// # Errors
/// Returns [`VerifyRunnerError`] on any selection, transport, or verification failure.
pub async fn dispatch_verify_to_best_peer<F>(
    endpoint: Endpoint,
    params: &VerifyDispatchParams,
    on_log: F,
) -> Result<VerifyDispatchOutcome, VerifyRunnerError>
where
    F: FnMut(&str),
{
    let (_selected, outcome) =
        dispatch_verify_to_best_peer_with_selection(endpoint, params, on_log).await?;
    Ok(outcome)
}

/// Structured JSON output emitted by [`run_verify_dispatch_from_args`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifyDispatchCliReport {
    pub schema: String,
    pub selected_verifier_endpoint_id: String,
    pub overlap_count: u64,
    pub passed: bool,
    pub generation_blake3: String,
    pub receipt_blake3: String,
    pub total_log_bytes: u64,
    pub streamed_log_chunks: u64,
    pub receipt_json: String,
}

const VERIFY_SERVE_HELP_TEXT: &str = "\
usage: kiln iroh-converge daemon verify-serve [options]

Serve live /onix/verify/1 remote QEMU/KVM verification jobs backed by `onix verify-vm`.

options:
  --fleet <path>                 Fleet manifest path (default: /etc/kiln/iroh-fleet.json)
  --iroh-secret-key <path>       Path to Ed25519 Iroh secret key file (required; must match manifest self endpoint_id)
  --onix-bin <path>              Path to `onix` executable (default: onix)
  --work-dir <path>              Directory for isolated per-job temp receipts (default: /var/lib/onixos-verify)
  --base-image <path>            Optional CoW qcow2 base image forwarded to `onix verify-vm`
  --command-timeout-ms <u64>     Per-job `onix verify-vm` timeout in ms (default: 300000)
  --shutdown-timeout-ms <u64>    Graceful shutdown timeout in ms (default: 5000)
  --bind-addr <ip:port>          Explicit UDP socket bind address
  --loopback-only <bool>         Bind Iroh endpoint on 127.0.0.1 only (default: false)
  --relay-enabled <bool>         Enable Iroh relay fallback (default: false)
  -h, --help";

const VERIFY_DISPATCH_HELP_TEXT: &str = "\
usage: kiln iroh-converge daemon verify-dispatch [options]

Select the best KVM verifier from the fleet manifest and dispatch a /onix/verify/1 job.

options:
  --fleet <path>                 Fleet manifest path (default: /etc/kiln/iroh-fleet.json)
  --iroh-secret-key <path>       Path to Ed25519 Iroh secret key file (required)
  --host <name>                  Target host name to verify (required)
  --generation <store_path>      Target /nix/store/... generation path (required)
  --generation-blake3 <64-hex>   Expected canonical 64-hex generation BLAKE3 digest (required)
  --from-gen <store_path>        Optional previous generation store path
  --require-store-root <path>    Required store root for overlap ranking (repeatable)
  --min-free-bytes <u64>         Minimum free disk bytes required on verifier (default: manifest min_free_bytes)
  --rpc-timeout-ms <u64>         Verification RPC timeout in ms (default: 300000)
  --loopback-only <bool>         Bind client Iroh endpoint on 127.0.0.1 only (default: false)
  --relay-enabled <bool>         Enable Iroh relay fallback (default: false)
  -h, --help";

/// CLI entrypoint for serving `/onix/verify/1` until `SIGINT`/`SIGTERM`.
///
/// # Errors
/// Returns [`IrohConvergeError`] on invalid arguments, config/key mismatch, or server failure.
pub fn run_verify_serve_from_args(args: &[String]) -> Result<String, IrohConvergeError> {
    let mut fleet_path = PathBuf::from(DEFAULT_IROH_FLEET_CONFIG_PATH);
    let mut secret_key_path: Option<PathBuf> = None;
    let mut onix_bin = PathBuf::from("onix");
    let mut work_dir = PathBuf::from(DEFAULT_VERIFY_WORK_DIR);
    let mut base_image: Option<PathBuf> = None;
    let mut command_timeout_ms = DEFAULT_VERIFY_COMMAND_TIMEOUT_MS;
    let mut shutdown_timeout_ms = DEFAULT_VERIFY_SHUTDOWN_TIMEOUT_MS;
    let mut bind_addr: Option<SocketAddr> = None;
    let mut loopback_only = false;
    let mut relay_enabled = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(VERIFY_SERVE_HELP_TEXT.to_owned()),
            "--fleet" => {
                fleet_path = PathBuf::from(next_arg(args, &mut idx, "--fleet")?);
            }
            "--iroh-secret-key" => {
                secret_key_path = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--iroh-secret-key",
                )?));
            }
            "--onix-bin" => {
                onix_bin = PathBuf::from(next_arg(args, &mut idx, "--onix-bin")?);
            }
            "--work-dir" => {
                work_dir = PathBuf::from(next_arg(args, &mut idx, "--work-dir")?);
            }
            "--base-image" => {
                base_image = Some(PathBuf::from(next_arg(args, &mut idx, "--base-image")?));
            }
            "--command-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--command-timeout-ms")?;
                command_timeout_ms = parse_verify_u64("--command-timeout-ms", &raw)?;
            }
            "--shutdown-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--shutdown-timeout-ms")?;
                shutdown_timeout_ms = parse_verify_u64("--shutdown-timeout-ms", &raw)?;
            }
            "--bind-addr" => {
                let raw = next_arg(args, &mut idx, "--bind-addr")?;
                let parsed =
                    raw.parse::<SocketAddr>()
                        .map_err(|err| IrohConvergeError::InvalidArgs {
                            reason: format!("invalid --bind-addr '{raw}': {err}"),
                        })?;
                bind_addr = Some(parsed);
            }
            "--loopback-only" => {
                let raw = next_arg(args, &mut idx, "--loopback-only")?;
                loopback_only = parse_bool_flag("--loopback-only", &raw)?;
            }
            "--relay-enabled" => {
                let raw = next_arg(args, &mut idx, "--relay-enabled")?;
                relay_enabled = parse_bool_flag("--relay-enabled", &raw)?;
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected verify-serve argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let key_path = secret_key_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --iroh-secret-key <path>".to_owned(),
    })?;
    let bind_scope = match (bind_addr, loopback_only) {
        (Some(_), true) => {
            return Err(IrohConvergeError::InvalidArgs {
                reason: "cannot specify both --bind-addr and --loopback-only true".to_owned(),
            });
        }
        (Some(addr), false) => VerifyBindScope::Socket { addr },
        (None, true) => VerifyBindScope::LoopbackOnly,
        (None, false) => VerifyBindScope::AnyInterface,
    };
    let relay_policy = if relay_enabled {
        VerifyRelayPolicy::Enabled
    } else {
        VerifyRelayPolicy::Disabled
    };

    let mut runner_config = OnixVerifyVmRunnerConfig::with_defaults(work_dir);
    runner_config.onix_bin = onix_bin;
    runner_config.base_image = base_image;
    runner_config.command_timeout_ms = command_timeout_ms;

    let mut serve_config =
        VerifyServeConfig::with_defaults(fleet_path, key_path, runner_config.work_dir.clone());
    serve_config.runner_config = runner_config;
    serve_config.relay_policy = relay_policy;
    serve_config.bind_scope = bind_scope;
    serve_config.rpc_timeout_ms = command_timeout_ms;
    serve_config.shutdown_timeout_ms = shutdown_timeout_ms;
    serve_config
        .validate()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: err.to_string(),
        })?;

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
                            "onixos-verify: shutdown channel already closed on signal: {err}"
                        );
                    }
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        });
        serve_verify_dispatch(&serve_config, None, &mut shutdown_rx).await
    });

    for sig_id in sig_ids {
        let _unregistered = signal_hook::low_level::unregister(sig_id);
    }

    let report = run_result.map_err(|err| IrohConvergeError::InvalidConfig {
        reason: err.to_string(),
    })?;
    serde_json::to_string_pretty(&report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "verify-serve report".to_owned(),
        detail: err.to_string(),
    })
}

/// CLI entrypoint for dispatching a `/onix/verify/1` verification job to the best KVM peer
/// in `onix.iroh-fleet.v1`.
///
/// # Errors
/// Returns [`IrohConvergeError`] on invalid arguments, config/key mismatch, or verification failure.
pub fn run_verify_dispatch_from_args(args: &[String]) -> Result<String, IrohConvergeError> {
    let mut fleet_path = PathBuf::from(DEFAULT_IROH_FLEET_CONFIG_PATH);
    let mut secret_key_path: Option<PathBuf> = None;
    let mut host: Option<String> = None;
    let mut generation_store_path: Option<String> = None;
    let mut generation_blake3: Option<String> = None;
    let mut from_gen_store_path: Option<String> = None;
    let mut required_store_roots: BTreeSet<String> = BTreeSet::new();
    let mut min_free_bytes_override: Option<u64> = None;
    let mut rpc_timeout_ms = DEFAULT_VERIFY_COMMAND_TIMEOUT_MS;
    let mut loopback_only = false;
    let mut relay_enabled = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(VERIFY_DISPATCH_HELP_TEXT.to_owned()),
            "--fleet" => {
                fleet_path = PathBuf::from(next_arg(args, &mut idx, "--fleet")?);
            }
            "--iroh-secret-key" => {
                secret_key_path = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--iroh-secret-key",
                )?));
            }
            "--host" => {
                host = Some(next_arg(args, &mut idx, "--host")?);
            }
            "--generation" => {
                generation_store_path = Some(next_arg(args, &mut idx, "--generation")?);
            }
            "--generation-blake3" => {
                generation_blake3 = Some(next_arg(args, &mut idx, "--generation-blake3")?);
            }
            "--from-gen" => {
                from_gen_store_path = Some(next_arg(args, &mut idx, "--from-gen")?);
            }
            "--require-store-root" => {
                if required_store_roots.len() >= MAX_REQUIRED_STORE_ROOTS {
                    return Err(IrohConvergeError::InvalidArgs {
                        reason: format!(
                            "too many --require-store-root entries (max {MAX_REQUIRED_STORE_ROOTS})"
                        ),
                    });
                }
                let root = next_arg(args, &mut idx, "--require-store-root")?;
                let _inserted = required_store_roots.insert(root);
            }
            "--min-free-bytes" => {
                let raw = next_arg(args, &mut idx, "--min-free-bytes")?;
                min_free_bytes_override = Some(parse_verify_u64("--min-free-bytes", &raw)?);
            }
            "--rpc-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--rpc-timeout-ms")?;
                rpc_timeout_ms = parse_verify_u64("--rpc-timeout-ms", &raw)?;
            }
            "--loopback-only" => {
                let raw = next_arg(args, &mut idx, "--loopback-only")?;
                loopback_only = parse_bool_flag("--loopback-only", &raw)?;
            }
            "--relay-enabled" => {
                let raw = next_arg(args, &mut idx, "--relay-enabled")?;
                relay_enabled = parse_bool_flag("--relay-enabled", &raw)?;
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected verify-dispatch argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let key_path = secret_key_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --iroh-secret-key <path>".to_owned(),
    })?;
    let host_val = host.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --host <name>".to_owned(),
    })?;
    let gen_path = generation_store_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --generation <store_path>".to_owned(),
    })?;
    let gen_b3 = generation_blake3.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --generation-blake3 <64-hex>".to_owned(),
    })?;

    let request = VerifyJobRequest {
        host: host_val,
        generation_store_path: gen_path,
        generation_blake3: gen_b3,
        from_gen_store_path,
    };
    request
        .validate()
        .map_err(|err| IrohConvergeError::InvalidArgs {
            reason: err.to_string(),
        })?;

    let fleet = load_iroh_fleet_config(&fleet_path)?;
    let manifest_self_id = fleet.resolve_self_endpoint_id()?;
    let secret_key =
        load_iroh_secret_key_readonly(&key_path).map_err(|err| IrohConvergeError::Io {
            path: key_path.display().to_string(),
            detail: err.to_string(),
        })?;
    if secret_key.public().to_string() != manifest_self_id {
        return Err(IrohConvergeError::InvalidConfig {
            reason: format!(
                "secret key public ID '{}' does not match manifest self endpoint_id '{manifest_self_id}'",
                secret_key.public()
            ),
        });
    }

    let peer_addrs = resolve_verify_peer_addrs_from_fleet(&fleet).map_err(|err| {
        IrohConvergeError::InvalidConfig {
            reason: err.to_string(),
        }
    })?;
    let min_free_bytes = min_free_bytes_override.unwrap_or(fleet.min_free_bytes);
    let mut candidates = Vec::new();
    for peer in &fleet.peers {
        if candidates.len() >= MAX_VERIFY_PEERS {
            break;
        }
        let ep = peer.effective_endpoint_id()?.to_owned();
        if !peer_addrs.contains_key(&ep) {
            continue;
        }
        candidates.push(VerifierPeerCandidate {
            endpoint_id: ep,
            has_kvm: peer.verify_kvm,
            disk_free_bytes: min_free_bytes.max(DEFAULT_MIN_FREE_BYTES),
            known_store_paths: BTreeSet::new(),
            healthy: true,
        });
    }

    let mut params = VerifyDispatchParams::with_default_bounds(
        candidates,
        required_store_roots,
        min_free_bytes,
        peer_addrs,
        request,
    );
    params.rpc_timeout_ms = rpc_timeout_ms;

    let relay_policy = if relay_enabled {
        VerifyRelayPolicy::Enabled
    } else {
        VerifyRelayPolicy::Disabled
    };
    let bind_scope = if loopback_only {
        VerifyBindScope::LoopbackOnly
    } else {
        VerifyBindScope::AnyInterface
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: format!("failed to build tokio runtime: {err}"),
        })?;

    let (selected, outcome) = runtime
        .block_on(async move {
            let endpoint = bind_verify_endpoint(
                secret_key,
                relay_policy,
                bind_scope,
                ENDPOINT_ADDR_WAIT_TIMEOUT_MS,
            )
            .await?;
            let result =
                dispatch_verify_to_best_peer_with_selection(endpoint.clone(), &params, |chunk| {
                    eprint!("{chunk}");
                })
                .await;
            endpoint.close().await;
            result
        })
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: err.to_string(),
        })?;

    let overlap_count =
        u64::try_from(selected.overlap_count).map_err(|_| IrohConvergeError::InvalidConfig {
            reason: "overlap_count overflow".to_owned(),
        })?;
    let total_log_bytes =
        u64::try_from(outcome.total_log_bytes).map_err(|_| IrohConvergeError::InvalidConfig {
            reason: "total_log_bytes overflow".to_owned(),
        })?;
    let streamed_log_chunks = u64::try_from(outcome.streamed_logs.len()).map_err(|_| {
        IrohConvergeError::InvalidConfig {
            reason: "streamed_log_chunks overflow".to_owned(),
        }
    })?;

    let cli_report = VerifyDispatchCliReport {
        schema: VERIFY_DISPATCH_REPORT_SCHEMA.to_owned(),
        selected_verifier_endpoint_id: selected.endpoint_id,
        overlap_count,
        passed: outcome.result.passed,
        generation_blake3: outcome.result.generation_blake3,
        receipt_blake3: outcome.result.receipt_blake3,
        total_log_bytes,
        streamed_log_chunks,
        receipt_json: outcome.result.receipt_json,
    };
    serde_json::to_string_pretty(&cli_report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "verify-dispatch report".to_owned(),
        detail: err.to_string(),
    })
}

fn parse_verify_u64(flag: &str, raw: &str) -> Result<u64, IrohConvergeError> {
    raw.parse::<u64>()
        .map_err(|_| IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' expects an unsigned integer, got '{raw}'"),
        })
}

fn validate_path_arg(path: &Path, field: &str) -> Result<(), VerifyRunnerError> {
    let raw = path.to_string_lossy();
    if raw.is_empty() || raw.starts_with('-') || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(VerifyRunnerError::InvalidConfig {
            reason: format!(
                "invalid {field} '{}': must be non-empty, not start with '-', and contain no control characters",
                path.display()
            ),
        });
    }
    Ok(())
}

fn ensure_non_symlink_directory(dir: &Path) -> Result<(), VerifyDispatchError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(VerifyDispatchError::RunnerFailed {
                    message: format!(
                        "refusing symlink or non-directory work_dir '{}'",
                        dir.display()
                    ),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|create_err| VerifyDispatchError::RunnerFailed {
                message: format!(
                    "failed to create work_dir '{}': {create_err}",
                    dir.display()
                ),
            })?;
            let post_meta = fs::symlink_metadata(dir).map_err(|meta_err| {
                VerifyDispatchError::RunnerFailed {
                    message: format!("failed to stat work_dir '{}': {meta_err}", dir.display()),
                }
            })?;
            if post_meta.file_type().is_symlink() || !post_meta.is_dir() {
                return Err(VerifyDispatchError::RunnerFailed {
                    message: format!(
                        "work_dir '{}' is a symlink or non-directory after creation",
                        dir.display()
                    ),
                });
            }
            Ok(())
        }
        Err(err) => Err(VerifyDispatchError::RunnerFailed {
            message: format!("cannot stat work_dir '{}': {err}", dir.display()),
        }),
    }
}

fn resolve_executable_path_buf(program: &Path) -> Option<PathBuf> {
    if program.is_absolute() {
        return program.is_file().then(|| program.to_path_buf());
    }
    let raw = program.to_str()?;
    if raw.is_empty() {
        return None;
    }
    if raw.contains('/') {
        return program.is_file().then(|| program.to_path_buf());
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(raw);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Validate a canonical 64-hex Ed25519 key identifier (re-exported helper for tests/callers).
///
/// # Errors
/// Returns [`VerifyRunnerError::FleetState`] if `hex` is invalid.
pub fn validate_verifier_endpoint_id(hex: &str) -> Result<(), VerifyRunnerError> {
    let _vk = parse_ed25519_public_key_hex(hex, "endpoint_id")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::ops_tools::common::test_helpers::ScopedTempDir;

    const TEST_GEN_PATH: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const TEST_PREV_GEN_PATH: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    #[derive(Clone, Copy)]
    enum StubReceiptOutcome {
        Pass,
        Fail,
        TamperReceiptBlake3,
        WrongGenerationBlake3,
        NonZeroExit,
        HangForTimeout,
    }

    /// Build a real `onixos.boot-login-gate.v2` receipt JSON string and its canonical BLAKE3.
    fn build_v2_receipt_json(
        host: &str,
        gen_path: &str,
        gen_blake3: &str,
        passed_flag: StubReceiptOutcome,
    ) -> Result<(String, String), VerifyRunnerError> {
        let passed = !matches!(passed_flag, StubReceiptOutcome::Fail);
        let mut obj = serde_json::Map::new();
        let _p = obj.insert("schema".to_owned(), Value::from(VERIFY_RECEIPT_SCHEMA_V2));
        let _p = obj.insert(
            "overall".to_owned(),
            Value::from(if passed { "PASS" } else { "FAIL" }),
        );
        let _p = obj.insert("passed".to_owned(), Value::from(passed));
        let _p = obj.insert("failed_gates".to_owned(), Value::Array(Vec::new()));
        let _p = obj.insert("generation".to_owned(), Value::from(gen_path));
        let _p = obj.insert("generation_blake3".to_owned(), Value::from(gen_blake3));
        let _p = obj.insert("machine".to_owned(), Value::from(host));
        let _p = obj.insert(
            "gates".to_owned(),
            serde_json::json!({
                "gate1_user_password_unit": { "passed": true },
                "gate10_login_shell_closure": { "passed": passed },
                "gate11_watchdog_and_boot_bless": { "passed": passed }
            }),
        );
        let pre = serde_json::to_string(&Value::Object(obj.clone())).map_err(|err| {
            VerifyRunnerError::InvalidConfig {
                reason: err.to_string(),
            }
        })?;
        let mut receipt_b3 = compute_canonical_receipt_blake3(&pre)?;
        if matches!(passed_flag, StubReceiptOutcome::TamperReceiptBlake3) {
            receipt_b3 = hash_of("tampered-receipt-digest");
        }
        let _p = obj.insert("receipt_blake3".to_owned(), Value::from(receipt_b3.clone()));
        let full = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|err| {
            VerifyRunnerError::InvalidConfig {
                reason: err.to_string(),
            }
        })?;
        Ok((full, receipt_b3))
    }

    /// Compile a tiny pure-Rust native ELF stub binary into `dir` (zero bash/python/std::os::unix!).
    fn compile_onix_verify_stub(
        dir: &Path,
        name: &str,
        receipt_payload: &str,
        outcome: StubReceiptOutcome,
    ) -> Result<PathBuf, VerifyRunnerError> {
        let receipt_src_path = dir.join(format!("{name}-fixture-receipt.json"));
        fs::write(&receipt_src_path, receipt_payload).map_err(|err| VerifyRunnerError::Io {
            path: receipt_src_path.display().to_string(),
            detail: err.to_string(),
        })?;

        let exit_code = match outcome {
            StubReceiptOutcome::NonZeroExit => 42,
            _ => 0,
        };
        let sleep_ms = match outcome {
            StubReceiptOutcome::HangForTimeout => 10_000u64,
            _ => 0u64,
        };
        let receipt_src_escaped = receipt_src_path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let stub_rs_path = dir.join(format!("{name}.rs"));
        let stub_bin_path = dir.join(name);
        let stub_source = format!(
            r#"
use std::env;
use std::fs;
use std::io::Write;
use std::process;
use std::thread;
use std::time::Duration;

fn main() {{
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) != Some("verify-vm") {{
        eprintln!("expected verify-vm subcommand");
        process::exit(2);
    }}
    let mut output_path = None;
    let mut host = String::new();
    let mut saw_run_qemu = false;
    let mut saw_json = false;
    let mut i = 2usize;
    while i < args.len() {{
        match args[i].as_str() {{
            "--run-qemu" => saw_run_qemu = true,
            "--json" => saw_json = true,
            "--host" => {{
                i += 1;
                if let Some(v) = args.get(i) {{ host = v.clone(); }}
            }}
            "--output" => {{
                i += 1;
                if let Some(v) = args.get(i) {{ output_path = Some(v.clone()); }}
            }}
            "--generation" | "--from-gen" | "--base-image" => {{
                i += 1;
            }}
            other => {{
                eprintln!("unexpected flag: {{other}}");
                process::exit(3);
            }}
        }}
        i += 1;
    }}
    if !saw_run_qemu || !saw_json {{
        eprintln!("missing --run-qemu or --json");
        process::exit(4);
    }}
    println!("[qemu:{{host}}] booting kernel over virtio-serial");
    let _ = std::io::stdout().flush();
    eprintln!("[qemu:{{host}}] gate1-11 probe complete");
    let _ = std::io::stderr().flush();
    if {sleep_ms} > 0 {{
        thread::sleep(Duration::from_millis({sleep_ms}));
    }}
    if let Some(out) = output_path {{
        let bytes = match fs::read("{receipt_src_escaped}") {{
            Ok(b) => b,
            Err(_) => process::exit(5),
        }};
        if fs::write(&out, bytes).is_err() {{
            process::exit(6);
        }}
    }}
    process::exit({exit_code});
}}
"#
        );
        fs::write(&stub_rs_path, stub_source).map_err(|err| VerifyRunnerError::Io {
            path: stub_rs_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let status = Command::new("rustc")
            .arg(&stub_rs_path)
            .arg("-o")
            .arg(&stub_bin_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| VerifyRunnerError::Io {
                path: stub_bin_path.display().to_string(),
                detail: format!("rustc failed: {err}"),
            })?;
        if !status.status.success() {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!(
                    "failed to compile verify test stub: {}",
                    String::from_utf8_lossy(&status.stderr)
                ),
            });
        }
        Ok(stub_bin_path)
    }

    fn write_fleet_and_key(
        dir: &Path,
        tag: &str,
        self_host: &str,
        self_key: &SecretKey,
        allowed_peers: &[(&str, &SecretKey, bool)],
    ) -> Result<(PathBuf, PathBuf), VerifyRunnerError> {
        let key_path = dir.join(format!("{tag}.key"));
        fs::write(&key_path, self_key.to_bytes()).map_err(|err| VerifyRunnerError::Io {
            path: key_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let mut peers_json = Vec::with_capacity(allowed_peers.len());
        for (peer_host, peer_key, has_kvm) in allowed_peers {
            let ep_id = peer_key.public().to_string();
            peers_json.push(serde_json::json!({
                "host": peer_host,
                "endpoint_id": ep_id,
                "verify_kvm": has_kvm,
                "raft_voter": true,
                "rollout_wave": 0
            }));
        }
        let manifest_path = dir.join(format!("{tag}-fleet.json"));
        let manifest = serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "host": self_host,
            "peers": peers_json
        })
        .to_string();
        fs::write(&manifest_path, manifest).map_err(|err| VerifyRunnerError::Io {
            path: manifest_path.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok((manifest_path, key_path))
    }

    #[tokio::test]
    async fn live_two_node_loopback_verify_dispatch_streams_logs_and_verifies_v2_receipt()
    -> Result<(), VerifyRunnerError> {
        let dir = ScopedTempDir::new("kiln-verify-runner", "happy").map_err(|detail| {
            VerifyRunnerError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let server_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let rogue_key = SecretKey::generate();

        let (manifest_path, server_key_path) = write_fleet_and_key(
            &dir.path,
            "verifier",
            "britton-desktop",
            &server_key,
            &[
                ("britton-desktop", &server_key, true),
                ("aspen1", &client_key, false),
            ],
        )?;

        let gen_b3 = hash_of("aspen1-live-verify-gen-1");
        let (receipt_json, expected_receipt_b3) =
            build_v2_receipt_json("aspen1", TEST_GEN_PATH, &gen_b3, StubReceiptOutcome::Pass)?;
        let stub_bin = compile_onix_verify_stub(
            &dir.path,
            "onix-stub-pass",
            &receipt_json,
            StubReceiptOutcome::Pass,
        )?;

        let work_dir = dir.path.join("verify-work");
        let mut serve_cfg =
            VerifyServeConfig::with_defaults(manifest_path, server_key_path, work_dir.clone());
        serve_cfg.runner_config.onix_bin = stub_bin;
        serve_cfg.runner_config.command_timeout_ms = 15_000;
        serve_cfg.rpc_timeout_ms = 15_000;
        serve_cfg.bind_scope = VerifyBindScope::LoopbackOnly;
        serve_cfg.relay_policy = VerifyRelayPolicy::Disabled;

        let (ready_tx, ready_rx) = oneshot::channel();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(async move {
            serve_verify_dispatch(&serve_cfg, Some(ready_tx), &mut shutdown_rx).await
        });

        let server_addr = timeout(Duration::from_secs(10), ready_rx)
            .await
            .map_err(|_| VerifyRunnerError::Timeout {
                operation: "server_ready".to_owned(),
                timeout_ms: 10_000,
            })?
            .map_err(|err| VerifyRunnerError::InvalidConfig {
                reason: format!("ready channel dropped: {err}"),
            })?;

        let client_ep = bind_verify_endpoint(
            client_key,
            VerifyRelayPolicy::Disabled,
            VerifyBindScope::LoopbackOnly,
            10_000,
        )
        .await?;

        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: TEST_GEN_PATH.to_owned(),
            generation_blake3: gen_b3.clone(),
            from_gen_store_path: Some(TEST_PREV_GEN_PATH.to_owned()),
        };

        let server_ep_id = server_key.public().to_string();
        let non_kvm_id = SecretKey::generate().public().to_string();
        let required_roots: BTreeSet<String> = [TEST_GEN_PATH.to_owned()].into_iter().collect();
        let candidates = vec![
            VerifierPeerCandidate {
                endpoint_id: non_kvm_id,
                has_kvm: false,
                disk_free_bytes: 50 * DEFAULT_MIN_FREE_BYTES,
                known_store_paths: required_roots.clone(),
                healthy: true,
            },
            VerifierPeerCandidate {
                endpoint_id: server_ep_id.clone(),
                has_kvm: true,
                disk_free_bytes: 20 * DEFAULT_MIN_FREE_BYTES,
                known_store_paths: required_roots.clone(),
                healthy: true,
            },
        ];
        let mut peer_addrs = BTreeMap::new();
        let _prev = peer_addrs.insert(server_ep_id, server_addr.clone());

        let mut dispatch_params = VerifyDispatchParams::with_default_bounds(
            candidates,
            required_roots,
            DEFAULT_MIN_FREE_BYTES,
            peer_addrs,
            request.clone(),
        );
        dispatch_params.rpc_timeout_ms = 15_000;

        let mut observed_logs = Vec::new();
        let outcome = dispatch_verify_to_best_peer(client_ep.clone(), &dispatch_params, |chunk| {
            if observed_logs.len() < 64 {
                observed_logs.push(chunk.to_owned());
            }
        })
        .await?;

        assert!(outcome.result.passed);
        assert_eq!(outcome.result.generation_blake3, gen_b3);
        assert_eq!(outcome.result.receipt_blake3, expected_receipt_b3);
        let combined_logs = observed_logs.concat();
        assert!(combined_logs.contains("[qemu:aspen1] booting kernel over virtio-serial"));
        assert!(combined_logs.contains("[qemu:aspen1] gate1-11 probe complete"));

        // Verify RAII temp job dir cleanup left work_dir empty!
        let remaining = fs::read_dir(&work_dir)
            .map_err(|err| VerifyRunnerError::Io {
                path: work_dir.display().to_string(),
                detail: err.to_string(),
            })?
            .count();
        assert_eq!(remaining, 0);

        // Unallowlisted peer dialing /onix/verify/1 MUST be rejected fail-closed!
        let rogue_ep = bind_verify_endpoint(
            rogue_key,
            VerifyRelayPolicy::Disabled,
            VerifyBindScope::LoopbackOnly,
            10_000,
        )
        .await?;
        let rogue_client = VerifyDispatchClient::new(rogue_ep.clone());
        let denied = rogue_client
            .dispatch_verify(server_addr, &request, |_| {})
            .await;
        assert!(denied.is_err());

        client_ep.close().await;
        rogue_ep.close().await;

        if let Err(err) = shutdown_tx.send(true) {
            return Err(VerifyRunnerError::InvalidConfig {
                reason: format!("failed to signal verify server shutdown: {err}"),
            });
        }
        let serve_report =
            server_task
                .await
                .map_err(|err| VerifyRunnerError::InvalidConfig {
                    reason: format!("server task join failed: {err}"),
                })??;
        assert_eq!(serve_report.schema, VERIFY_SERVE_REPORT_SCHEMA);
        assert_eq!(serve_report.host, "britton-desktop");
        assert_eq!(serve_report.allowed_peer_count, 2);
        Ok(())
    }

    #[tokio::test]
    async fn live_loopback_verify_rejects_tampered_receipt_wrong_gen_failed_pass_and_key_mismatch()
    -> Result<(), VerifyRunnerError> {
        let dir = ScopedTempDir::new("kiln-verify-runner", "fail-closed").map_err(|detail| {
            VerifyRunnerError::Io {
                path: "tempdir".to_owned(),
                detail,
            }
        })?;
        let server_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let wrong_key = SecretKey::generate();

        // 1. Startup Ed25519 key <-> manifest identity mismatch MUST fail closed!
        let (manifest_path, server_key_path) = write_fleet_and_key(
            &dir.path,
            "verifier",
            "britton-desktop",
            &server_key,
            &[
                ("britton-desktop", &server_key, true),
                ("aspen1", &client_key, false),
            ],
        )?;
        let wrong_key_path = dir.path.join("wrong.key");
        fs::write(&wrong_key_path, wrong_key.to_bytes()).map_err(|err| VerifyRunnerError::Io {
            path: wrong_key_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let mismatch_cfg = VerifyServeConfig::with_defaults(
            manifest_path.clone(),
            wrong_key_path,
            dir.path.join("mismatch-work"),
        );
        assert!(matches!(
            start_verify_dispatch_server(&mismatch_cfg).await,
            Err(VerifyRunnerError::SignerEndpointMismatch { .. })
        ));

        let expected_gen_b3 = hash_of("aspen1-expected-gen");
        let wrong_gen_b3 = hash_of("aspen1-wrong-gen");
        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: TEST_GEN_PATH.to_owned(),
            generation_blake3: expected_gen_b3.clone(),
            from_gen_store_path: None,
        };

        let client_ep = bind_verify_endpoint(
            client_key,
            VerifyRelayPolicy::Disabled,
            VerifyBindScope::LoopbackOnly,
            10_000,
        )
        .await?;

        let cases = [
            (
                "tampered-b3",
                expected_gen_b3.as_str(),
                StubReceiptOutcome::TamperReceiptBlake3,
            ),
            (
                "wrong-gen",
                wrong_gen_b3.as_str(),
                StubReceiptOutcome::WrongGenerationBlake3,
            ),
            (
                "passed-false",
                expected_gen_b3.as_str(),
                StubReceiptOutcome::Fail,
            ),
            (
                "nonzero-exit",
                expected_gen_b3.as_str(),
                StubReceiptOutcome::NonZeroExit,
            ),
        ];

        for (label, receipt_gen_b3, outcome_kind) in cases {
            let (receipt_json, _b3) =
                build_v2_receipt_json("aspen1", TEST_GEN_PATH, receipt_gen_b3, outcome_kind)?;
            let stub_bin = compile_onix_verify_stub(
                &dir.path,
                &format!("onix-stub-{label}"),
                &receipt_json,
                outcome_kind,
            )?;

            let mut serve_cfg = VerifyServeConfig::with_defaults(
                manifest_path.clone(),
                server_key_path.clone(),
                dir.path.join(format!("work-{label}")),
            );
            serve_cfg.runner_config.onix_bin = stub_bin;
            serve_cfg.runner_config.command_timeout_ms = 10_000;
            serve_cfg.rpc_timeout_ms = 10_000;
            serve_cfg.bind_scope = VerifyBindScope::LoopbackOnly;

            let handle = start_verify_dispatch_server(&serve_cfg).await?;
            let mut peer_addrs = BTreeMap::new();
            let _prev = peer_addrs.insert(handle.endpoint_id().to_owned(), handle.addr());
            let candidates = vec![VerifierPeerCandidate {
                endpoint_id: handle.endpoint_id().to_owned(),
                has_kvm: true,
                disk_free_bytes: 20 * DEFAULT_MIN_FREE_BYTES,
                known_store_paths: BTreeSet::new(),
                healthy: true,
            }];
            let mut params = VerifyDispatchParams::with_default_bounds(
                candidates,
                BTreeSet::new(),
                DEFAULT_MIN_FREE_BYTES,
                peer_addrs,
                request.clone(),
            );
            params.rpc_timeout_ms = 10_000;

            let dispatch_res =
                dispatch_verify_to_best_peer(client_ep.clone(), &params, |_| {}).await;
            assert!(
                matches!(
                    dispatch_res,
                    Err(VerifyRunnerError::Dispatch(
                        VerifyDispatchError::RemoteError { .. }
                    ))
                ),
                "expected fail-closed RemoteError for case '{label}', got {dispatch_res:?}"
            );
            let _report = handle.shutdown(5_000).await?;
        }

        // Timeout test: hanging stub MUST be killed and fail closed with Deadline!
        let (pass_json, _b3) = build_v2_receipt_json(
            "aspen1",
            TEST_GEN_PATH,
            &expected_gen_b3,
            StubReceiptOutcome::Pass,
        )?;
        let hang_bin = compile_onix_verify_stub(
            &dir.path,
            "onix-stub-hang",
            &pass_json,
            StubReceiptOutcome::HangForTimeout,
        )?;
        let hang_work_dir = dir.path.join("work-hang");
        let mut hang_cfg = OnixVerifyVmRunnerConfig::with_defaults(hang_work_dir.clone());
        hang_cfg.onix_bin = hang_bin;
        hang_cfg.command_timeout_ms = 1_000;
        let hang_runner = OnixVerifyVmRunner::new(hang_cfg)?;
        let (log_tx, _log_rx) = mpsc::channel(16);
        let hang_res = hang_runner.run_verify(request, log_tx).await;
        assert!(matches!(hang_res, Err(VerifyDispatchError::Deadline)));
        let remaining_after_timeout = fs::read_dir(&hang_work_dir)
            .map_err(|err| VerifyRunnerError::Io {
                path: hang_work_dir.display().to_string(),
                detail: err.to_string(),
            })?
            .count();
        assert_eq!(remaining_after_timeout, 0);

        client_ep.close().await;
        Ok(())
    }

    #[test]
    fn verify_cli_help_and_validation_fail_closed() -> Result<(), IrohConvergeError> {
        let serve_help = run_verify_serve_from_args(&["--help".to_owned()])?;
        assert!(serve_help.contains("--iroh-secret-key"));
        assert!(serve_help.contains("--onix-bin"));
        let dispatch_help = run_verify_dispatch_from_args(&["--help".to_owned()])?;
        assert!(dispatch_help.contains("--generation-blake3"));
        assert!(dispatch_help.contains("--require-store-root"));

        assert!(run_verify_serve_from_args(&[]).is_err());
        assert!(run_verify_dispatch_from_args(&[]).is_err());
        Ok(())
    }
}
