//! Drives one `molten-raft-core` replica and its `molten-dataspace-core` fleet
//! replica from timer ticks, peer envelopes, and client proposals, routing the
//! planned effects to the peer outbox, the timers, and the dataspace.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc::SyncSender;

use molten_raft_core::model::{
    Message, ProposalDisposition, ReplicaEffect, ReplicaEvent, ReplicaLifecycle,
    ReplicaMessageEnvelope, ReplicaProfile, ReplicaRole, ReplicatedEntry,
};
use molten_raft_core::transition::wire::validate_envelope;
use molten_raft_core::transition::{apply_replica_event, is_cut_off_leader};

use super::fencing::{LeaderFence, fencing_token_term, issue_leader_fence};
use super::wire::{PeerFrame, WireEnvelope};
use super::{
    ClusterNodeStatus, ClusterWriteReceipt, ClusterWriteRejection, ClusterWriteRequest,
    RaftClusterError, RaftPeerConfig, RejectedCommit,
};
use crate::fleet_replication::{
    FLEET_ROW_DELTA_SCHEMA, FleetDeltaBatch, FleetReplRaftIdentity, FleetReplicationError,
    FleetReplicationReplica, bootstrap_static_voters,
};

pub(super) type PeerSenders = BTreeMap<String, SyncSender<PeerFrame>>;

const MAX_REJECTED_COMMITS: usize = 64;
const BATCH_PRUNE_SLACK: usize = 64;

/// A proposed write awaiting commit and apply.
#[derive(Clone, Debug)]
pub(super) struct PendingWrite {
    batch_ref: String,
    term: u64,
    log_index: u64,
    fence: LeaderFence,
}

impl PendingWrite {
    pub(super) const fn term(&self) -> u64 {
        self.term
    }

    pub(super) const fn log_index(&self) -> u64 {
        self.log_index
    }
}

pub(super) enum WritePoll {
    Committed(Box<ClusterWriteReceipt>),
    Pending,
    Failed(ClusterWriteRejection),
}

#[derive(Debug)]
pub(super) struct NodeCore {
    replica: FleetReplicationReplica,
    voters: Vec<String>,
    quorum_size: usize,
    schema_ref: String,
    batches: BTreeMap<String, FleetDeltaBatch>,
    tick: u64,
    election_deadline: u64,
    heartbeat_deadline: u64,
    leader_fence: Option<LeaderFence>,
    rejected_commits: VecDeque<RejectedCommit>,
    apply_halted: Option<String>,
    last_error: Option<String>,
    proposal_seq: u64,
    frames_received: u64,
    frames_rejected: u64,
    frames_dropped: u64,
}

fn election_ticks(profile: &ReplicaProfile, timer_ref: &str) -> u64 {
    let span = profile
        .election_max_ticks
        .saturating_sub(profile.election_min_ticks)
        .saturating_add(1);
    let digest = blake3::hash(timer_ref.as_bytes());
    let seed = digest
        .as_bytes()
        .first_chunk::<8>()
        .map_or(0, |bytes| u64::from_le_bytes(*bytes));
    profile
        .election_min_ticks
        .saturating_add(seed.checked_rem(span).unwrap_or(0))
}

impl NodeCore {
    pub(super) fn new(config: &RaftPeerConfig) -> Result<Self, RaftClusterError> {
        let voters = config.voters();
        let (mut replicas, quorum_size) = bootstrap_static_voters(&voters, config.initial_head_rv)?;
        let replica = replicas.remove(&config.node_id).ok_or_else(|| {
            RaftClusterError::Replication(FleetReplicationError::UnknownReplica(
                config.node_id.clone(),
            ))
        })?;
        let state = replica.raft_state();
        let election_deadline = election_ticks(&state.profile, &state.active_election_timer_ref);
        Ok(Self {
            replica,
            voters,
            quorum_size,
            schema_ref: FleetReplRaftIdentity::labeled_ref("schema", FLEET_ROW_DELTA_SCHEMA),
            batches: BTreeMap::new(),
            tick: 0,
            election_deadline,
            heartbeat_deadline: 0,
            leader_fence: None,
            rejected_commits: VecDeque::new(),
            apply_halted: None,
            last_error: None,
            proposal_seq: 0,
            frames_received: 0,
            frames_rejected: 0,
            frames_dropped: 0,
        })
    }

    pub(super) fn replica(&self) -> &FleetReplicationReplica {
        &self.replica
    }

    pub(super) fn note_error(&mut self, error: &RaftClusterError) {
        self.last_error = Some(error.to_string());
    }

    /// Advance one logical tick, firing the heartbeat or election timer.
    pub(super) fn on_tick(&mut self, senders: &PeerSenders) -> Result<(), RaftClusterError> {
        self.tick = self.tick.saturating_add(1);
        let state = self.replica.raft_state();
        if state.lifecycle != ReplicaLifecycle::Running {
            return Ok(());
        }
        if state.role == ReplicaRole::Leader {
            if self.tick >= self.heartbeat_deadline {
                self.step(ReplicaEvent::HeartbeatTimeout, senders)?;
            }
        } else if self.tick >= self.election_deadline {
            let timer_ref = state.active_election_timer_ref.clone();
            self.step(ReplicaEvent::ElectionTimeout { timer_ref }, senders)?;
        }
        Ok(())
    }

    /// Admit one decoded peer envelope and the row-delta batches it carries.
    pub(super) fn on_raft_frame(
        &mut self,
        wire: WireEnvelope,
        batches: Vec<FleetDeltaBatch>,
        senders: &PeerSenders,
    ) -> Result<(), RaftClusterError> {
        let envelope = ReplicaMessageEnvelope::from(wire);
        if let Err(err) = validate_envelope(&envelope, &FleetReplRaftIdentity) {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope refused: {err}"
            )));
        }
        if envelope.to != self.replica.node_id {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope addressed to {} reached {}",
                envelope.to, self.replica.node_id
            )));
        }
        if let Message::AppendEntries { entries, .. } = &envelope.message {
            let wanted: BTreeSet<&str> = entries
                .iter()
                .filter(|entry| !entry.is_leader_noop())
                .map(|entry| entry.command_ref.as_str())
                .collect();
            for batch in batches {
                let batch_ref = batch.batch_ref();
                if wanted.contains(batch_ref.as_str()) {
                    self.batches.entry(batch_ref).or_insert(batch);
                }
            }
        }
        self.frames_received = self.frames_received.saturating_add(1);
        let result = self.step(ReplicaEvent::Message { envelope }, senders);
        if result.is_err() {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
        }
        result.map(|_| ())
    }

    /// Admit a fenced client write at the leader and propose its batch.
    pub(super) fn propose(
        &mut self,
        request: &ClusterWriteRequest,
        senders: &PeerSenders,
    ) -> Result<PendingWrite, ClusterWriteRejection> {
        if let Some(reason) = &self.apply_halted {
            return Err(ClusterWriteRejection::ApplyHalted {
                reason: reason.clone(),
            });
        }
        let state = self.replica.raft_state();
        let term = state.current_term;
        if state.lifecycle != ReplicaLifecycle::Running {
            return Err(ClusterWriteRejection::ShuttingDown);
        }
        if state.role != ReplicaRole::Leader {
            return Err(ClusterWriteRejection::NotLeader {
                node_id: state.node_id.clone(),
                leader_hint: state.leader_id.clone(),
                term,
            });
        }
        if is_cut_off_leader(state) {
            return Err(ClusterWriteRejection::QuorumUnavailable { term });
        }
        let Some(fence) = self.leader_fence.clone().filter(|fence| fence.term == term) else {
            return Err(ClusterWriteRejection::LeaderNotReady { term });
        };
        if let Some(entry) = state
            .log
            .iter()
            .find(|entry| entry.index > state.commit_index && !entry.is_leader_noop())
        {
            return Err(ClusterWriteRejection::PreviousWriteUncertain {
                term,
                uncommitted_index: entry.index,
            });
        }
        if request.fencing_token < fence.token {
            return Err(ClusterWriteRejection::StaleFencingToken {
                presented: request.fencing_token,
                current: fence.token,
            });
        }
        if request.fencing_token > fence.token {
            return Err(ClusterWriteRejection::UnknownFencingToken {
                presented: request.fencing_token,
                current: fence.token,
            });
        }
        let head_rv = self.replica.head_rv().checked_add(1).ok_or_else(|| {
            ClusterWriteRejection::InvalidBatch {
                reason: "head_rv overflow".to_owned(),
            }
        })?;
        let batch = FleetDeltaBatch {
            prev_head_rv: self.replica.head_rv(),
            head_rv,
            prev_batch_ref: self.replica.last_batch_ref().to_owned(),
            leader_node: self.replica.node_id.clone(),
            fencing_token: fence.token,
            observed_ms: request.observed_ms,
            deltas: request.deltas.clone(),
        };
        self.replica.validate_delta_batch(&batch).map_err(|err| {
            ClusterWriteRejection::InvalidBatch {
                reason: err.to_string(),
            }
        })?;
        let batch_ref = batch.batch_ref();
        self.proposal_seq = self.proposal_seq.saturating_add(1);
        let request_ref = FleetReplRaftIdentity::labeled_ref(
            "cluster-write",
            &format!(
                "{}:{term}:{}:{batch_ref}",
                self.replica.node_id, self.proposal_seq
            ),
        );
        self.batches.insert(batch_ref.clone(), batch);
        let outcomes = self
            .step(
                ReplicaEvent::Propose {
                    request_ref,
                    command_ref: batch_ref.clone(),
                    command_schema_ref: self.schema_ref.clone(),
                },
                senders,
            )
            .map_err(|err| ClusterWriteRejection::ProposalRefused {
                reason: err.to_string(),
            })?;
        if let Some(disposition) = outcomes
            .iter()
            .find(|disposition| **disposition != ProposalDisposition::Committed)
        {
            return Err(ClusterWriteRejection::ProposalRefused {
                reason: format!("proposal {}", disposition.as_str()),
            });
        }
        let log_index = self
            .replica
            .raft_state()
            .log
            .iter()
            .rev()
            .find(|entry| entry.command_ref == batch_ref)
            .map(|entry| entry.index)
            .ok_or_else(|| ClusterWriteRejection::ProposalRefused {
                reason: "proposed entry is absent from the leader log".to_owned(),
            })?;
        Ok(PendingWrite {
            batch_ref,
            term,
            log_index,
            fence,
        })
    }

    pub(super) fn poll_write(&self, pending: &PendingWrite) -> WritePoll {
        if let Some(committed) = self
            .replica
            .applied_receipts()
            .iter()
            .rev()
            .find(|receipt| receipt.batch_ref == pending.batch_ref)
        {
            return WritePoll::Committed(Box::new(ClusterWriteReceipt {
                leader_node: self.replica.node_id.clone(),
                term: pending.term,
                log_index: pending.log_index,
                fencing_token: pending.fence.token,
                fence_token_ref: pending.fence.token_ref.clone(),
                committed: committed.clone(),
            }));
        }
        if let Some(rejected) = self
            .rejected_commits
            .iter()
            .find(|rejected| rejected.batch_ref == pending.batch_ref)
        {
            return WritePoll::Failed(ClusterWriteRejection::CommitRejected {
                log_index: rejected.log_index,
                reason: rejected.reason.clone(),
            });
        }
        if let Some(reason) = &self.apply_halted {
            return WritePoll::Failed(ClusterWriteRejection::ApplyHalted {
                reason: reason.clone(),
            });
        }
        let state = self.replica.raft_state();
        if state.current_term != pending.term || state.role != ReplicaRole::Leader {
            return WritePoll::Failed(ClusterWriteRejection::LeadershipLost {
                term: pending.term,
                log_index: pending.log_index,
            });
        }
        WritePoll::Pending
    }

    /// Stop the replica: it leaves leadership and answers no further events.
    pub(super) fn stop(&mut self, senders: &PeerSenders) -> Result<(), RaftClusterError> {
        self.step(ReplicaEvent::Stop, senders).map(|_| ())
    }

    pub(super) fn status(
        &self,
        listen_addr: String,
        isolated: bool,
        frames_unauthenticated: u64,
    ) -> ClusterNodeStatus {
        let state = self.replica.raft_state();
        let has_quorum = match state.role {
            ReplicaRole::Leader => !is_cut_off_leader(state),
            ReplicaRole::Follower => state.leader_id.is_some(),
            ReplicaRole::Candidate => false,
        };
        ClusterNodeStatus {
            node_id: self.replica.node_id.clone(),
            listen_addr,
            voters: self.voters.clone(),
            quorum_size: self.quorum_size,
            role: state.role.as_str().to_owned(),
            lifecycle: state.lifecycle.as_str().to_owned(),
            term: state.current_term,
            leader_id: state.leader_id.clone(),
            commit_index: state.commit_index,
            last_log_index: state.log.last().map_or(0, |entry| entry.index),
            has_quorum: has_quorum && state.lifecycle == ReplicaLifecycle::Running,
            leader_fence: self.leader_fence.clone(),
            head_rv: self.replica.head_rv(),
            last_batch_ref: self.replica.last_batch_ref().to_owned(),
            applied_fencing_token: self.replica.last_fencing_token(),
            state_digest: self.replica.state_digest(),
            row_count: self.replica.rows().len(),
            isolated,
            rejected_commits: self.rejected_commits.iter().cloned().collect(),
            apply_halted: self.apply_halted.clone(),
            last_error: self.last_error.clone(),
            peer_frames_received: self.frames_received,
            peer_frames_rejected: self.frames_rejected,
            peer_frames_dropped: self.frames_dropped,
            frames_unauthenticated,
        }
    }

    /// Apply one replica event and execute its planned effects; returns the
    /// dispositions of any proposal outcomes it planned.
    fn step(
        &mut self,
        event: ReplicaEvent,
        senders: &PeerSenders,
    ) -> Result<Vec<ProposalDisposition>, RaftClusterError> {
        let transition =
            apply_replica_event(self.replica.raft_state(), event, &FleetReplRaftIdentity)
                .map_err(|err| RaftClusterError::Raft(err.to_string()))?;
        self.replica.replace_raft_state(transition.next);
        let mut outcomes = Vec::new();
        for effect in transition.effects {
            match effect {
                ReplicaEffect::Send { envelope } => self.send(&envelope, senders),
                ReplicaEffect::ArmElectionTimer { timer_ref } => {
                    let ticks = election_ticks(&self.replica.raft_state().profile, &timer_ref);
                    self.election_deadline = self.tick.saturating_add(ticks);
                }
                ReplicaEffect::ArmHeartbeatTimer => {
                    let ticks = self.replica.raft_state().profile.heartbeat_ticks;
                    self.heartbeat_deadline = self.tick.saturating_add(ticks);
                }
                ReplicaEffect::ApplyCommitted { entries } => self.apply_committed(&entries),
                ReplicaEffect::ProposalOutcome { disposition, .. } => outcomes.push(disposition),
                ReplicaEffect::RestoreApplicationSnapshot { snapshot } => {
                    self.apply_halted = Some(format!(
                        "snapshot {} install requires an application snapshot transfer the peer transport does not carry",
                        snapshot.snapshot_ref
                    ));
                }
                // The node keeps its Raft hard state, log, and commit index in
                // memory; durable persistence belongs to the hosting process.
                ReplicaEffect::PersistHardState { .. }
                | ReplicaEffect::PersistRebuildMarker { .. }
                | ReplicaEffect::PersistEntries { .. }
                | ReplicaEffect::FlushLog { .. }
                | ReplicaEffect::PersistCommit { .. }
                | ReplicaEffect::PersistSnapshot { .. }
                | ReplicaEffect::ReadOutcome { .. }
                | ReplicaEffect::LifecycleChanged { .. } => {}
            }
        }
        self.refresh_leader_fence();
        self.prune_batches();
        Ok(outcomes)
    }

    fn send(&mut self, envelope: &ReplicaMessageEnvelope, senders: &PeerSenders) {
        let batches = match &envelope.message {
            Message::AppendEntries { entries, .. } => entries
                .iter()
                .filter(|entry| !entry.is_leader_noop())
                .filter_map(|entry| self.batches.get(&entry.command_ref).cloned())
                .collect(),
            _ => Vec::new(),
        };
        let frame = PeerFrame::Raft {
            envelope: WireEnvelope::from(envelope),
            batches,
        };
        let delivered = senders
            .get(&envelope.to)
            .is_some_and(|sender| sender.try_send(frame).is_ok());
        if !delivered {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
        }
    }

    fn apply_committed(&mut self, entries: &[ReplicatedEntry]) {
        for entry in entries.iter().filter(|entry| !entry.is_leader_noop()) {
            if self.apply_halted.is_some() {
                return;
            }
            if entry.command_schema_ref != self.schema_ref {
                self.reject_commit(entry, "entry does not carry the fleet row-delta schema");
                continue;
            }
            let Some(batch) = self.batches.get(&entry.command_ref).cloned() else {
                self.apply_halted = Some(format!(
                    "committed entry {} of term {} has no replicated row-delta payload",
                    entry.index, entry.term
                ));
                return;
            };
            let fence_term = fencing_token_term(batch.fencing_token);
            if fence_term != entry.term {
                self.reject_commit(
                    entry,
                    &format!(
                        "batch fence term {fence_term} does not match committing Raft term {}",
                        entry.term
                    ),
                );
                continue;
            }
            if let Err(err) = self.replica.apply_committed_delta(&batch) {
                self.reject_commit(entry, &err.to_string());
            }
        }
    }

    fn reject_commit(&mut self, entry: &ReplicatedEntry, reason: &str) {
        if self.rejected_commits.len() >= MAX_REJECTED_COMMITS {
            self.rejected_commits.pop_front();
        }
        self.rejected_commits.push_back(RejectedCommit {
            log_index: entry.index,
            term: entry.term,
            batch_ref: entry.command_ref.clone(),
            reason: reason.to_owned(),
        });
    }

    fn refresh_leader_fence(&mut self) {
        let state = self.replica.raft_state();
        if state.role != ReplicaRole::Leader {
            self.leader_fence = None;
            return;
        }
        if self
            .leader_fence
            .as_ref()
            .is_some_and(|fence| fence.term == state.current_term)
        {
            return;
        }
        let Some(term_start) = state
            .log
            .iter()
            .find(|entry| entry.term == state.current_term)
        else {
            return;
        };
        if term_start.index > state.commit_index {
            return;
        }
        match issue_leader_fence(&state.node_id, state.current_term, term_start) {
            Ok(fence) if fence.token >= self.replica.last_fencing_token() => {
                self.leader_fence = Some(fence);
            }
            Ok(fence) => {
                self.last_error = Some(format!(
                    "issued fence {} is below the applied fence {}",
                    fence.token,
                    self.replica.last_fencing_token()
                ));
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
    }

    /// Retain only payloads still referenced by the Raft log, which is every
    /// batch a lagging follower may still need.
    fn prune_batches(&mut self) {
        let log = &self.replica.raft_state().log;
        if self.batches.len() <= log.len().saturating_add(BATCH_PRUNE_SLACK) {
            return;
        }
        let live: BTreeSet<&str> = log.iter().map(|entry| entry.command_ref.as_str()).collect();
        self.batches
            .retain(|batch_ref, _| live.contains(batch_ref.as_str()));
    }
}
