//! Remote QEMU/KVM verification dispatch over Iroh QUIC (`/onix/verify/1`).
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core**:
//!   - Deterministic KVM verifier selection ([`select_best_kvm_verifier`]) ranking
//!     healthy, KVM-capable peers with sufficient disk headroom by highest store-root
//!     overlap count (tie-broken by canonical `endpoint_id`).
//!   - Fail-closed request, receipt, and canonical BLAKE3 validation
//!     ([`VerifyJobRequest::validate`], [`compute_canonical_receipt_blake3`],
//!     [`validate_verify_result`]).
//! - **Hexagonal runner port**:
//!   - [`VerifyRunnerPort`] decouples the `/onix/verify/1` QUIC transport from the
//!     concrete QEMU/KVM verification engine.
//! - **Async Iroh shell**:
//!   - [`VerifyDispatchServer`] (`iroh::protocol::ProtocolHandler`) enforcing an
//!     explicit `EndpointId` allowlist and streaming bounded serial log chunks live
//!     over a bidirectional QUIC stream.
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
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::fleet_state_sync::{
    canonical_json_bytes, parse_ed25519_public_key_hex, validate_nix_store_path,
};
use crate::tree_cache::is_canonical_blake3_hex;

/// Canonical Iroh ALPN for remote QEMU/KVM verification dispatch.
pub const VERIFY_ALPN: &[u8] = b"/onix/verify/1";

/// Length-prefix frame header size in bytes (big-endian `u32`).
pub const VERIFY_FRAME_HEADER_BYTES: usize = 4;
/// Default maximum single JSON frame payload size (1 MiB).
pub const DEFAULT_MAX_VERIFY_FRAME_BYTES: usize = 1024 * 1024;
/// Default maximum aggregate streamed serial log bytes (2 MiB).
pub const DEFAULT_MAX_VERIFY_LOG_BYTES: usize = 2 * 1024 * 1024;
/// Default maximum serialized receipt JSON size (256 KiB).
pub const DEFAULT_MAX_VERIFY_RECEIPT_BYTES: usize = 256 * 1024;
/// Default RPC deadline per remote verification job (5 minutes).
pub const DEFAULT_VERIFY_RPC_TIMEOUT: Duration = Duration::from_secs(300);
/// Default maximum concurrent verification jobs per server.
pub const DEFAULT_MAX_CONCURRENT_VERIFY_STREAMS: usize = 8;
/// Maximum byte length of a hostname in [`VerifyJobRequest`].
pub const MAX_VERIFY_HOST_BYTES: usize = 128;

const VERIFY_LOG_CHANNEL_CAPACITY: usize = 64;
const PEER_DENIED_CLOSE_CODE: u32 = 403;

/// Fail-closed error type for KVM verifier selection and `/onix/verify/1` RPC dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyDispatchError {
    NoEligibleKvmVerifier,
    InvalidRequest { reason: String },
    InvalidReceipt { reason: String },
    GenerationBlake3Mismatch { requested: String, received: String },
    ReceiptBlake3Mismatch { claimed: String, computed: String },
    FrameTooLarge { len: usize, max: usize },
    LogLimitExceeded { received: usize, max: usize },
    ReceiptTooLarge { len: usize, max: usize },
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
            Self::RemoteError { message } => write!(f, "remote verifier returned error: {message}"),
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
                reason: "host is empty, oversized, or contains unsafe characters".to_owned(),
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

/// Compute the canonical lowercase 64-hex BLAKE3 digest of a JSON receipt string.
///
/// Parses `receipt_json`, recursively sorts all JSON object keys into canonical
/// compact JSON bytes, and returns `blake3(canonical_receipt_bytes)`.
///
/// # Errors
/// Returns [`VerifyDispatchError::InvalidReceipt`] if `receipt_json` is not valid JSON.
pub fn compute_canonical_receipt_blake3(receipt_json: &str) -> Result<String, VerifyDispatchError> {
    let parsed: serde_json::Value =
        serde_json::from_str(receipt_json).map_err(|err| VerifyDispatchError::InvalidReceipt {
            reason: format!("receipt_json is not valid JSON: {err}"),
        })?;
    let canonical =
        canonical_json_bytes(&parsed).map_err(|err| VerifyDispatchError::InvalidReceipt {
            reason: err.to_string(),
        })?;
    Ok(blake3::hash(&canonical).to_hex().to_string())
}

/// Fail-closed validation of a [`VerifyJobResult`] against its [`VerifyJobRequest`]
/// and `max_receipt_bytes`.
///
/// Enforces:
/// 1. `result.receipt_json.len() <= max_receipt_bytes`
/// 2. Canonical 64-hex `result.generation_blake3` matching `request.generation_blake3`
/// 3. Canonical 64-hex `result.receipt_blake3` matching `blake3(canonical(receipt_json))`
///
/// # Errors
/// Returns [`VerifyDispatchError`] on any mismatch or bound violation.
pub fn validate_verify_result(
    request: &VerifyJobRequest,
    result: &VerifyJobResult,
    max_receipt_bytes: usize,
) -> Result<(), VerifyDispatchError> {
    if result.receipt_json.len() > max_receipt_bytes {
        return Err(VerifyDispatchError::ReceiptTooLarge {
            len: result.receipt_json.len(),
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
    let computed = compute_canonical_receipt_blake3(&result.receipt_json)?;
    if result.receipt_blake3 != computed {
        return Err(VerifyDispatchError::ReceiptBlake3Mismatch {
            claimed: result.receipt_blake3.clone(),
            computed,
        });
    }
    Ok(())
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

/// Iroh [`ProtocolHandler`] serving `/onix/verify/1` with strict peer allowlisting
/// and bounded streaming serial log output.
#[derive(Clone)]
pub struct VerifyDispatchServer {
    allowed_peers: Arc<BTreeSet<EndpointId>>,
    runner: Arc<dyn VerifyRunnerPort>,
    max_frame_bytes: usize,
    max_log_bytes: usize,
    max_receipt_bytes: usize,
    rpc_timeout: Duration,
    concurrency: Arc<Semaphore>,
}

impl fmt::Debug for VerifyDispatchServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyDispatchServer")
            .field("allowed_peer_count", &self.allowed_peers.len())
            .field("runner", &self.runner)
            .field("max_frame_bytes", &self.max_frame_bytes)
            .field("max_log_bytes", &self.max_log_bytes)
            .field("max_receipt_bytes", &self.max_receipt_bytes)
            .field("rpc_timeout", &self.rpc_timeout)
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
            max_frame_bytes: DEFAULT_MAX_VERIFY_FRAME_BYTES,
            max_log_bytes: DEFAULT_MAX_VERIFY_LOG_BYTES,
            max_receipt_bytes: DEFAULT_MAX_VERIFY_RECEIPT_BYTES,
            rpc_timeout: DEFAULT_VERIFY_RPC_TIMEOUT,
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_VERIFY_STREAMS)),
        }
    }

    /// Override frame, log, receipt, and timeout bounds.
    #[must_use]
    pub fn with_bounds(
        mut self,
        max_frame_bytes: usize,
        max_log_bytes: usize,
        max_receipt_bytes: usize,
        rpc_timeout: Duration,
    ) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self.max_log_bytes = max_log_bytes;
        self.max_receipt_bytes = max_receipt_bytes;
        self.rpc_timeout = rpc_timeout;
        self
    }

    async fn handle_bi_stream(
        &self,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<(), VerifyDispatchError> {
        let request =
            match read_verify_frame::<VerifyJobRequest>(&mut recv, self.max_frame_bytes).await {
                Ok(req) => match req.validate() {
                    Ok(()) => req,
                    Err(err) => {
                        write_verify_frame(
                            &mut send,
                            &VerifyStreamFrame::Error(err.to_string()),
                            self.max_frame_bytes,
                        )
                        .await?;
                        finish_send(&mut send)?;
                        return Ok(());
                    }
                },
                Err(err) => {
                    let _ = write_verify_frame(
                        &mut send,
                        &VerifyStreamFrame::Error(err.to_string()),
                        self.max_frame_bytes,
                    )
                    .await;
                    let _ = finish_send(&mut send);
                    return Err(err);
                }
            };

        let (log_tx, mut log_rx) = mpsc::channel::<String>(VERIFY_LOG_CHANNEL_CAPACITY);
        let mut run_fut = self.runner.run_verify(request, log_tx);
        let mut streamed_log_bytes: usize = 0;
        let mut log_channel_open = true;

        let run_result = loop {
            tokio::select! {
                biased;
                maybe_chunk = log_rx.recv(), if log_channel_open => {
                    match maybe_chunk {
                        Some(chunk) => {
                            streamed_log_bytes = streamed_log_bytes.saturating_add(chunk.len());
                            if streamed_log_bytes > self.max_log_bytes {
                                let err = VerifyDispatchError::LogLimitExceeded {
                                    received: streamed_log_bytes,
                                    max: self.max_log_bytes,
                                };
                                write_verify_frame(
                                    &mut send,
                                    &VerifyStreamFrame::Error(err.to_string()),
                                    self.max_frame_bytes,
                                )
                                .await?;
                                finish_send(&mut send)?;
                                return Err(err);
                            }
                            write_verify_frame(
                                &mut send,
                                &VerifyStreamFrame::LogChunk(chunk),
                                self.max_frame_bytes,
                            )
                            .await?;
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

        // Drain any log chunks buffered right before the runner resolved.
        while let Ok(chunk) = log_rx.try_recv() {
            streamed_log_bytes = streamed_log_bytes.saturating_add(chunk.len());
            if streamed_log_bytes > self.max_log_bytes {
                let err = VerifyDispatchError::LogLimitExceeded {
                    received: streamed_log_bytes,
                    max: self.max_log_bytes,
                };
                write_verify_frame(
                    &mut send,
                    &VerifyStreamFrame::Error(err.to_string()),
                    self.max_frame_bytes,
                )
                .await?;
                finish_send(&mut send)?;
                return Err(err);
            }
            write_verify_frame(
                &mut send,
                &VerifyStreamFrame::LogChunk(chunk),
                self.max_frame_bytes,
            )
            .await?;
        }

        match run_result {
            Ok(result) => {
                if result.receipt_json.len() > self.max_receipt_bytes {
                    let err = VerifyDispatchError::ReceiptTooLarge {
                        len: result.receipt_json.len(),
                        max: self.max_receipt_bytes,
                    };
                    write_verify_frame(
                        &mut send,
                        &VerifyStreamFrame::Error(err.to_string()),
                        self.max_frame_bytes,
                    )
                    .await?;
                    finish_send(&mut send)?;
                    return Err(err);
                }
                write_verify_frame(
                    &mut send,
                    &VerifyStreamFrame::Completed(result),
                    self.max_frame_bytes,
                )
                .await?;
            }
            Err(err) => {
                write_verify_frame(
                    &mut send,
                    &VerifyStreamFrame::Error(err.to_string()),
                    self.max_frame_bytes,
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
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = connection.accept_bi() => {
                    let Ok((send, recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let mut send = send;
                        let mut recv = recv;
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        continue;
                    };
                    let server = self.clone();
                    tasks.spawn(async move {
                        let outcome = timeout(
                            server.rpc_timeout,
                            server.handle_bi_stream(send, recv),
                        )
                        .await;
                        drop(permit);
                        let _ = outcome;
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
    max_frame_bytes: usize,
    max_log_bytes: usize,
    max_receipt_bytes: usize,
    rpc_timeout: Duration,
}

impl fmt::Debug for VerifyDispatchClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyDispatchClient")
            .field("endpoint_id", &self.endpoint.id().to_string())
            .field("max_frame_bytes", &self.max_frame_bytes)
            .field("max_log_bytes", &self.max_log_bytes)
            .field("max_receipt_bytes", &self.max_receipt_bytes)
            .field("rpc_timeout", &self.rpc_timeout)
            .finish()
    }
}

impl VerifyDispatchClient {
    /// Construct a new [`VerifyDispatchClient`] with default bounds and timeouts.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            max_frame_bytes: DEFAULT_MAX_VERIFY_FRAME_BYTES,
            max_log_bytes: DEFAULT_MAX_VERIFY_LOG_BYTES,
            max_receipt_bytes: DEFAULT_MAX_VERIFY_RECEIPT_BYTES,
            rpc_timeout: DEFAULT_VERIFY_RPC_TIMEOUT,
        }
    }

    /// Override frame, log, receipt, and timeout bounds.
    #[must_use]
    pub fn with_bounds(
        mut self,
        max_frame_bytes: usize,
        max_log_bytes: usize,
        max_receipt_bytes: usize,
        rpc_timeout: Duration,
    ) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self.max_log_bytes = max_log_bytes;
        self.max_receipt_bytes = max_receipt_bytes;
        self.rpc_timeout = rpc_timeout;
        self
    }

    /// Dispatch a [`VerifyJobRequest`] to `peer_addr` over `/onix/verify/1`,
    /// invoking `on_log` as each serial log chunk arrives and verifying the
    /// final receipt fail-closed.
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

        timeout(self.rpc_timeout, async {
            let connection = self
                .endpoint
                .connect(peer_addr, VERIFY_ALPN)
                .await
                .map_err(|err| VerifyDispatchError::Transport {
                    detail: format!("connect failed: {err}"),
                })?;

            let (mut send, mut recv) =
                connection
                    .open_bi()
                    .await
                    .map_err(|err| VerifyDispatchError::Transport {
                        detail: format!("open_bi failed: {err}"),
                    })?;

            write_verify_frame(&mut send, request, self.max_frame_bytes).await?;
            finish_send(&mut send)?;

            let mut streamed_logs = Vec::new();
            let mut total_log_bytes: usize = 0;

            let outcome = loop {
                let maybe_frame = read_verify_frame_optional::<VerifyStreamFrame>(
                    &mut recv,
                    self.max_frame_bytes,
                )
                .await?;
                let Some(frame) = maybe_frame else {
                    return Err(VerifyDispatchError::StreamEndedWithoutCompletion);
                };
                match frame {
                    VerifyStreamFrame::LogChunk(chunk) => {
                        total_log_bytes = total_log_bytes.saturating_add(chunk.len());
                        if total_log_bytes > self.max_log_bytes {
                            return Err(VerifyDispatchError::LogLimitExceeded {
                                received: total_log_bytes,
                                max: self.max_log_bytes,
                            });
                        }
                        on_log(&chunk);
                        streamed_logs.push(chunk);
                    }
                    VerifyStreamFrame::Completed(result) => {
                        validate_verify_result(request, &result, self.max_receipt_bytes)?;
                        break VerifyDispatchOutcome {
                            result,
                            streamed_logs,
                            total_log_bytes,
                        };
                    }
                    VerifyStreamFrame::Error(message) => {
                        return Err(VerifyDispatchError::RemoteError { message });
                    }
                }
            };

            connection.close(0u32.into(), b"done");
            Ok(outcome)
        })
        .await
        .map_err(|_| VerifyDispatchError::Deadline)?
    }
}

fn finish_send(send: &mut SendStream) -> Result<(), VerifyDispatchError> {
    send.finish().map_err(|err| VerifyDispatchError::Transport {
        detail: format!("send.finish failed: {err}"),
    })
}

async fn write_verify_frame<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: usize,
) -> Result<(), VerifyDispatchError> {
    let payload =
        serde_json::to_vec(message).map_err(|err| VerifyDispatchError::InvalidRequest {
            reason: err.to_string(),
        })?;
    if payload.len() > max_frame_bytes {
        return Err(VerifyDispatchError::FrameTooLarge {
            len: payload.len(),
            max: max_frame_bytes,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| VerifyDispatchError::FrameTooLarge {
        len: payload.len(),
        max: max_frame_bytes,
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|err| VerifyDispatchError::Transport {
            detail: format!("write frame header failed: {err}"),
        })?;
    send.write_all(&payload)
        .await
        .map_err(|err| VerifyDispatchError::Transport {
            detail: format!("write frame body failed: {err}"),
        })?;
    Ok(())
}

async fn read_verify_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<T, VerifyDispatchError> {
    read_verify_frame_optional(recv, max_frame_bytes)
        .await?
        .ok_or(VerifyDispatchError::StreamEndedWithoutCompletion)
}

async fn read_verify_frame_optional<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<Option<T>, VerifyDispatchError> {
    let mut header = [0u8; VERIFY_FRAME_HEADER_BYTES];
    let mut filled = 0usize;
    while filled < VERIFY_FRAME_HEADER_BYTES {
        let Some(slice) = header.get_mut(filled..) else {
            return Err(VerifyDispatchError::Transport {
                detail: "internal frame header slice error".to_owned(),
            });
        };
        match recv.read(slice).await {
            Ok(Some(0)) => continue,
            Ok(Some(n)) => {
                filled = filled.saturating_add(n);
            }
            Ok(None) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(VerifyDispatchError::Transport {
                    detail: "unexpected EOF mid frame header".to_owned(),
                });
            }
            Err(err) => {
                return Err(VerifyDispatchError::Transport {
                    detail: format!("read frame header failed: {err}"),
                });
            }
        }
    }

    let payload_len = usize::try_from(u32::from_be_bytes(header)).map_err(|_| {
        VerifyDispatchError::FrameTooLarge {
            len: usize::MAX,
            max: max_frame_bytes,
        }
    })?;
    if payload_len == 0 || payload_len > max_frame_bytes {
        return Err(VerifyDispatchError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }

    let mut body = vec![0u8; payload_len];
    recv.read_exact(&mut body)
        .await
        .map_err(|err| VerifyDispatchError::Transport {
            detail: format!("read frame body failed: {err}"),
        })?;
    let decoded =
        serde_json::from_slice(&body).map_err(|err| VerifyDispatchError::InvalidReceipt {
            reason: format!("frame JSON decode failed: {err}"),
        })?;
    Ok(Some(decoded))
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
                let receipt_json = serde_json::json!({
                    "schema": "onix.verify-receipt.v1",
                    "host": request.host,
                    "generation_store_path": request.generation_store_path,
                    "generation_blake3": gen_blake3,
                    "passed": true,
                })
                .to_string();
                let mut receipt_blake3 = compute_canonical_receipt_blake3(&receipt_json)?;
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
            // Highest overlap, but no KVM -> excluded!
            VerifierPeerCandidate {
                endpoint_id: id_c.clone(),
                has_kvm: false,
                disk_free_bytes: 50 * gib,
                known_store_paths: required.clone(),
                healthy: true,
            },
            // Tie overlap (2), higher endpoint_id.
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
            // Tie overlap (2), lower endpoint_id -> must win tie-break!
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

        // Fails closed if no KVM peer has enough disk headroom or health.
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

        // 1. Allowlisted Peer A dispatches job, receives streamed logs & verified receipt.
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

        // 2. Unallowlisted Peer C is rejected fail-closed before runner executes.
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
    async fn client_rejects_mismatched_generation_blake3_and_tampered_receipt_fail_closed()
    -> Result<(), VerifyDispatchError> {
        let client_ep = bind_loopback_endpoint().await?;
        let bad_gen_server_ep = bind_loopback_endpoint().await?;
        let bad_receipt_server_ep = bind_loopback_endpoint().await?;

        let mut allowed = BTreeSet::new();
        allowed.insert(client_ep.id());

        let bad_gen_runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: Some(hash_of("wrong-generation")),
            tamper_receipt_blake3: false,
            log_chunks: vec!["[qemu] mismatched gen\n".to_owned()],
        });
        let router_bad_gen = spawn_verify_dispatch_router(
            bad_gen_server_ep.clone(),
            VerifyDispatchServer::new(allowed.clone(), bad_gen_runner),
        );

        let bad_receipt_runner = Arc::new(MockVerifyRunner {
            invocations: Arc::new(AtomicUsize::new(0)),
            override_gen_blake3: None,
            tamper_receipt_blake3: true,
            log_chunks: vec!["[qemu] tampered receipt\n".to_owned()],
        });
        let router_bad_receipt = spawn_verify_dispatch_router(
            bad_receipt_server_ep.clone(),
            VerifyDispatchServer::new(allowed, bad_receipt_runner),
        );

        let request = VerifyJobRequest {
            host: "aspen1".to_owned(),
            generation_store_path: GEN_PATH.to_owned(),
            generation_blake3: hash_of("expected-generation"),
            from_gen_store_path: None,
        };

        let client = VerifyDispatchClient::new(client_ep.clone());

        let err_gen = client
            .dispatch_verify(bad_gen_server_ep.addr(), &request, |_| {})
            .await;
        assert!(matches!(
            err_gen,
            Err(VerifyDispatchError::GenerationBlake3Mismatch { .. })
        ));

        let err_receipt = client
            .dispatch_verify(bad_receipt_server_ep.addr(), &request, |_| {})
            .await;
        assert!(matches!(
            err_receipt,
            Err(VerifyDispatchError::ReceiptBlake3Mismatch { .. })
        ));

        let _ = router_bad_gen.shutdown().await;
        let _ = router_bad_receipt.shutdown().await;
        client_ep.close().await;
        Ok(())
    }
}
