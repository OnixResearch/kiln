//! Remote QEMU/KVM verification dispatch over Iroh QUIC (`/onix/verify/1`).
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core**:
//!   - Deterministic KVM verifier selection ([`select_best_kvm_verifier`]) ranking
//!     healthy, KVM-capable peers with sufficient disk headroom by highest store-root
//!     overlap count (tie-broken by canonical `endpoint_id`).
//!   - Exact `verify-host-boot-login.sh` `compute_receipt_b3` parity
//!     ([`compute_canonical_receipt_blake3`]) stripping top-level `"receipt_blake3"`,
//!     canonicalizing JSON with sorted keys, compact separators, and ASCII-escaped
//!     non-ASCII (`\uXXXX`), and enforcing embedded `"generation_blake3"`, `"passed"`,
//!     and `"receipt_blake3"` bindings ([`validate_verify_result`]).
//! - **Hexagonal runner port**:
//!   - [`VerifyRunnerPort`] decouples the `/onix/verify/1` QUIC transport from the
//!     concrete QEMU/KVM verification engine.
//! - **Async Iroh shell**:
//!   - [`VerifyDispatchServer`] (`iroh::protocol::ProtocolHandler`) enforcing an
//!     explicit `EndpointId` allowlist, slowloris request/idle timeouts, bounded
//!     incremental frame reads, server-side receipt validation, and streaming serial logs.
//!   - [`VerifyDispatchClient`] dialing `/onix/verify/1`, enforcing log/receipt byte
//!     bounds, exact `generation_blake3` match, and canonical `receipt_blake3` integrity.

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId};
pub use onix_fleet_wire_core::canonical_json::canonical_python_json_string;
use onix_fleet_wire_core::canonical_json::try_canonical_python_json_string;
use onix_fleet_wire_core::hex::{blake3_hash_hex, is_canonical_blake3_hex};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::fleet_state_sync::{parse_ed25519_public_key_hex, validate_nix_store_path};
use crate::framed_wire::{
    FramedWireError, read_bounded_json_frame, read_bounded_json_frame_optional, reset_bidi_stream,
    write_framed_json,
};

/// Canonical Iroh ALPN for remote QEMU/KVM verification dispatch.
pub const VERIFY_ALPN: &[u8] = b"/onix/verify/1";

/// Length-prefix frame header size in bytes (big-endian `u32`).
pub const VERIFY_FRAME_HEADER_BYTES: usize = 4;
/// Tight maximum byte size for an initial [`VerifyJobRequest`] frame (16 KiB).
pub const MAX_VERIFY_REQUEST_BYTES: usize = 16 * 1024;
/// Default maximum single JSON frame payload size (1 MiB).
pub const DEFAULT_MAX_VERIFY_FRAME_BYTES: usize = 1024 * 1024;
/// Default maximum aggregate streamed serial log bytes (2 MiB).
pub const DEFAULT_MAX_VERIFY_LOG_BYTES: usize = 2 * 1024 * 1024;
/// Default maximum serialized receipt JSON size (256 KiB).
pub const DEFAULT_MAX_VERIFY_RECEIPT_BYTES: usize = 256 * 1024;
/// Default RPC deadline per remote verification job (5 minutes).
pub const DEFAULT_VERIFY_RPC_TIMEOUT: Duration = Duration::from_secs(300);
/// Default short deadline for reading the initial [`VerifyJobRequest`] (slowloris guard).
pub const DEFAULT_VERIFY_REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Default idle connection timeout when no verification streams are active.
pub const DEFAULT_VERIFY_IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);
/// Default maximum concurrent verification jobs per server.
pub const DEFAULT_MAX_CONCURRENT_VERIFY_STREAMS: usize = 8;
/// Maximum byte length of a hostname in [`VerifyJobRequest`].
pub const MAX_VERIFY_HOST_BYTES: usize = 128;
/// Maximum number of streamed log chunks buffered in one [`VerifyDispatchOutcome`].
pub const MAX_VERIFY_LOG_CHUNKS: usize = 65_536;

const VERIFY_LOG_CHANNEL_CAPACITY: usize = 64;
const PEER_DENIED_CLOSE_CODE: u32 = 403;

/// Fail-closed error type for KVM verifier selection and `/onix/verify/1` RPC dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyDispatchError {
    NoEligibleKvmVerifier,
    InvalidBounds { reason: String },
    InvalidRequest { reason: String },
    InvalidReceipt { reason: String },
    GenerationBlake3Mismatch { requested: String, received: String },
    ReceiptBlake3Mismatch { claimed: String, computed: String },
    FrameTooLarge { len: u64, max: u64 },
    LogLimitExceeded { received: usize, max: usize },
    ReceiptTooLarge { len: u64, max: u64 },
    RemoteError { message: String },
    StreamEndedWithoutCompletion,
    RunnerFailed { message: String },
    Deadline,
    Transport { detail: String },
}

impl fmt::Display for VerifyDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEligibleKvmVerifier => {
                write!(
                    f,
                    "no healthy KVM-capable peer with sufficient disk headroom found"
                )
            }
            Self::InvalidBounds { reason } => write!(f, "invalid verify dispatch bounds: {reason}"),
            Self::InvalidRequest { reason } => write!(f, "invalid verify job request: {reason}"),
            Self::InvalidReceipt { reason } => write!(f, "invalid verify receipt: {reason}"),
            Self::GenerationBlake3Mismatch {
                requested,
                received,
            } => write!(
                f,
                "verify result generation_blake3 '{received}' does not match requested '{requested}'"
            ),
            Self::ReceiptBlake3Mismatch { claimed, computed } => write!(
                f,
                "verify result receipt_blake3 '{claimed}' does not match canonical blake3 '{computed}'"
            ),
            Self::FrameTooLarge { len, max } => {
                write!(f, "verify frame length {len} exceeds maximum {max} bytes")
            }
            Self::LogLimitExceeded { received, max } => {
                write!(
                    f,
                    "streamed verification logs {received} bytes exceed maximum {max} bytes"
                )
            }
            Self::ReceiptTooLarge { len, max } => {
                write!(
                    f,
                    "verification receipt length {len} exceeds maximum {max} bytes"
                )
            }
            Self::RemoteError { message } => {
                write!(f, "remote verifier returned error: {message}")
            }
            Self::StreamEndedWithoutCompletion => {
                write!(
                    f,
                    "verification stream closed before Completed frame was received"
                )
            }
            Self::RunnerFailed { message } => write!(f, "local verify runner failed: {message}"),
            Self::Deadline => write!(f, "remote verification RPC deadline expired"),
            Self::Transport { detail } => write!(f, "verify dispatch transport error: {detail}"),
        }
    }
}

impl std::error::Error for VerifyDispatchError {}

/// Fleet peer candidate evaluated by [`select_best_kvm_verifier`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifierPeerCandidate {
    pub endpoint_id: String,
    pub has_kvm: bool,
    pub disk_free_bytes: u64,
    pub known_store_paths: BTreeSet<String>,
    pub healthy: bool,
}

/// Deterministic winner selected by [`select_best_kvm_verifier`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SelectedKvmVerifier {
    pub endpoint_id: String,
    pub overlap_count: usize,
    pub disk_free_bytes: u64,
}

/// Pure deterministic KVM verifier selector.
///
/// Filters to candidates that are:
/// - `healthy == true`
/// - `has_kvm == true`
/// - `disk_free_bytes >= min_free_bytes`
/// - valid canonical 64-hex Ed25519 `endpoint_id`
///
/// Ranks eligible peers by highest `required_store_roots` overlap count, breaking
/// ties deterministically by ascending `endpoint_id`. Fails closed with
/// [`VerifyDispatchError::NoEligibleKvmVerifier`] if no peer qualifies.
///
/// # Errors
/// Returns [`VerifyDispatchError::NoEligibleKvmVerifier`] when no candidate is eligible.
pub fn select_best_kvm_verifier(
    candidates: &[VerifierPeerCandidate],
    required_store_roots: &BTreeSet<String>,
    min_free_bytes: u64,
) -> Result<SelectedKvmVerifier, VerifyDispatchError> {
    let mut best: Option<SelectedKvmVerifier> = None;

    for candidate in candidates {
        if !candidate.healthy || !candidate.has_kvm || candidate.disk_free_bytes < min_free_bytes {
            continue;
        }
        if parse_ed25519_public_key_hex(&candidate.endpoint_id, "candidate.endpoint_id").is_err() {
            continue;
        }
        let overlap_count = required_store_roots
            .intersection(&candidate.known_store_paths)
            .count();

        let is_better = match &best {
            None => true,
            Some(current) => {
                overlap_count > current.overlap_count
                    || (overlap_count == current.overlap_count
                        && candidate.endpoint_id < current.endpoint_id)
            }
        };
        if is_better {
            best = Some(SelectedKvmVerifier {
                endpoint_id: candidate.endpoint_id.clone(),
                overlap_count,
                disk_free_bytes: candidate.disk_free_bytes,
            });
        }
    }

    best.ok_or(VerifyDispatchError::NoEligibleKvmVerifier)
}

/// Framed verification job request sent by the client over `/onix/verify/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyJobRequest {
    pub host: String,
    pub generation_store_path: String,
    pub generation_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_gen_store_path: Option<String>,
}

impl VerifyJobRequest {
    /// Validate host name, Nix store paths, and canonical 64-hex `generation_blake3`.
    ///
    /// # Errors
    /// Returns [`VerifyDispatchError::InvalidRequest`] on any invalid field.
    pub fn validate(&self) -> Result<(), VerifyDispatchError> {
        if self.host.is_empty()
            || self.host.len() > MAX_VERIFY_HOST_BYTES
            || !self
                .host
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.' | b'_'))
        {
            return Err(VerifyDispatchError::InvalidRequest {
                reason: "host is empty, oversized, or contains disallowed characters".to_owned(),
            });
        }
        validate_nix_store_path(&self.generation_store_path, "generation_store_path").map_err(
            |err| VerifyDispatchError::InvalidRequest {
                reason: err.to_string(),
            },
        )?;
        if !is_canonical_blake3_hex(&self.generation_blake3) {
            return Err(VerifyDispatchError::InvalidRequest {
                reason: "generation_blake3 must be a canonical lowercase 64-hex BLAKE3 digest"
                    .to_owned(),
            });
        }
        if let Some(from_path) = &self.from_gen_store_path {
            validate_nix_store_path(from_path, "from_gen_store_path").map_err(|err| {
                VerifyDispatchError::InvalidRequest {
                    reason: err.to_string(),
                }
            })?;
        }
        Ok(())
    }
}

/// Terminal verification result returned in [`VerifyStreamFrame::Completed`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyJobResult {
    pub passed: bool,
    pub receipt_blake3: String,
    pub generation_blake3: String,
    pub receipt_json: String,
}

/// Streamed frames emitted by [`VerifyDispatchServer`] over `/onix/verify/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum VerifyStreamFrame {
    LogChunk(String),
    Completed(VerifyJobResult),
    Error(String),
}

/// Outcome returned to callers by [`VerifyDispatchClient::dispatch_verify`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifyDispatchOutcome {
    pub result: VerifyJobResult,
    pub streamed_logs: Vec<String>,
    pub total_log_bytes: usize,
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest of a JSON receipt object
/// with exact `verify-host-boot-login.sh` `compute_receipt_b3` parity.
///
/// Requires `receipt_json` to parse as a JSON object, strips any top-level
/// `"receipt_blake3"` key, canonicalizes using `json.dumps(obj, separators=(",", ":"), sort_keys=True)`
/// rules, and returns `blake3(canonical_bytes)`.
///
/// # Errors
/// Returns [`VerifyDispatchError::InvalidReceipt`] if `receipt_json` is not a valid JSON object.
pub fn compute_canonical_receipt_blake3(receipt_json: &str) -> Result<String, VerifyDispatchError> {
    onix_fleet_wire_core::canonical_json::compute_canonical_receipt_blake3(receipt_json).map_err(
        |err| VerifyDispatchError::InvalidReceipt {
            reason: err.to_string(),
        },
    )
}

/// Fail-closed validation of a [`VerifyJobResult`] against its [`VerifyJobRequest`]
/// and `max_receipt_bytes`.
///
/// Enforces:
/// 1. `result.receipt_json.len() <= max_receipt_bytes`
/// 2. Canonical 64-hex `result.generation_blake3` matching `request.generation_blake3`
/// 3. Canonical 64-hex `result.receipt_blake3`
/// 4. Top-level JSON object in `result.receipt_json`
/// 5. Embedded `"receipt_blake3"` (if present) equals `result.receipt_blake3`
/// 6. Embedded `"host"` / `"machine"` equals `request.host` (fail-closed if missing or mismatched)
/// 7. Embedded `"generation_store_path"` / `"generation"` (and `"booted_generation"` if present)
///    equals `request.generation_store_path` (fail-closed if missing or mismatched)
/// 8. Embedded `"generation_blake3"` equals `request.generation_blake3`
/// 9. Embedded `"passed"` boolean equals `result.passed`
/// 10. `blake3(canonical_python_json(receipt_without_receipt_blake3)) == result.receipt_blake3`
///
/// # Errors
/// Returns [`VerifyDispatchError`] on any mismatch or bound violation.
pub fn validate_verify_result(
    request: &VerifyJobRequest,
    result: &VerifyJobResult,
    max_receipt_bytes: u64,
) -> Result<(), VerifyDispatchError> {
    let receipt_len = result.receipt_json.len() as u64;
    if receipt_len > max_receipt_bytes {
        return Err(VerifyDispatchError::ReceiptTooLarge {
            len: receipt_len,
            max: max_receipt_bytes,
        });
    }
    if !is_canonical_blake3_hex(&result.generation_blake3) {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "result.generation_blake3 is not canonical 64-hex BLAKE3".to_owned(),
        });
    }
    if result.generation_blake3 != request.generation_blake3 {
        return Err(VerifyDispatchError::GenerationBlake3Mismatch {
            requested: request.generation_blake3.clone(),
            received: result.generation_blake3.clone(),
        });
    }
    if !is_canonical_blake3_hex(&result.receipt_blake3) {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "result.receipt_blake3 is not canonical 64-hex BLAKE3".to_owned(),
        });
    }

    let parsed: Value = serde_json::from_str(&result.receipt_json).map_err(|err| {
        VerifyDispatchError::InvalidReceipt {
            reason: format!("receipt_json is not valid JSON: {err}"),
        }
    })?;
    let Value::Object(mut obj) = parsed else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt_json must be a top-level JSON object".to_owned(),
        });
    };

    if let Some(embedded_b3) = obj.get("receipt_blake3") {
        let Some(embedded_b3_str) = embedded_b3.as_str() else {
            return Err(VerifyDispatchError::InvalidReceipt {
                reason: "embedded receipt_blake3 must be a string".to_owned(),
            });
        };
        if embedded_b3_str != result.receipt_blake3 {
            return Err(VerifyDispatchError::ReceiptBlake3Mismatch {
                claimed: result.receipt_blake3.clone(),
                computed: embedded_b3_str.to_owned(),
            });
        }
    }

    let mut saw_host_field = false;
    for host_key in ["host", "machine"] {
        if let Some(val) = obj.get(host_key) {
            let Some(embedded_host) = val.as_str() else {
                return Err(VerifyDispatchError::InvalidReceipt {
                    reason: format!("receipt_json field '{host_key}' must be a string"),
                });
            };
            if embedded_host != request.host {
                return Err(VerifyDispatchError::InvalidReceipt {
                    reason: format!(
                        "receipt_json '{host_key}' ('{embedded_host}') does not match requested host '{}'",
                        request.host
                    ),
                });
            }
            saw_host_field = true;
        }
    }
    if !saw_host_field {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt_json missing string field 'host' or 'machine'".to_owned(),
        });
    }

    let mut saw_gen_store_path_field = false;
    for gen_key in ["generation_store_path", "generation", "booted_generation"] {
        if let Some(val) = obj.get(gen_key) {
            let Some(embedded_path) = val.as_str() else {
                return Err(VerifyDispatchError::InvalidReceipt {
                    reason: format!("receipt_json field '{gen_key}' must be a string"),
                });
            };
            if embedded_path != request.generation_store_path {
                return Err(VerifyDispatchError::InvalidReceipt {
                    reason: format!(
                        "receipt_json '{gen_key}' ('{embedded_path}') does not match requested generation_store_path '{}'",
                        request.generation_store_path
                    ),
                });
            }
            if gen_key == "generation_store_path" || gen_key == "generation" {
                saw_gen_store_path_field = true;
            }
        }
    }
    if !saw_gen_store_path_field {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt_json missing string field 'generation_store_path' or 'generation'"
                .to_owned(),
        });
    }

    let Some(embedded_gen) = obj.get("generation_blake3").and_then(Value::as_str) else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt_json missing string field 'generation_blake3'".to_owned(),
        });
    };
    if embedded_gen != request.generation_blake3 {
        return Err(VerifyDispatchError::GenerationBlake3Mismatch {
            requested: request.generation_blake3.clone(),
            received: embedded_gen.to_owned(),
        });
    }

    let Some(embedded_passed) = obj.get("passed").and_then(Value::as_bool) else {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: "receipt_json missing boolean field 'passed'".to_owned(),
        });
    };
    if embedded_passed != result.passed {
        return Err(VerifyDispatchError::InvalidReceipt {
            reason: format!(
                "receipt_json 'passed' ({embedded_passed}) does not match VerifyJobResult.passed ({})",
                result.passed
            ),
        });
    }

    let _ = obj.remove("receipt_blake3");
    let canonical = try_canonical_python_json_string(&Value::Object(obj)).map_err(|err| {
        VerifyDispatchError::InvalidReceipt {
            reason: err.to_string(),
        }
    })?;
    let computed = blake3_hash_hex(canonical.as_bytes());
    if result.receipt_blake3 != computed {
        return Err(VerifyDispatchError::ReceiptBlake3Mismatch {
            claimed: result.receipt_blake3.clone(),
            computed,
        });
    }
    Ok(())
}

fn convert_bound_u64_to_usize(
    value: u64,
    field: &'static str,
) -> Result<usize, VerifyDispatchError> {
    usize::try_from(value).map_err(|_| VerifyDispatchError::InvalidBounds {
        reason: format!("{field} ({value}) exceeds platform usize range"),
    })
}

#[derive(Clone, Copy, Debug)]
struct VerifyBoundsConfig {
    max_frame_bytes: usize,
    max_log_bytes: usize,
    max_receipt_bytes: usize,
    rpc_timeout: Duration,
}

impl Default for VerifyBoundsConfig {
    fn default() -> Self {
        Self {
            max_frame_bytes: DEFAULT_MAX_VERIFY_FRAME_BYTES,
            max_log_bytes: DEFAULT_MAX_VERIFY_LOG_BYTES,
            max_receipt_bytes: DEFAULT_MAX_VERIFY_RECEIPT_BYTES,
            rpc_timeout: DEFAULT_VERIFY_RPC_TIMEOUT,
        }
    }
}

impl VerifyBoundsConfig {
    fn validated(
        max_frame_bytes: u64,
        max_log_bytes: u64,
        max_receipt_bytes: u64,
        rpc_timeout: Duration,
    ) -> Result<Self, VerifyDispatchError> {
        if max_frame_bytes == 0 {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: "max_frame_bytes must be > 0".to_owned(),
            });
        }
        if max_log_bytes == 0 {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: "max_log_bytes must be > 0".to_owned(),
            });
        }
        if max_receipt_bytes == 0 {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: "max_receipt_bytes must be > 0".to_owned(),
            });
        }
        if max_receipt_bytes >= max_frame_bytes {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: format!(
                    "max_receipt_bytes ({max_receipt_bytes}) must be strictly less than max_frame_bytes ({max_frame_bytes})"
                ),
            });
        }
        if rpc_timeout.is_zero() {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: "rpc_timeout must be non-zero".to_owned(),
            });
        }
        Ok(Self {
            max_frame_bytes: convert_bound_u64_to_usize(max_frame_bytes, "max_frame_bytes")?,
            max_log_bytes: convert_bound_u64_to_usize(max_log_bytes, "max_log_bytes")?,
            max_receipt_bytes: convert_bound_u64_to_usize(max_receipt_bytes, "max_receipt_bytes")?,
            rpc_timeout,
        })
    }
}

/// Boxed future returned by [`VerifyRunnerPort::run_verify`].
pub type VerifyRunnerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<VerifyJobResult, VerifyDispatchError>> + Send + 'a>>;

/// Hexagonal port implemented by QEMU/KVM verification backends (or test doubles).
pub trait VerifyRunnerPort: Send + Sync + fmt::Debug {
    /// Execute a verification job, streaming bounded serial log chunks onto `log_tx`.
    fn run_verify<'a>(
        &'a self,
        request: VerifyJobRequest,
        log_tx: mpsc::Sender<String>,
    ) -> VerifyRunnerFuture<'a>;
}

/// Iroh [`ProtocolHandler`] serving `/onix/verify/1` with strict peer allowlisting,
/// slowloris timeouts, bounded incremental frame reads, and streaming serial log output.
#[derive(Clone)]
pub struct VerifyDispatchServer {
    allowed_peers: Arc<BTreeSet<EndpointId>>,
    runner: Arc<dyn VerifyRunnerPort>,
    max_request_bytes: usize,
    bounds: VerifyBoundsConfig,
    request_read_timeout: Duration,
    idle_connection_timeout: Duration,
    concurrency: Arc<Semaphore>,
    #[cfg(test)]
    skip_server_result_validation_for_test: bool,
}

impl fmt::Debug for VerifyDispatchServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyDispatchServer")
            .field("allowed_peer_count", &self.allowed_peers.len())
            .field("runner", &self.runner)
            .field("max_request_bytes", &self.max_request_bytes)
            .field("max_frame_bytes", &self.bounds.max_frame_bytes)
            .field("max_log_bytes", &self.bounds.max_log_bytes)
            .field("max_receipt_bytes", &self.bounds.max_receipt_bytes)
            .field("request_read_timeout", &self.request_read_timeout)
            .field("idle_connection_timeout", &self.idle_connection_timeout)
            .field("rpc_timeout", &self.bounds.rpc_timeout)
            .finish_non_exhaustive()
    }
}

impl VerifyDispatchServer {
    /// Construct a new [`VerifyDispatchServer`] with default bounds and timeouts.
    #[must_use]
    pub fn new(allowed_peers: BTreeSet<EndpointId>, runner: Arc<dyn VerifyRunnerPort>) -> Self {
        Self {
            allowed_peers: Arc::new(allowed_peers),
            runner,
            max_request_bytes: MAX_VERIFY_REQUEST_BYTES,
            bounds: VerifyBoundsConfig::default(),
            request_read_timeout: DEFAULT_VERIFY_REQUEST_READ_TIMEOUT,
            idle_connection_timeout: DEFAULT_VERIFY_IDLE_CONNECTION_TIMEOUT,
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_VERIFY_STREAMS)),
            #[cfg(test)]
            skip_server_result_validation_for_test: false,
        }
    }

    /// Override frame, log, receipt, and timeout bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`VerifyDispatchError::InvalidBounds`] if any bound is zero or
    /// `max_receipt_bytes >= max_frame_bytes`.
    pub fn with_bounds(
        mut self,
        max_frame_bytes: u64,
        max_log_bytes: u64,
        max_receipt_bytes: u64,
        rpc_timeout: Duration,
    ) -> Result<Self, VerifyDispatchError> {
        self.bounds = VerifyBoundsConfig::validated(
            max_frame_bytes,
            max_log_bytes,
            max_receipt_bytes,
            rpc_timeout,
        )?;
        self.max_request_bytes = MAX_VERIFY_REQUEST_BYTES.min(self.bounds.max_frame_bytes);
        Ok(self)
    }

    /// Override slowloris request-read and idle-connection timeouts fail-closed.
    ///
    /// # Errors
    /// Returns [`VerifyDispatchError::InvalidBounds`] if either timeout is zero.
    pub fn with_slowloris_timeouts(
        mut self,
        request_read_timeout: Duration,
        idle_connection_timeout: Duration,
    ) -> Result<Self, VerifyDispatchError> {
        if request_read_timeout.is_zero() || idle_connection_timeout.is_zero() {
            return Err(VerifyDispatchError::InvalidBounds {
                reason: "request_read_timeout and idle_connection_timeout must be non-zero"
                    .to_owned(),
            });
        }
        self.request_read_timeout = request_read_timeout;
        self.idle_connection_timeout = idle_connection_timeout;
        Ok(self)
    }

    #[cfg(test)]
    fn with_unvalidated_server_results_for_test(mut self) -> Self {
        self.skip_server_result_validation_for_test = true;
        self
    }

    async fn send_error_and_finish_best_effort(&self, send: &mut SendStream, message: String) {
        if let Err(write_err) = write_verify_frame(
            send,
            &VerifyStreamFrame::Error(message),
            self.bounds.max_frame_bytes,
        )
        .await
        {
            drop(write_err);
        }
        if let Err(finish_err) = finish_send(send) {
            drop(finish_err);
        }
    }

    async fn emit_log_chunk(
        &self,
        send: &mut SendStream,
        chunk: String,
        streamed_log_bytes: &mut usize,
    ) -> Result<(), VerifyDispatchError> {
        *streamed_log_bytes = streamed_log_bytes.saturating_add(chunk.len());
        if *streamed_log_bytes > self.bounds.max_log_bytes {
            let err = VerifyDispatchError::LogLimitExceeded {
                received: *streamed_log_bytes,
                max: self.bounds.max_log_bytes,
            };
            self.send_error_and_finish_best_effort(send, err.to_string())
                .await;
            return Err(err);
        }

        if let Err(err) = write_verify_frame(
            send,
            &VerifyStreamFrame::LogChunk(chunk),
            self.bounds.max_frame_bytes,
        )
        .await
        {
            if matches!(err, VerifyDispatchError::FrameTooLarge { .. }) {
                self.send_error_and_finish_best_effort(send, err.to_string())
                    .await;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn handle_bi_stream(
        &self,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<(), VerifyDispatchError> {
        let read_outcome = timeout(
            self.request_read_timeout,
            read_verify_frame::<VerifyJobRequest>(&mut recv, self.max_request_bytes),
        )
        .await;

        let request = match read_outcome {
            Err(_) => {
                let err = VerifyDispatchError::Deadline;
                self.send_error_and_finish_best_effort(&mut send, err.to_string())
                    .await;
                return Err(err);
            }
            Ok(Ok(req)) => match req.validate() {
                Ok(()) => req,
                Err(err) => {
                    write_verify_frame(
                        &mut send,
                        &VerifyStreamFrame::Error(err.to_string()),
                        self.bounds.max_frame_bytes,
                    )
                    .await?;
                    finish_send(&mut send)?;
                    return Ok(());
                }
            },
            Ok(Err(err)) => {
                self.send_error_and_finish_best_effort(&mut send, err.to_string())
                    .await;
                return Err(err);
            }
        };

        let (log_tx, mut log_rx) = mpsc::channel::<String>(VERIFY_LOG_CHANNEL_CAPACITY);
        let mut run_fut = self.runner.run_verify(request.clone(), log_tx);
        let mut streamed_log_bytes: usize = 0;
        let mut log_channel_open = true;

        let run_result = loop {
            tokio::select! {
                biased;
                maybe_chunk = log_rx.recv(), if log_channel_open => {
                    match maybe_chunk {
                        Some(chunk) => {
                            self.emit_log_chunk(&mut send, chunk, &mut streamed_log_bytes).await?;
                        }
                        None => {
                            log_channel_open = false;
                        }
                    }
                }
                outcome = &mut run_fut => {
                    break outcome;
                }
            }
        };

        while let Ok(chunk) = log_rx.try_recv() {
            self.emit_log_chunk(&mut send, chunk, &mut streamed_log_bytes)
                .await?;
        }

        match run_result {
            Ok(result) => {
                let skip_validation = {
                    #[cfg(test)]
                    {
                        self.skip_server_result_validation_for_test
                    }
                    #[cfg(not(test))]
                    {
                        false
                    }
                };
                if !skip_validation
                    && let Err(err) = validate_verify_result(
                        &request,
                        &result,
                        self.bounds.max_receipt_bytes as u64,
                    )
                {
                    write_verify_frame(
                        &mut send,
                        &VerifyStreamFrame::Error(err.to_string()),
                        self.bounds.max_frame_bytes,
                    )
                    .await?;
                    finish_send(&mut send)?;
                    return Err(err);
                }
                write_verify_frame(
                    &mut send,
                    &VerifyStreamFrame::Completed(result),
                    self.bounds.max_frame_bytes,
                )
                .await?;
            }
            Err(err) => {
                write_verify_frame(
                    &mut send,
                    &VerifyStreamFrame::Error(err.to_string()),
                    self.bounds.max_frame_bytes,
                )
                .await?;
            }
        }

        finish_send(&mut send)?;
        Ok(())
    }
}

impl ProtocolHandler for VerifyDispatchServer {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.allowed_peers.contains(&connection.remote_id()) {
            connection.close(PEER_DENIED_CLOSE_CODE.into(), b"peer not allowlisted");
            return Ok(());
        }

        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);

        loop {
            let idle_sleep = tokio::time::sleep(self.idle_connection_timeout);
            tokio::pin!(idle_sleep);
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                _ = &mut idle_sleep, if tasks.is_empty() => {
                    connection.close(0u32.into(), b"idle timeout");
                    break;
                }
                accepted = connection.accept_bi() => {
                    let Ok((send, recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let mut send = send;
                        let mut recv = recv;
                        reset_bidi_stream(&mut send, &mut recv);
                        continue;
                    };
                    let server = self.clone();
                    tasks.spawn(async move {
                        let outcome = timeout(
                            server.bounds.rpc_timeout,
                            server.handle_bi_stream(send, recv),
                        )
                        .await;
                        drop(permit);
                        if let Err(_elapsed) = outcome {}
                    });
                }
            }
        }

        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

/// Spawn an Iroh [`Router`] serving [`VERIFY_ALPN`] on `endpoint`.
#[must_use]
pub fn spawn_verify_dispatch_router(endpoint: Endpoint, server: VerifyDispatchServer) -> Router {
    Router::builder(endpoint)
        .accept(VERIFY_ALPN, server)
        .spawn()
}

/// Client for dispatching remote verification jobs over [`VERIFY_ALPN`].
#[derive(Clone)]
pub struct VerifyDispatchClient {
    endpoint: Endpoint,
    bounds: VerifyBoundsConfig,
}

impl fmt::Debug for VerifyDispatchClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyDispatchClient")
            .field("endpoint_id", &self.endpoint.id().to_string())
            .field("max_frame_bytes", &self.bounds.max_frame_bytes)
            .field("max_log_bytes", &self.bounds.max_log_bytes)
            .field("max_receipt_bytes", &self.bounds.max_receipt_bytes)
            .field("rpc_timeout", &self.bounds.rpc_timeout)
            .finish()
    }
}

impl VerifyDispatchClient {
    /// Construct a new [`VerifyDispatchClient`] with default bounds and timeouts.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            bounds: VerifyBoundsConfig::default(),
        }
    }

    /// Override frame, log, receipt, and timeout bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`VerifyDispatchError::InvalidBounds`] if any bound is zero or
    /// `max_receipt_bytes >= max_frame_bytes`.
    pub fn with_bounds(
        mut self,
        max_frame_bytes: u64,
        max_log_bytes: u64,
        max_receipt_bytes: u64,
        rpc_timeout: Duration,
    ) -> Result<Self, VerifyDispatchError> {
        self.bounds = VerifyBoundsConfig::validated(
            max_frame_bytes,
            max_log_bytes,
            max_receipt_bytes,
            rpc_timeout,
        )?;
        Ok(self)
    }

    /// Dispatch a [`VerifyJobRequest`] to `peer_addr` over `/onix/verify/1`,
    /// invoking `on_log` as each serial log chunk arrives and verifying the
    /// final receipt fail-closed. Always closes the QUIC connection before returning.
    ///
    /// # Errors
    /// Returns [`VerifyDispatchError`] on invalid request, peer rejection, log/receipt
    /// overflow, `generation_blake3` mismatch, `receipt_blake3` mismatch, or timeout.
    pub async fn dispatch_verify<F>(
        &self,
        peer_addr: EndpointAddr,
        request: &VerifyJobRequest,
        mut on_log: F,
    ) -> Result<VerifyDispatchOutcome, VerifyDispatchError>
    where
        F: FnMut(&str),
    {
        request.validate()?;

        timeout(self.bounds.rpc_timeout, async {
            let connection = self
                .endpoint
                .connect(peer_addr, VERIFY_ALPN)
                .await
                .map_err(|err| VerifyDispatchError::Transport {
                    detail: format!("connect failed: {err}"),
                })?;

            let exchange_result = self
                .exchange_on_connection(&connection, request, &mut on_log)
                .await;
            match &exchange_result {
                Ok(_) => connection.close(0u32.into(), b"done"),
                Err(_) => connection.close(1u32.into(), b"error"),
            }
            exchange_result
        })
        .await
        .map_err(|_| VerifyDispatchError::Deadline)?
    }

    async fn exchange_on_connection<F>(
        &self,
        connection: &Connection,
        request: &VerifyJobRequest,
        on_log: &mut F,
    ) -> Result<VerifyDispatchOutcome, VerifyDispatchError>
    where
        F: FnMut(&str),
    {
        let (mut send, mut recv) =
            connection
                .open_bi()
                .await
                .map_err(|err| VerifyDispatchError::Transport {
                    detail: format!("open_bi failed: {err}"),
                })?;

        write_verify_frame(
            &mut send,
            request,
            self.bounds.max_frame_bytes.min(MAX_VERIFY_REQUEST_BYTES),
        )
        .await?;
        finish_send(&mut send)?;

        let mut streamed_logs = Vec::new();
        let mut total_log_bytes: usize = 0;

        loop {
            let maybe_frame = read_verify_frame_optional::<VerifyStreamFrame>(
                &mut recv,
                self.bounds.max_frame_bytes,
            )
            .await?;
            let Some(frame) = maybe_frame else {
                return Err(VerifyDispatchError::StreamEndedWithoutCompletion);
            };
            match frame {
                VerifyStreamFrame::LogChunk(chunk) => {
                    total_log_bytes = total_log_bytes.saturating_add(chunk.len());
                    if total_log_bytes > self.bounds.max_log_bytes {
                        return Err(VerifyDispatchError::LogLimitExceeded {
                            received: total_log_bytes,
                            max: self.bounds.max_log_bytes,
                        });
                    }
                    if streamed_logs.len() >= MAX_VERIFY_LOG_CHUNKS {
                        return Err(VerifyDispatchError::LogLimitExceeded {
                            received: streamed_logs.len().saturating_add(1),
                            max: MAX_VERIFY_LOG_CHUNKS,
                        });
                    }
                    on_log(&chunk);
                    streamed_logs.push(chunk);
                }
                VerifyStreamFrame::Completed(result) => {
                    validate_verify_result(request, &result, self.bounds.max_receipt_bytes as u64)?;
                    return Ok(VerifyDispatchOutcome {
                        result,
                        streamed_logs,
                        total_log_bytes,
                    });
                }
                VerifyStreamFrame::Error(message) => {
                    return Err(VerifyDispatchError::RemoteError { message });
                }
            }
        }
    }
}

fn finish_send(send: &mut SendStream) -> Result<(), VerifyDispatchError> {
    send.finish().map_err(|err| VerifyDispatchError::Transport {
        detail: format!("send.finish failed: {err}"),
    })
}

fn map_verify_wire_error(err: FramedWireError) -> VerifyDispatchError {
    match err {
        FramedWireError::Serialize(reason) => VerifyDispatchError::InvalidRequest { reason },
        FramedWireError::Deserialize(detail) => VerifyDispatchError::InvalidReceipt {
            reason: format!("frame JSON decode failed: {detail}"),
        },
        FramedWireError::FrameTooLarge { len, max } => {
            VerifyDispatchError::FrameTooLarge { len, max }
        }
        FramedWireError::Transport(detail) | FramedWireError::Protocol(detail) => {
            VerifyDispatchError::Transport { detail }
        }
    }
}

async fn write_verify_frame<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: usize,
) -> Result<(), VerifyDispatchError> {
    let max_bytes_u64 =
        u64::try_from(max_frame_bytes).map_err(|_| VerifyDispatchError::FrameTooLarge {
            len: u64::MAX,
            max: u64::MAX,
        })?;
    write_framed_json(send, message, max_bytes_u64)
        .await
        .map_err(map_verify_wire_error)
}

async fn read_verify_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<T, VerifyDispatchError> {
    let max_bytes_u64 =
        u64::try_from(max_frame_bytes).map_err(|_| VerifyDispatchError::FrameTooLarge {
            len: u64::MAX,
            max: u64::MAX,
        })?;
    match read_bounded_json_frame(recv, max_bytes_u64).await {
        Ok(frame) => Ok(frame),
        Err(FramedWireError::Transport(detail))
            if detail == "unexpected EOF before frame length header" =>
        {
            Err(VerifyDispatchError::StreamEndedWithoutCompletion)
        }
        Err(err) => Err(map_verify_wire_error(err)),
    }
}

async fn read_verify_frame_optional<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<Option<T>, VerifyDispatchError> {
    let max_bytes_u64 =
        u64::try_from(max_frame_bytes).map_err(|_| VerifyDispatchError::FrameTooLarge {
            len: u64::MAX,
            max: u64::MAX,
        })?;
    read_bounded_json_frame_optional(recv, max_bytes_u64)
        .await
        .map_err(map_verify_wire_error)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ed25519_dalek::SigningKey;
    use iroh::endpoint::presets;
    use iroh::{RelayMode, SecretKey, Watcher};

    use super::*;
    use crate::fleet_state_sync::{
        DEFAULT_MIN_FREE_BYTES, ENDPOINT_ADDR_INIT_TIMEOUT, signing_key_public_hex,
    };

    const GEN_PATH: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const PREV_PATH: &str = "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn key_hex(seed: u8) -> String {
        signing_key_public_hex(&SigningKey::from_bytes(&[seed; 32]))
    }

    fn build_real_v2_receipt_json(
        host: &str,
        gen_path: &str,
        gen_blake3: &str,
        passed: bool,
    ) -> Result<(String, String), VerifyDispatchError> {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "schema".to_owned(),
            Value::from("onixos.boot-login-gate.v2"),
        );
        obj.insert(
            "overall".to_owned(),
            Value::from(if passed { "PASS" } else { "FAIL" }),
        );
        obj.insert("passed".to_owned(), Value::from(passed));
        obj.insert("failed_gates".to_owned(), Value::Array(Vec::new()));
        obj.insert("generation".to_owned(), Value::from(gen_path));
        obj.insert("generation_blake3".to_owned(), Value::from(gen_blake3));
        obj.insert("from_gen".to_owned(), Value::Null);
        obj.insert("booted_generation".to_owned(), Value::from(gen_path));
        obj.insert("machine".to_owned(), Value::from(host));
        obj.insert("user".to_owned(), Value::from("brittonr"));
        obj.insert(
            "timestamp_utc".to_owned(),
            Value::from("2026-12-18T20:00:00Z"),
        );
        obj.insert(
            "gates".to_owned(),
            serde_json::json!({
                "gate1_user_password_unit": { "passed": true },
                "gate8_static_closure": { "passed": true, "note": "café ✓" }
            }),
        );

        let pre_receipt_str =
            serde_json::to_string(&Value::Object(obj.clone())).map_err(|err| {
                VerifyDispatchError::InvalidReceipt {
                    reason: err.to_string(),
                }
            })?;
        let receipt_b3 = compute_canonical_receipt_blake3(&pre_receipt_str)?;
        obj.insert("receipt_blake3".to_owned(), Value::from(receipt_b3.clone()));
        let full_json = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|err| {
            VerifyDispatchError::InvalidReceipt {
                reason: err.to_string(),
            }
        })?;
        Ok((full_json, receipt_b3))
    }

    async fn bind_loopback_endpoint() -> Result<Endpoint, VerifyDispatchError> {
        let loopback = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::generate())
            .bind_addr(loopback)
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("bind_addr failed: {err}"),
            })?
            .bind()
            .await
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("endpoint bind failed: {err}"),
            })?;

        let mut watcher = endpoint.watch_addr();
        timeout(ENDPOINT_ADDR_INIT_TIMEOUT, async {
            loop {
                if !watcher.get().addrs.is_empty() {
                    return Ok::<(), VerifyDispatchError>(());
                }
                if watcher.updated().await.is_err() {
                    return Err(VerifyDispatchError::Transport {
                        detail: "addr watcher closed".to_owned(),
                    });
                }
            }
        })
        .await
        .map_err(|_| VerifyDispatchError::Deadline)??;
        Ok(endpoint)
    }

    #[derive(Debug)]
    struct MockVerifyRunner {
        invocations: Arc<AtomicUsize>,
        override_gen_blake3: Option<String>,
        tamper_receipt_blake3: bool,
        log_chunks: Vec<String>,
    }

    impl VerifyRunnerPort for MockVerifyRunner {
        fn run_verify<'a>(
            &'a self,
            request: VerifyJobRequest,
            log_tx: mpsc::Sender<String>,
        ) -> VerifyRunnerFuture<'a> {
            Box::pin(async move {
                self.invocations.fetch_add(1, Ordering::SeqCst);
                for chunk in &self.log_chunks {
                    let _ = log_tx.send(chunk.clone()).await;
                    tokio::task::yield_now().await;
                }
                let gen_blake3 = self
                    .override_gen_blake3
                    .clone()
                    .unwrap_or_else(|| request.generation_blake3.clone());
                let (receipt_json, mut receipt_blake3) = build_real_v2_receipt_json(
                    &request.host,
                    &request.generation_store_path,
                    &gen_blake3,
                    true,
                )?;
                if self.tamper_receipt_blake3 {
                    receipt_blake3 = hash_of("tampered-receipt");
                }
                Ok(VerifyJobResult {
                    passed: true,
                    receipt_blake3,
                    generation_blake3: gen_blake3,
                    receipt_json,
                })
            })
        }
    }

    #[test]
    fn receipt_blake3_matches_python_verify_host_boot_login_v2_and_enforces_bindings()
    -> Result<(), VerifyDispatchError> {
        let gen_b3 = hash_of("aspen1-boot-login-v2");
        let (receipt_json, receipt_b3) =
            build_real_v2_receipt_json("aspen1", GEN_PATH, &gen_b3, true)?;

        // Recomputing on the full receipt JSON (which contains embedded "receipt_blake3")
        // strips "receipt_blake3" first and produces the exact same BLAKE3 digest!
        let recomputed = compute_canonical_receipt_blake3(&receipt_json)?;
        assert_eq!(recomputed, receipt_b3);

        // Verify ASCII escaping parity with CPython json.dumps(ensure_ascii=True):
        // DEL (0x7f) -> \u007f, 'é' -> \u00e9, '✓' -> \u2713.
        let sample_ascii = canonical_python_json_string(&serde_json::json!({
            "b": "café ✓\u{007f}",
            "a": 1
        }));
        assert_eq!(sample_ascii, r#"{"a":1,"b":"caf\u00e9 \u2713\u007f"}"#);

        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: GEN_PATH.to_owned(),
            generation_blake3: gen_b3.clone(),
            from_gen_store_path: None,
        };
        let valid_result = VerifyJobResult {
            passed: true,
            receipt_blake3: receipt_b3.clone(),
            generation_blake3: gen_b3.clone(),
            receipt_json: receipt_json.clone(),
        };
        validate_verify_result(
            &request,
            &valid_result,
            DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
        )?;

        // Reject non-object receipt JSON.
        assert!(matches!(
            compute_canonical_receipt_blake3("[1, 2, 3]"),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        // Reject mismatched embedded "passed" (receipt says false, result claims true).
        let (failed_receipt_json, failed_receipt_b3) =
            build_real_v2_receipt_json("aspen1", GEN_PATH, &gen_b3, false)?;
        let spoofed_pass = VerifyJobResult {
            passed: true,
            receipt_blake3: failed_receipt_b3,
            generation_blake3: gen_b3.clone(),
            receipt_json: failed_receipt_json,
        };
        assert!(matches!(
            validate_verify_result(
                &request,
                &spoofed_pass,
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        // Reject mismatched embedded "generation_blake3" inside receipt_json.
        let (other_gen_json, other_gen_b3) =
            build_real_v2_receipt_json("aspen1", GEN_PATH, &hash_of("other-gen"), true)?;
        let spoofed_gen = VerifyJobResult {
            passed: true,
            receipt_blake3: other_gen_b3,
            generation_blake3: gen_b3.clone(),
            receipt_json: other_gen_json,
        };
        assert!(matches!(
            validate_verify_result(
                &request,
                &spoofed_gen,
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::GenerationBlake3Mismatch { .. })
        ));

        // Reject mismatched embedded "host"/"machine" inside receipt_json (cross-host replay!).
        let (other_host_json, other_host_b3) =
            build_real_v2_receipt_json("aspen2", GEN_PATH, &gen_b3, true)?;
        let spoofed_host = VerifyJobResult {
            passed: true,
            receipt_blake3: other_host_b3,
            generation_blake3: gen_b3.clone(),
            receipt_json: other_host_json,
        };
        assert!(matches!(
            validate_verify_result(
                &request,
                &spoofed_host,
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        // Reject mismatched embedded "generation"/"generation_store_path" inside receipt_json.
        let (other_path_json, other_path_b3) =
            build_real_v2_receipt_json("aspen1", PREV_PATH, &gen_b3, true)?;
        let spoofed_path = VerifyJobResult {
            passed: true,
            receipt_blake3: other_path_b3,
            generation_blake3: gen_b3.clone(),
            receipt_json: other_path_json,
        };
        assert!(matches!(
            validate_verify_result(
                &request,
                &spoofed_path,
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        // Reject receipt missing host/machine or generation/generation_store_path fields.
        let missing_host_raw = serde_json::json!({
            "schema": "onixos.boot-login-gate.v2",
            "passed": true,
            "generation_store_path": GEN_PATH,
            "generation_blake3": gen_b3.clone(),
        })
        .to_string();
        let missing_host_b3 = compute_canonical_receipt_blake3(&missing_host_raw)?;
        assert!(matches!(
            validate_verify_result(
                &request,
                &VerifyJobResult {
                    passed: true,
                    receipt_blake3: missing_host_b3,
                    generation_blake3: gen_b3.clone(),
                    receipt_json: missing_host_raw,
                },
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        let missing_path_raw = serde_json::json!({
            "schema": "onixos.boot-login-gate.v2",
            "passed": true,
            "host": "aspen1",
            "generation_blake3": gen_b3.clone(),
        })
        .to_string();
        let missing_path_b3 = compute_canonical_receipt_blake3(&missing_path_raw)?;
        assert!(matches!(
            validate_verify_result(
                &request,
                &VerifyJobResult {
                    passed: true,
                    receipt_blake3: missing_path_b3,
                    generation_blake3: gen_b3.clone(),
                    receipt_json: missing_path_raw,
                },
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::InvalidReceipt { .. })
        ));

        // Reject mismatched embedded "receipt_blake3" inside receipt_json.
        let bad_embedded_b3 = VerifyJobResult {
            passed: true,
            receipt_blake3: hash_of("different-b3"),
            generation_blake3: gen_b3,
            receipt_json,
        };
        assert!(matches!(
            validate_verify_result(
                &request,
                &bad_embedded_b3,
                DEFAULT_MAX_VERIFY_RECEIPT_BYTES as u64,
            ),
            Err(VerifyDispatchError::ReceiptBlake3Mismatch { .. })
        ));

        Ok(())
    }

    #[test]
    fn with_bounds_rejects_zero_and_receipt_not_smaller_than_frame() {
        let runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: None,
            tamper_receipt_blake3: false,
            log_chunks: Vec::new(),
        });
        assert!(matches!(
            VerifyDispatchServer::new(
                BTreeSet::new(),
                Arc::clone(&runner) as Arc<dyn VerifyRunnerPort>
            )
            .with_bounds(0, 1024, 512, Duration::from_secs(5)),
            Err(VerifyDispatchError::InvalidBounds { .. })
        ));
        assert!(matches!(
            VerifyDispatchServer::new(
                BTreeSet::new(),
                Arc::clone(&runner) as Arc<dyn VerifyRunnerPort>
            )
            .with_bounds(1024, 2048, 1024, Duration::from_secs(5)),
            Err(VerifyDispatchError::InvalidBounds { .. })
        ));
        assert!(matches!(
            VerifyDispatchServer::new(BTreeSet::new(), runner).with_bounds(
                2048,
                2048,
                512,
                Duration::ZERO
            ),
            Err(VerifyDispatchError::InvalidBounds { .. })
        ));
    }

    #[test]
    fn select_best_kvm_verifier_ranks_by_overlap_and_tie_breaks_by_endpoint_id()
    -> Result<(), VerifyDispatchError> {
        let gib = DEFAULT_MIN_FREE_BYTES;
        let required: BTreeSet<String> = [
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kernel".to_owned(),
            "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-initrd".to_owned(),
            "/nix/store/2123456789abcdfghijklmnpqrsvwxyz-systemd".to_owned(),
        ]
        .into_iter()
        .collect();

        let id_a = key_hex(1);
        let id_b = key_hex(2);
        let id_c = key_hex(3);
        let (low_id, high_id) = if id_a < id_b {
            (id_a, id_b)
        } else {
            (id_b, id_a)
        };

        let candidates = vec![
            VerifierPeerCandidate {
                endpoint_id: id_c,
                has_kvm: false,
                disk_free_bytes: 50 * gib,
                known_store_paths: required.clone(),
                healthy: true,
            },
            VerifierPeerCandidate {
                endpoint_id: high_id.clone(),
                has_kvm: true,
                disk_free_bytes: 40 * gib,
                known_store_paths: [
                    "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kernel".to_owned(),
                    "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-initrd".to_owned(),
                ]
                .into_iter()
                .collect(),
                healthy: true,
            },
            VerifierPeerCandidate {
                endpoint_id: low_id.clone(),
                has_kvm: true,
                disk_free_bytes: 10 * gib,
                known_store_paths: [
                    "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kernel".to_owned(),
                    "/nix/store/2123456789abcdfghijklmnpqrsvwxyz-systemd".to_owned(),
                ]
                .into_iter()
                .collect(),
                healthy: true,
            },
        ];

        let selected = select_best_kvm_verifier(&candidates, &required, 2 * gib)?;
        assert_eq!(selected.endpoint_id, low_id);
        assert_eq!(selected.overlap_count, 2);

        let ineligible = vec![
            VerifierPeerCandidate {
                endpoint_id: high_id,
                has_kvm: true,
                disk_free_bytes: gib / 2,
                known_store_paths: required.clone(),
                healthy: true,
            },
            VerifierPeerCandidate {
                endpoint_id: low_id,
                has_kvm: true,
                disk_free_bytes: 20 * gib,
                known_store_paths: required.clone(),
                healthy: false,
            },
        ];
        assert_eq!(
            select_best_kvm_verifier(&ineligible, &required, gib),
            Err(VerifyDispatchError::NoEligibleKvmVerifier)
        );
        Ok(())
    }

    #[tokio::test]
    async fn two_loopback_peers_dispatch_verify_stream_logs_and_enforce_allowlist()
    -> Result<(), VerifyDispatchError> {
        let peer_a_ep = bind_loopback_endpoint().await?;
        let peer_b_ep = bind_loopback_endpoint().await?;
        let peer_c_ep = bind_loopback_endpoint().await?;

        let invocations = Arc::new(AtomicUsize::new(0));
        let runner = Arc::new(MockVerifyRunner {
            invocations: invocations.clone(),
            override_gen_blake3: None,
            tamper_receipt_blake3: false,
            log_chunks: vec![
                "[qemu] booting kernel...\n".to_owned(),
                "[qemu] systemd-login ready\n".to_owned(),
                "[qemu] smoke checks passed\n".to_owned(),
            ],
        });

        let mut allowed = BTreeSet::new();
        allowed.insert(peer_a_ep.id());
        let server = VerifyDispatchServer::new(allowed, runner);
        let router_b = spawn_verify_dispatch_router(peer_b_ep.clone(), server);
        let addr_b = peer_b_ep.addr();

        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: GEN_PATH.to_owned(),
            generation_blake3: hash_of("aspen1-gen-42"),
            from_gen_store_path: Some(PREV_PATH.to_owned()),
        };

        let client_a = VerifyDispatchClient::new(peer_a_ep.clone());
        let mut observed_logs = Vec::new();
        let outcome = client_a
            .dispatch_verify(addr_b.clone(), &request, |chunk| {
                observed_logs.push(chunk.to_owned());
            })
            .await?;

        assert!(outcome.result.passed);
        assert_eq!(outcome.result.generation_blake3, request.generation_blake3);
        assert_eq!(observed_logs.len(), 3);
        assert_eq!(outcome.streamed_logs, observed_logs);
        assert_eq!(invocations.load(Ordering::SeqCst), 1);

        // Unallowlisted Peer C is rejected fail-closed before runner executes.
        let client_c = VerifyDispatchClient::new(peer_c_ep.clone());
        let denied = client_c.dispatch_verify(addr_b, &request, |_| {}).await;
        assert!(denied.is_err());
        assert_eq!(invocations.load(Ordering::SeqCst), 1);

        router_b
            .shutdown()
            .await
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("router shutdown failed: {err}"),
            })?;
        peer_a_ep.close().await;
        peer_c_ep.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn server_and_client_reject_bad_runner_results_and_slowloris_timeout()
    -> Result<(), VerifyDispatchError> {
        let client_ep = bind_loopback_endpoint().await?;
        let honest_server_ep = bind_loopback_endpoint().await?;
        let rogue_gen_server_ep = bind_loopback_endpoint().await?;
        let rogue_receipt_server_ep = bind_loopback_endpoint().await?;

        let mut allowed = BTreeSet::new();
        allowed.insert(client_ep.id());

        // 1. Honest server validates runner result BEFORE sending Completed -> returns RemoteError!
        let bad_runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: Some(hash_of("wrong-generation")),
            tamper_receipt_blake3: false,
            log_chunks: vec!["[qemu] bad runner\n".to_owned()],
        });
        let honest_server = VerifyDispatchServer::new(allowed.clone(), bad_runner)
            .with_slowloris_timeouts(Duration::from_millis(150), Duration::from_millis(250))?;
        let router_honest = spawn_verify_dispatch_router(honest_server_ep.clone(), honest_server);

        // 2. Malicious/rogue servers skipping server-side validation -> client MUST still reject!
        let rogue_gen_runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: Some(hash_of("wrong-generation")),
            tamper_receipt_blake3: false,
            log_chunks: vec!["[qemu] mismatched gen\n".to_owned()],
        });
        let router_rogue_gen = spawn_verify_dispatch_router(
            rogue_gen_server_ep.clone(),
            VerifyDispatchServer::new(allowed.clone(), rogue_gen_runner)
                .with_unvalidated_server_results_for_test(),
        );

        let rogue_receipt_runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: None,
            tamper_receipt_blake3: true,
            log_chunks: vec!["[qemu] tampered receipt\n".to_owned()],
        });
        let router_rogue_receipt = spawn_verify_dispatch_router(
            rogue_receipt_server_ep.clone(),
            VerifyDispatchServer::new(allowed, rogue_receipt_runner)
                .with_unvalidated_server_results_for_test(),
        );

        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: GEN_PATH.to_owned(),
            generation_blake3: hash_of("expected-generation"),
            from_gen_store_path: None,
        };

        let client = VerifyDispatchClient::new(client_ep.clone());

        let err_server_validated = client
            .dispatch_verify(honest_server_ep.addr(), &request, |_| {})
            .await;
        assert!(matches!(
            err_server_validated,
            Err(VerifyDispatchError::RemoteError { .. })
        ));

        let err_gen = client
            .dispatch_verify(rogue_gen_server_ep.addr(), &request, |_| {})
            .await;
        assert!(matches!(
            err_gen,
            Err(VerifyDispatchError::GenerationBlake3Mismatch { .. })
        ));

        let err_receipt = client
            .dispatch_verify(rogue_receipt_server_ep.addr(), &request, |_| {})
            .await;
        assert!(matches!(
            err_receipt,
            Err(VerifyDispatchError::ReceiptBlake3Mismatch { .. })
        ));

        // 3. Slowloris regression test: write only 2 header bytes so QUIC opens the stream
        // on the server and stalls -> server hits 150ms request_read_timeout and emits Error!
        let conn = client_ep
            .connect(honest_server_ep.addr(), VERIFY_ALPN)
            .await
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("connect failed: {err}"),
            })?;
        let (mut send, mut recv) =
            conn.open_bi()
                .await
                .map_err(|err| VerifyDispatchError::Transport {
                    detail: format!("open_bi failed: {err}"),
                })?;
        send.write_all(&[0u8, 0u8])
            .await
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("slowloris partial write failed: {err}"),
            })?;
        let slowloris_reply =
            read_verify_frame::<VerifyStreamFrame>(&mut recv, DEFAULT_MAX_VERIFY_FRAME_BYTES)
                .await?;
        assert!(matches!(slowloris_reply, VerifyStreamFrame::Error(_)));
        conn.close(0u32.into(), b"done");

        // 4. Idle connection timeout regression test: connect and send nothing -> server closes!
        let idle_conn = client_ep
            .connect(honest_server_ep.addr(), VERIFY_ALPN)
            .await
            .map_err(|err| VerifyDispatchError::Transport {
                detail: format!("idle connect failed: {err}"),
            })?;
        timeout(Duration::from_secs(2), idle_conn.closed())
            .await
            .map_err(|_| VerifyDispatchError::Deadline)?;

        let _ = router_honest.shutdown().await;
        let _ = router_rogue_gen.shutdown().await;
        let _ = router_rogue_receipt.shutdown().await;
        client_ep.close().await;
        Ok(())
    }
}
