//! Drives one `molten-raft-core` replica from timer ticks, peer envelopes, and
//! fenced commit proposals, routing the planned effects to durable storage,
//! the peer outbox, the timers, and the apply queue of the replicated state
//! machine.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use molten_raft_core::admission::{
    MembershipBinding, initial_state, validate_membership, validate_profile,
};
use molten_raft_core::identity::{ElectionTimer, ReplicaIdentity as _};
use molten_raft_core::model::{
    MAX_REPLICA_LOG_ENTRIES, MAX_REPLICA_MESSAGE_ENTRIES, Message, ProposalDisposition,
    ReplicaEffect, ReplicaEvent, ReplicaLifecycle, ReplicaMessageEnvelope, ReplicaProfile,
    ReplicaRejoin, ReplicaRole, ReplicaSnapshot, ReplicaState, ReplicatedEntry, StaticMembership,
    StaticVoterCount,
};
use molten_raft_core::transition::wire::validate_envelope;
use molten_raft_core::transition::{
    apply_replica_event, is_cut_off_leader, is_snapshot_due, validate_recovered_replica_state,
};
use serde::Serialize;

use super::fence::{
    ClusterCommit, ClusterCommitReceipt, CommitAuthority, CommitIntent, CommitIntentSummary,
    CommitRecord, CommitRefusal, CommittedEntry, LeaderFence, MAX_COMMIT_BODY_BYTES,
    VerifiedLeaderFence, fencing_token_term, issue_leader_fence,
};
use super::storage::{
    GenesisSeedMeta, HARD_STATE_SCHEMA, PersistedHardState, RaftStateStore, SnapshotImage,
};
use super::wire::{
    GenesisSeed, PeerFrame, RaftPeerFrame, WireEnvelope, WireMessage, WirePayload, WireSnapshot,
};
use super::{ClusterTelemetry, RaftClusterError, ReplicaApplier, ReplicaSnapshotter};
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

/// Depth-1 latest-snapshot slot shared between the Raft driver and the
/// dedicated per-peer snapshot transfer thread so large snapshots never
/// head-of-line-block heartbeats or votes on the control channel.
#[derive(Debug, Default)]
pub(super) struct LatestSnapshotSlot {
    slot: Mutex<Option<PeerFrame>>,
    ready: Condvar,
}

impl LatestSnapshotSlot {
    pub(super) fn replace(&self, frame: PeerFrame) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = Some(frame);
            self.ready.notify_one();
        }
    }

    pub(super) fn take_wait(&self, shutdown: &AtomicBool, poll: Duration) -> Option<PeerFrame> {
        let Ok(mut guard) = self.slot.lock() else {
            return None;
        };
        while !shutdown.load(Ordering::Acquire) {
            if let Some(frame) = guard.take() {
                return Some(frame);
            }
            match self.ready.wait_timeout(guard, poll) {
                Ok((next, _)) => guard = next,
                Err(_) => return None,
            }
        }
        None
    }

    pub(super) fn notify_all(&self) {
        self.ready.notify_all();
    }
}

/// Separate control and snapshot transport channels to one Raft peer.
#[derive(Debug)]
pub(super) struct PeerChannel {
    pub(super) control: SyncSender<PeerFrame>,
    pub(super) snapshot: Arc<LatestSnapshotSlot>,
}

pub(super) type PeerSenders = BTreeMap<String, PeerChannel>;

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
const MAX_APPLIED_HISTORY: usize = 64;
const MAX_REJECTED_COMMITS: usize = 64;
const RECORD_PRUNE_SLACK: usize = 64;
const SNAPSHOT_RESEND_BACKOFF_TICKS: u64 = 20;
const TRANSFER_STABILIZE_TICKS: u64 = 10;
const TRANSFER_COOLDOWN_TICKS: u64 = 40;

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

/// Verified snapshot installation plan extracted before dropping the core lock
/// to install the SQLite image under `apply_serialize`.
#[derive(Debug)]
pub(super) struct InstallSnapshotPlan {
    pub(super) term: u64,
    pub(super) snapshot_index: u64,
    pub(super) application_state_ref: String,
    pub(super) image: Arc<SnapshotImage>,
}

/// Verified genesis-seed snapshot plan extracted from a bootstrap leader's
/// `AppendEntries` frame for an unseeded follower.
#[derive(Debug)]
pub(super) struct GenesisSeedPlan {
    pub(super) term: u64,
    pub(super) snapshot_index: u64,
    pub(super) application_state_ref: String,
    pub(super) image: Arc<SnapshotImage>,
}

/// Outcome of re-verifying an [`InstallSnapshotPlan`] under `apply_serialize`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReverifiedInstall {
    /// Snapshot is stale or already committed in `molten-raft-core`.
    Skip,
    /// SQLite already holds this snapshot (e.g. installed during genesis
    /// seeding), so skip re-writing SQLite and only stage the image for
    /// `molten-raft-core`'s `RestoreApplicationSnapshot`.
    StageOnly,
    /// Install SQLite + companion stores from the snapshot image and stage it.
    InstallAndStage,
}

/// Metadata captured before creating a consistent SQLite snapshot outside the
/// core lock.
#[derive(Clone, Debug)]
pub(super) struct SnapshotCapturePlan {
    pub(super) target_index: u64,
    pub(super) last_applied_token: u64,
    pub(super) applied_total: u64,
    pub(super) term_fence: Option<LeaderFence>,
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
    preferred_leader: Option<String>,
    quorum_size: usize,
    schema_ref: String,
    max_snapshot_bytes: usize,
    seeded: bool,
    is_bootstrap_seed: bool,
    needs_genesis_snapshot: bool,
    peers_known_seeded: BTreeSet<String>,
    peer_last_response_tick: BTreeMap<String, u64>,
    transfer_ready_ticks: u64,
    last_transfer_sent_tick: Option<u64>,
    last_snapshot_sent_tick: BTreeMap<String, u64>,
    storage: Option<RaftStateStore>,
    records: BTreeMap<String, CommitRecord>,
    apply_queue: Sender<ApplyTask>,
    /// Responses of applied commands this node proposed, by log index, until
    /// the waiting commit collects them.
    outcomes: BTreeMap<u64, (String, crate::http::Response)>,
    applied: VecDeque<AppliedCommit>,
    applied_total: u64,
    store_applied_index: u64,
    last_enqueued_non_noop_index: u64,
    last_applied_token: u64,
    last_applied_ref: String,
    snapshot_image: Option<(String, Arc<SnapshotImage>)>,
    /// `(snapshot_index, snapshot_term, application_state_ref)` bound to
    /// `snapshot_image` so this seeded voter can seed remaining unseeded
    /// followers if elected leader without risking an image/index mismatch
    /// across crashes.
    genesis_seed_meta: Option<GenesisSeedMeta>,
    pending_install_image: Option<(String, Arc<SnapshotImage>)>,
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
    leadership_transfers_sent: u64,
    leadership_transfers_accepted: u64,
}

fn election_ticks(profile: &ReplicaProfile, timer_ref: &str, deprioritized: bool) -> u64 {
    let (min_ticks, max_ticks) = if deprioritized {
        (
            profile.election_min_ticks.saturating_mul(2),
            profile.election_max_ticks.saturating_mul(2),
        )
    } else {
        (profile.election_min_ticks, profile.election_max_ticks)
    };
    let span = max_ticks.saturating_sub(min_ticks).saturating_add(1);
    let digest = blake3::hash(timer_ref.as_bytes());
    let seed = digest
        .as_bytes()
        .first_chunk::<8>()
        .map_or(0, |bytes| u64::from_le_bytes(*bytes));
    min_ticks.saturating_add(seed.checked_rem(span).unwrap_or(0))
}

fn raft_error(err: impl std::fmt::Display) -> RaftClusterError {
    RaftClusterError::Raft(err.to_string())
}

/// Admit the static voter group and build the genesis state of `node_id`.
fn bootstrap(
    node_id: &str,
    voters: &[String],
    snapshot_threshold_entries: usize,
) -> Result<(ReplicaState, usize), RaftClusterError> {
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
        snapshot_threshold_entries,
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

fn recompute_completed_requests(state: &ReplicaState) -> BTreeMap<String, u64> {
    let floor = state
        .last_applied
        .saturating_sub(state.profile.request_retention_entries);
    let mut completed = BTreeMap::new();
    if let Some(snapshot) = &state.snapshot {
        for (req_ref, index) in &snapshot.completed_requests {
            if *index > floor {
                completed.insert(req_ref.clone(), *index);
            }
        }
    }
    for entry in &state.log {
        if entry.index > floor && entry.index <= state.last_applied && !entry.is_leader_noop() {
            completed.insert(entry.request_ref.clone(), entry.index);
        }
    }
    completed
}

/// Configuration passed to [`NodeCore::open_and_replay`].
pub(super) struct OpenNodeCoreConfig {
    pub(super) node_id: String,
    pub(super) voters: Vec<String>,
    pub(super) snapshot_threshold_entries: usize,
    pub(super) max_snapshot_bytes: usize,
    pub(super) is_bootstrap: bool,
    pub(super) preferred_leader: Option<String>,
    pub(super) state_dir: Option<PathBuf>,
}

impl NodeCore {
    /// Bootstrap (or reload from `state_dir`) the replica state and synchronously
    /// replay any committed-but-unapplied log entries into the local store before
    /// admitting network traffic.
    pub(super) fn open_and_replay(
        cfg: OpenNodeCoreConfig,
        apply_queue: Sender<ApplyTask>,
        applier: &ReplicaApplier,
        snapshotter: &ReplicaSnapshotter,
    ) -> Result<Self, RaftClusterError> {
        let OpenNodeCoreConfig {
            node_id,
            voters,
            snapshot_threshold_entries,
            max_snapshot_bytes,
            is_bootstrap,
            preferred_leader,
            state_dir,
        } = cfg;
        let (state, quorum_size) = bootstrap(&node_id, &voters, snapshot_threshold_entries)?;
        let storage = state_dir.map(RaftStateStore::open).transpose()?;
        let loaded = match &storage {
            Some(store) => store.load(&node_id)?,
            None => None,
        };
        let deprioritized = preferred_leader
            .as_deref()
            .is_some_and(|pref| pref != node_id);
        let election_deadline = election_ticks(
            &state.profile,
            &state.active_election_timer_ref,
            deprioritized,
        );
        let mut core = Self {
            state,
            voters,
            preferred_leader,
            quorum_size,
            schema_ref: KilnRaftIdentity::labeled_ref("schema", COMMIT_RECORD_SCHEMA),
            max_snapshot_bytes,
            seeded: is_bootstrap,
            is_bootstrap_seed: is_bootstrap,
            needs_genesis_snapshot: is_bootstrap,
            peers_known_seeded: BTreeSet::new(),
            peer_last_response_tick: BTreeMap::new(),
            transfer_ready_ticks: 0,
            last_transfer_sent_tick: None,
            last_snapshot_sent_tick: BTreeMap::new(),
            storage,
            records: BTreeMap::new(),
            apply_queue,
            outcomes: BTreeMap::new(),
            applied: VecDeque::new(),
            applied_total: 0,
            store_applied_index: 0,
            last_enqueued_non_noop_index: 0,
            last_applied_token: 0,
            last_applied_ref: KilnRaftIdentity::labeled_ref("genesis", PLANE_GROUP),
            snapshot_image: None,
            genesis_seed_meta: None,
            pending_install_image: None,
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
            leadership_transfers_sent: 0,
            leadership_transfers_accepted: 0,
        };

        if let Some(loaded) = loaded {
            core.restore_from_disk(loaded, is_bootstrap, applier, snapshotter)?;
        } else {
            let has_existing = snapshotter.has_existing_state()?;
            let (cursor_index, _) = snapshotter.read_cursor()?;
            if is_bootstrap {
                snapshotter.reset_cursor()?;
            } else if has_existing || cursor_index > 0 {
                return Err(RaftClusterError::InvalidConfig(
                    "local SQLite store already has state or a non-zero Raft apply cursor while Raft state is at genesis; pass --cluster-bootstrap on the single designated seed node or start from an empty database on followers".to_owned(),
                ));
            }
            core.persist_log_to_disk()?;
            core.persist_hard_state_to_disk()?;
        }
        Ok(core)
    }

    fn restore_from_disk(
        &mut self,
        loaded: super::storage::LoadedRaftState,
        is_bootstrap: bool,
        applier: &ReplicaApplier,
        snapshotter: &ReplicaSnapshotter,
    ) -> Result<(), RaftClusterError> {
        let hard = loaded.hard_state;
        let snapshot = hard.snapshot.map(ReplicaSnapshot::from);
        let snap_index = snapshot
            .as_ref()
            .map_or(0, |snap| snap.last_included_index);

        let entries: Vec<ReplicatedEntry> = loaded
            .entries
            .into_iter()
            .filter(|entry| entry.index > snap_index)
            .collect();
        let last_log_index = entries.last().map_or(snap_index, |entry| entry.index);
        let commit_index = hard.commit_index.max(snap_index).min(last_log_index);

        self.state.current_term = hard.current_term;
        self.state.voted_for = hard.voted_for;
        self.state.role = ReplicaRole::Follower;
        self.state.leader_id = None;
        self.state.snapshot = snapshot;
        self.state.log = entries;
        self.state.commit_index = commit_index;
        self.state.last_applied = commit_index;
        self.state.completed_requests = recompute_completed_requests(&self.state);
        self.state.active_election_timer_ref = KilnRaftIdentity
            .election_timer_ref(&ElectionTimer {
                group_binding_ref: &self.state.profile.group_binding_ref,
                node_id: &self.state.node_id,
                service_generation: self.state.profile.service_generation,
                term: self.state.current_term,
                sequence: self.state.election_timer_sequence,
            })
            .map_err(raft_error)?;
        validate_recovered_replica_state(&self.state, &KilnRaftIdentity).map_err(raft_error)?;

        let (sqlite_cursor_index, sqlite_cursor_token) = snapshotter.read_cursor()?;
        self.election_deadline = election_ticks(
            &self.state.profile,
            &self.state.active_election_timer_ref,
            self.is_non_preferred_voter(),
        );
        self.records = loaded.records;
        self.snapshot_image = loaded.snapshot_image;
        self.genesis_seed_meta = self.snapshot_image.as_ref().and_then(|(img_ref, _)| {
            self.state
                .snapshot
                .as_ref()
                .filter(|snap| snap.application_state_ref == *img_ref)
                .map(|snap| GenesisSeedMeta {
                    snapshot_index: snap.last_included_index,
                    snapshot_term: snap.last_included_term,
                    application_state_ref: snap.application_state_ref.clone(),
                })
                .or_else(|| {
                    hard.genesis_seed_meta
                        .filter(|meta| meta.application_state_ref == *img_ref)
                })
        });
        self.seeded = hard.seeded || is_bootstrap || self.state.snapshot.is_some();
        self.is_bootstrap_seed = hard.is_bootstrap_seed || is_bootstrap;
        self.needs_genesis_snapshot = self.is_bootstrap_seed && self.state.snapshot.is_none();
        self.store_applied_index = hard
            .store_applied_index
            .max(snap_index)
            .max(sqlite_cursor_index);
        self.last_enqueued_non_noop_index = self.store_applied_index;
        self.applied_total = hard.applied_total;
        self.highest_token = hard.highest_fencing_token.max(sqlite_cursor_token);
        self.last_applied_token = hard.last_applied_fencing_token.max(sqlite_cursor_token);
        self.last_applied_ref = hard.last_applied_ref;
        self.snapshots_installed = hard.snapshots_installed;

        // Replay any committed entries that were not yet durably applied to the
        // local SQLite store before the node stopped or crashed.
        self.replay_unapplied_commits(applier, snapshotter)?;
        self.persist_hard_state_to_disk()?;
        Ok(())
    }

    fn replay_unapplied_commits(
        &mut self,
        applier: &ReplicaApplier,
        snapshotter: &ReplicaSnapshotter,
    ) -> Result<(), RaftClusterError> {
        if self.store_applied_index >= self.state.commit_index {
            return Ok(());
        }
        let pending: Vec<ReplicatedEntry> = self
            .state
            .log
            .iter()
            .filter(|entry| {
                entry.index > self.store_applied_index && entry.index <= self.state.commit_index
            })
            .cloned()
            .collect();
        for entry in pending {
            if entry.is_leader_noop() {
                self.store_applied_index = entry.index;
                continue;
            }
            if entry.command_schema_ref != self.schema_ref {
                self.reject_commit(&entry, "entry does not carry the plane commit-record schema");
                self.store_applied_index = entry.index;
                continue;
            }
            let Some(record) = self.records.get(&entry.command_ref).cloned() else {
                return Err(RaftClusterError::Io(format!(
                    "committed entry {} of term {} is missing its commit record during recovery",
                    entry.index, entry.term
                )));
            };
            let fence_term = fencing_token_term(record.fencing_token);
            if fence_term != entry.term {
                self.reject_commit(
                    &entry,
                    &format!(
                        "record fence term {fence_term} does not match committing Raft term {}",
                        entry.term
                    ),
                );
                self.store_applied_index = entry.index;
                continue;
            }
            if record.fencing_token < self.last_applied_token {
                self.reject_commit(
                    &entry,
                    &format!(
                        "record fence {} is below the applied fence {}",
                        record.fencing_token, self.last_applied_token
                    ),
                );
                self.store_applied_index = entry.index;
                continue;
            }
            let authority = CommitAuthority::committed(CommittedEntry {
                log_index: entry.index,
                term: entry.term,
                fencing_token: record.fencing_token,
            });
            snapshotter.begin_cursor(entry.index, record.fencing_token)?;
            let response = applier.apply(authority, &record);
            snapshotter.write_cursor(entry.index, record.fencing_token)?;
            self.last_applied_token = record.fencing_token;
            self.highest_token = self.highest_token.max(record.fencing_token);
            self.last_applied_ref.clone_from(&entry.command_ref);
            self.store_applied_index = entry.index;
            self.last_enqueued_non_noop_index = entry.index;
            self.applied_total = self.applied_total.saturating_add(1);
            if self.applied.len() >= MAX_APPLIED_HISTORY {
                self.applied.pop_front();
            }
            self.applied.push_back(AppliedCommit {
                log_index: entry.index,
                term: entry.term,
                fencing_token: record.fencing_token,
                record_ref: entry.command_ref.clone(),
                leader_node: record.leader_node,
                intent: record.intent.summary(),
                status: response.status,
            });
        }
        self.store_applied_index = self.store_applied_index.max(self.state.commit_index);
        self.last_enqueued_non_noop_index = self.store_applied_index;
        Ok(())
    }

    pub(super) const fn store_applied_index(&self) -> u64 {
        self.store_applied_index
    }

    pub(super) fn note_error(&mut self, error: &RaftClusterError) {
        self.last_error = Some(error.to_string());
    }

    pub(super) fn applied(&self) -> &VecDeque<AppliedCommit> {
        &self.applied
    }

    pub(super) fn leader_id(&self) -> Option<&str> {
        self.state.leader_id.as_deref()
    }

    pub(super) fn is_leader(&self) -> bool {
        self.state.role == ReplicaRole::Leader
    }

    fn persisted_hard_state(&self) -> PersistedHardState {
        PersistedHardState {
            schema: HARD_STATE_SCHEMA.to_owned(),
            node_id: self.state.node_id.clone(),
            current_term: self.state.current_term,
            voted_for: self.state.voted_for.clone(),
            is_recovery_required: matches!(self.state.rejoin, ReplicaRejoin::Recovering(_)),
            commit_index: self.state.commit_index,
            store_applied_index: self.store_applied_index,
            applied_total: self.applied_total,
            highest_fencing_token: self.highest_token,
            last_applied_fencing_token: self.last_applied_token,
            last_applied_ref: self.last_applied_ref.clone(),
            snapshots_installed: self.snapshots_installed,
            snapshot: self.state.snapshot.as_ref().map(WireSnapshot::from),
            completed_requests: self.state.completed_requests.clone(),
            term_fence: self.term_fence.clone(),
            seeded: self.seeded,
            is_bootstrap_seed: self.is_bootstrap_seed,
            genesis_seed_meta: self.genesis_seed_meta.clone(),
        }
    }

    fn persist_hard_state_to_disk(&self) -> Result<(), RaftClusterError> {
        let Some(store) = &self.storage else {
            return Ok(());
        };
        store.save_hard_state(&self.persisted_hard_state())
    }

    fn persist_log_to_disk(&self) -> Result<(), RaftClusterError> {
        let Some(store) = &self.storage else {
            return Ok(());
        };
        store.save_log(&self.state.log, &self.records)
    }

    fn persist_snapshot_image_to_disk(&self) -> Result<(), RaftClusterError> {
        let (Some(store), Some((app_ref, image))) = (&self.storage, &self.snapshot_image) else {
            return Ok(());
        };
        store.save_snapshot_image(app_ref, image)
    }

    /// Record that the apply thread executed `applied` against the local
    /// store; keep the response when this node proposed the command so its
    /// waiting commit can answer with it.
    pub(super) fn record_applied(
        &mut self,
        applied: AppliedCommit,
        response: crate::http::Response,
    ) {
        let applied_index = applied.log_index;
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
        self.store_applied_index = self.store_applied_index.max(applied_index);
        if self.store_applied_index >= self.last_enqueued_non_noop_index {
            self.store_applied_index = self.store_applied_index.max(self.state.last_applied);
        }
        if self.applied.len() >= MAX_APPLIED_HISTORY {
            self.applied.pop_front();
        }
        self.applied.push_back(applied);
        if let Err(err) = self.persist_hard_state_to_disk() {
            self.last_error = Some(err.to_string());
        }
    }

    /// Whether the replica is due for a snapshot (or needs its genesis
    /// bootstrap snapshot) AND the local SQLite store has durably applied all
    /// entries up to `state.last_applied`.
    pub(super) fn is_snapshot_ready(&self) -> bool {
        let genesis_due = self.needs_genesis_snapshot
            && self.state.lifecycle == ReplicaLifecycle::Running
            && self.state.role == ReplicaRole::Leader
            && self.state.last_applied >= 1
            && self.state.snapshot.is_none();
        (is_snapshot_due(&self.state) || genesis_due)
            && self.store_applied_index >= self.state.last_applied
            && self.apply_halted.is_none()
    }

    pub(super) const fn max_snapshot_bytes(&self) -> usize {
        self.max_snapshot_bytes
    }

    /// Snapshot capture metadata when a consistent SQLite snapshot should be
    /// taken outside the replica lock.
    pub(super) fn snapshot_capture_plan(&self) -> Option<SnapshotCapturePlan> {
        if !self.is_snapshot_ready() {
            return None;
        }
        Some(SnapshotCapturePlan {
            target_index: self.state.last_applied,
            last_applied_token: self.last_applied_token,
            applied_total: self.applied_total,
            term_fence: self.term_fence.clone(),
        })
    }

    /// Commit a freshly created, verified [`SnapshotImage`] at `target_index`
    /// into `molten-raft-core` and persist the snapshot + compacted log.
    pub(super) fn commit_snapshot(
        &mut self,
        target_index: u64,
        image: Arc<SnapshotImage>,
        senders: &PeerSenders,
    ) -> Result<(), RaftClusterError> {
        if !self.is_snapshot_ready()
            || self.state.last_applied != target_index
            || self.store_applied_index != target_index
        {
            return Ok(());
        }
        let application_state_ref = image.application_state_ref();
        self.snapshot_image = Some((application_state_ref.clone(), image));
        self.persist_snapshot_image_to_disk()?;
        self.step(
            ReplicaEvent::CreateSnapshot {
                application_state_ref,
            },
            senders,
        )?;
        self.needs_genesis_snapshot = false;
        self.genesis_seed_meta = self.state.snapshot.as_ref().map(|snap| GenesisSeedMeta {
            snapshot_index: snap.last_included_index,
            snapshot_term: snap.last_included_term,
            application_state_ref: snap.application_state_ref.clone(),
        });
        self.persist_hard_state_to_disk()?;
        Ok(())
    }

    fn is_non_preferred_voter(&self) -> bool {
        self.preferred_leader
            .as_deref()
            .is_some_and(|pref| pref != self.state.node_id)
    }

    const fn is_seeded(&self) -> bool {
        self.seeded
    }

    fn last_log_index(&self) -> u64 {
        self.state.log.last().map_or_else(
            || self.state.snapshot.as_ref().map_or(0, |s| s.last_included_index),
            |entry| entry.index,
        )
    }

    /// On a ready non-preferred leader, initiate safe Raft Section 3.10
    /// leadership transfer once the configured `preferred_leader` is seeded,
    /// recently responsive, and continuously caught up to `last_log_index`.
    fn maybe_transfer_leadership(&mut self, senders: &PeerSenders) {
        let Some(target) = self
            .preferred_leader
            .as_ref()
            .filter(|pref| pref.as_str() != self.state.node_id)
            .cloned()
        else {
            self.transfer_ready_ticks = 0;
            return;
        };
        if self.ready_leader_fence().is_err() {
            self.transfer_ready_ticks = 0;
            return;
        }
        let last_log_index = self.last_log_index();
        let target_match = self.state.match_index.get(&target).copied().unwrap_or(0);
        let target_recent = self
            .peer_last_response_tick
            .get(&target)
            .is_some_and(|last| self.tick.saturating_sub(*last) <= ELECTION_MIN_TICKS);
        let caught_up = last_log_index > 0
            && self.state.commit_index >= last_log_index
            && target_match >= last_log_index
            && target_recent
            && self.peers_known_seeded.contains(&target);
        if !caught_up {
            self.transfer_ready_ticks = 0;
            return;
        }
        self.transfer_ready_ticks = self.transfer_ready_ticks.saturating_add(1);
        if self.transfer_ready_ticks < TRANSFER_STABILIZE_TICKS {
            return;
        }
        let in_cooldown = self
            .last_transfer_sent_tick
            .is_some_and(|last| self.tick.saturating_sub(last) < TRANSFER_COOLDOWN_TICKS);
        if in_cooldown {
            return;
        }
        let Some(channel) = senders.get(&target) else {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
            return;
        };
        let frame = PeerFrame::Control(WirePayload::TransferLeadership {
            from: self.state.node_id.clone(),
            to: target.clone(),
            term: self.state.current_term,
        });
        if channel.control.try_send(frame).is_ok() {
            self.leadership_transfers_sent = self.leadership_transfers_sent.saturating_add(1);
            self.last_transfer_sent_tick = Some(self.tick);
            self.transfer_ready_ticks = 0;
            crate::log::info(
                "cluster.leadership_transfer_sent",
                serde_json::json!({
                    "from": self.state.node_id,
                    "to": target,
                    "term": self.state.current_term,
                    "log_index": last_log_index,
                }),
            );
        } else {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
        }
    }

    /// Handle an authenticated Raft Section 3.10 leadership transfer request.
    /// Every precondition is checked strictly so an invalid or stale transfer
    /// can never disturb Raft safety.
    fn on_transfer_leadership(
        &mut self,
        from: &str,
        to: &str,
        term: u64,
        senders: &PeerSenders,
    ) -> Result<(), RaftClusterError> {
        let valid_target = to == self.state.node_id
            && from != self.state.node_id
            && self.voters.iter().any(|voter| voter == from);
        let preconditions_met = valid_target
            && self.state.lifecycle == ReplicaLifecycle::Running
            && self.preferred_leader.as_deref() == Some(self.state.node_id.as_str())
            && self.state.role == ReplicaRole::Follower
            && term == self.state.current_term
            && self.state.leader_id.as_deref() == Some(from)
            && self.is_seeded()
            && self.last_log_index() >= self.state.commit_index
            && matches!(self.state.rejoin, ReplicaRejoin::Voter)
            && self.apply_halted.is_none();
        if !preconditions_met {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Ok(());
        }
        self.frames_received = self.frames_received.saturating_add(1);
        let timer_ref = self.state.active_election_timer_ref.clone();
        let last_log_index = self.last_log_index();
        self.step(ReplicaEvent::ElectionTimeout { timer_ref }, senders)?;
        self.leadership_transfers_accepted = self.leadership_transfers_accepted.saturating_add(1);
        crate::log::info(
            "cluster.leadership_transfer_accepted",
            serde_json::json!({
                "node_id": self.state.node_id,
                "from": from,
                "from_term": term,
                "new_term": self.state.current_term,
                "log_index": last_log_index,
            }),
        );
        Ok(())
    }

    /// Advance one logical tick, firing the heartbeat or election timer.
    /// Returns `true` when a consistent store snapshot should be captured.
    pub(super) fn on_tick(&mut self, senders: &PeerSenders) -> Result<bool, RaftClusterError> {
        self.tick = self.tick.saturating_add(1);
        if self.state.lifecycle != ReplicaLifecycle::Running {
            return Ok(false);
        }
        if !self.seeded {
            // Unseeded genesis followers must NEVER campaign until seeded by
            // the bootstrap leader's snapshot.
            return Ok(false);
        }
        if self.state.role == ReplicaRole::Leader {
            if self.tick >= self.heartbeat_deadline {
                self.step(ReplicaEvent::HeartbeatTimeout, senders)?;
            }
            self.maybe_transfer_leadership(senders);
        } else if self.tick >= self.election_deadline {
            let timer_ref = self.state.active_election_timer_ref.clone();
            self.step(ReplicaEvent::ElectionTimeout { timer_ref }, senders)?;
        }
        Ok(self.is_snapshot_ready())
    }

    /// Inspect an incoming `AppendEntries` frame for a genesis bootstrap
    /// snapshot when this node is still unseeded.
    pub(super) fn prepare_genesis_seed(
        &mut self,
        frame: &PeerFrame,
    ) -> Result<Option<GenesisSeedPlan>, RaftClusterError> {
        let PeerFrame::Raft(raft) = frame else {
            return Ok(None);
        };
        if self.seeded {
            return Ok(None);
        }
        let Some(seed) = &raft.genesis_seed else {
            return Ok(None);
        };
        let WireMessage::AppendEntries {
            term, leader_id, ..
        } = &raft.envelope.message
        else {
            return Ok(None);
        };
        let envelope = ReplicaMessageEnvelope::from(raft.envelope.clone());
        if let Err(err) = validate_envelope(&envelope, &KilnRaftIdentity) {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope refused: {err}"
            )));
        }
        if envelope.to != self.state.node_id || leader_id != &envelope.from {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer genesis seed addressed to {} from {} rejected at {}",
                envelope.to, envelope.from, self.state.node_id
            )));
        }
        if *term < self.state.current_term {
            return Ok(None);
        }
        if let Err(err) = seed
            .image
            .verify_with_limit(&seed.application_state_ref, self.max_snapshot_bytes)
        {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(err);
        }
        Ok(Some(GenesisSeedPlan {
            term: *term,
            snapshot_index: seed.snapshot_index,
            application_state_ref: seed.application_state_ref.clone(),
            image: seed.image.clone(),
        }))
    }

    /// Re-verify a genesis seed plan under `apply_serialize` right before
    /// touching SQLite.
    pub(super) const fn reverify_genesis_seed(&self, plan: &GenesisSeedPlan) -> bool {
        !self.seeded && plan.term >= self.state.current_term
    }

    /// Record that a verified genesis seed snapshot was installed into the
    /// local store, unblocking normal follower participation.
    pub(super) fn complete_genesis_seed(
        &mut self,
        plan: &GenesisSeedPlan,
    ) -> Result<(), RaftClusterError> {
        self.seeded = true;
        self.snapshots_installed = self.snapshots_installed.saturating_add(1);
        self.apply_halted = None;
        self.store_applied_index = self.store_applied_index.max(plan.snapshot_index);
        self.last_enqueued_non_noop_index =
            self.last_enqueued_non_noop_index.max(plan.snapshot_index);
        self.last_applied_token = self
            .last_applied_token
            .max(plan.image.last_applied_fencing_token);
        self.highest_token = self
            .highest_token
            .max(plan.image.last_applied_fencing_token);
        self.last_applied_ref
            .clone_from(&plan.application_state_ref);
        self.snapshot_image = Some((plan.application_state_ref.clone(), plan.image.clone()));
        self.genesis_seed_meta = Some(GenesisSeedMeta {
            snapshot_index: plan.snapshot_index,
            snapshot_term: plan.term,
            application_state_ref: plan.application_state_ref.clone(),
        });
        self.persist_snapshot_image_to_disk()?;
        self.persist_hard_state_to_disk()?;
        Ok(())
    }

    /// Inspect an incoming frame before stepping `molten-raft-core`. If it is
    /// an `InstallSnapshot` that advances this follower past `commit_index`,
    /// verify the attached [`SnapshotImage`] and return the plan so the caller
    /// can install it atomically under `apply_serialize` outside the core lock.
    pub(super) fn prepare_install_snapshot(
        &mut self,
        frame: &PeerFrame,
    ) -> Result<Option<InstallSnapshotPlan>, RaftClusterError> {
        let PeerFrame::Raft(raft) = frame else {
            return Ok(None);
        };
        let WireMessage::InstallSnapshot {
            term,
            leader_id,
            snapshot,
            ..
        } = &raft.envelope.message
        else {
            return Ok(None);
        };
        let envelope = ReplicaMessageEnvelope::from(raft.envelope.clone());
        if let Err(err) = validate_envelope(&envelope, &KilnRaftIdentity) {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer envelope refused: {err}"
            )));
        }
        if envelope.to != self.state.node_id || leader_id != &envelope.from {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(format!(
                "peer snapshot envelope addressed to {} from {} rejected at {}",
                envelope.to, envelope.from, self.state.node_id
            )));
        }
        if *term < self.state.current_term || snapshot.last_included_index <= self.state.commit_index
        {
            return Ok(None);
        }
        if snapshot.last_included_term > *term {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Raft(
                "snapshot last_included_term exceeds leader term".to_owned(),
            ));
        }
        let Some(image) = raft.snapshot_image.clone() else {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(RaftClusterError::Codec(format!(
                "InstallSnapshot at index {} arrived without a snapshot image payload",
                snapshot.last_included_index
            )));
        };
        if let Err(err) =
            image.verify_with_limit(&snapshot.application_state_ref, self.max_snapshot_bytes)
        {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            return Err(err);
        }
        Ok(Some(InstallSnapshotPlan {
            term: *term,
            snapshot_index: snapshot.last_included_index,
            application_state_ref: snapshot.application_state_ref.clone(),
            image,
        }))
    }

    /// Re-verify an `InstallSnapshotPlan` under `apply_serialize` immediately
    /// before touching SQLite to eliminate the TOCTOU window.
    pub(super) const fn reverify_install_snapshot(&self, plan: &InstallSnapshotPlan) -> ReverifiedInstall {
        if plan.term < self.state.current_term || plan.snapshot_index <= self.state.commit_index {
            return ReverifiedInstall::Skip;
        }
        if plan.snapshot_index > self.store_applied_index {
            ReverifiedInstall::InstallAndStage
        } else {
            ReverifiedInstall::StageOnly
        }
    }

    /// Stage a verified, freshly installed snapshot image so the upcoming
    /// `RestoreApplicationSnapshot` effect binds it into replica state.
    pub(super) fn stage_installed_snapshot(
        &mut self,
        application_state_ref: String,
        image: Arc<SnapshotImage>,
    ) {
        self.pending_install_image = Some((application_state_ref, image));
    }

    /// Admit one decoded peer frame and the commit records it carries.
    pub(super) fn on_frame(
        &mut self,
        frame: PeerFrame,
        senders: &PeerSenders,
    ) -> Result<(), RaftClusterError> {
        let raft = match frame {
            PeerFrame::Control(WirePayload::TransferLeadership { from, to, term }) => {
                self.pending_install_image = None;
                return self.on_transfer_leadership(&from, &to, term, senders);
            }
            PeerFrame::Raft(raft) => *raft,
        };
        let RaftPeerFrame {
            envelope,
            records,
            snapshot_image: _,
            genesis_seed: _,
            bootstrap_seed,
            sender_seeded,
        } = raft;
        let envelope = ReplicaMessageEnvelope::from(envelope);
        if let Err(err) = validate_envelope(&envelope, &KilnRaftIdentity) {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            self.pending_install_image = None;
            return Err(RaftClusterError::Raft(format!(
                "peer envelope refused: {err}"
            )));
        }
        if envelope.to != self.state.node_id {
            self.frames_rejected = self.frames_rejected.saturating_add(1);
            self.pending_install_image = None;
            return Err(RaftClusterError::Raft(format!(
                "peer envelope addressed to {} reached {}",
                envelope.to, self.state.node_id
            )));
        }
        if !self.seeded {
            match &envelope.message {
                Message::RequestVote { .. } if !bootstrap_seed && !sender_seeded => {
                    // Unseeded genesis followers must not grant votes to
                    // unseeded candidates (prevents empty quorum formation).
                    self.frames_rejected = self.frames_rejected.saturating_add(1);
                    self.pending_install_image = None;
                    return Ok(());
                }
                Message::AppendEntries { entries, .. }
                    if entries.iter().any(|entry| !entry.is_leader_noop()) =>
                {
                    // Never apply non-noop commands on an unseeded store.
                    self.frames_rejected = self.frames_rejected.saturating_add(1);
                    self.pending_install_image = None;
                    return Ok(());
                }
                _ => {}
            }
        }
        if sender_seeded
            && matches!(
                envelope.message,
                Message::VoteResponse { .. } | Message::AppendResponse { .. }
            )
        {
            self.peers_known_seeded.insert(envelope.from.clone());
            self.last_snapshot_sent_tick.remove(&envelope.from);
        }
        if matches!(envelope.message, Message::SnapshotResponse { .. }) {
            self.last_snapshot_sent_tick.remove(&envelope.from);
        }
        if matches!(
            envelope.message,
            Message::SnapshotResponse { accepted: true, .. }
        ) {
            self.peers_known_seeded.insert(envelope.from.clone());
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
        let response_peer = match &envelope.message {
            Message::AppendResponse { term, .. }
            | Message::SnapshotResponse { term, .. }
            | Message::ReadAcknowledgement { term, .. }
            | Message::VoteResponse { term, .. } => Some((envelope.from.clone(), *term)),
            _ => None,
        };
        self.frames_received = self.frames_received.saturating_add(1);
        let result = self.step(ReplicaEvent::Message { envelope }, senders);
        self.pending_install_image = None;
        if result.is_ok()
            && self.state.role == ReplicaRole::Leader
            && let Some((peer, msg_term)) = response_peer
            && msg_term == self.state.current_term
        {
            self.peer_last_response_tick.insert(peer, self.tick);
        }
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
        if !self.seeded || self.needs_genesis_snapshot {
            return Err(CommitRefusal::LeaderNotReady { term });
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
            && (self.state.snapshot.as_ref().is_some_and(|snap| {
                pending.log_index <= snap.last_included_index
            }) || self.state.log.iter().any(|entry| {
                entry.index == pending.log_index && entry.command_ref == pending.record_ref
            }));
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
        let result = self.step(ReplicaEvent::Stop, senders).map(|_| ());
        if let Err(err) = self.persist_hard_state_to_disk() {
            self.last_error = Some(err.to_string());
        }
        result
    }

    pub(super) fn telemetry(
        &self,
        listen_addr: String,
        isolated: bool,
        frames_unauthenticated: u64,
        tick_ms: u64,
    ) -> ClusterTelemetry {
        let state = &self.state;
        let has_quorum = match state.role {
            ReplicaRole::Leader => !is_cut_off_leader(state),
            ReplicaRole::Follower => state.leader_id.is_some(),
            ReplicaRole::Candidate => false,
        };
        let is_running = state.lifecycle == ReplicaLifecycle::Running;
        let last_log_index = self.last_log_index();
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
            preferred_leader: self.preferred_leader.clone(),
            tick_ms,
            commit_index: state.commit_index,
            last_log_index,
            has_quorum: has_quorum && is_running,
            leader_ready: self.ready_leader_fence().is_ok(),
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
            leadership_transfers_sent: self.leadership_transfers_sent,
            leadership_transfers_accepted: self.leadership_transfers_accepted,
        }
    }

    /// Apply one replica event and execute its planned effects; returns the
    /// dispositions of any proposal outcomes it planned.
    ///
    /// Durable persistence effects (`PersistEntries`, `FlushLog`,
    /// `PersistSnapshot`, `PersistHardState`, `PersistCommit`) are synced to
    /// disk BEFORE any `Send` envelope leaves the node.
    fn step(
        &mut self,
        event: ReplicaEvent,
        senders: &PeerSenders,
    ) -> Result<Vec<ProposalDisposition>, RaftClusterError> {
        let prev_term = self.state.current_term;
        let transition =
            apply_replica_event(&self.state, event, &KilnRaftIdentity).map_err(raft_error)?;
        self.state = transition.next;
        if self.state.current_term > prev_term {
            self.peers_known_seeded.clear();
            self.last_snapshot_sent_tick.clear();
            self.peer_last_response_tick.clear();
            self.transfer_ready_ticks = 0;
        }
        if self.state.role != ReplicaRole::Leader {
            self.transfer_ready_ticks = 0;
        }

        let mut need_persist_hard = false;
        let mut need_persist_log = false;
        let mut need_persist_snapshot = false;
        let mut outbound = Vec::new();
        let mut outcomes = Vec::new();

        for effect in transition.effects {
            match effect {
                ReplicaEffect::PersistHardState { .. } | ReplicaEffect::PersistCommit { .. } => {
                    need_persist_hard = true;
                }
                ReplicaEffect::PersistEntries { .. } | ReplicaEffect::FlushLog { .. } => {
                    need_persist_log = true;
                }
                ReplicaEffect::PersistSnapshot { .. } => {
                    need_persist_snapshot = true;
                    need_persist_hard = true;
                    need_persist_log = true;
                }
                ReplicaEffect::RestoreApplicationSnapshot { snapshot } => {
                    self.apply_restored_snapshot(&snapshot);
                    need_persist_snapshot = true;
                    need_persist_hard = true;
                    need_persist_log = true;
                }
                ReplicaEffect::Send { envelope } => outbound.push(envelope),
                ReplicaEffect::ArmElectionTimer { timer_ref } => {
                    let ticks = election_ticks(
                        &self.state.profile,
                        &timer_ref,
                        self.is_non_preferred_voter(),
                    );
                    self.election_deadline = self.tick.saturating_add(ticks);
                }
                ReplicaEffect::ArmHeartbeatTimer => {
                    self.heartbeat_deadline =
                        self.tick.saturating_add(self.state.profile.heartbeat_ticks);
                }
                ReplicaEffect::ApplyCommitted { entries } => self.apply_committed(&entries),
                ReplicaEffect::ProposalOutcome { disposition, .. } => outcomes.push(disposition),
                ReplicaEffect::ReadOutcome { .. } | ReplicaEffect::LifecycleChanged { .. } => {}
            }
        }

        self.refresh_term_fence();
        self.prune_records();

        // Sync durable Raft state BEFORE transmitting any peer envelopes.
        if need_persist_snapshot {
            self.persist_snapshot_image_to_disk()?;
            self.persist_hard_state_to_disk()?;
            self.persist_log_to_disk()?;
        } else {
            if need_persist_log {
                self.persist_log_to_disk()?;
            }
            if need_persist_hard {
                self.persist_hard_state_to_disk()?;
            }
        }

        for envelope in &outbound {
            self.send(envelope, senders);
        }
        Ok(outcomes)
    }

    fn apply_restored_snapshot(&mut self, snapshot: &ReplicaSnapshot) {
        let matched = self
            .pending_install_image
            .take()
            .filter(|(app_ref, _)| *app_ref == snapshot.application_state_ref);
        let Some((app_ref, image)) = matched else {
            self.apply_halted = Some(format!(
                "installed leader snapshot {} at index {} without verified store image",
                snapshot.application_state_ref, snapshot.last_included_index
            ));
            return;
        };
        self.seeded = true;
        self.snapshots_installed = self.snapshots_installed.saturating_add(1);
        self.apply_halted = None;
        self.store_applied_index = self.store_applied_index.max(snapshot.last_included_index);
        self.last_enqueued_non_noop_index = self
            .last_enqueued_non_noop_index
            .max(snapshot.last_included_index);
        self.last_applied_ref
            .clone_from(&snapshot.application_state_ref);
        self.last_applied_token = self.last_applied_token.max(image.last_applied_fencing_token);
        self.highest_token = self.highest_token.max(image.last_applied_fencing_token);
        self.applied_total = image.applied_total;
        if let Some(fence) = &image.term_fence
            && fence.term == self.state.current_term
            && fence.token >= self.highest_token
        {
            self.highest_token = fence.token;
            self.term_fence = Some(fence.clone());
        }
        self.genesis_seed_meta = Some(GenesisSeedMeta {
            snapshot_index: snapshot.last_included_index,
            snapshot_term: snapshot.last_included_term,
            application_state_ref: app_ref.clone(),
        });
        self.snapshot_image = Some((app_ref, image));
    }

    fn snapshot_send_due(&self, peer: &str) -> bool {
        self.last_snapshot_sent_tick
            .get(peer)
            .is_none_or(|last| self.tick.saturating_sub(*last) >= SNAPSHOT_RESEND_BACKOFF_TICKS)
    }

    fn send(&mut self, envelope: &ReplicaMessageEnvelope, senders: &PeerSenders) {
        let Some(channel) = senders.get(&envelope.to) else {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
            return;
        };

        if let Message::InstallSnapshot { snapshot, .. } = &envelope.message {
            let Some((_, image)) = self
                .snapshot_image
                .as_ref()
                .filter(|(app_ref, _)| *app_ref == snapshot.application_state_ref)
            else {
                self.frames_dropped = self.frames_dropped.saturating_add(1);
                return;
            };
            if !self.snapshot_send_due(&envelope.to) {
                return;
            }
            self.last_snapshot_sent_tick
                .insert(envelope.to.clone(), self.tick);
            let frame = PeerFrame::Raft(Box::new(RaftPeerFrame {
                envelope: WireEnvelope::from(envelope),
                records: Vec::new(),
                snapshot_image: Some(Arc::clone(image)),
                genesis_seed: None,
                bootstrap_seed: self.is_bootstrap_seed,
                sender_seeded: self.seeded,
            }));
            channel.snapshot.replace(frame);
            return;
        }

        let records = match &envelope.message {
            Message::AppendEntries { entries, .. } => entries
                .iter()
                .filter(|entry| !entry.is_leader_noop())
                .filter_map(|entry| self.records.get(&entry.command_ref).cloned())
                .collect(),
            _ => Vec::new(),
        };

        // Always keep control-plane RPCs (heartbeats, votes, log entries)
        // lightweight on the dedicated control channel so large snapshot
        // transfers can never starve follower election timers.
        let wire_envelope = WireEnvelope::from(envelope);
        let control_frame = PeerFrame::Raft(Box::new(RaftPeerFrame {
            envelope: wire_envelope.clone(),
            records,
            snapshot_image: None,
            genesis_seed: None,
            bootstrap_seed: self.is_bootstrap_seed,
            sender_seeded: self.seeded,
        }));
        if channel.control.try_send(control_frame).is_err() {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
        }

        // If an unseeded follower still needs the bootstrap genesis snapshot,
        // push a heartbeat-shaped seed frame onto the dedicated snapshot slot
        // with bounded resend backoff. Any seeded leader (bootstrap or elected
        // successor that holds the genesis image) can seed remaining peers.
        if let Message::AppendEntries { .. } = &envelope.message
            && !self.peers_known_seeded.contains(&envelope.to)
            && self.snapshot_send_due(&envelope.to)
            && let Some((seed_index, seed_term, app_ref, image)) = self
                .state
                .snapshot
                .as_ref()
                .and_then(|snap| {
                    self.snapshot_image
                        .as_ref()
                        .filter(|(app_ref, _)| *app_ref == snap.application_state_ref)
                        .map(|(app_ref, image)| {
                            (
                                snap.last_included_index,
                                snap.last_included_term,
                                app_ref.clone(),
                                Arc::clone(image),
                            )
                        })
                })
                .or_else(|| {
                    let meta = self.genesis_seed_meta.as_ref()?;
                    let (app_ref, image) = self
                        .snapshot_image
                        .as_ref()
                        .filter(|(app_ref, _)| *app_ref == meta.application_state_ref)?;
                    Some((
                        meta.snapshot_index,
                        meta.snapshot_term,
                        app_ref.clone(),
                        Arc::clone(image),
                    ))
                })
        {
            let mut seed_envelope = wire_envelope;
            if let WireMessage::AppendEntries { entries, .. } = &mut seed_envelope.message {
                entries.clear();
            }
            self.last_snapshot_sent_tick
                .insert(envelope.to.clone(), self.tick);
            let seed_frame = PeerFrame::Raft(Box::new(RaftPeerFrame {
                envelope: seed_envelope,
                records: Vec::new(),
                snapshot_image: None,
                genesis_seed: Some(GenesisSeed {
                    snapshot_index: seed_index,
                    term: seed_term,
                    application_state_ref: app_ref,
                    image,
                }),
                bootstrap_seed: self.is_bootstrap_seed,
                sender_seeded: self.seeded,
            }));
            channel.snapshot.replace(seed_frame);
        }
    }

    fn apply_committed(&mut self, entries: &[ReplicatedEntry]) {
        for entry in entries {
            if entry.is_leader_noop() {
                if self.last_enqueued_non_noop_index <= self.store_applied_index {
                    self.store_applied_index = self.store_applied_index.max(entry.index);
                }
                continue;
            }
            if self.apply_halted.is_some() {
                return;
            }
            if entry.command_schema_ref != self.schema_ref {
                self.reject_commit(entry, "entry does not carry the plane commit-record schema");
                if self.last_enqueued_non_noop_index <= self.store_applied_index {
                    self.store_applied_index = self.store_applied_index.max(entry.index);
                }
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
                if self.last_enqueued_non_noop_index <= self.store_applied_index {
                    self.store_applied_index = self.store_applied_index.max(entry.index);
                }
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
                if self.last_enqueued_non_noop_index <= self.store_applied_index {
                    self.store_applied_index = self.store_applied_index.max(entry.index);
                }
                continue;
            }
            self.last_applied_token = record.fencing_token;
            self.highest_token = self.highest_token.max(record.fencing_token);
            self.last_applied_ref.clone_from(&entry.command_ref);
            self.last_enqueued_non_noop_index = entry.index;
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
        if let (Some(owner), Some(term_start)) = (owner.as_ref(), term_start) {
            match issue_leader_fence(owner, state.current_term, term_start) {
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
            return;
        }
        // If the term-start entry was already compacted into the installed
        // snapshot, recover the matching term fence from the snapshot image.
        if let (Some(owner), Some((_, image))) = (owner.as_ref(), self.snapshot_image.as_ref())
            && let Some(fence) = &image.term_fence
            && fence.term == state.current_term
            && fence.owner == *owner
            && fence.token >= self.highest_token
        {
            self.highest_token = fence.token;
            self.term_fence = Some(fence.clone());
            return;
        }
        if self
            .term_fence
            .as_ref()
            .is_some_and(|fence| fence.term != state.current_term)
        {
            self.term_fence = None;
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
