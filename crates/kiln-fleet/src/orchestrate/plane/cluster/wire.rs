//! Peer wire vocabulary of the unified-plane cluster: serde mirrors of
//! `molten-raft-core` envelopes and the authenticated, length-prefixed frames
//! exchanged between voters over TCP.
//!
//! `molten-raft-core` is `no_std` and carries no serialization, so the peer
//! transport owns this lossless mirror (the same vocabulary
//! `kiln-adapter-aspen::raft_cluster` speaks, which `kiln-fleet` cannot link).
//! Every decoded envelope is re-admitted through
//! [`molten_raft_core::transition::wire::validate_envelope`] before it reaches
//! the replica.
//!
//! Frame layout: `tag[32] | length[4, big-endian] | body[length]`, where
//! `tag = blake3::keyed_hash(cluster_key, length || body)`. A frame whose tag
//! does not verify under the local [`ClusterKey`] is refused before its body is
//! decoded, and the connection that carried it is closed.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use molten_raft_core::model::{Message, ReplicaMessageEnvelope, ReplicaSnapshot, ReplicatedEntry};
use serde::{Deserialize, Serialize};

use super::RaftClusterError;
use super::fence::CommitRecord;
use super::storage::{SnapshotImage, SnapshotImageMeta};

/// Upper bound on one encoded peer frame. An `AppendEntries` frame carries at
/// most `MAX_REPLICA_MESSAGE_ENTRIES` entries plus their commit records, and an
/// `InstallSnapshot` / genesis-seed frame carries one bounded BLAKE3-verified
/// store snapshot as a raw binary attachment (up to 72 MiB raw bundle + header).
pub const MAX_PEER_FRAME_BYTES: usize = 80 * 1024 * 1024;
/// Minimum length of the shared cluster secret a [`ClusterKey`] derives from.
pub const MIN_CLUSTER_SECRET_BYTES: usize = 32;
const CLUSTER_KEY_CONTEXT: &str =
    "kiln-fleet 2026-12-07 unified-plane raft-cluster tcp frame authentication v1";
const HTTP_FORWARD_KEY_CONTEXT: &str = "kiln.fleet.cluster.http_forward.v1";
const FRAME_TAG_BYTES: usize = blake3::OUT_LEN;
const FRAME_LENGTH_BYTES: usize = 4;
const FRAME_META_LEN_BYTES: usize = 4;
const FRAME_PREFIX_BYTES: usize = FRAME_TAG_BYTES + FRAME_LENGTH_BYTES;
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// 32-byte cluster-wide frame authentication key shared by every voter.
/// Zeroized on drop and redacted from `Debug`.
#[derive(Clone, Eq, PartialEq)]
pub struct ClusterKey([u8; blake3::KEY_LEN]);

impl Drop for ClusterKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl ClusterKey {
    /// Derive the frame key from the cluster's shared secret.
    pub fn derive(secret: &[u8]) -> Result<Self, RaftClusterError> {
        if secret.len() < MIN_CLUSTER_SECRET_BYTES {
            return Err(RaftClusterError::InvalidConfig(format!(
                "cluster secret must be at least {MIN_CLUSTER_SECRET_BYTES} bytes, got {}",
                secret.len()
            )));
        }
        Ok(Self(blake3::derive_key(CLUSTER_KEY_CONTEXT, secret)))
    }

    fn tag(&self, authenticated: &[u8]) -> blake3::Hash {
        blake3::keyed_hash(&self.0, authenticated)
    }

    /// Derive a cryptographically distinct BLAKE3 keyed-MAC subkey for
    /// follower-to-leader HTTP forwarding (never reuses the raw Raft frame key).
    pub(super) fn http_forward_hasher(&self) -> blake3::Hasher {
        let derived = zeroize::Zeroizing::new(blake3::derive_key(HTTP_FORWARD_KEY_CONTEXT, &self.0));
        blake3::Hasher::new_keyed(&derived)
    }
}

impl std::fmt::Debug for ClusterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClusterKey(<redacted>)")
    }
}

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

/// Genesis state snapshot transferred on the dedicated snapshot lane from a
/// `--cluster-bootstrap` leader to unseeded followers so they install the
/// bootstrap node's pre-existing SQLite + companion store state before applying
/// any replicated log entries.
#[derive(Clone, Debug)]
pub struct GenesisSeed {
    pub snapshot_index: u64,
    pub term: u64,
    pub application_state_ref: String,
    pub image: Arc<SnapshotImage>,
}

/// Authenticated control payload carried inside a [`PeerFrame`] outside the
/// `molten-raft-core` envelope (for example Raft Section 3.10 leadership
/// transfer). Every frame is authenticated under the cluster's keyed BLAKE3 MAC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WirePayload {
    /// Raft Section 3.10 leadership transfer request sent by the current leader
    /// (`from`) to the preferred follower (`to`) for `term`.
    TransferLeadership {
        from: String,
        to: String,
        term: u64,
    },
}

/// Payload of a standard Raft protocol frame: a Raft envelope plus the fenced
/// commit records whose content refs its `AppendEntries` entries commit, and
/// (on the dedicated snapshot lane) an `Arc`-shared verified store snapshot
/// image transmitted as a raw binary attachment under the same BLAKE3 MAC.
#[derive(Clone, Debug)]
pub struct RaftPeerFrame {
    pub envelope: WireEnvelope,
    pub records: Vec<CommitRecord>,
    pub snapshot_image: Option<Arc<SnapshotImage>>,
    pub genesis_seed: Option<GenesisSeed>,
    pub bootstrap_seed: bool,
    pub sender_seeded: bool,
}

/// One authenticated frame on a peer connection: either a Raft protocol frame
/// or an authenticated control payload such as [`WirePayload::TransferLeadership`].
#[derive(Clone, Debug)]
pub enum PeerFrame {
    Raft(Box<RaftPeerFrame>),
    Control(WirePayload),
}

#[derive(Serialize, Deserialize)]
struct GenesisSeedHeader {
    snapshot_index: u64,
    term: u64,
    application_state_ref: String,
    meta: SnapshotImageMeta,
}

#[derive(Serialize, Deserialize)]
struct RaftFrameHeader {
    envelope: WireEnvelope,
    records: Vec<CommitRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_meta: Option<SnapshotImageMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    genesis_seed_header: Option<GenesisSeedHeader>,
    #[serde(default)]
    bootstrap_seed: bool,
    #[serde(default)]
    sender_seeded: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PeerFrameHeader {
    Control(WirePayload),
    Raft(Box<RaftFrameHeader>),
}

/// Encode, authenticate under `key`, and write one frame using raw binary
/// attachment layout:
/// `tag[32] | total_len[4, BE] | meta_len[4, BE] | meta_json | raw_attachment`.
pub fn write_frame(
    stream: &mut TcpStream,
    key: &ClusterKey,
    frame: &PeerFrame,
) -> Result<(), RaftClusterError> {
    let mut raw_attachment = Vec::new();
    let header = match frame {
        PeerFrame::Control(payload) => PeerFrameHeader::Control(payload.clone()),
        PeerFrame::Raft(raft) => {
            let (snapshot_meta, genesis_seed_header) = if let Some(image) = &raft.snapshot_image {
                (Some(image.write_binary_attachment(&mut raw_attachment)), None)
            } else if let Some(seed) = &raft.genesis_seed {
                let meta = seed.image.write_binary_attachment(&mut raw_attachment);
                (
                    None,
                    Some(GenesisSeedHeader {
                        snapshot_index: seed.snapshot_index,
                        term: seed.term,
                        application_state_ref: seed.application_state_ref.clone(),
                        meta,
                    }),
                )
            } else {
                (None, None)
            };
            PeerFrameHeader::Raft(Box::new(RaftFrameHeader {
                envelope: raft.envelope.clone(),
                records: raft.records.clone(),
                snapshot_meta,
                genesis_seed_header,
                bootstrap_seed: raft.bootstrap_seed,
                sender_seeded: raft.sender_seeded,
            }))
        }
    };
    let mut bytes = vec![0_u8; FRAME_PREFIX_BYTES + FRAME_META_LEN_BYTES];
    serde_json::to_writer(&mut bytes, &header)
        .map_err(|err| RaftClusterError::Codec(format!("encode peer frame header: {err}")))?;
    let meta_len = bytes
        .len()
        .saturating_sub(FRAME_PREFIX_BYTES + FRAME_META_LEN_BYTES);
    let meta_len_u32 = u32::try_from(meta_len)
        .map_err(|_| RaftClusterError::Codec("peer frame header length exceeds u32".to_owned()))?;
    bytes.extend_from_slice(&raw_attachment);
    let body_len = bytes.len().saturating_sub(FRAME_PREFIX_BYTES);
    if body_len > MAX_PEER_FRAME_BYTES {
        return Err(RaftClusterError::Codec(format!(
            "peer frame {body_len} bytes exceeds bound {MAX_PEER_FRAME_BYTES}"
        )));
    }
    let length = u32::try_from(body_len)
        .map_err(|_| RaftClusterError::Codec("peer frame length exceeds u32".to_owned()))?;
    let (tag_slot, authenticated) = bytes
        .split_first_chunk_mut::<FRAME_TAG_BYTES>()
        .ok_or_else(|| RaftClusterError::Codec("peer frame prefix missing".to_owned()))?;
    let (length_slot, after_length) = authenticated
        .split_first_chunk_mut::<FRAME_LENGTH_BYTES>()
        .ok_or_else(|| RaftClusterError::Codec("peer frame length prefix missing".to_owned()))?;
    let meta_len_slot = after_length
        .first_chunk_mut::<FRAME_META_LEN_BYTES>()
        .ok_or_else(|| RaftClusterError::Codec("peer frame meta length prefix missing".to_owned()))?;
    *length_slot = length.to_be_bytes();
    *meta_len_slot = meta_len_u32.to_be_bytes();
    *tag_slot = *key.tag(authenticated).as_bytes();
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

/// Incremental authenticated frame decoder tolerant of read timeouts in the
/// middle of a frame. Owns one reusable read chunk for the connection.
pub struct FrameReader<'key> {
    key: &'key ClusterKey,
    buffer: Vec<u8>,
    chunk: Box<[u8]>,
}

impl std::fmt::Debug for FrameReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameReader")
            .field("buffered", &self.buffer.len())
            .finish_non_exhaustive()
    }
}

impl<'key> FrameReader<'key> {
    #[must_use]
    pub fn new(key: &'key ClusterKey) -> Self {
        Self {
            key,
            buffer: Vec::new(),
            chunk: vec![0_u8; READ_CHUNK_BYTES].into_boxed_slice(),
        }
    }

    fn take_frame(&mut self) -> Result<Option<PeerFrame>, RaftClusterError> {
        let Some((tag, authenticated)) = self.buffer.split_first_chunk::<FRAME_TAG_BYTES>() else {
            return Ok(None);
        };
        let Some(header) = authenticated.first_chunk::<FRAME_LENGTH_BYTES>() else {
            return Ok(None);
        };
        let length = usize::try_from(u32::from_be_bytes(*header))
            .map_err(|_| RaftClusterError::Codec("peer frame length exceeds usize".to_owned()))?;
        if length > MAX_PEER_FRAME_BYTES {
            return Err(RaftClusterError::Codec(format!(
                "peer frame {length} bytes exceeds bound {MAX_PEER_FRAME_BYTES}"
            )));
        }
        let Some(authenticated) = authenticated.get(..FRAME_LENGTH_BYTES.saturating_add(length))
        else {
            return Ok(None);
        };
        // `blake3::Hash` equality is constant-time. Never decode before MAC verification.
        if self.key.tag(authenticated) != blake3::Hash::from_bytes(*tag) {
            return Err(RaftClusterError::Unauthenticated(
                "frame tag does not verify under the cluster key".to_owned(),
            ));
        }
        let body = authenticated
            .get(FRAME_LENGTH_BYTES..)
            .ok_or_else(|| RaftClusterError::Codec("peer frame body missing".to_owned()))?;
        let (meta_len_bytes, rest) = body
            .split_first_chunk::<FRAME_META_LEN_BYTES>()
            .ok_or_else(|| RaftClusterError::Codec("peer frame meta length missing".to_owned()))?;
        let meta_len = usize::try_from(u32::from_be_bytes(*meta_len_bytes))
            .map_err(|_| RaftClusterError::Codec("peer frame meta length exceeds usize".to_owned()))?;
        let meta_bytes = rest
            .get(..meta_len)
            .ok_or_else(|| RaftClusterError::Codec("peer frame meta truncated".to_owned()))?;
        let raw_attachment = rest
            .get(meta_len..)
            .ok_or_else(|| RaftClusterError::Codec("peer frame attachment truncated".to_owned()))?;
        let parsed: PeerFrameHeader = serde_json::from_slice(meta_bytes)
            .map_err(|err| RaftClusterError::Codec(format!("decode peer frame header: {err}")))?;
        let frame = match parsed {
            PeerFrameHeader::Control(payload) => {
                if !raw_attachment.is_empty() {
                    return Err(RaftClusterError::Codec(
                        "unexpected binary attachment on control frame".to_owned(),
                    ));
                }
                PeerFrame::Control(payload)
            }
            PeerFrameHeader::Raft(raft) => {
                let (snapshot_image, genesis_seed) =
                    match (raft.snapshot_meta, raft.genesis_seed_header) {
                        (Some(meta), None) => (
                            Some(Arc::new(SnapshotImage::from_binary_attachment(
                                meta,
                                raw_attachment,
                            )?)),
                            None,
                        ),
                        (None, Some(seed_hdr)) => {
                            let image = Arc::new(SnapshotImage::from_binary_attachment(
                                seed_hdr.meta,
                                raw_attachment,
                            )?);
                            (
                                None,
                                Some(GenesisSeed {
                                    snapshot_index: seed_hdr.snapshot_index,
                                    term: seed_hdr.term,
                                    application_state_ref: seed_hdr.application_state_ref,
                                    image,
                                }),
                            )
                        }
                        (None, None) => {
                            if !raw_attachment.is_empty() {
                                return Err(RaftClusterError::Codec(
                                    "unexpected binary attachment on frame without snapshot metadata"
                                        .to_owned(),
                                ));
                            }
                            (None, None)
                        }
                        (Some(_), Some(_)) => {
                            return Err(RaftClusterError::Codec(
                                "peer frame cannot carry both snapshot_image and genesis_seed"
                                    .to_owned(),
                            ));
                        }
                    };
                PeerFrame::Raft(Box::new(RaftPeerFrame {
                    envelope: raft.envelope,
                    records: raft.records,
                    snapshot_image,
                    genesis_seed,
                    bootstrap_seed: raft.bootstrap_seed,
                    sender_seeded: raft.sender_seeded,
                }))
            }
        };
        self.buffer
            .drain(..FRAME_PREFIX_BYTES.saturating_add(length));
        Ok(Some(frame))
    }

    /// Return a buffered frame, or perform one read (bounded by the stream's
    /// read timeout) and return a frame if it completed one.
    pub fn read(&mut self, stream: &mut TcpStream) -> Result<FrameRead, RaftClusterError> {
        if let Some(frame) = self.take_frame()? {
            return Ok(FrameRead::Frame(Box::new(frame)));
        }
        match stream.read(&mut self.chunk) {
            Ok(0) => Ok(FrameRead::Closed),
            Ok(read) => {
                let fresh = self
                    .chunk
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
