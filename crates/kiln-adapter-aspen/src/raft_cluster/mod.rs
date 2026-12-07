//! Multi-node networked Molten Raft and Dataspace replication over TCP.
//!
//! Each [`RaftClusterNode`] hosts one `molten-raft-core` static voter and its
//! `molten-dataspace-core` fleet replica, and exchanges real Raft envelopes
//! (`RequestVote`, `AppendEntries`, heartbeats and their responses) with its
//! peers over length-prefixed TCP frames. `AppendEntries` frames carry the
//! normalized fleet row-delta batches whose content refs their log entries
//! commit, so every replica applies the same committed batches in log order.
//!
//! Writes are admitted only at a leader whose current-term no-op committed and
//! only under that leader's `molten-coordination-core` fencing token, which packs
//! `(term, term_start_index)` and therefore strictly increases across leader
//! transitions. Every replica re-checks at apply time that a batch's fence term
//! equals the Raft term that committed it, so a deposed or partitioned leader
//! cannot commit claim or work mutations under a stale fence.
//!
//! Replica state is held in memory: a node survives peer loss and network
//! partitions and catches up after rejoining, but a crashed process restarts as
//! a new voter only after its durable Raft state is restored by the host.

mod client;
mod driver;
pub mod fencing;
mod node;
pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use client::{query_status_over_tcp, submit_write_over_tcp};
pub use fencing::{LeaderFence, fencing_token_term, leader_fencing_token};
pub use node::RaftClusterNode;
pub use wire::{ClusterKey, MIN_CLUSTER_SECRET_BYTES};

use crate::fleet_replication::{CommittedDeltaReceipt, FleetReplicationError, FleetRowDelta};

/// Default logical tick driving election and heartbeat timers.
pub const DEFAULT_TICK: Duration = Duration::from_millis(25);
/// Default bound a leader waits for a proposed batch to commit and apply.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Peer configuration of one cluster voter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaftPeerConfig {
    pub node_id: String,
    pub listen: SocketAddr,
    /// Every other voter's node id and peer address.
    pub peers: BTreeMap<String, SocketAddr>,
    pub initial_head_rv: u64,
    pub tick: Duration,
    pub write_timeout: Duration,
    /// Frame authentication key every peer and client of the cluster shares.
    pub cluster_key: ClusterKey,
}

impl RaftPeerConfig {
    #[must_use]
    pub fn new(
        node_id: impl Into<String>,
        listen: SocketAddr,
        peers: BTreeMap<String, SocketAddr>,
        cluster_key: ClusterKey,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            listen,
            peers,
            initial_head_rv: 0,
            tick: DEFAULT_TICK,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            cluster_key,
        }
    }

    /// Build a validated configuration from host flag values: the local node
    /// id, the `host:port` listen address, `<node-id>=<host:port>` peer specs,
    /// an optional tick in milliseconds, and the shared cluster secret the
    /// frame authentication key derives from.
    pub fn from_flag_values(
        node_id: &str,
        listen: &str,
        peer_specs: &[String],
        tick_milliseconds: Option<u64>,
        cluster_secret: &[u8],
    ) -> Result<Self, RaftClusterError> {
        let cluster_key = ClusterKey::derive(cluster_secret)?;
        let listen = resolve_address(listen)?;
        let mut peers = BTreeMap::new();
        for spec in peer_specs {
            let (peer_id, address) = spec.split_once('=').ok_or_else(|| {
                RaftClusterError::InvalidConfig(format!(
                    "peer spec {spec:?} must be <node-id>=<host:port>"
                ))
            })?;
            if peers
                .insert(peer_id.trim().to_owned(), resolve_address(address.trim())?)
                .is_some()
            {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "peer {peer_id} is listed more than once"
                )));
            }
        }
        let mut config = Self::new(node_id, listen, peers, cluster_key);
        if let Some(milliseconds) = tick_milliseconds {
            config.tick = Duration::from_millis(milliseconds);
        }
        config.validate()?;
        Ok(config)
    }

    /// The full voter set in canonical (sorted) order, identical on every peer.
    #[must_use]
    pub fn voters(&self) -> Vec<String> {
        let mut voters: BTreeSet<String> = self.peers.keys().cloned().collect();
        voters.insert(self.node_id.clone());
        voters.into_iter().collect()
    }

    pub fn validate(&self) -> Result<(), RaftClusterError> {
        let is_valid_id =
            |id: &str| !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c == '=');
        if !is_valid_id(&self.node_id) {
            return Err(RaftClusterError::InvalidConfig(format!(
                "node id {:?} must be non-empty without whitespace or '='",
                self.node_id
            )));
        }
        if let Some(peer) = self.peers.keys().find(|peer| !is_valid_id(peer)) {
            return Err(RaftClusterError::InvalidConfig(format!(
                "peer id {peer:?} must be non-empty without whitespace or '='"
            )));
        }
        if self.peers.contains_key(&self.node_id) {
            return Err(RaftClusterError::InvalidConfig(
                "peer list must not contain the local node".to_owned(),
            ));
        }
        let voters = self.peers.len().saturating_add(1);
        if voters != 3 && voters != 5 {
            return Err(RaftClusterError::InvalidConfig(format!(
                "molten-raft-core requires 3 or 5 static voters, got {voters}"
            )));
        }
        let distinct: BTreeSet<&SocketAddr> = self.peers.values().collect();
        if distinct.len() != self.peers.len() {
            return Err(RaftClusterError::InvalidConfig(
                "peer addresses must be distinct".to_owned(),
            ));
        }
        if self.tick.is_zero() || self.write_timeout.is_zero() {
            return Err(RaftClusterError::InvalidConfig(
                "tick and write timeout must be positive".to_owned(),
            ));
        }
        Ok(())
    }
}

fn resolve_address(text: &str) -> Result<SocketAddr, RaftClusterError> {
    text.to_socket_addrs()
        .map_err(|err| RaftClusterError::InvalidConfig(format!("address {text:?}: {err}")))?
        .next()
        .ok_or_else(|| RaftClusterError::InvalidConfig(format!("address {text:?} resolved empty")))
}

/// Node-level failure of the peer transport or replica driver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RaftClusterError {
    InvalidConfig(String),
    Io(String),
    Codec(String),
    Raft(String),
    Fence(String),
    /// A frame failed cluster-key authentication; its connection is closed.
    Unauthenticated(String),
    Replication(FleetReplicationError),
    Poisoned(&'static str),
}

impl fmt::Display for RaftClusterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid peer cluster config: {msg}"),
            Self::Io(msg) => write!(f, "peer transport I/O: {msg}"),
            Self::Codec(msg) => write!(f, "peer frame codec: {msg}"),
            Self::Raft(msg) => write!(f, "molten-raft-core: {msg}"),
            Self::Fence(msg) => write!(f, "fencing: {msg}"),
            Self::Unauthenticated(msg) => write!(f, "frame authentication failed: {msg}"),
            Self::Replication(err) => write!(f, "replication: {err}"),
            Self::Poisoned(what) => write!(f, "{what} lock poisoned"),
        }
    }
}

impl std::error::Error for RaftClusterError {}

impl From<FleetReplicationError> for RaftClusterError {
    fn from(err: FleetReplicationError) -> Self {
        Self::Replication(err)
    }
}

/// A client write: normalized fleet row deltas presented under the writer's
/// fencing token. The leader assigns the causal `head_rv` chain position.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterWriteRequest {
    pub fencing_token: u64,
    pub observed_ms: u64,
    pub deltas: Vec<FleetRowDelta>,
}

/// Proof that a write committed through a Raft quorum and applied to the
/// leader's dataspace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterWriteReceipt {
    pub leader_node: String,
    pub term: u64,
    pub log_index: u64,
    pub fencing_token: u64,
    pub fence_token_ref: String,
    pub committed: CommittedDeltaReceipt,
}

/// Why a write was refused. `LeadershipLost` and `CommitTimeout` leave the
/// outcome uncertain: the entry may still commit under its original term.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClusterWriteRejection {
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
    PreviousWriteUncertain {
        term: u64,
        uncommitted_index: u64,
    },
    StaleFencingToken {
        presented: u64,
        current: u64,
    },
    UnknownFencingToken {
        presented: u64,
        current: u64,
    },
    InvalidBatch {
        reason: String,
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
    Transport {
        reason: String,
    },
}

impl fmt::Display for ClusterWriteRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLeader {
                node_id,
                leader_hint,
                term,
            } => write!(
                f,
                "{node_id} is not the term-{term} leader (hint {leader_hint:?})"
            ),
            Self::LeaderNotReady { term } => {
                write!(
                    f,
                    "term-{term} leader has not committed its term-start entry"
                )
            }
            Self::QuorumUnavailable { term } => write!(f, "term-{term} leader lost quorum contact"),
            Self::PreviousWriteUncertain {
                term,
                uncommitted_index,
            } => write!(
                f,
                "term-{term} leader still holds uncommitted write at index {uncommitted_index}"
            ),
            Self::StaleFencingToken { presented, current } => write!(
                f,
                "stale fencing token {presented} (current leader token is {current})"
            ),
            Self::UnknownFencingToken { presented, current } => write!(
                f,
                "unknown fencing token {presented} (current leader token is {current})"
            ),
            Self::InvalidBatch { reason } => write!(f, "invalid row-delta batch: {reason}"),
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
            Self::ShuttingDown => write!(f, "node is shutting down"),
            Self::Transport { reason } => write!(f, "client transport: {reason}"),
        }
    }
}

impl std::error::Error for ClusterWriteRejection {}

/// A committed entry every replica deterministically refused to apply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RejectedCommit {
    pub log_index: u64,
    pub term: u64,
    pub batch_ref: String,
    pub reason: String,
}

/// Health, quorum, and replicated-state report of one cluster node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterNodeStatus {
    pub node_id: String,
    pub listen_addr: String,
    pub voters: Vec<String>,
    pub quorum_size: usize,
    pub role: String,
    pub lifecycle: String,
    pub term: u64,
    pub leader_id: Option<String>,
    pub commit_index: u64,
    pub last_log_index: u64,
    /// Leader: a quorum acknowledged its term within one election timeout.
    /// Follower: it follows a known leader of its current term.
    pub has_quorum: bool,
    pub leader_fence: Option<LeaderFence>,
    pub head_rv: u64,
    pub last_batch_ref: String,
    pub applied_fencing_token: u64,
    pub state_digest: String,
    pub row_count: usize,
    pub isolated: bool,
    pub rejected_commits: Vec<RejectedCommit>,
    pub apply_halted: Option<String>,
    pub last_error: Option<String>,
    pub peer_frames_received: u64,
    pub peer_frames_rejected: u64,
    pub peer_frames_dropped: u64,
    /// Peer and client frames refused for failing cluster-key authentication.
    pub frames_unauthenticated: u64,
}

impl ClusterNodeStatus {
    #[must_use]
    pub fn is_leader(&self) -> bool {
        self.role == molten_raft_core::model::ReplicaRole::Leader.as_str()
    }
}
