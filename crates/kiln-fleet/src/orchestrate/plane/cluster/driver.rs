//! Drives one `molten-raft-core` replica from timer ticks, peer envelopes, and
//! fenced commit proposals, routing the planned effects to the peer outbox,
//! the timers, and the apply queue of the replicated state machine.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc::{Sender, SyncSender};

use molten_raft_core::admission::{
    MembershipBinding, initial_state, validate_membership, validate_profile,
};
use molten_raft_core::model::{
    MAX_REPLICA_LOG_ENTRIES, MAX_REPLICA_MESSAGE_ENTRIES, Message, ProposalDisposition,
    ReplicaEffect, ReplicaEvent, ReplicaLifecycle, ReplicaMessageEnvelope, ReplicaProfile,
    ReplicaRole, ReplicaState, ReplicatedEntry, StaticMembership, StaticVoterCount,
};
use molten_raft_core::transition::wire::validate_envelope;
use molten_raft_core::transition::{apply_replica_event, is_cut_off_leader, is_snapshot_due};
use serde::Serialize;

use super::fence::{
    ClusterCommit, ClusterCommitReceipt, CommitAuthority, CommitIntent, CommitIntentSummary,
    CommitRecord, CommitRefusal, CommittedEntry, LeaderFence, MAX_COMMIT_BODY_BYTES,
    VerifiedLeaderFence, fencing_token_term, issue_leader_fence,
};
use super::wire::{PeerFrame, WireEnvelope};
use super::{ClusterTelemetry, RaftClusterError};
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

pub(super) type PeerSenders = BTreeMap<String, SyncSender<PeerFrame>>;

const PLANE_GROUP: &str = "kiln-fleet-unified-plane";
const COMMIT_RECORD_SCHEMA: &str = "kiln.fleet.plane-commit-record.v1";
const SERVICE_GENERATION: u64 = 1;
const CONFIG_EPOCH: u64 = 1;
const FENCING_EPOCH: u64 = 1;
const HEARTBEAT_TICKS: u64 = 2;
const ELECTION_MIN_TICKS: u64 = 6;
const ELECTION_MAX_TICKS: u64 = 12;
const EFFECT_LIMIT: usize = 32;
const REQUEST_RETENTION: u64 = 2_048;
const SNAPSHOT_THRESHOLD: usize = MAX_REPLICA_LOG_ENTRIES / 2;
const MAX_APPLIED_HISTORY: usize = 64;
const MAX_REJECTED_COMMITS: usize = 64;
const RECORD_PRUNE_SLACK: usize = 64;

/// A proposed commit awaiting quorum commit and apply.
#[derive(Clone, Debug)]
pub(super) struct PendingCommit {
    record_ref: String,
    term: u64,
    log_index: u64,
    fence: LeaderFence,
}

impl PendingCommit {
    pub(super) const fn term(&self) -> u64 {
        self.term
    }

    pub(super) const fn log_index(&self) -> u64 {
        self.log_index
    }
}

pub(super) enum CommitPoll {
    Committed(Box<ClusterCommit>),
    Pending,
    Failed(CommitRefusal),
}

/// One committed command handed, in log order, to the apply thread.
#[derive(Debug)]
pub(super) struct ApplyTask {
    pub(super) authority: CommitAuthority,
    pub(super) record: CommitRecord,
    pub(super) record_ref: String,
    pub(super) log_index: u64,
    pub(super) term: u64,
}

/// One command this replica's state machine applied, in log order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AppliedCommit {
    pub log_index: u64,
    pub term: u64,
    pub fencing_token: u64,
    pub record_ref: String,
    pub leader_node: String,
    pub intent: CommitIntentSummary,
    /// HTTP status of the local apply; a refused command (for example a
    /// conflicting claim) is a deterministic no-op on every replica.
    pub status: u16,
}

/// A committed entry every replica deterministically refused to apply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RejectedCommit {
    pub log_index: u64,
    pub term: u64,
    pub record_ref: String,
    pub reason: String,
}

#[derive(Debug)]
pub(super) struct NodeCore {
    state: ReplicaState,
    voters: Vec<String>,
    quorum_size: usize,
    schema_ref: String,
    records: BTreeMap<String, CommitRecord>,
    apply_queue: Sender<ApplyTask>,
    /// Responses of applied commands this node proposed, by log index, until
    /// the waiting commit collects them.
    outcomes: BTreeMap<u64, (String, crate::http::Response)>,
    applied: VecDeque<AppliedCommit>,
    applied_total: u64,
    last_applied_token: u64,
    last_applied_ref: String,
    tick: u64,
    election_deadline: u64,
    heartbeat_deadline: u64,
    term_fence: Option<LeaderFence>,
    highest_token: u64,
    rejected_commits: VecDeque<RejectedCommit>,
    snapshots_installed: u64,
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

fn raft_error(err: impl std::fmt::Display) -> RaftClusterError {
    RaftClusterError::Raft(err.to_string())
}

/// Admit the static voter group and build the genesis state of `node_id`.
fn bootstrap(node_id: &str, voters: &[String]) -> Result<(ReplicaState, usize), RaftClusterError> {
    let voter_total = u32::try_from(voters.len())
        .map_err(|_| RaftClusterError::InvalidConfig("voter count overflow".to_owned()))?;
    let voter_count = StaticVoterCount::from_voters(voter_total).ok_or_else(|| {
        RaftClusterError::InvalidConfig(format!(
            "molten-raft-core requires 3 or 5 static voters, got {}",
            voters.len()
        ))
    })?;
    let label = |domain: &str| KilnRaftIdentity::labeled_ref(domain, PLANE_GROUP);
    let profile = ReplicaProfile {
        profile_ref: label("profile"),
        group_binding_ref: label("group"),
        service_generation: SERVICE_GENERATION,
        protocol_ref: KilnRaftIdentity::labeled_ref("protocol", "molten-raft-core-v1"),
        durable_log_ref: label("log"),
        snapshot_store_ref: label("snapshot"),
        timer_profile_ref: label("timer"),
        entropy_profile_ref: label("entropy"),
        placement_ref: label("placement"),
        fencing_ref: label("fencing"),
        fencing_epoch: FENCING_EPOCH,
        supervision_ref: label("supervision"),
        resource_profile_ref: label("resources"),
        heartbeat_ticks: HEARTBEAT_TICKS,
        election_min_ticks: ELECTION_MIN_TICKS,
        election_max_ticks: ELECTION_MAX_TICKS,
        max_log_entries: MAX_REPLICA_LOG_ENTRIES,
        snapshot_threshold_entries: SNAPSHOT_THRESHOLD,
        request_retention_entries: REQUEST_RETENTION,
        max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
        max_effects_per_step: EFFECT_LIMIT,
    };
    validate_profile(&profile, voter_count).map_err(raft_error)?;
    let membership_ref = label("membership");
    let binding = MembershipBinding {
        membership_ref: &membership_ref,
        config_epoch: CONFIG_EPOCH,
        voter_count,
    };
    let membership = StaticMembership {
        membership_ref: membership_ref.clone(),
        config_epoch: CONFIG_EPOCH,
        voters: voters.to_vec(),
    };
    let admitted = validate_membership(node_id, membership, &binding).map_err(raft_error)?;
    let state = initial_state(node_id.to_owned(), admitted, profile, &KilnRaftIdentity)
        .map_err(raft_error)?;
    let quorum_size = usize::try_from(voter_count.quorum())
        .map_err(|_| RaftClusterError::InvalidConfig("quorum size overflow".to_owned()))?;
    Ok((state, quorum_size))
}

impl NodeCore {
    pub(super) fn new(
        node_id: &str,
        voters: Vec<String>,
        apply_queue: Sender<ApplyTask>,
    ) -> Result<Self, RaftClusterError> {
        let (state, quorum_size) = bootstrap(node_id, &voters)?;
        let election_deadline = election_ticks(&state.profile, &state.active_election_timer_ref);
        Ok(Self {
            state,
            voters,
            quorum_size,
            schema_ref: KilnRaftIdentity::labeled_ref("schema", COMMIT_RECORD_SCHEMA),
            records: BTreeMap::new(),
            apply_queue,
            outcomes: BTreeMap::new(),
            applied: VecDeque::new(),
            applied_total: 0,
            last_applied_token: 0,
            last_applied_ref: KilnRaftIdentity::labeled_ref("genesis", PLANE_GROUP),
            tick: 0,
            election_deadline,
            heartbeat_deadline: 0,
            term_fence: None,
            highest_token: 0,
            rejected_commits: VecDeque::new(),
            snapshots_installed: 0,
            apply_halted: None,
            last_error: None,
            proposal_seq: 0,
            frames_received: 0,
            frames_rejected: 0,
            frames_dropped: 0,
        })
    }

    pub(super) fn note_error(&mut self, error: &RaftClusterError) {
        self.last_error = Some(error.to_string());
    }

    pub(super) fn applied(&self) -> &VecDeque<AppliedCommit> {
        &self.applied
    }

    /// Record that the apply thread executed `applied` against the local
    /// store; keep the response when this node proposed the command so its
    /// waiting commit can answer with it.
    pub(super) fn record_applied(
        &mut self,
        applied: AppliedCommit,
        response: crate::http::Response,
    ) {
        if applied.leader_node == self.state.node_id {
            if self.outcomes.len() >= MAX_APPLIED_HISTORY {
                self.outcomes.pop_first();
            }
            self.outcomes.insert(
                applied.log_index,
                (applied.record_ref.clone(), response),
            );
        }
        self.applied_total = self.applied_total.saturating_add(1);
        if self.applied.len() >= MAX_APPLIED_HISTORY {
            self.applied.pop_front();
        }
        self.applied.push_back(applied);
    }

    /// Advance one logical tick, firing the heartbeat or election timer.
    pub(super) fn on_tick(&mut self, senders: &PeerSenders) -> Result<(), RaftClusterError> {
        self.tick = self.tick.saturating_add(1);
        if self.state.lifecycle != ReplicaLifecycle::Running {
            return Ok(());
        }
        if self.state.role == ReplicaRole::Leader {
            if self.tick >= self.heartbeat_deadline {
                self.step(ReplicaEvent::HeartbeatTimeout, senders)?;
            }
        } else if self.tick >= self.election_deadline {
            let timer_ref = self.state.active_election_timer_ref.clone();
            self.step(ReplicaEvent::ElectionTimeout { timer_ref }, senders)?;
        }
        if is_snapshot_due(&self.state) {
            let application_state_ref = KilnRaftIdentity::labeled_ref(
                "kiln-fleet-plane-applied-head",
                &format!(
                    "{}:{}:{}",
                    self.applied_total, self.last_applied_token, self.last_applied_ref
                ),
            );
            self.step(
                ReplicaEvent::CreateSnapshot {
                    application_state_ref,
                },
                senders,
            )?;
        }
        Ok(())
    }

    /// Admit one decoded peer frame and the commit records it carries.
    pub(super) fn on_frame(
        &mut self,
        frame: PeerFrame,
        senders: &PeerSenders,
    ) -> Result<(), RaftClusterError> {
        let PeerFrame { envelope, records } = frame;
        let envelope = ReplicaMessageEnvelope::from(envelope);
        if let Err(err) = validate_envelope(&envelope, &KilnRaftIdentity) {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope refused: {err}"
            )));
        }
        if envelope.to != self.state.node_id {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope addressed to {} reached {}",
                envelope.to, self.state.node_id
            )));
        }
        if let Message::AppendEntries { entries, .. } = &envelope.message {
            let wanted: BTreeSet<&str> = entries
                .iter()
                .filter(|entry| !entry.is_leader_noop())
                .map(|entry| entry.command_ref.as_str())
                .collect();
            for record in records {
                let record_ref = record.record_ref()?;
                if wanted.contains(record_ref.as_str()) {
                    self.records.entry(record_ref).or_insert(record);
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

    /// The current term's fence when this node is its ready, connected leader.
    fn ready_leader_fence(&self) -> Result<LeaderFence, CommitRefusal> {
        if let Some(reason) = &self.apply_halted {
            return Err(CommitRefusal::ApplyHalted {
                reason: reason.clone(),
            });
        }
        let state = &self.state;
        let term = state.current_term;
        if state.lifecycle != ReplicaLifecycle::Running {
            return Err(CommitRefusal::ShuttingDown);
        }
        if state.role != ReplicaRole::Leader {
            return Err(CommitRefusal::NotLeader {
                node_id: state.node_id.clone(),
                leader_hint: state.leader_id.clone(),
                term,
            });
        }
        if is_cut_off_leader(state) {
            return Err(CommitRefusal::QuorumUnavailable { term });
        }
        self.term_fence
            .clone()
            .filter(|fence| fence.term == term && fence.owner == state.node_id)
            .ok_or(CommitRefusal::LeaderNotReady { term })
    }

    /// Mint the sealed leader proof for the current term.
    pub(super) fn verify_leader(&self) -> Result<VerifiedLeaderFence, CommitRefusal> {
        let fence = self.ready_leader_fence()?;
        Ok(VerifiedLeaderFence {
            node_id: self.state.node_id.clone(),
            term: fence.term,
            token: fence.token,
        })
    }

    /// Admit a commit under `proof` at the leader and propose its record.
    pub(super) fn propose(
        &mut self,
        proof: &VerifiedLeaderFence,
        intent: CommitIntent,
        observed_ms: u64,
        senders: &PeerSenders,
    ) -> Result<PendingCommit, CommitRefusal> {
        if proof.node_id != self.state.node_id {
            return Err(CommitRefusal::ForeignFence {
                presented_node: proof.node_id.clone(),
                node_id: self.state.node_id.clone(),
            });
        }
        // A proof minted in an earlier term (or under an older fence) is stale
        // whatever role this node now holds.
        if proof.term < self.state.current_term || proof.token < self.highest_token {
            return Err(CommitRefusal::StaleFence {
                presented: proof.token,
                current: self.highest_token.max(proof.token.saturating_add(1)),
            });
        }
        if intent.body.len() > MAX_COMMIT_BODY_BYTES {
            return Err(CommitRefusal::CommandTooLarge {
                bytes: intent.body.len(),
                limit: MAX_COMMIT_BODY_BYTES,
            });
        }
        let fence = self.ready_leader_fence()?;
        if proof.token < fence.token {
            return Err(CommitRefusal::StaleFence {
                presented: proof.token,
                current: fence.token,
            });
        }
        if proof.token > fence.token || proof.term != fence.term {
            return Err(CommitRefusal::UnknownFence {
                presented: proof.token,
                current: fence.token,
            });
        }
        let term = fence.term;
        if let Some(entry) = self
            .state
            .log
            .iter()
            .find(|entry| entry.index > self.state.commit_index && !entry.is_leader_noop())
        {
            return Err(CommitRefusal::PreviousCommitUncertain {
                term,
                uncommitted_index: entry.index,
            });
        }
        let record = CommitRecord {
            leader_node: self.state.node_id.clone(),
            fencing_token: fence.token,
            observed_ms,
            intent,
        };
        let record_ref = record
            .record_ref()
            .map_err(|err| CommitRefusal::ProposalRefused {
                reason: err.to_string(),
            })?;
        self.proposal_seq = self.proposal_seq.saturating_add(1);
        let request_ref = KilnRaftIdentity::labeled_ref(
            "kiln-fleet-plane-commit",
            &format!(
                "{}:{term}:{}:{record_ref}",
                self.state.node_id, self.proposal_seq
            ),
        );
        self.records.insert(record_ref.clone(), record);
        let outcomes = self
            .step(
                ReplicaEvent::Propose {
                    request_ref,
                    command_ref: record_ref.clone(),
                    command_schema_ref: self.schema_ref.clone(),
                },
                senders,
            )
            .map_err(|err| CommitRefusal::ProposalRefused {
                reason: err.to_string(),
            })?;
        if let Some(disposition) = outcomes
            .iter()
            .find(|disposition| **disposition != ProposalDisposition::Committed)
        {
            return Err(CommitRefusal::ProposalRefused {
                reason: format!("proposal {}", disposition.as_str()),
            });
        }
        let log_index = self
            .state
            .log
            .iter()
            .rev()
            .find(|entry| entry.command_ref == record_ref)
            .map(|entry| entry.index)
            .ok_or_else(|| CommitRefusal::ProposalRefused {
                reason: "proposed entry is absent from the leader log".to_owned(),
            })?;
        Ok(PendingCommit {
            record_ref,
            term,
            log_index,
            fence,
        })
    }

    /// Collect the outcome of `pending` once this node's state machine applied
    /// it.
    pub(super) fn poll_commit(&mut self, pending: &PendingCommit) -> CommitPoll {
        if self
            .outcomes
            .get(&pending.log_index)
            .is_some_and(|(record_ref, _)| *record_ref == pending.record_ref)
            && let Some((_, response)) = self.outcomes.remove(&pending.log_index)
        {
            return CommitPoll::Committed(Box::new(ClusterCommit {
                receipt: ClusterCommitReceipt {
                    leader_node: self.state.node_id.clone(),
                    term: pending.term,
                    log_index: pending.log_index,
                    fencing_token: pending.fence.token,
                    fence_token_ref: pending.fence.token_ref.clone(),
                    record_ref: pending.record_ref.clone(),
                },
                response,
            }));
        }
        if let Some(rejected) = self
            .rejected_commits
            .iter()
            .find(|rejected| rejected.record_ref == pending.record_ref)
        {
            return CommitPoll::Failed(CommitRefusal::CommitRejected {
                log_index: rejected.log_index,
                reason: rejected.reason.clone(),
            });
        }
        if let Some(reason) = &self.apply_halted {
            return CommitPoll::Failed(CommitRefusal::ApplyHalted {
                reason: reason.clone(),
            });
        }
        // A committed entry is queued for the apply thread and will apply
        // whatever role this node holds now.
        let is_committed = pending.log_index <= self.state.commit_index
            && self.state.log.iter().any(|entry| {
                entry.index == pending.log_index && entry.command_ref == pending.record_ref
            });
        if !is_committed
            && (self.state.current_term != pending.term || self.state.role != ReplicaRole::Leader)
        {
            return CommitPoll::Failed(CommitRefusal::LeadershipLost {
                term: pending.term,
                log_index: pending.log_index,
            });
        }
        CommitPoll::Pending
    }

    /// Stop the replica: it leaves leadership and answers no further events.
    pub(super) fn stop(&mut self, senders: &PeerSenders) -> Result<(), RaftClusterError> {
        if self.state.lifecycle == ReplicaLifecycle::Stopped {
            return Ok(());
        }
        self.step(ReplicaEvent::Stop, senders).map(|_| ())
    }

    pub(super) fn telemetry(
        &self,
        listen_addr: String,
        isolated: bool,
        frames_unauthenticated: u64,
    ) -> ClusterTelemetry {
        let state = &self.state;
        let has_quorum = match state.role {
            ReplicaRole::Leader => !is_cut_off_leader(state),
            ReplicaRole::Follower => state.leader_id.is_some(),
            ReplicaRole::Candidate => false,
        };
        let is_running = state.lifecycle == ReplicaLifecycle::Running;
        ClusterTelemetry {
            enabled: true,
            node_id: state.node_id.clone(),
            listen: listen_addr,
            voters: self.voters.clone(),
            peer_count: self.voters.len().saturating_sub(1),
            quorum_size: self.quorum_size,
            role: state.role.as_str().to_owned(),
            lifecycle: state.lifecycle.as_str().to_owned(),
            term: state.current_term,
            leader_id: state.leader_id.clone(),
            commit_index: state.commit_index,
            last_log_index: state.log.last().map_or(0, |entry| entry.index),
            has_quorum: has_quorum && is_running,
            fencing_token: self.term_fence.as_ref().map(|fence| fence.token),
            highest_fencing_token: self.highest_token,
            leader_fence: self.term_fence.clone(),
            applied_commits: self.applied_total,
            last_applied_fencing_token: self.last_applied_token,
            recent_commits: self.applied.iter().cloned().collect(),
            rejected_commits: self.rejected_commits.iter().cloned().collect(),
            snapshots_installed: self.snapshots_installed,
            apply_halted: self.apply_halted.clone(),
            last_error: self.last_error.clone(),
            isolated,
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
            apply_replica_event(&self.state, event, &KilnRaftIdentity).map_err(raft_error)?;
        self.state = transition.next;
        let mut outcomes = Vec::new();
        for effect in transition.effects {
            match effect {
                ReplicaEffect::Send { envelope } => self.send(&envelope, senders),
                ReplicaEffect::ArmElectionTimer { timer_ref } => {
                    let ticks = election_ticks(&self.state.profile, &timer_ref);
                    self.election_deadline = self.tick.saturating_add(ticks);
                }
                ReplicaEffect::ArmHeartbeatTimer => {
                    self.heartbeat_deadline =
                        self.tick.saturating_add(self.state.profile.heartbeat_ticks);
                }
                ReplicaEffect::ApplyCommitted { entries } => self.apply_committed(&entries),
                ReplicaEffect::ProposalOutcome { disposition, .. } => outcomes.push(disposition),
                ReplicaEffect::RestoreApplicationSnapshot { snapshot } => {
                    // The snapshot carries no store image: the commands it
                    // compacted never reached this replica's store, so its
                    // state machine fails closed instead of diverging.
                    self.snapshots_installed = self.snapshots_installed.saturating_add(1);
                    self.apply_halted = Some(format!(
                        "installed leader snapshot {} at index {}; the local store missed the \
                         compacted commands and must be re-seeded",
                        snapshot.application_state_ref, snapshot.last_included_index
                    ));
                    self.last_applied_ref = snapshot.application_state_ref;
                }
                // Hard state, log, and commit index stay in memory: a crashed
                // node rejoins as a fresh voter and catches up from the leader.
                ReplicaEffect::PersistHardState { .. }
                | ReplicaEffect::PersistEntries { .. }
                | ReplicaEffect::FlushLog { .. }
                | ReplicaEffect::PersistCommit { .. }
                | ReplicaEffect::PersistSnapshot { .. }
                | ReplicaEffect::ReadOutcome { .. }
                | ReplicaEffect::LifecycleChanged { .. } => {}
            }
        }
        self.refresh_term_fence();
        self.prune_records();
        Ok(outcomes)
    }

    fn send(&mut self, envelope: &ReplicaMessageEnvelope, senders: &PeerSenders) {
        let records = match &envelope.message {
            Message::AppendEntries { entries, .. } => entries
                .iter()
                .filter(|entry| !entry.is_leader_noop())
                .filter_map(|entry| self.records.get(&entry.command_ref).cloned())
                .collect(),
            _ => Vec::new(),
        };
        let frame = PeerFrame {
            envelope: WireEnvelope::from(envelope),
            records,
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
                self.reject_commit(entry, "entry does not carry the plane commit-record schema");
                continue;
            }
            let Some(record) = self.records.get(&entry.command_ref).cloned() else {
                self.apply_halted = Some(format!(
                    "committed entry {} of term {} has no replicated commit record",
                    entry.index, entry.term
                ));
                return;
            };
            let fence_term = fencing_token_term(record.fencing_token);
            if fence_term != entry.term {
                self.reject_commit(
                    entry,
                    &format!(
                        "record fence term {fence_term} does not match committing Raft term {}",
                        entry.term
                    ),
                );
                continue;
            }
            if record.fencing_token < self.last_applied_token {
                self.reject_commit(
                    entry,
                    &format!(
                        "record fence {} is below the applied fence {}",
                        record.fencing_token, self.last_applied_token
                    ),
                );
                continue;
            }
            self.last_applied_token = record.fencing_token;
            self.highest_token = self.highest_token.max(record.fencing_token);
            self.last_applied_ref.clone_from(&entry.command_ref);
            let task = ApplyTask {
                authority: CommitAuthority::committed(CommittedEntry {
                    log_index: entry.index,
                    term: entry.term,
                    fencing_token: record.fencing_token,
                }),
                record,
                record_ref: entry.command_ref.clone(),
                log_index: entry.index,
                term: entry.term,
            };
            if self.apply_queue.send(task).is_err() {
                self.apply_halted = Some(format!(
                    "the apply thread stopped before committed entry {} of term {}",
                    entry.index, entry.term
                ));
                return;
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
            record_ref: entry.command_ref.clone(),
            reason: reason.to_owned(),
        });
    }

    /// Derive the current term's fence once its term-start no-op committed.
    /// Every replica derives the same fence, so followers report the token
    /// their leader admits commits under.
    fn refresh_term_fence(&mut self) {
        let state = &self.state;
        if self
            .term_fence
            .as_ref()
            .is_some_and(|fence| fence.term == state.current_term)
        {
            return;
        }
        let owner = match state.role {
            ReplicaRole::Leader => Some(state.node_id.clone()),
            ReplicaRole::Follower | ReplicaRole::Candidate => state.leader_id.clone(),
        };
        let term_start = state
            .log
            .iter()
            .find(|entry| entry.term == state.current_term)
            .filter(|entry| entry.index <= state.commit_index);
        let (Some(owner), Some(term_start)) = (owner, term_start) else {
            if self
                .term_fence
                .as_ref()
                .is_some_and(|fence| fence.term != state.current_term)
            {
                self.term_fence = None;
            }
            return;
        };
        match issue_leader_fence(&owner, state.current_term, term_start) {
            Ok(fence) if fence.token >= self.highest_token => {
                self.highest_token = fence.token;
                self.term_fence = Some(fence);
            }
            Ok(fence) => {
                self.last_error = Some(format!(
                    "derived fence {} is below the highest fence {}",
                    fence.token, self.highest_token
                ));
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
    }

    /// Retain only records still referenced by the Raft log, which is every
    /// record a lagging follower may still need.
    fn prune_records(&mut self) {
        if self.records.len() <= self.state.log.len().saturating_add(RECORD_PRUNE_SLACK) {
            return;
        }
        let live: BTreeSet<&str> = self
            .state
            .log
            .iter()
            .map(|entry| entry.command_ref.as_str())
            .collect();
        self.records
            .retain(|record_ref, _| live.contains(record_ref.as_str()));
    }
}
