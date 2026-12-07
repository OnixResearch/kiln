//! Peer wire vocabulary: serde mirrors of `molten-raft-core` envelopes and the
//! length-prefixed frames exchanged between cluster peers over TCP.
//!
//! `molten-raft-core` is `no_std` and carries no serialization, so the peer
//! transport owns this lossless mirror. Every decoded envelope is re-admitted
//! through [`molten_raft_core::transition::wire::validate_envelope`] before it
//! reaches the replica.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;

use molten_raft_core::model::{Message, ReplicaMessageEnvelope, ReplicaSnapshot, ReplicatedEntry};
use serde::{Deserialize, Serialize};

use super::{
    ClusterNodeStatus, ClusterWriteReceipt, ClusterWriteRejection, ClusterWriteRequest,
    RaftClusterError,
};
use crate::fleet_replication::FleetDeltaBatch;

/// Upper bound on one encoded peer frame. An `AppendEntries` frame carries at
/// most `MAX_REPLICA_MESSAGE_ENTRIES` entries plus their row-delta batches.
pub const MAX_PEER_FRAME_BYTES: usize = 64 * 1024 * 1024;
const FRAME_HEADER_BYTES: usize = 4;
const READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireEntry {
    pub index: u64,
    pub term: u64,
    pub request_ref: String,
    pub command_ref: String,
    pub command_schema_ref: String,
}

impl From<&ReplicatedEntry> for WireEntry {
    fn from(entry: &ReplicatedEntry) -> Self {
        Self {
            index: entry.index,
            term: entry.term,
            request_ref: entry.request_ref.clone(),
            command_ref: entry.command_ref.clone(),
            command_schema_ref: entry.command_schema_ref.clone(),
        }
    }
}

impl From<WireEntry> for ReplicatedEntry {
    fn from(entry: WireEntry) -> Self {
        Self {
            index: entry.index,
            term: entry.term,
            request_ref: entry.request_ref,
            command_ref: entry.command_ref,
            command_schema_ref: entry.command_schema_ref,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireSnapshot {
    pub snapshot_ref: String,
    pub group_binding_ref: String,
    pub membership_ref: String,
    pub config_epoch: u64,
    pub fencing_epoch: u64,
    pub last_included_index: u64,
    pub last_included_term: u64,
    pub application_state_ref: String,
    pub completed_requests: BTreeMap<String, u64>,
}

impl From<&ReplicaSnapshot> for WireSnapshot {
    fn from(snapshot: &ReplicaSnapshot) -> Self {
        Self {
            snapshot_ref: snapshot.snapshot_ref.clone(),
            group_binding_ref: snapshot.group_binding_ref.clone(),
            membership_ref: snapshot.membership_ref.clone(),
            config_epoch: snapshot.config_epoch,
            fencing_epoch: snapshot.fencing_epoch,
            last_included_index: snapshot.last_included_index,
            last_included_term: snapshot.last_included_term,
            application_state_ref: snapshot.application_state_ref.clone(),
            completed_requests: snapshot.completed_requests.clone(),
        }
    }
}

impl From<WireSnapshot> for ReplicaSnapshot {
    fn from(snapshot: WireSnapshot) -> Self {
        Self {
            snapshot_ref: snapshot.snapshot_ref,
            group_binding_ref: snapshot.group_binding_ref,
            membership_ref: snapshot.membership_ref,
            config_epoch: snapshot.config_epoch,
            fencing_epoch: snapshot.fencing_epoch,
            last_included_index: snapshot.last_included_index,
            last_included_term: snapshot.last_included_term,
            application_state_ref: snapshot.application_state_ref,
            completed_requests: snapshot.completed_requests,
        }
    }
}

/// Lossless mirror of [`molten_raft_core::model::Message`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireMessage {
    RecoveryQuery {
        term: u64,
        requester_id: String,
        round_ref: String,
        from_index: u64,
        is_barrier: bool,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    RecoveryReport {
        term: u64,
        peer_id: String,
        round_ref: String,
        observation_ref: String,
        from_index: u64,
        last_log_index: u64,
        commit_index: u64,
        entries: Vec<WireEntry>,
        snapshot: Option<WireSnapshot>,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    RequestVote {
        term: u64,
        candidate_id: String,
        last_log_index: u64,
        last_log_term: u64,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    VoteResponse {
        term: u64,
        voter_id: String,
        granted: bool,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    AppendEntries {
        term: u64,
        leader_id: String,
        prev_log_index: u64,
        prev_log_term: u64,
        entries: Vec<WireEntry>,
        leader_commit: u64,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    AppendResponse {
        term: u64,
        follower_id: String,
        success: bool,
        request_prev_log_index: u64,
        match_index: u64,
        conflict_index: u64,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    ReadProbe {
        term: u64,
        leader_id: String,
        request_ref: String,
        required_index: u64,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    ReadAcknowledgement {
        term: u64,
        follower_id: String,
        request_ref: String,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    InstallSnapshot {
        term: u64,
        leader_id: String,
        snapshot: WireSnapshot,
        config_epoch: u64,
        fencing_epoch: u64,
    },
    SnapshotResponse {
        term: u64,
        follower_id: String,
        snapshot_index: u64,
        accepted: bool,
        config_epoch: u64,
        fencing_epoch: u64,
    },
}

fn wire_entries(entries: &[ReplicatedEntry]) -> Vec<WireEntry> {
    entries.iter().map(WireEntry::from).collect()
}

fn model_entries(entries: Vec<WireEntry>) -> Vec<ReplicatedEntry> {
    entries.into_iter().map(ReplicatedEntry::from).collect()
}

impl From<&Message> for WireMessage {
    fn from(message: &Message) -> Self {
        match message {
            Message::RecoveryQuery {
                term,
                requester_id,
                round_ref,
                from_index,
                is_barrier,
                config_epoch,
                fencing_epoch,
            } => Self::RecoveryQuery {
                term: *term,
                requester_id: requester_id.clone(),
                round_ref: round_ref.clone(),
                from_index: *from_index,
                is_barrier: *is_barrier,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::RecoveryReport {
                term,
                peer_id,
                round_ref,
                observation_ref,
                from_index,
                last_log_index,
                commit_index,
                entries,
                snapshot,
                config_epoch,
                fencing_epoch,
            } => Self::RecoveryReport {
                term: *term,
                peer_id: peer_id.clone(),
                round_ref: round_ref.clone(),
                observation_ref: observation_ref.clone(),
                from_index: *from_index,
                last_log_index: *last_log_index,
                commit_index: *commit_index,
                entries: wire_entries(entries),
                snapshot: snapshot.as_deref().map(WireSnapshot::from),
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::RequestVote {
                term,
                candidate_id,
                last_log_index,
                last_log_term,
                config_epoch,
                fencing_epoch,
            } => Self::RequestVote {
                term: *term,
                candidate_id: candidate_id.clone(),
                last_log_index: *last_log_index,
                last_log_term: *last_log_term,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::VoteResponse {
                term,
                voter_id,
                granted,
                config_epoch,
                fencing_epoch,
            } => Self::VoteResponse {
                term: *term,
                voter_id: voter_id.clone(),
                granted: *granted,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::AppendEntries {
                term,
                leader_id,
                prev_log_index,
                prev_log_term,
                entries,
                leader_commit,
                config_epoch,
                fencing_epoch,
            } => Self::AppendEntries {
                term: *term,
                leader_id: leader_id.clone(),
                prev_log_index: *prev_log_index,
                prev_log_term: *prev_log_term,
                entries: wire_entries(entries),
                leader_commit: *leader_commit,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::AppendResponse {
                term,
                follower_id,
                success,
                request_prev_log_index,
                match_index,
                conflict_index,
                config_epoch,
                fencing_epoch,
            } => Self::AppendResponse {
                term: *term,
                follower_id: follower_id.clone(),
                success: *success,
                request_prev_log_index: *request_prev_log_index,
                match_index: *match_index,
                conflict_index: *conflict_index,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::ReadProbe {
                term,
                leader_id,
                request_ref,
                required_index,
                config_epoch,
                fencing_epoch,
            } => Self::ReadProbe {
                term: *term,
                leader_id: leader_id.clone(),
                request_ref: request_ref.clone(),
                required_index: *required_index,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::ReadAcknowledgement {
                term,
                follower_id,
                request_ref,
                config_epoch,
                fencing_epoch,
            } => Self::ReadAcknowledgement {
                term: *term,
                follower_id: follower_id.clone(),
                request_ref: request_ref.clone(),
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::InstallSnapshot {
                term,
                leader_id,
                snapshot,
                config_epoch,
                fencing_epoch,
            } => Self::InstallSnapshot {
                term: *term,
                leader_id: leader_id.clone(),
                snapshot: WireSnapshot::from(snapshot.as_ref()),
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
            Message::SnapshotResponse {
                term,
                follower_id,
                snapshot_index,
                accepted,
                config_epoch,
                fencing_epoch,
            } => Self::SnapshotResponse {
                term: *term,
                follower_id: follower_id.clone(),
                snapshot_index: *snapshot_index,
                accepted: *accepted,
                config_epoch: *config_epoch,
                fencing_epoch: *fencing_epoch,
            },
        }
    }
}

impl From<WireMessage> for Message {
    fn from(message: WireMessage) -> Self {
        match message {
            WireMessage::RecoveryQuery {
                term,
                requester_id,
                round_ref,
                from_index,
                is_barrier,
                config_epoch,
                fencing_epoch,
            } => Self::RecoveryQuery {
                term,
                requester_id,
                round_ref,
                from_index,
                is_barrier,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::RecoveryReport {
                term,
                peer_id,
                round_ref,
                observation_ref,
                from_index,
                last_log_index,
                commit_index,
                entries,
                snapshot,
                config_epoch,
                fencing_epoch,
            } => Self::RecoveryReport {
                term,
                peer_id,
                round_ref,
                observation_ref,
                from_index,
                last_log_index,
                commit_index,
                entries: model_entries(entries),
                snapshot: snapshot.map(|snapshot| Box::new(ReplicaSnapshot::from(snapshot))),
                config_epoch,
                fencing_epoch,
            },
            WireMessage::RequestVote {
                term,
                candidate_id,
                last_log_index,
                last_log_term,
                config_epoch,
                fencing_epoch,
            } => Self::RequestVote {
                term,
                candidate_id,
                last_log_index,
                last_log_term,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::VoteResponse {
                term,
                voter_id,
                granted,
                config_epoch,
                fencing_epoch,
            } => Self::VoteResponse {
                term,
                voter_id,
                granted,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::AppendEntries {
                term,
                leader_id,
                prev_log_index,
                prev_log_term,
                entries,
                leader_commit,
                config_epoch,
                fencing_epoch,
            } => Self::AppendEntries {
                term,
                leader_id,
                prev_log_index,
                prev_log_term,
                entries: model_entries(entries),
                leader_commit,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::AppendResponse {
                term,
                follower_id,
                success,
                request_prev_log_index,
                match_index,
                conflict_index,
                config_epoch,
                fencing_epoch,
            } => Self::AppendResponse {
                term,
                follower_id,
                success,
                request_prev_log_index,
                match_index,
                conflict_index,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::ReadProbe {
                term,
                leader_id,
                request_ref,
                required_index,
                config_epoch,
                fencing_epoch,
            } => Self::ReadProbe {
                term,
                leader_id,
                request_ref,
                required_index,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::ReadAcknowledgement {
                term,
                follower_id,
                request_ref,
                config_epoch,
                fencing_epoch,
            } => Self::ReadAcknowledgement {
                term,
                follower_id,
                request_ref,
                config_epoch,
                fencing_epoch,
            },
            WireMessage::InstallSnapshot {
                term,
                leader_id,
                snapshot,
                config_epoch,
                fencing_epoch,
            } => Self::InstallSnapshot {
                term,
                leader_id,
                snapshot: Box::new(ReplicaSnapshot::from(snapshot)),
                config_epoch,
                fencing_epoch,
            },
            WireMessage::SnapshotResponse {
                term,
                follower_id,
                snapshot_index,
                accepted,
                config_epoch,
                fencing_epoch,
            } => Self::SnapshotResponse {
                term,
                follower_id,
                snapshot_index,
                accepted,
                config_epoch,
                fencing_epoch,
            },
        }
    }
}

/// Lossless mirror of [`molten_raft_core::model::ReplicaMessageEnvelope`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireEnvelope {
    pub group_binding_ref: String,
    pub service_generation: u64,
    pub from: String,
    pub to: String,
    pub message: WireMessage,
}

impl From<&ReplicaMessageEnvelope> for WireEnvelope {
    fn from(envelope: &ReplicaMessageEnvelope) -> Self {
        Self {
            group_binding_ref: envelope.group_binding_ref.clone(),
            service_generation: envelope.service_generation,
            from: envelope.from.clone(),
            to: envelope.to.clone(),
            message: WireMessage::from(&envelope.message),
        }
    }
}

impl From<WireEnvelope> for ReplicaMessageEnvelope {
    fn from(envelope: WireEnvelope) -> Self {
        Self {
            group_binding_ref: envelope.group_binding_ref,
            service_generation: envelope.service_generation,
            from: envelope.from,
            to: envelope.to,
            message: Message::from(envelope.message),
        }
    }
}

/// One frame on a peer or client TCP connection.
///
/// `Raft` frames flow one-way over persistent peer connections and carry the
/// `molten-dataspace-core` row-delta batches whose content refs the envelope's
/// `AppendEntries` entries commit. Client frames are request/response pairs on
/// a short-lived connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum PeerFrame {
    Raft {
        envelope: WireEnvelope,
        batches: Vec<FleetDeltaBatch>,
    },
    ClientWrite {
        request: ClusterWriteRequest,
    },
    ClientWriteResult {
        result: Result<ClusterWriteReceipt, ClusterWriteRejection>,
    },
    StatusRequest,
    StatusResponse {
        status: Box<ClusterNodeStatus>,
    },
}

/// Encode and write one length-prefixed frame.
pub fn write_frame(stream: &mut TcpStream, frame: &PeerFrame) -> Result<(), RaftClusterError> {
    let body = serde_json::to_vec(frame)
        .map_err(|err| RaftClusterError::Codec(format!("encode peer frame: {err}")))?;
    if body.len() > MAX_PEER_FRAME_BYTES {
        return Err(RaftClusterError::Codec(format!(
            "peer frame {} bytes exceeds bound {MAX_PEER_FRAME_BYTES}",
            body.len()
        )));
    }
    let length = u32::try_from(body.len())
        .map_err(|_| RaftClusterError::Codec("peer frame length exceeds u32".to_owned()))?;
    let mut bytes = Vec::with_capacity(FRAME_HEADER_BYTES.saturating_add(body.len()));
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(&body);
    stream
        .write_all(&bytes)
        .map_err(|err| RaftClusterError::Io(format!("write peer frame: {err}")))
}

/// What one bounded read attempt produced.
#[derive(Debug)]
pub enum FrameRead {
    Frame(Box<PeerFrame>),
    Idle,
    Closed,
}

/// Incremental length-prefixed frame decoder tolerant of read timeouts in the
/// middle of a frame.
#[derive(Debug, Default)]
pub struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    fn take_frame(&mut self) -> Result<Option<PeerFrame>, RaftClusterError> {
        let Some(header) = self.buffer.first_chunk::<FRAME_HEADER_BYTES>() else {
            return Ok(None);
        };
        let length = usize::try_from(u32::from_be_bytes(*header))
            .map_err(|_| RaftClusterError::Codec("peer frame length exceeds usize".to_owned()))?;
        if length > MAX_PEER_FRAME_BYTES {
            return Err(RaftClusterError::Codec(format!(
                "peer frame {length} bytes exceeds bound {MAX_PEER_FRAME_BYTES}"
            )));
        }
        let total = FRAME_HEADER_BYTES.saturating_add(length);
        let Some(body) = self.buffer.get(FRAME_HEADER_BYTES..total) else {
            return Ok(None);
        };
        let frame = serde_json::from_slice(body)
            .map_err(|err| RaftClusterError::Codec(format!("decode peer frame: {err}")))?;
        self.buffer.drain(..total);
        Ok(Some(frame))
    }

    /// Return a buffered frame, or perform one read (bounded by the stream's
    /// read timeout) and return a frame if it completed one.
    pub fn read(&mut self, stream: &mut TcpStream) -> Result<FrameRead, RaftClusterError> {
        if let Some(frame) = self.take_frame()? {
            return Ok(FrameRead::Frame(Box::new(frame)));
        }
        let mut chunk = vec![0_u8; READ_CHUNK_BYTES];
        match stream.read(&mut chunk) {
            Ok(0) => Ok(FrameRead::Closed),
            Ok(read) => {
                let fresh = chunk
                    .get(..read)
                    .ok_or_else(|| RaftClusterError::Io("read past chunk bound".to_owned()))?;
                self.buffer.extend_from_slice(fresh);
                Ok(self
                    .take_frame()?
                    .map_or(FrameRead::Idle, |frame| FrameRead::Frame(Box::new(frame))))
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                Ok(FrameRead::Idle)
            }
            Err(err) => Err(RaftClusterError::Io(format!("read peer frame: {err}"))),
        }
    }
}
