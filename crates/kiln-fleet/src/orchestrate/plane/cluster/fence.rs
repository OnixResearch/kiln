//! Leader fencing for replicated unified-plane commits.
//!
//! A leader may admit a commit only after its current-term no-op commits. At
//! that point every replica derives the same `molten-coordination-core`
//! fencing token, whose value packs `(term, term_start_index)` so tokens
//! strictly increase across leader transitions, and whose commit receipt is
//! the canonical ref of the committed no-op entry.
//!
//! Two sealed proof types carry that invariant through the type system:
//!
//! - [`VerifiedLeaderFence`] is minted only by
//!   [`super::ClusterCoordinator::verify_leader`] after the coordinator checked
//!   leadership, quorum contact, and the issued fence of the current term.
//! - [`CommitAuthority`] is minted only by [`authorize_commit`] for the
//!   single-node plane, or by the replica apply path for an entry that
//!   committed through a Raft quorum and passed the apply-time fence checks.
//!
//! Both types have private fields and no public constructor, so code outside
//! the cluster module cannot forge them: the unified plane's replicated
//! claim/work handlers take a `CommitAuthority` by value and therefore run
//! only for a single-node commit or a fenced, quorum-committed log entry.

use std::fmt;

use molten_coordination_core::tokens::{fencing_token_value, parse_fencing_token};
use molten_raft_core::identity::ReplicaIdentity as _;
use molten_raft_core::model::ReplicatedEntry;
use serde::{Deserialize, Serialize};

use super::RaftClusterError;
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

/// Coordination key naming the unified-plane leader election.
pub const FLEET_PLANE_FENCE_KEY: &str = "kiln-fleet-unified-plane-leader";
const TERM_SHIFT_BITS: u32 = 32;
const INDEX_MASK: u64 = 0xFFFF_FFFF;

/// Pack `(term, term_start_index)` into a token ordered first by term.
pub fn leader_fencing_token(term: u64, term_start_index: u64) -> Result<u64, RaftClusterError> {
    if term == 0 || term > u64::from(u32::MAX) || term_start_index > INDEX_MASK {
        return Err(RaftClusterError::Fence(format!(
            "fence term {term} or index {term_start_index} exceeds the 32-bit token field"
        )));
    }
    Ok((term << TERM_SHIFT_BITS) | term_start_index)
}

/// The Raft term a fencing token was issued for.
#[must_use]
pub const fn fencing_token_term(token: u64) -> u64 {
    token >> TERM_SHIFT_BITS
}

/// The fencing token of one leader term, derived identically by every replica
/// that saw the term-start no-op commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LeaderFence {
    pub owner: String,
    pub term: u64,
    pub term_start_index: u64,
    pub token: u64,
    /// Canonical ref of the `molten-coordination-core` `fencing-token-v1` record.
    pub token_ref: String,
    /// Canonical ref of the committed term-start no-op the token is bound to.
    pub commit_receipt_ref: String,
}

/// Issue the fencing token for `owner` leading `term` once `term_start` (its
/// current-term no-op) has committed.
pub fn issue_leader_fence(
    owner: &str,
    term: u64,
    term_start: &ReplicatedEntry,
) -> Result<LeaderFence, RaftClusterError> {
    if term_start.term != term {
        return Err(RaftClusterError::Fence(format!(
            "term-start entry {} belongs to term {}, not {term}",
            term_start.index, term_start.term
        )));
    }
    let token = leader_fencing_token(term, term_start.index)?;
    let commit_receipt_ref = KilnRaftIdentity
        .entry_ref(term_start)
        .map_err(|err| RaftClusterError::Fence(format!("term-start entry ref: {err:?}")))?;
    let value = fencing_token_value(
        FLEET_PLANE_FENCE_KEY,
        owner,
        token,
        term,
        &commit_receipt_ref,
    )
    .map_err(|err| RaftClusterError::Fence(format!("fencing token record: {err:?}")))?;
    let parsed = parse_fencing_token(&value)
        .map_err(|err| RaftClusterError::Fence(format!("fencing token parse: {err:?}")))?;
    Ok(LeaderFence {
        owner: parsed.owner,
        term: parsed.lease_epoch,
        term_start_index: term_start.index,
        token: parsed.token,
        token_ref: parsed.token_ref,
        commit_receipt_ref: parsed.commit_receipt_ref,
    })
}

/// Upper bound on the request body one replicated command carries. Bodies are
/// hex-encoded on the wire, so a full `AppendEntries` batch of
/// `MAX_REPLICA_MESSAGE_ENTRIES` commands stays under the peer frame bound.
pub const MAX_COMMIT_BODY_BYTES: usize = 32 * 1_024;

/// The replicated command one Raft log entry commits: the complete mutating
/// API request every replica re-executes against its own store.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommitIntent {
    pub method: String,
    pub path: String,
    pub principal: kiln_fleet_core::multi_user::PrincipalIdentity,
    /// Leader-evaluated `config.is_operator(principal.machine)` captured once
    /// at admission time so every replica applies identical operator semantics
    /// without reading node-local operator lists or conflating bearer admin
    /// tokens with operator machines.
    #[serde(default)]
    pub is_operator: bool,
    #[serde(with = "hex_body")]
    pub body: Vec<u8>,
}

impl CommitIntent {
    #[must_use]
    pub fn new(
        method: &str,
        path: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> Self {
        Self {
            method: method.to_owned(),
            path: path.to_owned(),
            principal: principal.clone(),
            is_operator: false,
            body: body.to_vec(),
        }
    }

    #[must_use]
    pub const fn with_operator(mut self, is_operator: bool) -> Self {
        self.is_operator = is_operator;
        self
    }

    /// The identity of the command without its body, for telemetry.
    #[must_use]
    pub fn summary(&self) -> CommitIntentSummary {
        CommitIntentSummary {
            method: self.method.clone(),
            path: self.path.clone(),
            principal: self.principal.machine.clone(),
            body_digest: format!("blake3:{}", blake3::hash(&self.body).to_hex()),
        }
    }
}

/// What `/v1/health` reports about one applied command: its identity and the
/// digest of its body, never the body itself.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CommitIntentSummary {
    pub method: String,
    pub path: String,
    pub principal: String,
    /// `blake3:<hex>` digest of the request body.
    pub body_digest: String,
}

/// Lossless lowercase-hex serde encoding of a command body.
pub(super) mod hex_body {
    use serde::{Deserialize, Deserializer, Serializer};

    const DIGITS: &[u8; 16] = b"0123456789abcdef";

    pub(super) fn encode(body: &[u8]) -> String {
        let mut text = String::with_capacity(body.len().saturating_mul(2));
        for byte in body {
            for nibble in [byte >> 4, byte & 0x0F] {
                text.push(char::from(
                    DIGITS.get(usize::from(nibble)).copied().unwrap_or(b'0'),
                ));
            }
        }
        text
    }

    pub(super) fn decode<E: serde::de::Error>(text: &str) -> Result<Vec<u8>, E> {
        let digit = |byte: u8| -> Result<u8, E> {
            match byte {
                b'0'..=b'9' => Ok(byte - b'0'),
                b'a'..=b'f' => Ok(byte - b'a' + 10),
                _ => Err(serde::de::Error::custom("command body is not lowercase hex")),
            }
        };
        let (pairs, rest) = text.as_bytes().as_chunks::<2>();
        if !rest.is_empty() {
            return Err(serde::de::Error::custom("command body hex has odd length"));
        }
        pairs
            .iter()
            .map(|[high, low]| Ok((digit(*high)? << 4) | digit(*low)?))
            .collect()
    }

    pub(in super::super) fn serialize<S: Serializer>(
        body: &[u8],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(body))
    }

    pub(in super::super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        decode(&text)
    }
}

/// Optional lossless lowercase-hex serde encoding for snapshot companion blobs.
pub(super) mod opt_hex_body {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(in super::super) fn serialize<S: Serializer>(
        body: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match body {
            Some(bytes) => serializer.serialize_some(&super::hex_body::encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub(in super::super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        let opt = Option::<String>::deserialize(deserializer)?;
        opt.map(|text| super::hex_body::decode(&text)).transpose()
    }
}

/// The payload one Raft log entry commits: a command under a leader's fence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommitRecord {
    pub leader_node: String,
    pub fencing_token: u64,
    /// The leader's clock when it admitted the command; every replica applies
    /// the command at this instant so time-dependent state stays identical.
    pub observed_ms: u64,
    pub intent: CommitIntent,
}

impl CommitRecord {
    /// Canonical content ref the Raft entry commits as its `command_ref`.
    pub fn record_ref(&self) -> Result<String, RaftClusterError> {
        let canonical = serde_json::to_string(self)
            .map_err(|err| RaftClusterError::Codec(format!("encode commit record: {err}")))?;
        Ok(KilnRaftIdentity::labeled_ref(
            "kiln-fleet-plane-commit-record",
            &canonical,
        ))
    }
}

/// Proof that this node is the ready leader of `term` holding fence `token`.
///
/// Sealed: fields are private to the cluster module and the only constructor
/// is [`super::ClusterCoordinator::verify_leader`]. It is deliberately neither
/// `Clone` nor `Copy`: [`super::ClusterCoordinator::commit`] consumes it, and a
/// proof held across a leader transition is refused as stale at commit time.
#[derive(Debug)]
#[must_use = "a verified fence only matters when presented to a commit"]
pub struct VerifiedLeaderFence {
    pub(super) node_id: String,
    pub(super) term: u64,
    pub(super) token: u64,
}

impl VerifiedLeaderFence {
    #[must_use]
    pub const fn term(&self) -> u64 {
        self.term
    }

    #[must_use]
    pub const fn token(&self) -> u64 {
        self.token
    }
}

/// Proof that a fenced commit record committed through a Raft quorum and
/// applied on the leader.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ClusterCommitReceipt {
    pub leader_node: String,
    pub term: u64,
    pub log_index: u64,
    pub fencing_token: u64,
    pub fence_token_ref: String,
    pub record_ref: String,
}

/// A quorum-committed command and the response the leader's own state
/// machine produced when it applied the command in log order.
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterCommit {
    pub receipt: ClusterCommitReceipt,
    pub response: crate::http::Response,
}

/// The Raft log position and fence of a committed entry being applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct CommittedEntry {
    pub log_index: u64,
    pub term: u64,
    pub fencing_token: u64,
}

/// Authority to apply one replicated claim/work command to the local store.
///
/// Sealed: minted only by [`authorize_commit`] for the single-node plane, or
/// by the replica apply path for an entry that committed through a quorum and
/// passed the apply-time fence checks.
#[derive(Debug)]
#[must_use = "a commit authority must be spent on the commit it authorizes"]
pub struct CommitAuthority {
    entry: Option<CommittedEntry>,
}

impl CommitAuthority {
    pub(super) const fn committed(entry: CommittedEntry) -> Self {
        Self { entry: Some(entry) }
    }

    /// The committed log entry being applied; `None` when no cluster is
    /// configured and the plane is the single authority.
    #[must_use]
    pub const fn committed_entry(&self) -> Option<&CommittedEntry> {
        self.entry.as_ref()
    }
}

/// What [`authorize_commit`] admitted.
#[derive(Debug)]
pub enum AuthorizedCommit {
    /// No cluster: the caller applies the command to the local store itself.
    SingleNode { authority: CommitAuthority },
    /// The command committed through a quorum and every replica applies it in
    /// log order; the leader's own apply already produced the response.
    Replicated(Box<ClusterCommit>),
}

/// The only way to admit a replicated command: with a cluster, verify the
/// leader fence and commit `intent` through a quorum under it, then wait for
/// the leader's state machine to apply it; without one, the unified plane is
/// the single authority and the caller applies it.
///
/// # Errors
/// Returns the fencing or quorum refusal; nothing was applied then, unless
/// the refusal is an uncertain `LeadershipLost` or `CommitTimeout`.
pub fn authorize_commit(
    cluster: Option<&super::ClusterCoordinator>,
    intent: CommitIntent,
    observed_ms: u64,
) -> Result<AuthorizedCommit, CommitRefusal> {
    let Some(cluster) = cluster else {
        return Ok(AuthorizedCommit::SingleNode {
            authority: CommitAuthority { entry: None },
        });
    };
    let fence = cluster.verify_leader()?;
    let commit = cluster.commit(fence, intent, observed_ms)?;
    Ok(AuthorizedCommit::Replicated(Box::new(commit)))
}

/// Why a replicated commit was refused. `LeadershipLost` and `CommitTimeout`
/// leave the outcome uncertain: the entry may still commit under its term.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommitRefusal {
    NotLeader {
        node_id: String,
        leader_hint: Option<String>,
        term: u64,
    },
    LeaderNotReady {
        term: u64,
    },
    QuorumUnavailable {
        term: u64,
    },
    PreviousCommitUncertain {
        term: u64,
        uncommitted_index: u64,
    },
    StaleFence {
        presented: u64,
        current: u64,
    },
    UnknownFence {
        presented: u64,
        current: u64,
    },
    ForeignFence {
        presented_node: String,
        node_id: String,
    },
    CommandTooLarge {
        bytes: usize,
        limit: usize,
    },
    ProposalRefused {
        reason: String,
    },
    CommitRejected {
        log_index: u64,
        reason: String,
    },
    LeadershipLost {
        term: u64,
        log_index: u64,
    },
    CommitTimeout {
        term: u64,
        log_index: u64,
    },
    ApplyHalted {
        reason: String,
    },
    ShuttingDown,
}

impl CommitRefusal {
    /// HTTP status the API answers with.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::StaleFence { .. } | Self::UnknownFence { .. } | Self::ForeignFence { .. } => 409,
            Self::CommandTooLarge { .. } => 413,
            Self::CommitTimeout { .. } | Self::LeadershipLost { .. } => 504,
            Self::CommitRejected { .. } | Self::ProposalRefused { .. } => 500,
            Self::NotLeader { .. }
            | Self::LeaderNotReady { .. }
            | Self::QuorumUnavailable { .. }
            | Self::PreviousCommitUncertain { .. }
            | Self::ApplyHalted { .. }
            | Self::ShuttingDown => 503,
        }
    }

    /// Stable API error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotLeader { .. } => "fleet_cluster_not_leader",
            Self::LeaderNotReady { .. } => "fleet_cluster_leader_not_ready",
            Self::QuorumUnavailable { .. } => "fleet_cluster_quorum_unavailable",
            Self::PreviousCommitUncertain { .. } => "fleet_cluster_commit_uncertain",
            Self::StaleFence { .. } => "fleet_cluster_stale_fence",
            Self::UnknownFence { .. } => "fleet_cluster_unknown_fence",
            Self::ForeignFence { .. } => "fleet_cluster_foreign_fence",
            Self::CommandTooLarge { .. } => "fleet_cluster_command_too_large",
            Self::ProposalRefused { .. } => "fleet_cluster_proposal_refused",
            Self::CommitRejected { .. } => "fleet_cluster_commit_rejected",
            Self::LeadershipLost { .. } => "fleet_cluster_leadership_lost",
            Self::CommitTimeout { .. } => "fleet_cluster_commit_timeout",
            Self::ApplyHalted { .. } => "fleet_cluster_apply_halted",
            Self::ShuttingDown => "fleet_cluster_shutting_down",
        }
    }
}

impl fmt::Display for CommitRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLeader {
                node_id,
                leader_hint,
                term,
            } => match leader_hint {
                Some(leader) => write!(
                    f,
                    "{node_id} is not the term-{term} leader; send commits to {leader}"
                ),
                None => write!(
                    f,
                    "{node_id} is not the term-{term} leader; no leader known"
                ),
            },
            Self::LeaderNotReady { term } => write!(
                f,
                "term-{term} leader has not committed its term-start entry"
            ),
            Self::QuorumUnavailable { term } => write!(f, "term-{term} leader lost quorum contact"),
            Self::PreviousCommitUncertain {
                term,
                uncommitted_index,
            } => write!(
                f,
                "term-{term} leader still holds uncommitted entry {uncommitted_index}"
            ),
            Self::StaleFence { presented, current } => write!(
                f,
                "stale fencing token {presented} (current fence is {current})"
            ),
            Self::UnknownFence { presented, current } => write!(
                f,
                "unknown fencing token {presented} (current fence is {current})"
            ),
            Self::ForeignFence {
                presented_node,
                node_id,
            } => write!(
                f,
                "fence verified on {presented_node} presented to {node_id}"
            ),
            Self::CommandTooLarge { bytes, limit } => write!(
                f,
                "replicated command body of {bytes} bytes exceeds the {limit}-byte bound"
            ),
            Self::ProposalRefused { reason } => write!(f, "Raft proposal refused: {reason}"),
            Self::CommitRejected { log_index, reason } => {
                write!(f, "committed entry {log_index} rejected at apply: {reason}")
            }
            Self::LeadershipLost { term, log_index } => write!(
                f,
                "leadership of term {term} lost before entry {log_index} applied; outcome uncertain"
            ),
            Self::CommitTimeout { term, log_index } => write!(
                f,
                "entry {log_index} of term {term} did not commit in time; outcome uncertain"
            ),
            Self::ApplyHalted { reason } => write!(f, "replica apply halted: {reason}"),
            Self::ShuttingDown => f.write_str("cluster node is shutting down"),
        }
    }
}

impl std::error::Error for CommitRefusal {}
