use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::batch_id::BatchId;
use super::cairn_gate::CairnChangeAdmissionVerdict;
use super::commutativity::{CommutativityProof, TransformDerivationRef};
use super::conflict::ConflictLocation;
use super::vein_gate::{ProofCertVerificationBindings, VeinMergeTrainGateInput};

/// One admitted pull request waiting in or being tested by the merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEntry {
    pub pr_number: u64,
    pub repository: String,
    pub target_branch: String,
    pub head_sha: String,
    pub change_id: Option<String>,
    pub author: String,
    pub reviewed: bool,
    pub last_green_ms: u64,
    pub enqueued_at_ms: u64,
    #[serde(default)]
    pub touched_paths: Vec<String>,
    #[serde(default)]
    pub fifo_skips: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation: Option<TransformDerivationRef>,
}

/// One speculative CI batch (normal or bisection probe) bound to an exact `base_sha`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainBatch {
    pub batch_id: BatchId,
    pub repository: String,
    pub target_branch: String,
    pub base_sha: String,
    pub entries: Vec<MergeTrainEntry>,
    pub planned_at_ms: u64,
    pub is_bisect_probe: bool,
    pub conflict_iterations: u32,
    #[serde(default)]
    pub commutative_batch_verified: bool,
}

impl MergeTrainBatch {
    /// Returns the ordered PR numbers in this batch.
    #[must_use]
    pub fn pr_numbers(&self) -> Vec<u64> {
        self.entries.iter().map(|entry| entry.pr_number).collect()
    }
}

/// Current phase of binary-split culprit bisection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BisectPhase {
    /// Probing the left half `[0..mid]` of a failed batch of size >= 3.
    ProbingLeft {
        left: Vec<MergeTrainEntry>,
        right: Vec<MergeTrainEntry>,
    },
    /// Left half passed and landed; now probing the right half on the advanced base SHA.
    ProbingRight { right: Vec<MergeTrainEntry> },
    /// Probing `[first]` individually on `base_sha` after `[first, second]` failed together.
    PairProbeFirst {
        first: MergeTrainEntry,
        second: MergeTrainEntry,
    },
    /// `[first]` passed individually on `base_sha`; now probing `[second]` individually on
    /// the same `base_sha` to distinguish a standalone culprit from an interacting pair.
    PairProbeSecond {
        first: MergeTrainEntry,
        first_landed_sha: String,
        first_completed_at_ms: u64,
        first_conflict_iterations: u32,
        second: MergeTrainEntry,
    },
}

/// Active binary-split bisection state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BisectState {
    pub root_batch_id: BatchId,
    pub base_sha: String,
    pub phase: BisectPhase,
    pub deferred: Vec<MergeTrainEntry>,
}

/// Why a PR was ejected from the merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EjectionReason {
    /// Failed CI individually during batch or bisection execution.
    SingleCulprit,
    /// Passed individually alongside `partner_pr`, but failed when combined with it.
    InteractingPair { partner_pr: u64 },
    /// Encountered at least one non-mechanical conflict.
    LogicConflict,
    /// Exceeded `max_conflict_iterations` while applying mechanical regenerators.
    ConflictIterationLimitExceeded,
}

/// CI outcome for an in-flight batch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BatchCiResult {
    Passed {
        batch_id: BatchId,
        tested_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        #[serde(default)]
        conflict_iterations: u32,
    },
    Failed {
        batch_id: BatchId,
        tested_base_sha: String,
        #[serde(default)]
        reason: Option<String>,
        completed_at_ms: u64,
    },
}

/// Commands accepted by the merge train state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum MergeTrainCommand {
    Enqueue {
        pr_number: u64,
        repository: String,
        target_branch: String,
        head_sha: String,
        change_id: Option<String>,
        author: String,
        reviewed: bool,
        last_green_ms: Option<u64>,
        enqueued_at_ms: u64,
    },
    PrSynchronized {
        pr_number: u64,
        new_head_sha: String,
        observed_at_ms: u64,
    },
    Dequeue {
        pr_number: u64,
        actor: String,
        reason: String,
    },
    Pause {
        actor: String,
        reason: String,
        at_ms: u64,
    },
    Resume {
        actor: String,
        at_ms: u64,
    },
    Reorder {
        pr_number: u64,
        new_position: usize,
        actor: String,
        at_ms: u64,
    },
    TargetMoved {
        target_branch: String,
        new_base_sha: String,
        observed_at_ms: u64,
    },
    FlushBatch {
        actor: String,
        at_ms: u64,
    },
    Tick {
        now_ms: u64,
    },
    RecordBatchCiResult(BatchCiResult),
    ReportBatchConflicts {
        batch_id: BatchId,
        pr_number: u64,
        locations: Vec<ConflictLocation>,
        observed_at_ms: u64,
    },
    SetTouchedPaths {
        pr_number: u64,
        touched_paths: Vec<String>,
    },
    AttachDerivationRef {
        pr_number: u64,
        derivation: TransformDerivationRef,
    },
    RecordCommutativityProof {
        proof: CommutativityProof,
    },
    /// Enqueue a PR with proof-carrying Vein / Octet / Kamacite gate evidence that is
    /// evaluated fail-closed inside [`super::state::MergeTrainState::apply`].
    EnqueueWithVeinGate {
        pr_number: u64,
        repository: String,
        target_branch: String,
        head_sha: String,
        change_id: Option<String>,
        author: String,
        reviewed: bool,
        last_green_ms: Option<u64>,
        enqueued_at_ms: u64,
        vein_gate_input: VeinMergeTrainGateInput,
        #[serde(default)]
        vein_gate_bindings: ProofCertVerificationBindings,
    },
    /// Enqueue a PR with an explicit Cairn change validation admission verdict
    /// evaluated fail-closed inside [`super::state::MergeTrainState::apply`].
    EnqueueWithCairnGate {
        pr_number: u64,
        repository: String,
        target_branch: String,
        head_sha: String,
        change_id: Option<String>,
        author: String,
        reviewed: bool,
        last_green_ms: Option<u64>,
        enqueued_at_ms: u64,
        cairn_gate_verdict: CairnChangeAdmissionVerdict,
    },
}

/// Requested imperative-shell effects emitted by state transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeTrainEffect {
    CommentPosition {
        pr_number: u64,
        position: usize,
        queue_len: usize,
    },
    RemoveMergeTrainLabel {
        pr_number: u64,
        reason: String,
    },
    RunBatchCi {
        batch: MergeTrainBatch,
    },
    CancelBatchCi {
        batch_id: BatchId,
        reason: String,
    },
    FastForwardAndMarkMerged {
        target_branch: String,
        expected_base_sha: String,
        landed_sha: String,
        pr_numbers: Vec<u64>,
    },
    EjectCulprit {
        pr_number: u64,
        reason: EjectionReason,
        details: String,
    },
    RunMechanicalRegenerators {
        batch_id: BatchId,
        regenerator_ids: BTreeSet<String>,
        allowed_paths: Vec<String>,
    },
    KickbackConflict {
        pr_number: u64,
        locations: Vec<ConflictLocation>,
        details: String,
    },
}

/// Result returned by [`MergeTrainState::apply`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub effects: Vec<MergeTrainEffect>,
    pub queue_position: Option<usize>,
    pub planned_batch: Option<MergeTrainBatch>,
}
