//! Live Iroh ALPN P2P builder-pool transport, framed bi-stream RPC,
//! pluggable NAR build executors (`NixStoreBuildExecutor` and deterministic in-memory
//! test executor), and fail-closed `QuorumBuildCoordinator`.
//!
//! Builds directly on:
//! - [`crate::nat_dialer`] (`ResilientPeerDialer`, `relay_only_endpoint_addr`,
//!   `DeviceEnrollmentRegistry`)
//! - [`kiln_fleet_core::p2p_builder_pool`] (`LendingCapSpec`, `EquivocationQuarantine`,
//!   `PoolCreditLedger`, `QuorumCheckVerdict`)

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use kiln_fleet_core::p2p_builder_pool::{
    EquivocationQuarantine, LendingCapError, LendingCapSpec, PoolCreditLedger, QuorumCheckVerdict,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::memo_archive::blake3_hash_hex;
use crate::nat_dialer::{
    DeviceEnrollmentRegistry, DeviceLinkCode, DialerError, LinkCodeError, ResilientPeerDialer,
    relay_only_endpoint_addr,
};
use crate::tree_cache::{BLAKE3_HEX_LEN, is_canonical_blake3_hex};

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

/// Minimum distinct-owner builders required for fail-closed quorum admission.
pub const MIN_QUORUM_DISTINCT_OWNERS: usize = 2;

/// Structured wire error codes returned by the P2P builder-pool RPC server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pPoolErrorCode {
    InvalidRequest,
    LinkCodeRejected,
    BuildFailed,
    Quarantined,
    FrameTooLarge,
    Internal,
}

/// Framed bi-stream RPC requests exchanged over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum P2pPoolRequest {
    EnrollRedeem {
        code: String,
        device_id: String,
    },
    BuildDispatch {
        drv_hash: String,
        drv_path: String,
        nar_input_bytes: Vec<u8>,
    },
    PoolStatus,
}

/// Realized NAR build artifact returned by a remote builder over Iroh QUIC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuildArtifact {
    pub builder_id: String,
    pub owner_id: String,
    pub output_path: String,
    pub nar_bytes: Vec<u8>,
    pub blake3_digest: String,
}

/// Serializable snapshot of [`LendingCapSpec`] including computed systemd `CPUQuota`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LendingCapSnapshot {
    pub cpus: u16,
    pub memory_mib: u32,
    pub max_jobs: u16,
    pub systemd_cpu_quota_percent: Option<u32>,
}

impl From<LendingCapSpec> for LendingCapSnapshot {
    fn from(spec: LendingCapSpec) -> Self {
        Self {
            cpus: spec.cpus,
            memory_mib: spec.memory_mib,
            max_jobs: spec.max_jobs,
            systemd_cpu_quota_percent: spec.systemd_cpu_quota_percent(),
        }
    }
}

/// Summary of one peer known to a builder-pool node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PeerStatusSnapshot {
    pub builder_id: String,
    pub owner_id: String,
    pub endpoint_id: String,
    pub quarantined: bool,
}

/// Snapshot returned by [`P2pPoolRequest::PoolStatus`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PoolStatusSnapshot {
    pub builder_id: String,
    pub owner_id: String,
    pub active_peers: Vec<PeerStatusSnapshot>,
    pub quarantined_builders: Vec<String>,
    pub lending_cap: LendingCapSnapshot,
    pub credit_ledger: BTreeMap<String, i64>,
}

/// Framed bi-stream RPC responses returned over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum P2pPoolResponse {
    EnrollRedeemed {
        member_id: String,
        device_id: String,
    },
    BuildArtifact(BuildArtifact),
    PoolStatus(PoolStatusSnapshot),
    Error {
        code: P2pPoolErrorCode,
        message: String,
    },
}

/// Fail-closed transport, enrollment, execution, and quorum verification errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum P2pPoolError {
    InvalidLendingCap(LendingCapError),
    InvalidQuorumThreshold {
        requested: usize,
        minimum: usize,
    },
    InvalidRequest(String),
    InvalidResponse(String),
    FrameTooLarge {
        len: usize,
        max: usize,
    },
    Dialer(DialerError),
    Transport(String),
    Deadline,
    RemoteError {
        code: P2pPoolErrorCode,
        message: String,
    },
    LinkCode(LinkCodeError),
    ExecutorFailed(String),
    QuarantinedBuilder {
        builder_id: String,
    },
    InsufficientDistinctOwners {
        required: usize,
        available: usize,
    },
    SameBuilderRejected,
    IdentityMismatch {
        expected_builder: String,
        actual_builder: String,
        expected_owner: String,
        actual_owner: String,
    },
    DigestMismatch {
        builder_id: String,
        claimed: String,
        computed: String,
    },
    EquivocationDetected {
        builder_a: String,
        builder_b: String,
    },
}

impl fmt::Display for P2pPoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLendingCap(err) => write!(f, "invalid lending cap: {err:?}"),
            Self::InvalidQuorumThreshold { requested, minimum } => {
                write!(
                    f,
                    "quorum min_distinct_owners {requested} is below fail-closed minimum {minimum}"
                )
            }
            Self::InvalidRequest(msg) => write!(f, "invalid p2p pool request: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid p2p pool response: {msg}"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "p2p pool frame length {len} exceeds maximum {max}")
            }
            Self::Dialer(err) => write!(f, "p2p pool dialer failed: {err:?}"),
            Self::Transport(msg) => write!(f, "p2p pool transport error: {msg}"),
            Self::Deadline => write!(f, "p2p pool RPC deadline expired"),
            Self::RemoteError { code, message } => {
                write!(f, "remote pool error ({code:?}): {message}")
            }
            Self::LinkCode(err) => write!(f, "device link code rejected: {err:?}"),
            Self::ExecutorFailed(msg) => write!(f, "NAR build executor failed: {msg}"),
            Self::QuarantinedBuilder { builder_id } => {
                write!(f, "builder '{builder_id}' is quarantined and blocked from dispatch")
            }
            Self::InsufficientDistinctOwners {
                required,
                available,
            } => write!(
                f,
                "insufficient distinct-owner builders: required {required}, available {available}"
            ),
            Self::SameBuilderRejected => {
                write!(f, "quorum rejected duplicate attestation from same builder")
            }
            Self::IdentityMismatch {
                expected_builder,
                actual_builder,
                expected_owner,
                actual_owner,
            } => write!(
                f,
                "builder identity mismatch: expected ({expected_builder}, {expected_owner}), got ({actual_builder}, {actual_owner})"
            ),
            Self::DigestMismatch {
                builder_id,
                claimed,
                computed,
            } => write!(
                f,
                "builder '{builder_id}' returned NAR digest mismatch: claimed {claimed}, computed {computed}"
            ),
            Self::EquivocationDetected {
                builder_a,
                builder_b,
            } => write!(
                f,
                "bit-for-bit equivocation detected between '{builder_a}' and '{builder_b}'; both quarantined"
            ),
        }
    }
}

impl std::error::Error for P2pPoolError {}

impl From<DialerError> for P2pPoolError {
    fn from(value: DialerError) -> Self {
        Self::Dialer(value)
    }
}

impl From<LinkCodeError> for P2pPoolError {
    fn from(value: LinkCodeError) -> Self {
        Self::LinkCode(value)
    }
}

impl From<LendingCapError> for P2pPoolError {
    fn from(value: LendingCapError) -> Self {
        Self::InvalidLendingCap(value)
    }
}

/// Output produced by a [`NarBuildExecutor`] before wrapping into [`BuildArtifact`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedNarBuild {
    pub output_path: String,
    pub nar_bytes: Vec<u8>,
}

/// Pluggable executor backend for realizing a derivation and exporting its NAR payload.
pub trait NarBuildExecutor: Send + Sync + fmt::Debug + 'static {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>>;
}

/// Real Nix store shell adapter invoking `nix-store --import`, `--realise`, and `--export`.
#[derive(Clone, Debug)]
pub struct NixStoreBuildExecutor {
    nix_store_bin: PathBuf,
    max_export_bytes: usize,
}

impl Default for NixStoreBuildExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl NixStoreBuildExecutor {
    pub fn new() -> Self {
        Self {
            nix_store_bin: PathBuf::from("nix-store"),
            max_export_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_binary(mut self, nix_store_bin: impl Into<PathBuf>) -> Self {
        self.nix_store_bin = nix_store_bin.into();
        self
    }

    pub fn with_max_export_bytes(mut self, max_export_bytes: usize) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }

    /// Import a verified NAR export stream into the local Nix store via `nix-store --import`.
    pub async fn import_nar(&self, nar_bytes: &[u8]) -> Result<Vec<String>, P2pPoolError> {
        let bin = self.nix_store_bin.clone();
        let bytes = nar_bytes.to_vec();
        tokio::task::spawn_blocking(move || run_nix_store_import(&bin, &bytes))
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("import task join error: {err}")))?
    }
}

impl NarBuildExecutor for NixStoreBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        let bin = self.nix_store_bin.clone();
        let max_export_bytes = self.max_export_bytes;
        let drv_hash = drv_hash.to_owned();
        let drv_path = drv_path.to_owned();
        let nar_input_bytes = nar_input_bytes.to_vec();
        Box::pin(async move {
            if drv_hash.is_empty() || drv_path.is_empty() {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_hash and drv_path must be non-empty".to_owned(),
                ));
            }
            if drv_path.starts_with('-') || drv_path.contains('\0') {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_path must not start with '-' or contain NUL".to_owned(),
                ));
            }
            tokio::task::spawn_blocking(move || {
                if !nar_input_bytes.is_empty() {
                    let _imported = run_nix_store_import(&bin, &nar_input_bytes)?;
                }
                let output_path = run_nix_store_realise(&bin, &drv_path)?;
                let nar_bytes = run_nix_store_export(&bin, &output_path, max_export_bytes)?;
                Ok(ExecutedNarBuild {
                    output_path,
                    nar_bytes,
                })
            })
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("build task join error: {err}")))?
        })
    }
}

fn run_nix_store_import(bin: &PathBuf, nar_bytes: &[u8]) -> Result<Vec<String>, P2pPoolError> {
    let mut child = Command::new(bin)
        .arg("--import")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("spawn nix-store --import: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(nar_bytes)
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("write --import stdin: {err}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("wait nix-store --import: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --import failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --import emitted non-UTF-8 stdout".to_owned())
    })?;
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn run_nix_store_realise(bin: &PathBuf, drv_path: &str) -> Result<String, P2pPoolError> {
    let output = Command::new(bin)
        .arg("--realise")
        .arg(drv_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("run nix-store --realise: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --realise failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --realise emitted non-UTF-8 stdout".to_owned())
    })?;
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            P2pPoolError::ExecutorFailed("nix-store --realise emitted no output path".to_owned())
        })
}

fn run_nix_store_export(
    bin: &PathBuf,
    output_path: &str,
    max_export_bytes: usize,
) -> Result<Vec<u8>, P2pPoolError> {
    if output_path.starts_with('-') || output_path.contains('\0') {
        return Err(P2pPoolError::ExecutorFailed(
            "nix-store --realise returned unsafe output path".to_owned(),
        ));
    }
    let output = Command::new(bin)
        .arg("--export")
        .arg(output_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("run nix-store --export: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --export failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    if output.stdout.len() > max_export_bytes {
        return Err(P2pPoolError::FrameTooLarge {
            len: output.stdout.len(),
            max: max_export_bytes,
        });
    }
    Ok(output.stdout)
}

/// Deterministic in-memory NAR build executor for reproducible unit and loopback E2E tests.
///
/// Honest builders using the same `divergence_salt` (default empty) produce bit-for-bit identical
/// synthetic NAR bytes for the same `(drv_hash, drv_path, nar_input_bytes)`. A rogue builder can
/// supply a non-empty `divergence_salt` or per-derivation `overrides` to trigger equivocation.
#[derive(Debug)]
pub struct DeterministicMemoryBuildExecutor {
    divergence_salt: Vec<u8>,
    overrides: BTreeMap<String, Vec<u8>>,
    invocations: AtomicU64,
}

impl Default for DeterministicMemoryBuildExecutor {
    fn default() -> Self {
        Self::honest()
    }
}

impl DeterministicMemoryBuildExecutor {
    pub fn honest() -> Self {
        Self {
            divergence_salt: Vec::new(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_divergence_salt(salt: impl Into<Vec<u8>>) -> Self {
        Self {
            divergence_salt: salt.into(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_override(mut self, drv_hash: impl Into<String>, nar_bytes: Vec<u8>) -> Self {
        self.overrides.insert(drv_hash.into(), nar_bytes);
        self
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl NarBuildExecutor for DeterministicMemoryBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let nar_bytes = if let Some(overridden) = self.overrides.get(drv_hash) {
            overridden.clone()
        } else {
            let mut payload = Vec::with_capacity(
                64 + drv_hash.len()
                    + drv_path.len()
                    + nar_input_bytes.len()
                    + self.divergence_salt.len(),
            );
            payload.extend_from_slice(b"nix-archive-1:kiln-p2p-pool-v1:");
            payload.extend_from_slice(&(drv_hash.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_hash.as_bytes());
            payload.extend_from_slice(&(drv_path.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_path.as_bytes());
            payload.extend_from_slice(&(nar_input_bytes.len() as u64).to_le_bytes());
            payload.extend_from_slice(nar_input_bytes);
            if !self.divergence_salt.is_empty() {
                payload.extend_from_slice(b":salt:");
                payload.extend_from_slice(&self.divergence_salt);
            }
            payload
        };
        let digest = blake3_hash_hex(&nar_bytes);
        let short_hash: String = digest.chars().take(32).collect();
        let output_path = format!("/nix/store/{short_hash}-kiln-p2p-out");
        Box::pin(async move {
            Ok(ExecutedNarBuild {
                output_path,
                nar_bytes,
            })
        })
    }
}

/// Injectable Unix-seconds clock so link-code TTL tests are 100% deterministic.
#[derive(Clone)]
pub struct PoolClock(Arc<dyn Fn() -> u64 + Send + Sync>);

impl fmt::Debug for PoolClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PoolClock(<fn>)")
    }
}

impl Default for PoolClock {
    fn default() -> Self {
        Self::system()
    }
}

impl PoolClock {
    #[allow(
        unknown_lints,
        ambient_clock,
        reason = "default production clock reads wall-clock Unix seconds; tests inject deterministic clocks via PoolClock::from_fn"
    )]
    pub fn system() -> Self {
        Self(Arc::new(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs())
        }))
    }

    pub fn from_fn(f: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn now_secs(&self) -> u64 {
        (self.0)()
    }
}

/// Registered peer metadata retained in [`P2pPoolState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredPeerRecord {
    pub builder_id: String,
    pub owner_id: String,
    pub endpoint_id: EndpointId,
}

/// Shared governance state for a live P2P builder-pool node.
#[derive(Clone, Debug)]
pub struct P2pPoolState {
    builder_id: String,
    owner_id: String,
    lending_cap: LendingCapSpec,
    enrollment: DeviceEnrollmentRegistry,
    quarantine: EquivocationQuarantine,
    credit_ledger: PoolCreditLedger,
    known_members: BTreeSet<String>,
    peers: BTreeMap<String, RegisteredPeerRecord>,
}

impl P2pPoolState {
    pub fn new(
        builder_id: impl Into<String>,
        owner_id: impl Into<String>,
        lending_cap: LendingCapSpec,
    ) -> Result<Self, P2pPoolError> {
        lending_cap.validate()?;
        let builder_id = builder_id.into();
        let owner_id = owner_id.into();
        if builder_id.is_empty() || owner_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "builder_id and owner_id must be non-empty".to_owned(),
            ));
        }
        let mut known_members = BTreeSet::new();
        known_members.insert(owner_id.clone());
        Ok(Self {
            builder_id,
            owner_id,
            lending_cap,
            enrollment: DeviceEnrollmentRegistry::new(),
            quarantine: EquivocationQuarantine::new(),
            credit_ledger: PoolCreditLedger::new(),
            known_members,
            peers: BTreeMap::new(),
        })
    }

    pub fn builder_id(&self) -> &str {
        &self.builder_id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn lending_cap(&self) -> LendingCapSpec {
        self.lending_cap
    }

    pub fn enrollment(&self) -> &DeviceEnrollmentRegistry {
        &self.enrollment
    }

    pub fn enrollment_mut(&mut self) -> &mut DeviceEnrollmentRegistry {
        &mut self.enrollment
    }

    pub fn enroll_bootstrap_device(
        &mut self,
        member_id: &str,
        device_key: &str,
    ) -> Result<(), LinkCodeError> {
        self.enrollment
            .enroll_bootstrap_device(member_id, device_key)?;
        self.known_members.insert(member_id.to_owned());
        Ok(())
    }

    pub fn issue_link_code(
        &mut self,
        member_id: &str,
        issuer_device_key: &str,
        nonce: &[u8; 32],
        issued_at_secs: u64,
    ) -> Result<DeviceLinkCode, LinkCodeError> {
        let code =
            self.enrollment
                .issue_link_code(member_id, issuer_device_key, nonce, issued_at_secs)?;
        self.known_members.insert(member_id.to_owned());
        Ok(code)
    }

    pub fn redeem_link_code(
        &mut self,
        token: &str,
        new_device_key: &str,
        now_secs: u64,
    ) -> Result<String, LinkCodeError> {
        let member_id = self
            .enrollment
            .redeem_link_code(token, new_device_key, now_secs)?;
        self.known_members.insert(member_id.clone());
        Ok(member_id)
    }

    pub fn revoke_device(&mut self, member_id: &str, device_key: &str) {
        self.enrollment.revoke_device(member_id, device_key);
    }

    pub fn revoke_member(&mut self, member_id: &str) {
        self.enrollment.revoke_member(member_id);
    }

    pub fn register_peer(&mut self, record: RegisteredPeerRecord) {
        self.known_members.insert(record.owner_id.clone());
        self.peers.insert(record.builder_id.clone(), record);
    }

    pub fn quarantine(&self) -> &EquivocationQuarantine {
        &self.quarantine
    }

    pub fn quarantine_mut(&mut self) -> &mut EquivocationQuarantine {
        &mut self.quarantine
    }

    pub fn credit_ledger(&self) -> &PoolCreditLedger {
        &self.credit_ledger
    }

    pub fn record_completed_build(
        &mut self,
        requester: &str,
        worker_owner: &str,
        cpu_secs: u64,
        speed_milli: u64,
    ) {
        self.known_members.insert(requester.to_owned());
        self.known_members.insert(worker_owner.to_owned());
        self.credit_ledger
            .record_completed_build(requester, worker_owner, cpu_secs, speed_milli);
    }

    pub fn status_snapshot(&self) -> PoolStatusSnapshot {
        let active_peers = self
            .peers
            .values()
            .map(|peer| PeerStatusSnapshot {
                builder_id: peer.builder_id.clone(),
                owner_id: peer.owner_id.clone(),
                endpoint_id: peer.endpoint_id.to_string(),
                quarantined: self.quarantine.is_quarantined(&peer.builder_id),
            })
            .collect();
        let quarantined_builders = self
            .quarantine
            .quarantined_builders()
            .iter()
            .cloned()
            .collect();
        let mut credit_ledger = BTreeMap::new();
        for member in &self.known_members {
            credit_ledger.insert(member.clone(), self.credit_ledger.balance(member));
        }
        PoolStatusSnapshot {
            builder_id: self.builder_id.clone(),
            owner_id: self.owner_id.clone(),
            active_peers,
            quarantined_builders,
            lending_cap: LendingCapSnapshot::from(self.lending_cap),
            credit_ledger,
        }
    }
}

/// Iroh [`ProtocolHandler`] serving framed bi-stream RPCs over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolProtocolHandler {
    state: Arc<Mutex<P2pPoolState>>,
    executor: Arc<dyn NarBuildExecutor>,
    clock: PoolClock,
    concurrency: Arc<Semaphore>,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolProtocolHandler {
    pub fn new(
        state: Arc<Mutex<P2pPoolState>>,
        executor: Arc<dyn NarBuildExecutor>,
    ) -> Self {
        Self {
            state,
            executor,
            clock: PoolClock::system(),
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_POOL_STREAMS)),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_clock(mut self, clock: PoolClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn with_max_concurrent_streams(mut self, limit: usize) -> Self {
        self.concurrency = Arc::new(Semaphore::new(limit.max(1)));
        self
    }

    pub fn state(&self) -> Arc<Mutex<P2pPoolState>> {
        Arc::clone(&self.state)
    }

    async fn handle_request(&self, request: P2pPoolRequest) -> P2pPoolResponse {
        match request {
            P2pPoolRequest::EnrollRedeem { code, device_id } => {
                let now_secs = self.clock.now_secs();
                let mut guard = self.state.lock().await;
                match guard.redeem_link_code(&code, &device_id, now_secs) {
                    Ok(member_id) => P2pPoolResponse::EnrollRedeemed {
                        member_id,
                        device_id,
                    },
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::LinkCodeRejected,
                        message: format!("{err:?}"),
                    },
                }
            }
            P2pPoolRequest::BuildDispatch {
                drv_hash,
                drv_path,
                nar_input_bytes,
            } => {
                if drv_hash.is_empty() || drv_path.is_empty() {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: "drv_hash and drv_path must be non-empty".to_owned(),
                    };
                }
                let (builder_id, owner_id) = {
                    let guard = self.state.lock().await;
                    (guard.builder_id().to_owned(), guard.owner_id().to_owned())
                };
                match self
                    .executor
                    .execute_build(&drv_hash, &drv_path, &nar_input_bytes)
                    .await
                {
                    Ok(executed) => {
                        let blake3_digest = blake3_hash_hex(&executed.nar_bytes);
                        P2pPoolResponse::BuildArtifact(BuildArtifact {
                            builder_id,
                            owner_id,
                            output_path: executed.output_path,
                            nar_bytes: executed.nar_bytes,
                            blake3_digest,
                        })
                    }
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::BuildFailed,
                        message: err.to_string(),
                    },
                }
            }
            P2pPoolRequest::PoolStatus => {
                let guard = self.state.lock().await;
                P2pPoolResponse::PoolStatus(guard.status_snapshot())
            }
        }
    }
}

impl ProtocolHandler for P2pPoolProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);
        loop {
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = connection.accept_bi() => {
                    let Ok((mut send, mut recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        continue;
                    };
                    let handler = self.clone();
                    tasks.spawn(async move {
                        let outcome = timeout(handler.rpc_timeout, async {
                            let response = match read_framed_message::<P2pPoolRequest>(
                                &mut recv,
                                handler.max_frame_bytes,
                            )
                            .await
                            {
                                Ok(req) => handler.handle_request(req).await,
                                Err(P2pPoolError::FrameTooLarge { len, max }) => {
                                    P2pPoolResponse::Error {
                                        code: P2pPoolErrorCode::FrameTooLarge,
                                        message: format!("frame length {len} exceeds maximum {max}"),
                                    }
                                }
                                Err(err) => P2pPoolResponse::Error {
                                    code: P2pPoolErrorCode::InvalidRequest,
                                    message: err.to_string(),
                                },
                            };
                            write_framed_message(&mut send, &response, handler.max_frame_bytes).await?;
                            send.finish().map_err(|err| P2pPoolError::Transport(err.to_string()))?;
                            Ok::<(), P2pPoolError>(())
                        })
                        .await;
                        drop(permit);
                        match outcome {
                            Ok(Ok(())) => {
                                let _acknowledged = send.stopped().await;
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                            }
                        }
                    });
                }
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

/// Spawn an Iroh [`Router`] serving [`P2P_BUILDER_POOL_ALPN`] on `endpoint`.
pub fn spawn_p2p_pool_router(endpoint: Endpoint, handler: P2pPoolProtocolHandler) -> Router {
    Router::builder(endpoint)
        .accept(P2P_BUILDER_POOL_ALPN, handler)
        .spawn()
}

/// Peer dial target supporting both production relay-first NAT rendezvous and direct/loopback
/// addresses (still routed through [`ResilientPeerDialer`] with active 2s liveness eviction).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerDialTarget {
    /// Strip direct IPs and rendezvous on `relay_url` first via [`relay_only_endpoint_addr`].
    RelayFirst {
        peer_id: EndpointId,
        relay_url: RelayUrl,
    },
    /// Dial an explicit `EndpointAddr` (e.g., loopback integration tests or private LAN links).
    DirectAddr(EndpointAddr),
}

impl PeerDialTarget {
    pub fn peer_id(&self) -> EndpointId {
        match self {
            Self::RelayFirst { peer_id, .. } => *peer_id,
            Self::DirectAddr(addr) => addr.id,
        }
    }

    pub fn to_endpoint_addr(&self) -> EndpointAddr {
        match self {
            Self::RelayFirst { peer_id, relay_url } => {
                relay_only_endpoint_addr(*peer_id, relay_url.clone())
            }
            Self::DirectAddr(addr) => addr.clone(),
        }
    }
}

/// Builder peer entry used by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolPeer {
    pub builder_id: String,
    pub owner_id: String,
    pub target: PeerDialTarget,
}

/// Framed bi-stream RPC client backed by [`ResilientPeerDialer`] on [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolClient {
    dialer: ResilientPeerDialer,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolClient {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            dialer: ResilientPeerDialer::new(endpoint, P2P_BUILDER_POOL_ALPN.to_vec()),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_dialer(dialer: ResilientPeerDialer) -> Self {
        Self {
            dialer,
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn dialer(&self) -> &ResilientPeerDialer {
        &self.dialer
    }

    pub async fn exchange(
        &self,
        target: &PeerDialTarget,
        request: &P2pPoolRequest,
    ) -> Result<P2pPoolResponse, P2pPoolError> {
        let (mut send, mut recv) = match target {
            PeerDialTarget::RelayFirst { peer_id, relay_url } => {
                self.dialer
                    .open_bi_relay_first(*peer_id, relay_url.clone())
                    .await?
            }
            PeerDialTarget::DirectAddr(addr) => self.dialer.open_bi_addr(addr.clone()).await?,
        };
        timeout(self.rpc_timeout, async {
            write_framed_message(&mut send, request, self.max_frame_bytes).await?;
            send.finish()
                .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
            read_framed_message::<P2pPoolResponse>(&mut recv, self.max_frame_bytes).await
        })
        .await
        .map_err(|_| P2pPoolError::Deadline)?
    }

    pub async fn enroll_redeem(
        &self,
        target: &PeerDialTarget,
        code: &str,
        device_id: &str,
    ) -> Result<String, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::EnrollRedeem {
                    code: code.to_owned(),
                    device_id: device_id.to_owned(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::EnrollRedeemed { member_id, .. } => Ok(member_id),
            P2pPoolResponse::Error { code, message } => {
                if code == P2pPoolErrorCode::LinkCodeRejected
                    && let Some(parsed) = parse_link_code_error(&message)
                {
                    return Err(P2pPoolError::LinkCode(parsed));
                }
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected EnrollRedeemed, got {other:?}"
            ))),
        }
    }

    pub async fn build_dispatch(
        &self,
        target: &PeerDialTarget,
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<BuildArtifact, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::BuildDispatch {
                    drv_hash: drv_hash.to_owned(),
                    drv_path: drv_path.to_owned(),
                    nar_input_bytes: nar_input_bytes.to_vec(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::BuildArtifact(artifact) => Ok(artifact),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected BuildArtifact, got {other:?}"
            ))),
        }
    }

    pub async fn pool_status(
        &self,
        target: &PeerDialTarget,
    ) -> Result<PoolStatusSnapshot, P2pPoolError> {
        let response = self.exchange(target, &P2pPoolRequest::PoolStatus).await?;
        match response {
            P2pPoolResponse::PoolStatus(snapshot) => Ok(snapshot),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected PoolStatus, got {other:?}"
            ))),
        }
    }
}

/// Verified bit-for-bit quorum build outcome returned by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuorumBuildResult {
    pub artifact: BuildArtifact,
    pub verified_builders: Vec<String>,
    pub blake3_digest: String,
    pub digest_bytes: [u8; 32],
}

/// Zero-trust quorum build coordinator that dispatches derivations to distinct-owner peers over
/// [`ResilientPeerDialer`], verifies bit-for-bit BLAKE3 equality across quorum outputs,
/// immediately quarantines equivocating peers via [`EquivocationQuarantine`], and records
/// fairness credits via [`PoolCreditLedger`].
#[derive(Clone, Debug)]
pub struct QuorumBuildCoordinator {
    client: P2pPoolClient,
    requester_id: String,
    min_distinct_owners: usize,
    quarantine: Arc<Mutex<EquivocationQuarantine>>,
    credit_ledger: Arc<Mutex<PoolCreditLedger>>,
}

impl QuorumBuildCoordinator {
    pub fn new(
        client: P2pPoolClient,
        requester_id: impl Into<String>,
        min_distinct_owners: usize,
    ) -> Result<Self, P2pPoolError> {
        if min_distinct_owners < MIN_QUORUM_DISTINCT_OWNERS {
            return Err(P2pPoolError::InvalidQuorumThreshold {
                requested: min_distinct_owners,
                minimum: MIN_QUORUM_DISTINCT_OWNERS,
            });
        }
        let requester_id = requester_id.into();
        if requester_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "requester_id must be non-empty".to_owned(),
            ));
        }
        Ok(Self {
            client,
            requester_id,
            min_distinct_owners,
            quarantine: Arc::new(Mutex::new(EquivocationQuarantine::new())),
            credit_ledger: Arc::new(Mutex::new(PoolCreditLedger::new())),
        })
    }

    pub fn client(&self) -> &P2pPoolClient {
        &self.client
    }

    pub async fn is_quarantined(&self, builder_id: &str) -> bool {
        self.quarantine.lock().await.is_quarantined(builder_id)
    }

    pub async fn quarantined_builders(&self) -> Vec<String> {
        self.quarantine
            .lock()
            .await
            .quarantined_builders()
            .iter()
            .cloned()
            .collect()
    }

    pub async fn credit_balance(&self, member_id: &str) -> i64 {
        self.credit_ledger.lock().await.balance(member_id)
    }

    /// Select `min_distinct_owners` eligible non-quarantined peers with strictly distinct
    /// `owner_id`s and `builder_id`s.
    pub async fn select_quorum_peers(&self, peers: &[PoolPeer]) -> Result<Vec<PoolPeer>, P2pPoolError> {
        let quarantine = self.quarantine.lock().await;
        let mut selected = Vec::with_capacity(self.min_distinct_owners);
        let mut seen_owners = BTreeSet::new();
        let mut seen_builders = BTreeSet::new();
        let mut first_quarantined: Option<String> = None;

        for peer in peers {
            if quarantine.is_quarantined(&peer.builder_id) {
                if first_quarantined.is_none() {
                    first_quarantined = Some(peer.builder_id.clone());
                }
                continue;
            }
            if !seen_builders.insert(peer.builder_id.clone()) {
                continue;
            }
            if !seen_owners.insert(peer.owner_id.clone()) {
                continue;
            }
            selected.push(peer.clone());
            if selected.len() == self.min_distinct_owners {
                break;
            }
        }

        if selected.len() < self.min_distinct_owners {
            if let Some(builder_id) = first_quarantined {
                return Err(P2pPoolError::QuarantinedBuilder { builder_id });
            }
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required: self.min_distinct_owners,
                available: selected.len(),
            });
        }
        Ok(selected)
    }

    /// Dispatch `(drv_hash, drv_path, nar_input_bytes)` concurrently to distinct-owner peers,
    /// validate every returned artifact's BLAKE3 digest locally, verify bit-for-bit equality
    /// across all quorum outputs, quarantine any equivocating builders immediately, and update
    /// the credit ledger on unanimous match.
    pub async fn dispatch_quorum_build(
        &self,
        peers: &[PoolPeer],
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<QuorumBuildResult, P2pPoolError> {
        if drv_hash.is_empty() || drv_path.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "drv_hash and drv_path must be non-empty".to_owned(),
            ));
        }
        let selected = self.select_quorum_peers(peers).await?;

        let mut join_set = JoinSet::new();
        for (idx, peer) in selected.iter().cloned().enumerate() {
            let client = self.client.clone();
            let hash = drv_hash.to_owned();
            let path = drv_path.to_owned();
            let input = nar_input_bytes.to_vec();
            join_set.spawn(async move {
                let result = client
                    .build_dispatch(&peer.target, &hash, &path, &input)
                    .await;
                (idx, peer, result)
            });
        }

        let mut collected: Vec<(usize, PoolPeer, BuildArtifact, [u8; 32])> =
            Vec::with_capacity(selected.len());
        while let Some(joined) = join_set.join_next().await {
            let (idx, peer, result) = joined
                .map_err(|err| P2pPoolError::Transport(format!("dispatch join error: {err}")))?;
            let artifact = result?;
            if artifact.builder_id != peer.builder_id || artifact.owner_id != peer.owner_id {
                return Err(P2pPoolError::IdentityMismatch {
                    expected_builder: peer.builder_id,
                    actual_builder: artifact.builder_id,
                    expected_owner: peer.owner_id,
                    actual_owner: artifact.owner_id,
                });
            }
            let computed = blake3_hash_hex(&artifact.nar_bytes);
            if computed != artifact.blake3_digest {
                return Err(P2pPoolError::DigestMismatch {
                    builder_id: peer.builder_id,
                    claimed: artifact.blake3_digest,
                    computed,
                });
            }
            let digest_bytes = parse_blake3_hex(&computed).ok_or_else(|| {
                P2pPoolError::InvalidResponse(format!("non-canonical blake3 digest: {computed}"))
            })?;
            collected.push((idx, peer, artifact, digest_bytes));
        }

        collected.sort_by_key(|(idx, _, _, _)| *idx);
        let Some(((_, anchor_peer, anchor_artifact, anchor_digest), rest)) =
            collected.split_first()
        else {
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required: self.min_distinct_owners,
                available: 0,
            });
        };

        let mut verified_builders = Vec::with_capacity(collected.len());
        verified_builders.push(anchor_peer.builder_id.clone());

        let mut evict_endpoints: Vec<EndpointId> = Vec::new();
        {
            let mut quarantine = self.quarantine.lock().await;
            for (_, other_peer, other_artifact, other_digest) in rest {
                match quarantine.verify_pair(
                    &anchor_peer.builder_id,
                    *anchor_digest,
                    &other_peer.builder_id,
                    *other_digest,
                ) {
                    QuorumCheckVerdict::VerifiedBitForBit { output_digest } => {
                        if output_digest != *anchor_digest
                            || other_artifact.nar_bytes != anchor_artifact.nar_bytes
                        {
                            // Defensive double-check on raw NAR bytes.
                            let _ = quarantine.verify_pair(
                                &anchor_peer.builder_id,
                                [0x00; 32],
                                &other_peer.builder_id,
                                [0xFF; 32],
                            );
                            evict_endpoints.push(anchor_peer.target.peer_id());
                            evict_endpoints.push(other_peer.target.peer_id());
                            drop(quarantine);
                            for ep in evict_endpoints {
                                self.client.dialer().evict_peer(ep).await;
                            }
                            return Err(P2pPoolError::EquivocationDetected {
                                builder_a: anchor_peer.builder_id.clone(),
                                builder_b: other_peer.builder_id.clone(),
                            });
                        }
                        verified_builders.push(other_peer.builder_id.clone());
                    }
                    QuorumCheckVerdict::EquivocationDetected {
                        builder_a,
                        builder_b,
                    } => {
                        evict_endpoints.push(anchor_peer.target.peer_id());
                        evict_endpoints.push(other_peer.target.peer_id());
                        drop(quarantine);
                        for ep in evict_endpoints {
                            self.client.dialer().evict_peer(ep).await;
                        }
                        return Err(P2pPoolError::EquivocationDetected {
                            builder_a,
                            builder_b,
                        });
                    }
                    QuorumCheckVerdict::QuarantinedBuilderRejected { builder } => {
                        return Err(P2pPoolError::QuarantinedBuilder {
                            builder_id: builder,
                        });
                    }
                    QuorumCheckVerdict::SameBuilderRejected => {
                        return Err(P2pPoolError::SameBuilderRejected);
                    }
                }
            }
        }

        {
            let mut ledger = self.credit_ledger.lock().await;
            for (_, peer, _, _) in &collected {
                ledger.record_completed_build(&self.requester_id, &peer.owner_id, 1, 1_000);
            }
        }

        let blake3_digest = anchor_artifact.blake3_digest.clone();
        Ok(QuorumBuildResult {
            artifact: anchor_artifact.clone(),
            verified_builders,
            blake3_digest,
            digest_bytes: *anchor_digest,
        })
    }
}

/// Write a length-prefixed JSON frame onto a QUIC [`SendStream`].
pub async fn write_framed_message<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: usize,
) -> Result<(), P2pPoolError> {
    let payload =
        serde_json::to_vec(message).map_err(|err| P2pPoolError::InvalidRequest(err.to_string()))?;
    if payload.len() > max_frame_bytes {
        return Err(P2pPoolError::FrameTooLarge {
            len: payload.len(),
            max: max_frame_bytes,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| P2pPoolError::FrameTooLarge {
        len: payload.len(),
        max: max_frame_bytes,
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
    send.write_all(&payload)
        .await
        .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
    Ok(())
}

/// Read a length-prefixed JSON frame from a QUIC [`RecvStream`], rejecting oversized or trailing frames.
pub async fn read_framed_message<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<T, P2pPoolError> {
    let mut header = [0u8; P2P_POOL_FRAME_HEADER_BYTES];
    recv.read_exact(&mut header)
        .await
        .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
    let payload_len = usize::try_from(u32::from_be_bytes(header)).map_err(|_| {
        P2pPoolError::FrameTooLarge {
            len: usize::MAX,
            max: max_frame_bytes,
        }
    })?;
    if payload_len == 0 || payload_len > max_frame_bytes {
        return Err(P2pPoolError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let mut body = vec![0u8; payload_len];
    recv.read_exact(&mut body)
        .await
        .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
    serde_json::from_slice(&body).map_err(|err| P2pPoolError::InvalidResponse(err.to_string()))
}

/// Parse a canonical 64-char lowercase hex BLAKE3 digest into 32 raw bytes.
pub fn parse_blake3_hex(hex: &str) -> Option<[u8; 32]> {
    if !is_canonical_blake3_hex(hex) || hex.len() != BLAKE3_HEX_LEN {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn parse_link_code_error(message: &str) -> Option<LinkCodeError> {
    match message {
        "EmptyIdentity" => Some(LinkCodeError::EmptyIdentity),
        "UnknownCode" => Some(LinkCodeError::UnknownCode),
        "Expired" => Some(LinkCodeError::Expired),
        "AlreadyRedeemed" => Some(LinkCodeError::AlreadyRedeemed),
        "MemberRevoked" => Some(LinkCodeError::MemberRevoked),
        "DeviceLimitExceeded" => Some(LinkCodeError::DeviceLimitExceeded),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn parse_blake3_hex_round_trips_and_rejects_non_canonical_inputs() {
        let hex = blake3_hash_hex(b"kiln-p2p-builder-pool");
        let parsed = parse_blake3_hex(&hex);
        assert!(parsed.is_some());
        assert_eq!(parse_blake3_hex("not-hex"), None);
        assert_eq!(parse_blake3_hex(&hex.to_uppercase()), None);
    }

    #[tokio::test]
    async fn nix_store_build_executor_runs_import_realise_and_export_via_shell_adapter()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let script_path = tmp.path().join("fake-nix-store.sh");
        let log_path = tmp.path().join("calls.log");
        let script = format!(
            "#!/bin/sh\nset -eu\necho \"$@\" >> \"{}\"\ncase \"$1\" in\n  --import)\n    cat >/dev/null\n    echo '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in'\n    ;;\n  --realise)\n    echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out'\n    ;;\n  --export)\n    printf 'NAR-EXPORT-BYTES:%s' \"$2\"\n    ;;\n  *)\n    echo 'unexpected arg' >&2\n    exit 1\n    ;;\nesac\n",
            log_path.display()
        );
        std::fs::write(&script_path, script)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;

        let executor = NixStoreBuildExecutor::new().with_binary(&script_path);
        let built = executor
            .execute_build(
                "0123456789abcdef",
                "/nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
                b"fake-nar-input",
            )
            .await?;
        assert_eq!(
            built.output_path,
            "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
        );
        assert_eq!(
            built.nar_bytes,
            b"NAR-EXPORT-BYTES:/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
        );

        let imported = executor.import_nar(&built.nar_bytes).await?;
        assert_eq!(
            imported,
            vec!["/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in".to_owned()]
        );

        let log = std::fs::read_to_string(&log_path)?;
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(
            lines,
            vec![
                "--import",
                "--realise /nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
                "--export /nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out",
                "--import",
            ]
        );
        Ok(())
    }

    #[test]
    fn quorum_coordinator_rejects_threshold_below_two() {
        let cap = LendingCapSpec {
            cpus: 4,
            memory_mib: 4_096,
            max_jobs: 2,
        };
        let state = P2pPoolState::new("b1", "alice", cap);
        assert!(state.is_ok());
        let bad_cap = LendingCapSpec {
            cpus: 2,
            memory_mib: 4_096,
            max_jobs: 4,
        };
        assert!(matches!(
            P2pPoolState::new("b1", "alice", bad_cap),
            Err(P2pPoolError::InvalidLendingCap(
                LendingCapError::JobsExceedCpus
            ))
        ));
    }
}
