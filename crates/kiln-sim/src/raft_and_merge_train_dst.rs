//! Deterministic simulation testing (DST) driving the **real** `molten-raft-core`
//! consensus state machine (3-node & 5-node static voter clusters) paired with the
//! **real** `kiln-review-core::merge_train::MergeTrainState` replicated state machine
//! under seedable fault injection.
//!
//! Faults exercised deterministically from [`SimRng`]:
//! - Symmetric and asymmetric network partitions (including split-brain isolation
//!   of the active leader while the majority elects a successor)
//! - Packet drop, duplication, and bounded out-of-order delivery jitter
//! - Node crash & restart (discarding all volatile memory and replaying only
//!   persisted hard state + persisted log entries through `validate_recovered_replica_state`)
//! - Per-node election-timeout clock skew and simultaneous candidate races
//!
//! Safety invariants checked continuously after every cluster tick:
//! 1. **Election Safety**: at most one leader ever elected per Raft term.
//! 2. **Log Matching**: identical `(index, term)` across any two replicas implies
//!    byte-identical log prefixes up to `index`.
//! 3. **Leader Completeness**: every entry ever committed is present in the log of
//!    every leader elected in the same or higher term.
//! 4. **State Machine Safety**: replicas with equal `last_applied` hold identical
//!    `MergeTrainState` and committed command prefixes.
//! 5. **Merge-Train Monotonic Queue & Landing Consistency**: zero double-landed PRs,
//!    zero duplicate active PRs, monotonic `prs_landed` and `next_batch_seq`, and
//!    zero silently lost admitted PRs across partitions, leader failovers, and restarts.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_review_core::merge_train::{
    BatchCiResult, BatchGroupingMode, MergeTrainCommand, MergeTrainEffect, MergeTrainPolicy,
    MergeTrainState,
};
use molten_raft_core::admission::{
    MembershipBinding, initial_effects, initial_state, validate_membership, validate_profile,
};
use molten_raft_core::denial::IdentityError;
use molten_raft_core::identity::{ElectionTimer, RecoveryCorpus, ReplicaIdentity};
use molten_raft_core::model::{
    INITIAL_COMMIT_INDEX, INITIAL_ELECTION_TIMER_SEQUENCE, MAX_REPLICA_LOG_ENTRIES,
    MAX_REPLICA_MESSAGE_ENTRIES, ProposalDisposition, ReplicaEffect, ReplicaEvent,
    ReplicaLifecycle, ReplicaMessageEnvelope, ReplicaProfile, ReplicaRejoin, ReplicaRole,
    ReplicaSnapshot, ReplicaState, ReplicatedEntry, StaticMembership, StaticVoterCount,
};
use molten_raft_core::transition::{
    apply_replica_event, is_cut_off_leader, record_completed_requests,
    validate_recovered_replica_state,
};

use crate::rng::SimRng;

const DST_GROUP_LABEL: &str = "kiln-sim-raft-merge-train-dst-v1";
const DST_COMMAND_SCHEMA_LABEL: &str = "kiln.merge_train.command.v1";
const DST_REPO: &str = "OnixResearch/kiln";
const DST_TARGET_BRANCH: &str = "dev";
const DST_INITIAL_BASE_SHA: &str = "0000000000000000000000000000000000000001";
const DST_CONFIG_EPOCH: u64 = 1;
const DST_FENCING_EPOCH: u64 = 1;
const DST_EFFECT_LIMIT: usize = 32;

/// Classification of a deterministic Raft + Merge-Train safety invariant failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RaftDstViolationKind {
    /// Two distinct replicas became leader in the same Raft term.
    ElectionSafety,
    /// Two replicas share an entry `(index, term)` with divergent prefixes.
    LogMatching,
    /// A newly elected leader is missing an entry committed in an earlier or equal term.
    LeaderCompleteness,
    /// Two replicas at the same `last_applied` hold divergent `MergeTrainState`.
    StateMachineSafety,
    /// A PR was landed (`FastForwardAndMarkMerged`) more than once.
    MergeTrainDoubleLanding,
    /// Active merge-train queue / in-flight pools contain duplicate PRs.
    MergeTrainDuplicateActivePr,
    /// `prs_landed` or `next_batch_seq` decreased on a replica.
    MergeTrainNonMonotonicCounters,
    /// An admitted PR disappeared without landing, ejection, or explicit dequeue.
    MergeTrainLostAdmittedItem,
    /// `molten-raft-core` rejected a transition or recovered state unexpectedly.
    RaftEngineError,
}

/// Detailed witness for a failed Raft + Merge-Train DST safety invariant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaftDstViolation {
    pub seed: u64,
    pub tick: u64,
    pub kind: RaftDstViolationKind,
    pub detail: String,
}

impl fmt::Display for RaftDstViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "seed={} tick={} [{:?}]: {}",
            self.seed, self.tick, self.kind, self.detail
        )
    }
}

/// Fault injection parameters for one deterministic Raft + Merge-Train simulation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RaftDstFaultConfig {
    /// Numerator / denominator probability of dropping an in-flight packet.
    pub drop_num: u64,
    pub drop_den: u64,
    /// Numerator / denominator probability of duplicating an in-flight packet.
    pub dup_num: u64,
    pub dup_den: u64,
    /// Maximum random delivery delay in ticks (drives out-of-order delivery).
    pub max_delivery_jitter_ticks: u64,
    /// Maximum per-node election timer skew ticks.
    pub max_clock_skew_ticks: u64,
    /// Numerator / denominator probability per tick of toggling a partition fault.
    pub partition_toggle_num: u64,
    pub partition_toggle_den: u64,
    /// Numerator / denominator probability per tick of crashing or restarting a node.
    pub crash_restart_num: u64,
    pub crash_restart_den: u64,
}

impl Default for RaftDstFaultConfig {
    fn default() -> Self {
        Self {
            drop_num: 1,
            drop_den: 10,
            dup_num: 1,
            dup_den: 12,
            max_delivery_jitter_ticks: 4,
            max_clock_skew_ticks: 3,
            partition_toggle_num: 1,
            partition_toggle_den: 18,
            crash_restart_num: 1,
            crash_restart_den: 22,
        }
    }
}

/// Configuration for running one deterministic Raft + Merge-Train DST scenario.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaftDstConfig {
    pub seed: u64,
    pub voter_count: StaticVoterCount,
    pub ticks: u64,
    pub faults: RaftDstFaultConfig,
}

impl RaftDstConfig {
    /// Standard 3-node chaos configuration for a given deterministic seed.
    #[must_use]
    pub fn three_node(seed: u64, ticks: u64) -> Self {
        Self {
            seed,
            voter_count: StaticVoterCount::Three,
            ticks,
            faults: RaftDstFaultConfig::default(),
        }
    }

    /// Standard 5-node chaos configuration for a given deterministic seed.
    #[must_use]
    pub fn five_node(seed: u64, ticks: u64) -> Self {
        Self {
            seed,
            voter_count: StaticVoterCount::Five,
            ticks,
            faults: RaftDstFaultConfig::default(),
        }
    }
}

/// Deterministic summary metrics produced by one Raft + Merge-Train DST run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaftDstReport {
    pub seed: u64,
    pub voter_count: u32,
    pub ticks_executed: u64,
    pub invariants_checked: u64,
    pub highest_term: u64,
    pub distinct_leader_terms: usize,
    pub committed_entries: usize,
    pub prs_admitted: usize,
    pub prs_landed: usize,
    pub prs_ejected: usize,
    pub prs_dequeued: usize,
    pub packets_sent: u64,
    pub packets_delivered: u64,
    pub packets_dropped: u64,
    pub packets_duplicated: u64,
    pub partitions_injected: u64,
    pub crashes_injected: u64,
    pub restarts_completed: u64,
    pub final_digest_hex: String,
}

/// Pure deterministic BLAKE3 implementation of [`ReplicaIdentity`] for DST.
#[derive(Clone, Copy, Debug, Default)]
struct DstRaftIdentity;

impl DstRaftIdentity {
    fn blake3_ref(domain: &str, parts: &[&[u8]]) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(domain.as_bytes());
        hasher.update(&[0]);
        for part in parts {
            let len = u64::try_from(part.len()).unwrap_or(u64::MAX);
            hasher.update(&len.to_le_bytes());
            hasher.update(part);
        }
        format!("blake3:{}", hasher.finalize().to_hex())
    }

    fn hash_entry(hasher: &mut blake3::Hasher, entry: &ReplicatedEntry) {
        hasher.update(&entry.index.to_le_bytes());
        hasher.update(&entry.term.to_le_bytes());
        for field in [
            entry.request_ref.as_bytes(),
            entry.command_ref.as_bytes(),
            entry.command_schema_ref.as_bytes(),
        ] {
            let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
            hasher.update(&len.to_le_bytes());
            hasher.update(field);
        }
    }
}

impl ReplicaIdentity for DstRaftIdentity {
    fn election_timer_ref(&self, timer: &ElectionTimer<'_>) -> Result<String, IdentityError> {
        Ok(Self::blake3_ref(
            "kiln.dst.election_timer.v1",
            &[
                timer.group_binding_ref.as_bytes(),
                timer.node_id.as_bytes(),
                &timer.service_generation.to_le_bytes(),
                &timer.term.to_le_bytes(),
                &timer.sequence.to_le_bytes(),
            ],
        ))
    }

    fn snapshot_ref(&self, snapshot: &ReplicaSnapshot) -> Result<String, IdentityError> {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.dst.snapshot.v1\0");
        hasher.update(snapshot.group_binding_ref.as_bytes());
        hasher.update(b"\0");
        hasher.update(snapshot.membership_ref.as_bytes());
        hasher.update(&snapshot.config_epoch.to_le_bytes());
        hasher.update(&snapshot.fencing_epoch.to_le_bytes());
        hasher.update(&snapshot.last_included_index.to_le_bytes());
        hasher.update(&snapshot.last_included_term.to_le_bytes());
        hasher.update(snapshot.application_state_ref.as_bytes());
        for (req, idx) in &snapshot.completed_requests {
            hasher.update(req.as_bytes());
            hasher.update(&idx.to_le_bytes());
        }
        Ok(format!("blake3:{}", hasher.finalize().to_hex()))
    }

    fn recovery_barrier_ref(&self, timer_ref: &str, term: u64) -> Result<String, IdentityError> {
        Ok(Self::blake3_ref(
            "kiln.dst.recovery_barrier.v1",
            &[timer_ref.as_bytes(), &term.to_le_bytes()],
        ))
    }

    fn entry_ref(&self, entry: &ReplicatedEntry) -> Result<String, IdentityError> {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.dst.entry.v1\0");
        Self::hash_entry(&mut hasher, entry);
        Ok(format!("blake3:{}", hasher.finalize().to_hex()))
    }

    fn recovery_corpus_ref(&self, corpus: &RecoveryCorpus<'_>) -> Result<String, IdentityError> {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.dst.recovery_corpus.v1\0");
        hasher.update(&corpus.term.to_le_bytes());
        hasher.update(&corpus.commit_index.to_le_bytes());
        if let Some(snap) = corpus.snapshot {
            hasher.update(snap.snapshot_ref.as_bytes());
        }
        for entry in corpus.log {
            Self::hash_entry(&mut hasher, entry);
        }
        Ok(format!("blake3:{}", hasher.finalize().to_hex()))
    }
}

/// Persisted on-disk Raft state surviving a simulated node crash.
#[derive(Clone, Debug)]
struct DurableStore {
    term: u64,
    voted_for: Option<String>,
    log: Vec<ReplicatedEntry>,
    commit_index: u64,
    snapshot: Option<ReplicaSnapshot>,
}

impl DurableStore {
    fn empty() -> Self {
        Self {
            term: 0,
            voted_for: None,
            log: Vec::new(),
            commit_index: INITIAL_COMMIT_INDEX,
            snapshot: None,
        }
    }
}

/// One simulated cluster node pairing `molten-raft-core` with `MergeTrainState`.
#[derive(Clone, Debug)]
struct DstNode {
    node_id: String,
    profile: ReplicaProfile,
    membership: StaticMembership,
    durable: DurableStore,
    state: ReplicaState,
    crashed: bool,
    election_deadline: u64,
    heartbeat_deadline: u64,
    clock_skew_ticks: u64,
    merge_train: MergeTrainState,
    landed_prs: BTreeSet<u64>,
    ejected_prs: BTreeSet<u64>,
    dequeued_prs: BTreeSet<u64>,
    admitted_prs: BTreeSet<u64>,
    max_prs_landed_seen: u64,
    max_batch_seq_seen: u64,
    restart_generation: u64,
}

#[derive(Clone, Debug)]
struct ScheduledEnvelope {
    deliver_tick: u64,
    seq: u64,
    envelope: ReplicaMessageEnvelope,
}

/// Full deterministic Raft + Merge-Train cluster state.
struct DstCluster {
    config: RaftDstConfig,
    rng: SimRng,
    command_schema_ref: String,
    nodes: BTreeMap<String, DstNode>,
    /// Directed blocked links `(from, to)` modeling symmetric AND asymmetric partitions.
    blocked_links: BTreeSet<(String, String)>,
    /// Replicated command payload content-addressed store (`command_ref -> MergeTrainCommand`).
    command_store: BTreeMap<String, MergeTrainCommand>,
    in_flight: Vec<ScheduledEnvelope>,
    next_envelope_seq: u64,
    next_proposal_seq: u64,
    next_pr_number: u64,
    logical_time_ms: u64,
    tick: u64,
    /// Election Safety oracle: `term -> leader_node_id`.
    leaders_by_term: BTreeMap<u64, String>,
    /// Leader Completeness oracle: `index -> (term, command_ref)` for every committed entry.
    committed_history: BTreeMap<u64, (u64, String)>,
    /// Cluster-wide unique landed PRs for double-landing detection.
    cluster_landed_prs: BTreeSet<u64>,
    invariants_checked: u64,
    packets_sent: u64,
    packets_delivered: u64,
    packets_dropped: u64,
    packets_duplicated: u64,
    partitions_injected: u64,
    crashes_injected: u64,
    restarts_completed: u64,
}

fn fresh_merge_train() -> Result<MergeTrainState, String> {
    let policy = MergeTrainPolicy {
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_batch_size: 3,
        batch_wait_ms: 10_000,
        idle_fast_flush_ms: Some(1_000),
        ..MergeTrainPolicy::default()
    };
    MergeTrainState::with_base(DST_REPO, DST_TARGET_BRANCH, DST_INITIAL_BASE_SHA, policy)
        .map_err(|err| format!("failed to construct initial MergeTrainState: {err:?}"))
}

fn build_profile(service_generation: u64) -> ReplicaProfile {
    let r = |tag: &str| DstRaftIdentity::blake3_ref("kiln.dst.profile.v1", &[tag.as_bytes()]);
    ReplicaProfile {
        profile_ref: r("profile"),
        group_binding_ref: r(DST_GROUP_LABEL),
        service_generation,
        protocol_ref: r("protocol"),
        durable_log_ref: r("durable-log"),
        snapshot_store_ref: r("snapshot-store"),
        timer_profile_ref: r("timer-profile"),
        entropy_profile_ref: r("entropy-profile"),
        placement_ref: r("placement"),
        fencing_ref: r("fencing"),
        fencing_epoch: DST_FENCING_EPOCH,
        supervision_ref: r("supervision"),
        resource_profile_ref: r("resource-profile"),
        heartbeat_ticks: 2,
        election_min_ticks: 5,
        election_max_ticks: 10,
        max_log_entries: MAX_REPLICA_LOG_ENTRIES,
        snapshot_threshold_entries: MAX_REPLICA_LOG_ENTRIES / 2,
        request_retention_entries: 128,
        max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
        max_effects_per_step: DST_EFFECT_LIMIT,
    }
}

fn election_ticks_for(profile: &ReplicaProfile, timer_ref: &str, skew_ticks: u64) -> u64 {
    let span = profile
        .election_max_ticks
        .saturating_sub(profile.election_min_ticks)
        .saturating_add(1);
    let digest = blake3::hash(timer_ref.as_bytes());
    let raw = digest
        .as_bytes()
        .first_chunk::<8>()
        .map_or(0_u64, |bytes| u64::from_le_bytes(*bytes));
    profile
        .election_min_ticks
        .saturating_add(raw.checked_rem(span).unwrap_or(0))
        .saturating_add(skew_ticks)
}

fn encode_command_ref(cmd: &MergeTrainCommand) -> Result<String, String> {
    let bytes =
        serde_json::to_vec(cmd).map_err(|err| format!("serialize command failed: {err}"))?;
    Ok(DstRaftIdentity::blake3_ref(
        DST_COMMAND_SCHEMA_LABEL,
        &[&bytes],
    ))
}

impl DstNode {
    fn apply_merge_train_command(
        &mut self,
        cmd: &MergeTrainCommand,
        seed: u64,
        tick: u64,
    ) -> Result<Vec<u64>, RaftDstViolation> {
        let mut newly_landed = Vec::new();
        let outcome = match self.merge_train.apply(cmd.clone()) {
            Ok(outcome) => outcome,
            // Domain rejections (e.g., stale CI result after failover, duplicate enqueue,
            // pause when already paused) are expected fail-closed state machine outcomes
            // and leave MergeTrainState atomically unchanged.
            Err(_) => return Ok(newly_landed),
        };

        if let MergeTrainCommand::Enqueue { pr_number, .. } = cmd {
            self.admitted_prs.insert(*pr_number);
        }
        if let MergeTrainCommand::Dequeue { pr_number, .. } = cmd {
            self.dequeued_prs.insert(*pr_number);
        }

        for effect in outcome.effects {
            match effect {
                MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, .. } => {
                    for pr in pr_numbers {
                        if !self.landed_prs.insert(pr) {
                            return Err(RaftDstViolation {
                                seed,
                                tick,
                                kind: RaftDstViolationKind::MergeTrainDoubleLanding,
                                detail: format!("node {} double-landed PR #{pr}", self.node_id),
                            });
                        }
                        newly_landed.push(pr);
                    }
                }
                MergeTrainEffect::EjectCulprit { pr_number, .. } => {
                    self.ejected_prs.insert(pr_number);
                }
                MergeTrainEffect::KickbackConflict { pr_number, .. } => {
                    self.ejected_prs.insert(pr_number);
                }
                MergeTrainEffect::CommentPosition { .. }
                | MergeTrainEffect::RemoveMergeTrainLabel { .. }
                | MergeTrainEffect::RunBatchCi { .. }
                | MergeTrainEffect::CancelBatchCi { .. }
                | MergeTrainEffect::RunMechanicalRegenerators { .. } => {}
            }
        }

        if self.merge_train.metrics.landed_total < self.max_prs_landed_seen {
            return Err(RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::MergeTrainNonMonotonicCounters,
                detail: format!(
                    "node {} prs_landed regressed: {} < {}",
                    self.node_id, self.merge_train.metrics.landed_total, self.max_prs_landed_seen
                ),
            });
        }
        self.max_prs_landed_seen = self.merge_train.metrics.landed_total;

        if self.merge_train.next_batch_seq < self.max_batch_seq_seen {
            return Err(RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::MergeTrainNonMonotonicCounters,
                detail: format!(
                    "node {} next_batch_seq regressed: {} < {}",
                    self.node_id, self.merge_train.next_batch_seq, self.max_batch_seq_seen
                ),
            });
        }
        self.max_batch_seq_seen = self.merge_train.next_batch_seq;
        Ok(newly_landed)
    }

    fn verify_merge_train_local(&self, seed: u64, tick: u64) -> Result<(), RaftDstViolation> {
        let mut active_seen = BTreeSet::new();
        for entry in &self.merge_train.queued {
            if !active_seen.insert(entry.pr_number) {
                return Err(RaftDstViolation {
                    seed,
                    tick,
                    kind: RaftDstViolationKind::MergeTrainDuplicateActivePr,
                    detail: format!(
                        "node {} duplicate queued PR #{}",
                        self.node_id, entry.pr_number
                    ),
                });
            }
        }
        if let Some(batch) = &self.merge_train.active_batch {
            for entry in &batch.entries {
                if !active_seen.insert(entry.pr_number) {
                    return Err(RaftDstViolation {
                        seed,
                        tick,
                        kind: RaftDstViolationKind::MergeTrainDuplicateActivePr,
                        detail: format!(
                            "node {} PR #{} appears in both queued and active_batch",
                            self.node_id, entry.pr_number
                        ),
                    });
                }
            }
        }
        if let Some(bisect) = &self.merge_train.bisect {
            for entry in &bisect.deferred {
                active_seen.insert(entry.pr_number);
            }
            match &bisect.phase {
                kiln_review_core::merge_train::BisectPhase::ProbingLeft { left, right } => {
                    for e in left.iter().chain(right.iter()) {
                        active_seen.insert(e.pr_number);
                    }
                }
                kiln_review_core::merge_train::BisectPhase::ProbingRight { right } => {
                    for e in right {
                        active_seen.insert(e.pr_number);
                    }
                }
                kiln_review_core::merge_train::BisectPhase::PairProbeFirst { first, second } => {
                    active_seen.insert(first.pr_number);
                    active_seen.insert(second.pr_number);
                }
                kiln_review_core::merge_train::BisectPhase::PairProbeSecond {
                    first,
                    second,
                    ..
                } => {
                    active_seen.insert(first.pr_number);
                    active_seen.insert(second.pr_number);
                }
            }
        }

        // Every admitted PR must be accounted for in active | landed | ejected | dequeued.
        for &pr in &self.admitted_prs {
            let accounted = active_seen.contains(&pr)
                || self.landed_prs.contains(&pr)
                || self.ejected_prs.contains(&pr)
                || self.dequeued_prs.contains(&pr);
            if !accounted {
                return Err(RaftDstViolation {
                    seed,
                    tick,
                    kind: RaftDstViolationKind::MergeTrainLostAdmittedItem,
                    detail: format!(
                        "node {} lost admitted PR #{pr} (not queued, active, bisecting, landed, ejected, or dequeued)",
                        self.node_id
                    ),
                });
            }
        }
        Ok(())
    }
}

impl DstCluster {
    fn new(config: RaftDstConfig) -> Result<Self, RaftDstViolation> {
        let mut rng = SimRng::new(config.seed);
        let voter_total = usize::try_from(config.voter_count.voters()).unwrap_or(3);
        let voters: Vec<String> = (1..=voter_total).map(|i| format!("node-{i}")).collect();
        let membership_ref =
            DstRaftIdentity::blake3_ref("kiln.dst.membership.v1", &[voters.join(",").as_bytes()]);
        let binding = MembershipBinding {
            membership_ref: &membership_ref,
            config_epoch: DST_CONFIG_EPOCH,
            voter_count: config.voter_count,
        };
        let profile = build_profile(1);
        validate_profile(&profile, config.voter_count).map_err(|err| RaftDstViolation {
            seed: config.seed,
            tick: 0,
            kind: RaftDstViolationKind::RaftEngineError,
            detail: format!("validate_profile failed: {err}"),
        })?;

        let mut nodes = BTreeMap::new();
        for node_id in &voters {
            let membership = validate_membership(
                node_id,
                StaticMembership {
                    membership_ref: membership_ref.clone(),
                    config_epoch: DST_CONFIG_EPOCH,
                    voters: voters.clone(),
                },
                &binding,
            )
            .map_err(|err| RaftDstViolation {
                seed: config.seed,
                tick: 0,
                kind: RaftDstViolationKind::RaftEngineError,
                detail: format!("validate_membership failed for {node_id}: {err}"),
            })?;

            let state = initial_state(
                node_id.clone(),
                membership.clone(),
                profile.clone(),
                &DstRaftIdentity,
            )
            .map_err(|err| RaftDstViolation {
                seed: config.seed,
                tick: 0,
                kind: RaftDstViolationKind::RaftEngineError,
                detail: format!("initial_state failed for {node_id}: {err}"),
            })?;

            let init_effs = initial_effects(&state).map_err(|err| RaftDstViolation {
                seed: config.seed,
                tick: 0,
                kind: RaftDstViolationKind::RaftEngineError,
                detail: format!("initial_effects failed for {node_id}: {err}"),
            })?;

            let mut durable = DurableStore::empty();
            for eff in init_effs {
                if let ReplicaEffect::PersistHardState {
                    term, voted_for, ..
                } = eff
                {
                    durable.term = term;
                    durable.voted_for = voted_for;
                }
            }

            let skew = if config.faults.max_clock_skew_ticks > 0 {
                rng.next_range_u64(0, config.faults.max_clock_skew_ticks)
            } else {
                0
            };
            let election_deadline =
                election_ticks_for(&profile, &state.active_election_timer_ref, skew);
            let merge_train = fresh_merge_train().map_err(|detail| RaftDstViolation {
                seed: config.seed,
                tick: 0,
                kind: RaftDstViolationKind::RaftEngineError,
                detail,
            })?;

            nodes.insert(
                node_id.clone(),
                DstNode {
                    node_id: node_id.clone(),
                    profile: profile.clone(),
                    membership,
                    durable,
                    state,
                    crashed: false,
                    election_deadline,
                    heartbeat_deadline: 0,
                    clock_skew_ticks: skew,
                    merge_train,
                    landed_prs: BTreeSet::new(),
                    ejected_prs: BTreeSet::new(),
                    dequeued_prs: BTreeSet::new(),
                    admitted_prs: BTreeSet::new(),
                    max_prs_landed_seen: 0,
                    max_batch_seq_seen: 0,
                    restart_generation: 1,
                },
            );
        }

        let command_schema_ref = DstRaftIdentity::blake3_ref(
            "kiln.dst.schema.v1",
            &[DST_COMMAND_SCHEMA_LABEL.as_bytes()],
        );

        Ok(Self {
            config,
            rng,
            command_schema_ref,
            nodes,
            blocked_links: BTreeSet::new(),
            command_store: BTreeMap::new(),
            in_flight: Vec::new(),
            next_envelope_seq: 1,
            next_proposal_seq: 1,
            next_pr_number: 1,
            logical_time_ms: 1_700_000_000_000,
            tick: 0,
            leaders_by_term: BTreeMap::new(),
            committed_history: BTreeMap::new(),
            cluster_landed_prs: BTreeSet::new(),
            invariants_checked: 0,
            packets_sent: 0,
            packets_delivered: 0,
            packets_dropped: 0,
            packets_duplicated: 0,
            partitions_injected: 0,
            crashes_injected: 0,
            restarts_completed: 0,
        })
    }

    fn run(mut self) -> Result<RaftDstReport, RaftDstViolation> {
        self.check_all_invariants()?;

        for step in 1..=self.config.ticks {
            self.tick = step;
            self.logical_time_ms = self.logical_time_ms.saturating_add(1_500);

            // 1. Inject network partition / heal or crash / restart faults.
            // Keep the final 25% of ticks fault-healed so the cluster can exercise
            // recovery convergence and landing progress after heavy chaos.
            let chaos_phase = step <= self.config.ticks.saturating_mul(3) / 4;
            if chaos_phase {
                self.maybe_inject_partition();
                self.maybe_inject_crash_or_restart()?;
            } else {
                self.blocked_links.clear();
                self.restart_all_crashed_nodes()?;
            }

            // 2. Deliver packets scheduled for this tick in deterministic order.
            self.deliver_due_packets()?;

            // 3. Fire election & heartbeat timers in randomized per-tick node order.
            self.drive_node_timers()?;

            // 4. Propose real MergeTrainCommand operations against a live leader
            //    (and occasionally against a partitioned stale leader to test split-brain safety).
            self.maybe_propose_merge_train_command()?;

            // 5. Continuously assert all Raft + Merge-Train safety invariants.
            self.check_all_invariants()?;
        }

        let highest_term = self
            .nodes
            .values()
            .map(|n| n.state.current_term)
            .max()
            .unwrap_or(0);
        let prs_admitted = self
            .nodes
            .values()
            .map(|n| n.admitted_prs.len())
            .max()
            .unwrap_or(0);
        let prs_ejected = self
            .nodes
            .values()
            .map(|n| n.ejected_prs.len())
            .max()
            .unwrap_or(0);
        let prs_dequeued = self
            .nodes
            .values()
            .map(|n| n.dequeued_prs.len())
            .max()
            .unwrap_or(0);

        let final_digest_hex = self.compute_digest_hex();

        Ok(RaftDstReport {
            seed: self.config.seed,
            voter_count: self.config.voter_count.voters(),
            ticks_executed: self.config.ticks,
            invariants_checked: self.invariants_checked,
            highest_term,
            distinct_leader_terms: self.leaders_by_term.len(),
            committed_entries: self.committed_history.len(),
            prs_admitted,
            prs_landed: self.cluster_landed_prs.len(),
            prs_ejected,
            prs_dequeued,
            packets_sent: self.packets_sent,
            packets_delivered: self.packets_delivered,
            packets_dropped: self.packets_dropped,
            packets_duplicated: self.packets_duplicated,
            partitions_injected: self.partitions_injected,
            crashes_injected: self.crashes_injected,
            restarts_completed: self.restarts_completed,
            final_digest_hex,
        })
    }

    fn maybe_inject_partition(&mut self) {
        let faults = self.config.faults;
        if faults.partition_toggle_num == 0
            || !self
                .rng
                .chance(faults.partition_toggle_num, faults.partition_toggle_den)
        {
            return;
        }
        if !self.blocked_links.is_empty() && self.rng.chance(1, 2) {
            self.blocked_links.clear();
            return;
        }
        let ids: Vec<String> = self.nodes.keys().cloned().collect();
        if ids.len() < 3 {
            return;
        }
        let mode = self.rng.next_usize(3);
        self.blocked_links.clear();
        match mode {
            // Mode 0: Symmetric leader isolation (split-brain test).
            0 => {
                let target = self
                    .nodes
                    .values()
                    .find(|n| !n.crashed && n.state.role == ReplicaRole::Leader)
                    .map(|n| n.node_id.clone())
                    .or_else(|| ids.get(self.rng.next_usize(ids.len())).cloned());
                if let Some(isolated) = target {
                    for peer in &ids {
                        if peer != &isolated {
                            self.blocked_links.insert((isolated.clone(), peer.clone()));
                            self.blocked_links.insert((peer.clone(), isolated.clone()));
                        }
                    }
                    self.partitions_injected = self.partitions_injected.saturating_add(1);
                }
            }
            // Mode 1: Asymmetric partition (one node can send but not receive from one peer).
            1 => {
                let a = self.rng.next_usize(ids.len());
                let mut b = self.rng.next_usize(ids.len());
                if b == a {
                    b = (a.saturating_add(1)) % ids.len();
                }
                if let (Some(from), Some(to)) = (ids.get(a), ids.get(b)) {
                    self.blocked_links.insert((from.clone(), to.clone()));
                    self.partitions_injected = self.partitions_injected.saturating_add(1);
                }
            }
            // Mode 2: Majority vs minority symmetric split.
            _ => {
                let minority_size = ids.len() / 2;
                let minority: BTreeSet<&String> = ids.iter().take(minority_size).collect();
                for a in &ids {
                    for b in &ids {
                        if a != b && minority.contains(a) != minority.contains(b) {
                            self.blocked_links.insert((a.clone(), b.clone()));
                        }
                    }
                }
                self.partitions_injected = self.partitions_injected.saturating_add(1);
            }
        }
    }

    fn maybe_inject_crash_or_restart(&mut self) -> Result<(), RaftDstViolation> {
        let faults = self.config.faults;
        if faults.crash_restart_num == 0
            || !self
                .rng
                .chance(faults.crash_restart_num, faults.crash_restart_den)
        {
            return Ok(());
        }
        let ids: Vec<String> = self.nodes.keys().cloned().collect();
        let Some(target_id) = ids.get(self.rng.next_usize(ids.len())).cloned() else {
            return Ok(());
        };
        let crashed_count = self.nodes.values().filter(|n| n.crashed).count();
        let max_crashed = ids.len().saturating_sub(1) / 2;
        let is_crashed = self.nodes.get(&target_id).is_some_and(|n| n.crashed);

        if is_crashed {
            self.restart_node(&target_id)?;
        } else if crashed_count < max_crashed
            && let Some(node) = self.nodes.get_mut(&target_id)
        {
            node.crashed = true;
            self.crashes_injected = self.crashes_injected.saturating_add(1);
        }
        Ok(())
    }

    fn restart_all_crashed_nodes(&mut self) -> Result<(), RaftDstViolation> {
        let crashed_ids: Vec<String> = self
            .nodes
            .values()
            .filter(|n| n.crashed)
            .map(|n| n.node_id.clone())
            .collect();
        for id in crashed_ids {
            self.restart_node(&id)?;
        }
        Ok(())
    }

    /// Reconstruct a crashed node SOLELY from its persisted [`DurableStore`],
    /// validating the recovered `ReplicaState` through `molten-raft-core` and
    /// replaying committed log entries into a fresh `MergeTrainState`.
    fn restart_node(&mut self, node_id: &str) -> Result<(), RaftDstViolation> {
        let seed = self.config.seed;
        let tick = self.tick;
        let Some(node) = self.nodes.get_mut(node_id) else {
            return Ok(());
        };
        if !node.crashed {
            return Ok(());
        }

        node.restart_generation = node.restart_generation.saturating_add(1);
        let profile = build_profile(node.restart_generation);
        let timer_ref = DstRaftIdentity
            .election_timer_ref(&ElectionTimer {
                group_binding_ref: &profile.group_binding_ref,
                node_id: &node.node_id,
                service_generation: profile.service_generation,
                term: node.durable.term,
                sequence: INITIAL_ELECTION_TIMER_SEQUENCE,
            })
            .map_err(|err| RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::RaftEngineError,
                detail: format!("election_timer_ref on restart failed: {err}"),
            })?;

        // Reconstruct MergeTrainState from scratch using ONLY committed durable log entries.
        let mut replayed_train = fresh_merge_train().map_err(|detail| RaftDstViolation {
            seed,
            tick,
            kind: RaftDstViolationKind::RaftEngineError,
            detail,
        })?;
        let mut landed_prs = BTreeSet::new();
        let mut ejected_prs = BTreeSet::new();
        let mut dequeued_prs = BTreeSet::new();
        let mut admitted_prs = BTreeSet::new();
        let mut completed_requests = BTreeMap::new();

        for entry in &node.durable.log {
            if entry.index > node.durable.commit_index {
                break;
            }
            if !entry.is_leader_noop() {
                completed_requests.insert(entry.request_ref.clone(), entry.index);
                if let Some(cmd) = self.command_store.get(&entry.command_ref)
                    && let Ok(outcome) = replayed_train.apply(cmd.clone())
                {
                    if let MergeTrainCommand::Enqueue { pr_number, .. } = cmd {
                        admitted_prs.insert(*pr_number);
                    }
                    if let MergeTrainCommand::Dequeue { pr_number, .. } = cmd {
                        dequeued_prs.insert(*pr_number);
                    }
                    for effect in outcome.effects {
                        match effect {
                            MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, .. } => {
                                for pr in pr_numbers {
                                    if !landed_prs.insert(pr) {
                                        return Err(RaftDstViolation {
                                            seed,
                                            tick,
                                            kind: RaftDstViolationKind::MergeTrainDoubleLanding,
                                            detail: format!(
                                                "node {} double-landed PR #{pr} during crash replay",
                                                node.node_id
                                            ),
                                        });
                                    }
                                }
                            }
                            MergeTrainEffect::EjectCulprit { pr_number, .. }
                            | MergeTrainEffect::KickbackConflict { pr_number, .. } => {
                                ejected_prs.insert(pr_number);
                            }
                            MergeTrainEffect::CommentPosition { .. }
                            | MergeTrainEffect::RemoveMergeTrainLabel { .. }
                            | MergeTrainEffect::RunBatchCi { .. }
                            | MergeTrainEffect::CancelBatchCi { .. }
                            | MergeTrainEffect::RunMechanicalRegenerators { .. } => {}
                        }
                    }
                }
            }
        }

        let floor = node
            .durable
            .commit_index
            .saturating_sub(profile.request_retention_entries);
        completed_requests.retain(|_, idx| *idx > floor);

        let recovered_state = ReplicaState {
            profile: profile.clone(),
            node_id: node.node_id.clone(),
            membership: node.membership.clone(),
            member_role: molten_raft_core::model::MemberRole::Voter,
            learners: BTreeMap::new(),
            role: ReplicaRole::Follower,
            lifecycle: ReplicaLifecycle::Running,
            rejoin: ReplicaRejoin::Voter,
            current_term: node.durable.term,
            election_timer_sequence: INITIAL_ELECTION_TIMER_SEQUENCE,
            active_election_timer_ref: timer_ref.clone(),
            voted_for: node.durable.voted_for.clone(),
            leader_id: None,
            log: node.durable.log.clone(),
            commit_index: node.durable.commit_index,
            last_applied: node.durable.commit_index,
            snapshot: node.durable.snapshot.clone(),
            completed_requests,
            pending_reads: BTreeMap::new(),
            votes_received: BTreeSet::new(),
            next_index: BTreeMap::new(),
            match_index: BTreeMap::new(),
            quorum_confirmed_term: None,
            quorum_contact: None,
            is_leader_contact_fresh: false,
            pre_vote: None,
        };

        validate_recovered_replica_state(&recovered_state, &DstRaftIdentity).map_err(|err| {
            RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::RaftEngineError,
                detail: format!(
                    "validate_recovered_replica_state rejected restarted {}: {err}",
                    node.node_id
                ),
            }
        })?;

        if replayed_train.metrics.landed_total < node.max_prs_landed_seen {
            return Err(RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::MergeTrainNonMonotonicCounters,
                detail: format!(
                    "restarted node {} prs_landed regressed: {} < {}",
                    node.node_id, replayed_train.metrics.landed_total, node.max_prs_landed_seen
                ),
            });
        }
        node.max_prs_landed_seen = replayed_train.metrics.landed_total;
        if replayed_train.next_batch_seq < node.max_batch_seq_seen {
            return Err(RaftDstViolation {
                seed,
                tick,
                kind: RaftDstViolationKind::MergeTrainNonMonotonicCounters,
                detail: format!(
                    "restarted node {} next_batch_seq regressed: {} < {}",
                    node.node_id, replayed_train.next_batch_seq, node.max_batch_seq_seen
                ),
            });
        }
        node.max_batch_seq_seen = replayed_train.next_batch_seq;

        node.profile = profile.clone();
        node.state = recovered_state;
        node.merge_train = replayed_train;
        node.landed_prs = landed_prs;
        node.ejected_prs = ejected_prs;
        node.dequeued_prs = dequeued_prs;
        node.admitted_prs = admitted_prs;
        node.crashed = false;
        node.election_deadline = self.tick.saturating_add(election_ticks_for(
            &profile,
            &timer_ref,
            node.clock_skew_ticks,
        ));
        node.heartbeat_deadline = 0;
        self.restarts_completed = self.restarts_completed.saturating_add(1);
        Ok(())
    }

    fn deliver_due_packets(&mut self) -> Result<(), RaftDstViolation> {
        let current_tick = self.tick;
        let mut due = Vec::new();
        let mut remaining = Vec::new();
        for item in self.in_flight.drain(..) {
            if item.deliver_tick <= current_tick {
                due.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.in_flight = remaining;

        // Deterministic delivery order (already randomized via delivery jitter).
        due.sort_by_key(|item| (item.deliver_tick, item.seq));

        for item in due {
            let from = item.envelope.from.clone();
            let to = item.envelope.to.clone();
            if self.blocked_links.contains(&(from, to.clone())) {
                self.packets_dropped = self.packets_dropped.saturating_add(1);
                continue;
            }
            if self.nodes.get(&to).is_none_or(|n| n.crashed) {
                self.packets_dropped = self.packets_dropped.saturating_add(1);
                continue;
            }
            self.packets_delivered = self.packets_delivered.saturating_add(1);
            let _ = self.step_node(
                &to,
                ReplicaEvent::Message {
                    envelope: item.envelope,
                },
            )?;
        }
        Ok(())
    }

    fn drive_node_timers(&mut self) -> Result<(), RaftDstViolation> {
        let mut ids: Vec<String> = self.nodes.keys().cloned().collect();
        // Fisher-Yates shuffle with deterministic SimRng so simultaneous elections race fairly.
        let mut i = ids.len();
        while i > 1 {
            i = i.saturating_sub(1);
            let j = self.rng.next_usize(i.saturating_add(1));
            ids.swap(i, j);
        }

        for id in ids {
            let event = {
                let Some(node) = self.nodes.get(&id) else {
                    continue;
                };
                if node.crashed || node.state.lifecycle != ReplicaLifecycle::Running {
                    continue;
                }
                if node.state.role == ReplicaRole::Leader {
                    if self.tick >= node.heartbeat_deadline {
                        Some(ReplicaEvent::HeartbeatTimeout)
                    } else {
                        None
                    }
                } else if self.tick >= node.election_deadline {
                    Some(ReplicaEvent::ElectionTimeout {
                        timer_ref: node.state.active_election_timer_ref.clone(),
                    })
                } else {
                    None
                }
            };
            if let Some(ev) = event {
                let _ = self.step_node(&id, ev)?;
            }
        }
        Ok(())
    }

    fn maybe_propose_merge_train_command(&mut self) -> Result<(), RaftDstViolation> {
        // Pick a live leader if one exists (including a partitioned old leader to test
        // that uncommitted split-brain proposals never corrupt committed state).
        let leader_id = self
            .nodes
            .values()
            .filter(|n| !n.crashed && n.state.role == ReplicaRole::Leader)
            .max_by_key(|n| n.state.current_term)
            .map(|n| n.node_id.clone());
        let Some(leader_id) = leader_id else {
            return Ok(());
        };

        let Some(leader) = self.nodes.get(&leader_id) else {
            return Ok(());
        };
        // Wait for the leader's current-term no-op to commit before issuing client writes,
        // or occasionally propose while cut off to exercise quorum refusal paths.
        if is_cut_off_leader(&leader.state) && !self.rng.chance(1, 5) {
            return Ok(());
        }
        if leader.state.log.len() >= leader.profile.max_log_entries.saturating_sub(8) {
            return Ok(());
        }

        let cmd = self.choose_merge_train_command(&leader_id);
        let command_ref = encode_command_ref(&cmd).map_err(|detail| RaftDstViolation {
            seed: self.config.seed,
            tick: self.tick,
            kind: RaftDstViolationKind::RaftEngineError,
            detail,
        })?;
        self.command_store.entry(command_ref.clone()).or_insert(cmd);

        let seq = self.next_proposal_seq;
        self.next_proposal_seq = self.next_proposal_seq.saturating_add(1);
        let request_ref = DstRaftIdentity::blake3_ref(
            "kiln.dst.request.v1",
            &[
                leader_id.as_bytes(),
                &seq.to_le_bytes(),
                command_ref.as_bytes(),
            ],
        );

        let _ = self.step_node(
            &leader_id,
            ReplicaEvent::Propose {
                request_ref,
                command_ref,
                command_schema_ref: self.command_schema_ref.clone(),
            },
        )?;
        Ok(())
    }

    fn choose_merge_train_command(&mut self, leader_id: &str) -> MergeTrainCommand {
        let Some(leader) = self.nodes.get(leader_id) else {
            return MergeTrainCommand::Tick {
                now_ms: self.logical_time_ms,
            };
        };

        // If an active batch is running CI, resolve it deterministically (80% pass, 20% fail -> triggers real bisection!).
        if let Some(batch) = &leader.merge_train.active_batch {
            let batch_id = batch.batch_id.clone();
            let tested_base_sha = batch.base_sha.clone();
            if self.rng.chance(4, 5) {
                let landed_sha = format!("{:040x}", self.next_proposal_seq.saturating_add(100));
                return MergeTrainCommand::RecordBatchCiResult(BatchCiResult::Passed {
                    batch_id,
                    tested_base_sha,
                    landed_sha,
                    completed_at_ms: self.logical_time_ms,
                    conflict_iterations: 0,
                });
            }
            return MergeTrainCommand::RecordBatchCiResult(BatchCiResult::Failed {
                batch_id,
                tested_base_sha,
                reason: Some(String::from("simulated deterministic CI failure")),
                completed_at_ms: self.logical_time_ms,
            });
        }

        // If paused, resume promptly.
        if leader.merge_train.paused && self.rng.chance(2, 3) {
            return MergeTrainCommand::Resume {
                actor: String::from("dst-operator"),
                at_ms: self.logical_time_ms,
            };
        }

        let queued_len = leader.merge_train.queued.len();
        let choice = self.rng.next_usize(10);
        if queued_len == 0 || choice < 5 {
            let pr = self.next_pr_number;
            self.next_pr_number = self.next_pr_number.saturating_add(1);
            let head_sha = format!("{:040x}", pr.saturating_mul(0x1_0001));
            MergeTrainCommand::Enqueue {
                pr_number: pr,
                repository: String::from(DST_REPO),
                target_branch: String::from(DST_TARGET_BRANCH),
                head_sha,
                change_id: Some(format!("chg-{pr}")),
                author: format!("worker-{}", (pr % 4).saturating_add(1)),
                reviewed: true,
                last_green_ms: Some(self.logical_time_ms),
                enqueued_at_ms: self.logical_time_ms,
            }
        } else if choice < 8 {
            MergeTrainCommand::FlushBatch {
                actor: String::from("dst-scheduler"),
                at_ms: self.logical_time_ms,
            }
        } else if choice == 8 {
            if let Some(first) = leader.merge_train.queued.first() {
                MergeTrainCommand::Dequeue {
                    pr_number: first.pr_number,
                    actor: String::from("dst-operator"),
                    reason: String::from("simulated operator cancel"),
                }
            } else {
                MergeTrainCommand::Tick {
                    now_ms: self.logical_time_ms,
                }
            }
        } else {
            MergeTrainCommand::Pause {
                actor: String::from("dst-operator"),
                reason: String::from("simulated maintenance pause"),
                at_ms: self.logical_time_ms,
            }
        }
    }

    fn step_node(
        &mut self,
        node_id: &str,
        event: ReplicaEvent,
    ) -> Result<Vec<ProposalDisposition>, RaftDstViolation> {
        let seed = self.config.seed;
        let tick = self.tick;

        let transition = {
            let Some(node) = self.nodes.get(node_id) else {
                return Ok(Vec::new());
            };
            if node.crashed {
                return Ok(Vec::new());
            }
            match apply_replica_event(&node.state, event, &DstRaftIdentity) {
                Ok(t) => t,
                // Stale timers, stale messages, or proposals refused when not leader are
                // expected fail-closed Raft rejections under chaos.
                Err(_) => return Ok(Vec::new()),
            }
        };

        let mut outgoing = Vec::new();
        let mut committed_entries = Vec::new();
        let mut dispositions = Vec::new();

        {
            let Some(node) = self.nodes.get_mut(node_id) else {
                return Ok(Vec::new());
            };
            node.state = transition.next;

            for effect in transition.effects {
                match effect {
                    ReplicaEffect::PersistHardState {
                        term, voted_for, ..
                    } => {
                        node.durable.term = term;
                        node.durable.voted_for = voted_for;
                    }
                    ReplicaEffect::PersistEntries {
                        truncate_from,
                        entries,
                    } => {
                        if let Some(from_idx) = truncate_from {
                            node.durable.log.retain(|e| e.index < from_idx);
                        }
                        for entry in entries {
                            if let Some(slot) = node
                                .durable
                                .log
                                .iter_mut()
                                .find(|existing| existing.index == entry.index)
                            {
                                *slot = entry;
                            } else {
                                node.durable.log.push(entry);
                            }
                        }
                        node.durable.log.sort_by_key(|e| e.index);
                    }
                    ReplicaEffect::PersistCommit { through_index } => {
                        if through_index > node.durable.commit_index {
                            node.durable.commit_index = through_index;
                        }
                    }
                    ReplicaEffect::PersistSnapshot { snapshot, .. } => {
                        node.durable.snapshot = Some(snapshot);
                    }
                    ReplicaEffect::Send { envelope } => {
                        outgoing.push(envelope);
                    }
                    ReplicaEffect::ArmElectionTimer { timer_ref } => {
                        let ticks =
                            election_ticks_for(&node.profile, &timer_ref, node.clock_skew_ticks);
                        node.election_deadline = tick.saturating_add(ticks);
                    }
                    ReplicaEffect::ArmHeartbeatTimer => {
                        node.heartbeat_deadline = tick.saturating_add(node.profile.heartbeat_ticks);
                    }
                    ReplicaEffect::ApplyCommitted { entries } => {
                        committed_entries.extend(entries);
                    }
                    ReplicaEffect::ProposalOutcome { disposition, .. } => {
                        dispositions.push(disposition);
                    }
                    ReplicaEffect::FlushLog { .. }
                    | ReplicaEffect::PersistRebuildMarker { .. }
                    | ReplicaEffect::RestoreApplicationSnapshot { .. }
                    | ReplicaEffect::ReadOutcome { .. }
                    | ReplicaEffect::LifecycleChanged { .. } => {}
                }
            }
        }

        // Apply committed entries to the node's real MergeTrainState & record cluster oracle.
        if !committed_entries.is_empty() {
            for entry in &committed_entries {
                if let Some((prev_term, prev_cmd)) = self.committed_history.get(&entry.index) {
                    if *prev_term != entry.term || *prev_cmd != entry.command_ref {
                        return Err(RaftDstViolation {
                            seed,
                            tick,
                            kind: RaftDstViolationKind::LogMatching,
                            detail: format!(
                                "divergent committed entry at index {}: ({prev_term}, {prev_cmd}) vs ({}, {})",
                                entry.index, entry.term, entry.command_ref
                            ),
                        });
                    }
                } else {
                    self.committed_history
                        .insert(entry.index, (entry.term, entry.command_ref.clone()));
                }
            }

            let mut newly_landed = Vec::new();
            if let Some(node) = self.nodes.get_mut(node_id) {
                for entry in &committed_entries {
                    if !entry.is_leader_noop()
                        && let Some(cmd) = self.command_store.get(&entry.command_ref).cloned()
                    {
                        let landed = node.apply_merge_train_command(&cmd, seed, tick)?;
                        newly_landed.extend(landed);
                    }
                    if entry.index > node.state.last_applied {
                        node.state.last_applied = entry.index;
                    }
                }
                record_completed_requests(&mut node.state, &committed_entries);
            }
            for pr in newly_landed {
                self.cluster_landed_prs.insert(pr);
            }
        }

        // Enqueue outgoing messages with fault injection (drop, duplicate, out-of-order jitter).
        let faults = self.config.faults;
        for envelope in outgoing {
            self.packets_sent = self.packets_sent.saturating_add(1);
            let is_blocked = self
                .blocked_links
                .contains(&(envelope.from.clone(), envelope.to.clone()));
            if is_blocked
                || (faults.drop_num > 0 && self.rng.chance(faults.drop_num, faults.drop_den))
            {
                self.packets_dropped = self.packets_dropped.saturating_add(1);
                continue;
            }
            let delay = if faults.max_delivery_jitter_ticks > 0 {
                self.rng.next_range_u64(1, faults.max_delivery_jitter_ticks)
            } else {
                1
            };
            let seq = self.next_envelope_seq;
            self.next_envelope_seq = self.next_envelope_seq.saturating_add(1);
            self.in_flight.push(ScheduledEnvelope {
                deliver_tick: tick.saturating_add(delay),
                seq,
                envelope: envelope.clone(),
            });

            if faults.dup_num > 0 && self.rng.chance(faults.dup_num, faults.dup_den) {
                let dup_delay = delay.saturating_add(
                    self.rng
                        .next_range_u64(0, faults.max_delivery_jitter_ticks.max(1)),
                );
                let dup_seq = self.next_envelope_seq;
                self.next_envelope_seq = self.next_envelope_seq.saturating_add(1);
                self.in_flight.push(ScheduledEnvelope {
                    deliver_tick: tick.saturating_add(dup_delay),
                    seq: dup_seq,
                    envelope,
                });
                self.packets_duplicated = self.packets_duplicated.saturating_add(1);
            }
        }

        Ok(dispositions)
    }

    fn check_all_invariants(&mut self) -> Result<(), RaftDstViolation> {
        let seed = self.config.seed;
        let tick = self.tick;
        self.invariants_checked = self.invariants_checked.saturating_add(1);

        // 1. Election Safety: at most one leader per term across the entire run.
        for node in self.nodes.values() {
            if !node.crashed && node.state.role == ReplicaRole::Leader {
                let term = node.state.current_term;
                if let Some(existing) = self.leaders_by_term.get(&term) {
                    if existing != &node.node_id {
                        return Err(RaftDstViolation {
                            seed,
                            tick,
                            kind: RaftDstViolationKind::ElectionSafety,
                            detail: format!(
                                "term {term} has two leaders: {existing} and {}",
                                node.node_id
                            ),
                        });
                    }
                } else {
                    self.leaders_by_term.insert(term, node.node_id.clone());
                }
            }
        }

        // 2. Log Matching: if two logs contain an entry with the same index and term,
        //    then the logs are identical in all entries up through that index.
        let node_list: Vec<&DstNode> = self.nodes.values().collect();
        for (i, a) in node_list.iter().enumerate() {
            for b in node_list.get(i.saturating_add(1)..).unwrap_or(&[]) {
                verify_log_matching(
                    seed,
                    tick,
                    &a.node_id,
                    &a.state.log,
                    &b.node_id,
                    &b.state.log,
                )?;
            }
        }

        // 3. Leader Completeness: every entry ever committed at (index, term) must be present
        //    with matching term and command_ref in every active leader of term >= committed term.
        for node in self.nodes.values() {
            if !node.crashed && node.state.role == ReplicaRole::Leader {
                for (&idx, (committed_term, committed_cmd)) in &self.committed_history {
                    if node.state.current_term >= *committed_term {
                        let found = node.state.log.iter().find(|e| e.index == idx);
                        let matches = found.is_some_and(|e| {
                            e.term == *committed_term && e.command_ref == *committed_cmd
                        });
                        if !matches {
                            return Err(RaftDstViolation {
                                seed,
                                tick,
                                kind: RaftDstViolationKind::LeaderCompleteness,
                                detail: format!(
                                    "leader {} in term {} missing committed entry (index={idx}, term={committed_term})",
                                    node.node_id, node.state.current_term
                                ),
                            });
                        }
                    }
                }
            }
        }

        // 4. State Machine Safety: any two live replicas at the same last_applied hold
        //    identical MergeTrainState.
        for (i, a) in node_list.iter().enumerate() {
            if a.crashed {
                continue;
            }
            for b in node_list.get(i.saturating_add(1)..).unwrap_or(&[]) {
                if b.crashed {
                    continue;
                }
                if a.state.last_applied == b.state.last_applied && a.merge_train != b.merge_train {
                    return Err(RaftDstViolation {
                        seed,
                        tick,
                        kind: RaftDstViolationKind::StateMachineSafety,
                        detail: format!(
                            "nodes {} and {} diverged in MergeTrainState at last_applied={}",
                            a.node_id, b.node_id, a.state.last_applied
                        ),
                    });
                }
            }
        }

        // 5. Merge-Train local queue & landing consistency on every live node.
        for node in self.nodes.values() {
            if !node.crashed {
                node.verify_merge_train_local(seed, tick)?;
            }
        }

        Ok(())
    }

    fn compute_digest_hex(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.dst.raft_merge_train.digest.v1\0");
        hasher.update(&self.config.seed.to_le_bytes());
        hasher.update(&self.tick.to_le_bytes());
        for (id, node) in &self.nodes {
            hasher.update(id.as_bytes());
            hasher.update(&node.state.current_term.to_le_bytes());
            hasher.update(&node.state.commit_index.to_le_bytes());
            hasher.update(&node.state.last_applied.to_le_bytes());
            hasher.update(&node.merge_train.metrics.landed_total.to_le_bytes());
            hasher.update(&node.merge_train.next_batch_seq.to_le_bytes());
        }
        hasher.finalize().to_hex().to_string()
    }
}

fn verify_log_matching(
    seed: u64,
    tick: u64,
    node_a: &str,
    log_a: &[ReplicatedEntry],
    node_b: &str,
    log_b: &[ReplicatedEntry],
) -> Result<(), RaftDstViolation> {
    let map_b: BTreeMap<u64, &ReplicatedEntry> = log_b.iter().map(|e| (e.index, e)).collect();
    let mut highest_matching_index: Option<u64> = None;
    for entry_a in log_a {
        if let Some(entry_b) = map_b.get(&entry_a.index)
            && entry_a.term == entry_b.term
        {
            if entry_a.command_ref != entry_b.command_ref
                || entry_a.request_ref != entry_b.request_ref
            {
                return Err(RaftDstViolation {
                    seed,
                    tick,
                    kind: RaftDstViolationKind::LogMatching,
                    detail: format!(
                        "{node_a} and {node_b} disagree on payload at matching (index={}, term={})",
                        entry_a.index, entry_a.term
                    ),
                });
            }
            highest_matching_index = Some(entry_a.index);
        }
    }
    if let Some(match_idx) = highest_matching_index {
        for entry_a in log_a.iter().filter(|e| e.index <= match_idx) {
            let matches_b = map_b
                .get(&entry_a.index)
                .is_some_and(|entry_b| *entry_b == entry_a);
            if !matches_b {
                return Err(RaftDstViolation {
                    seed,
                    tick,
                    kind: RaftDstViolationKind::LogMatching,
                    detail: format!(
                        "{node_a} and {node_b} agree at index {match_idx} but diverge at earlier index {}",
                        entry_a.index
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Run one deterministic `molten-raft-core` + `kiln-review-core::merge_train` simulation.
pub fn run_raft_merge_train_dst(config: &RaftDstConfig) -> Result<RaftDstReport, RaftDstViolation> {
    let cluster = DstCluster::new(config.clone())?;
    cluster.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_seed_produces_byte_identical_raft_dst_report() -> Result<(), RaftDstViolation> {
        let cfg = RaftDstConfig::three_node(0x5EED_BEEF_0001, 140);
        let first = run_raft_merge_train_dst(&cfg)?;
        let second = run_raft_merge_train_dst(&cfg)?;
        assert_eq!(first, second);
        assert_eq!(first.ticks_executed, 140);
        assert_eq!(first.invariants_checked, 141);
        assert!(first.distinct_leader_terms >= 1);
        assert!(first.committed_entries >= 1);
        assert_eq!(first.final_digest_hex.len(), 64);
        Ok(())
    }

    #[test]
    fn hundred_plus_seeds_3_and_5_node_chaos_sweep_preserves_raft_and_merge_train_safety()
    -> Result<(), RaftDstViolation> {
        let mut total_committed = 0_usize;
        let mut total_landed = 0_usize;
        let mut total_ejected = 0_usize;
        let mut total_partitions = 0_u64;
        let mut total_crashes = 0_u64;
        let mut total_restarts = 0_u64;
        let mut total_drops = 0_u64;
        let mut total_dups = 0_u64;
        let mut max_term_seen = 0_u64;

        // 108 deterministic seeds: 72 x 3-node clusters + 36 x 5-node clusters.
        for idx in 1..=108_u64 {
            let seed = 0xD570_0000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
            let cfg = if idx % 3 == 0 {
                RaftDstConfig::five_node(seed, 56)
            } else {
                RaftDstConfig::three_node(seed, 56)
            };
            let report = run_raft_merge_train_dst(&cfg)?;
            total_committed = total_committed.saturating_add(report.committed_entries);
            total_landed = total_landed.saturating_add(report.prs_landed);
            total_ejected = total_ejected.saturating_add(report.prs_ejected);
            total_partitions = total_partitions.saturating_add(report.partitions_injected);
            total_crashes = total_crashes.saturating_add(report.crashes_injected);
            total_restarts = total_restarts.saturating_add(report.restarts_completed);
            total_drops = total_drops.saturating_add(report.packets_dropped);
            total_dups = total_dups.saturating_add(report.packets_duplicated);
            max_term_seen = max_term_seen.max(report.highest_term);
        }

        assert!(
            total_committed > 150,
            "expected real committed Raft entries, got {total_committed}"
        );
        assert!(
            total_landed > 15,
            "expected real MergeTrain landed PRs, got {total_landed}"
        );
        assert!(
            total_partitions > 30,
            "expected injected network partitions, got {total_partitions}"
        );
        assert!(
            total_crashes > 30,
            "expected injected node crashes, got {total_crashes}"
        );
        assert!(
            total_restarts >= total_crashes,
            "expected all crashed nodes to recover"
        );
        assert!(
            total_drops > 150,
            "expected dropped packets, got {total_drops}"
        );
        assert!(
            total_dups > 30,
            "expected duplicated packets, got {total_dups}"
        );
        assert!(
            max_term_seen >= 3,
            "expected leader failovers across multiple terms, got {max_term_seen}"
        );
        let _ = total_ejected;
        Ok(())
    }

    #[test]
    fn negative_oracles_catch_election_safety_log_matching_and_double_landing()
    -> Result<(), RaftDstViolation> {
        // 1. Election Safety negative oracle: two leaders in term 2.
        let mut cluster = DstCluster::new(RaftDstConfig::three_node(7, 10))?;
        if let Some(n1) = cluster.nodes.get_mut("node-1") {
            n1.state.role = ReplicaRole::Leader;
            n1.state.current_term = 2;
        }
        if let Some(n2) = cluster.nodes.get_mut("node-2") {
            n2.state.role = ReplicaRole::Leader;
            n2.state.current_term = 2;
        }
        let err = cluster.check_all_invariants().err();
        assert_eq!(
            err.map(|v| v.kind),
            Some(RaftDstViolationKind::ElectionSafety)
        );

        // 2. Log Matching negative oracle: agree at (index=2, term=2) but diverge at index=1.
        let schema = DstRaftIdentity::blake3_ref("schema", &[b"s"]);
        let entry_a1 = ReplicatedEntry {
            index: 1,
            term: 1,
            request_ref: DstRaftIdentity::blake3_ref("req", &[b"a1"]),
            command_ref: DstRaftIdentity::blake3_ref("cmd", &[b"a1"]),
            command_schema_ref: schema.clone(),
        };
        let entry_b1 = ReplicatedEntry {
            index: 1,
            term: 1,
            request_ref: DstRaftIdentity::blake3_ref("req", &[b"b1"]),
            command_ref: DstRaftIdentity::blake3_ref("cmd", &[b"b1"]),
            command_schema_ref: schema.clone(),
        };
        let shared_2 = ReplicatedEntry {
            index: 2,
            term: 2,
            request_ref: DstRaftIdentity::blake3_ref("req", &[b"s2"]),
            command_ref: DstRaftIdentity::blake3_ref("cmd", &[b"s2"]),
            command_schema_ref: schema,
        };
        let log_err = verify_log_matching(
            7,
            1,
            "node-1",
            &[entry_a1, shared_2.clone()],
            "node-2",
            &[entry_b1, shared_2],
        )
        .err();
        assert_eq!(
            log_err.map(|v| v.kind),
            Some(RaftDstViolationKind::LogMatching)
        );

        // 3. Merge-Train double-landing negative oracle: landing PR #42 twice fails closed.
        let mut cluster = DstCluster::new(RaftDstConfig::three_node(9, 10))?;
        if let Some(n1) = cluster.nodes.get_mut("node-1") {
            n1.landed_prs.insert(42);
            let enqueue = MergeTrainCommand::Enqueue {
                pr_number: 42,
                repository: String::from(DST_REPO),
                target_branch: String::from(DST_TARGET_BRANCH),
                head_sha: format!("{:040x}", 42_u64),
                change_id: None,
                author: String::from("worker-1"),
                reviewed: true,
                last_green_ms: Some(1_000),
                enqueued_at_ms: 1_000,
            };
            let _ = n1.apply_merge_train_command(&enqueue, 9, 1)?;
            let flush = MergeTrainCommand::FlushBatch {
                actor: String::from("op"),
                at_ms: 2_000,
            };
            let _ = n1.apply_merge_train_command(&flush, 9, 2)?;
            if let Some(batch) = n1.merge_train.active_batch.clone() {
                let pass = MergeTrainCommand::RecordBatchCiResult(BatchCiResult::Passed {
                    batch_id: batch.batch_id,
                    tested_base_sha: batch.base_sha,
                    landed_sha: format!("{:040x}", 99_u64),
                    completed_at_ms: 3_000,
                    conflict_iterations: 0,
                });
                let dbl_err = n1.apply_merge_train_command(&pass, 9, 3).err();
                assert_eq!(
                    dbl_err.map(|v| v.kind),
                    Some(RaftDstViolationKind::MergeTrainDoubleLanding)
                );
            }
        }
        Ok(())
    }
}
