use std::collections::BTreeMap;
use std::fmt;

use iroh::endpoint::{RecvStream, SendStream};
use kiln_fleet_core::p2p_builder_pool::{LendingCapError, LendingCapSpec};
use onix_fleet_wire_core::hex::decode_hex_32_lower;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::framed_wire::{FramedWireError, read_bounded_json_frame, write_framed_json};
use crate::nat_dialer::{DialerError, LinkCodeError};

use super::bao::{BaoBuildDispatchManifest, BaoManifestBuildResult};

/// Structured wire error codes returned by the P2P builder-pool RPC server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pPoolErrorCode {
    InvalidRequest,
    Unauthorized,
    RateLimited,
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
    BaoManifestBuildDispatch {
        manifest: BaoBuildDispatchManifest,
        #[serde(default)]
        inline_input_blobs: BTreeMap<String, Vec<u8>>,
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
    BaoManifestBuildResult(BaoManifestBuildResult),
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
                write!(
                    f,
                    "builder '{builder_id}' is quarantined and blocked from dispatch"
                )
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

fn map_p2p_wire_error(err: FramedWireError, max_frame_bytes: usize) -> P2pPoolError {
    match err {
        FramedWireError::Serialize(msg) => P2pPoolError::InvalidRequest(msg),
        FramedWireError::Deserialize(msg) => P2pPoolError::InvalidResponse(msg),
        FramedWireError::FrameTooLarge { len, .. } => match usize::try_from(len) {
            Ok(actual) => P2pPoolError::FrameTooLarge {
                len: actual,
                max: max_frame_bytes,
            },
            Err(_) => P2pPoolError::Transport(format!("frame length {len} exceeds platform usize")),
        },
        FramedWireError::Transport(msg) | FramedWireError::Protocol(msg) => {
            P2pPoolError::Transport(msg)
        }
    }
}

/// Write a length-prefixed JSON frame onto a QUIC [`SendStream`].
pub async fn write_framed_message<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: usize,
) -> Result<(), P2pPoolError> {
    let max_u64 = u64::try_from(max_frame_bytes).map_err(|_| P2pPoolError::FrameTooLarge {
        len: usize::MAX,
        max: max_frame_bytes,
    })?;
    write_framed_json(send, message, max_u64)
        .await
        .map_err(|err| map_p2p_wire_error(err, max_frame_bytes))
}

/// Read a length-prefixed JSON frame from a QUIC [`RecvStream`], rejecting oversized or trailing frames.
pub async fn read_framed_message<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<T, P2pPoolError> {
    let max_u64 = u64::try_from(max_frame_bytes).map_err(|_| P2pPoolError::FrameTooLarge {
        len: usize::MAX,
        max: max_frame_bytes,
    })?;
    read_bounded_json_frame(recv, max_u64)
        .await
        .map_err(|err| map_p2p_wire_error(err, max_frame_bytes))
}

/// Parse a canonical 64-char lowercase hex BLAKE3 digest into 32 raw bytes.
pub fn parse_blake3_hex(hex: &str) -> Option<[u8; 32]> {
    decode_hex_32_lower(hex)
}

pub(super) fn parse_link_code_error(message: &str) -> Option<LinkCodeError> {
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
