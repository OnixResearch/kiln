use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::commutativity::CommutativityProof;
use super::error::MergeTrainError;
use super::events::{MergeTrainEvent, MergeTrainMetrics};
use super::policy::{MergeTrainPolicy, MergeTrainPolicySummary};
use super::types::{
    BisectState, CommandOutcome, MergeTrainBatch, MergeTrainCommand, MergeTrainEntry,
};
use super::validation::validate_ident;
use super::vein_gate::{
    ProofCertGateConfig, ProofCertVerificationBindings, VeinMergeTrainGateInput,
    VeinMergeTrainGateVerdict, evaluate_vein_merge_train_gate,
    evaluate_vein_merge_train_gate_with_bindings,
};
use super::{DEFAULT_TARGET_BRANCH, MAX_RECENT_MERGE_TRAIN_EVENTS, MERGE_TRAIN_STATE_VERSION};

/// One queued entry paired with its 1-based FIFO position for status views.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueuedEntryView {
    pub position: usize,
    pub entry: MergeTrainEntry,
}

/// Preview of one queued PR skipped during conflict-aware next-batch selection.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkippedPrPreview {
    pub pr_number: u64,
    pub overlapping_paths: Vec<String>,
    pub overlapping_prs: Vec<u64>,
    pub fifo_skips: u32,
    pub is_barrier: bool,
}

/// Read-only preview of the next speculative batch that would be selected from `queued`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NextBatchPreview {
    pub planned_prs: Vec<u64>,
    pub skipped_prs: Vec<SkippedPrPreview>,
    pub barrier_pr: Option<u64>,
    pub wait_remaining_ms: u64,
    pub flush_ready: bool,
}

/// Read-only status summary snapshot suitable for `GET /v1/merge-train/status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainStatus {
    pub schema_version: u16,
    pub repository: Option<String>,
    pub target_branch: String,
    pub target_base_sha: Option<String>,
    pub paused: bool,
    pub paused_by: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub active_batch: Option<MergeTrainBatch>,
    pub bisect: Option<BisectState>,
    pub queue: Vec<QueuedEntryView>,
    pub metrics: MergeTrainMetrics,
    #[serde(default)]
    pub policy: MergeTrainPolicySummary,
    #[serde(default)]
    pub next_batch_preview: Option<NextBatchPreview>,
    #[serde(default)]
    pub recent_events: Vec<MergeTrainEvent>,
}

/// Durable pure state for a single target-branch merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainState {
    pub schema_version: u16,
    pub repository: Option<String>,
    pub target_branch: String,
    pub target_base_sha: Option<String>,
    pub policy: MergeTrainPolicy,
    pub paused: bool,
    pub paused_by: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub last_resumed_by: Option<String>,
    pub last_resumed_at_ms: Option<u64>,
    pub next_batch_seq: u64,
    pub queued: Vec<MergeTrainEntry>,
    pub active_batch: Option<MergeTrainBatch>,
    pub bisect: Option<BisectState>,
    pub metrics: MergeTrainMetrics,
    #[serde(default)]
    pub recent_events: Vec<MergeTrainEvent>,
    #[serde(default)]
    pub commutativity_proofs: Vec<CommutativityProof>,
}

impl Default for MergeTrainState {
    fn default() -> Self {
        Self {
            schema_version: MERGE_TRAIN_STATE_VERSION,
            repository: None,
            target_branch: DEFAULT_TARGET_BRANCH.to_string(),
            target_base_sha: None,
            policy: MergeTrainPolicy::default(),
            paused: false,
            paused_by: None,
            paused_reason: None,
            paused_at_ms: None,
            last_resumed_by: None,
            last_resumed_at_ms: None,
            next_batch_seq: 0,
            queued: Vec::new(),
            active_batch: None,
            bisect: None,
            metrics: MergeTrainMetrics::default(),
            recent_events: Vec::new(),
            commutativity_proofs: Vec::new(),
        }
    }
}

impl MergeTrainState {
    /// Creates a new merge train state for `target_branch` with validated `policy`.
    pub fn new(
        target_branch: impl Into<String>,
        policy: MergeTrainPolicy,
    ) -> Result<Self, MergeTrainError> {
        policy.validate()?;
        let target_branch = target_branch.into();
        policy.check_target_branch(&target_branch)?;
        Ok(Self {
            target_branch,
            policy,
            ..Self::default()
        })
    }

    /// Creates a new merge train state bound to an initial `repository` and `base_sha`.
    pub fn with_base(
        repository: impl Into<String>,
        target_branch: impl Into<String>,
        base_sha: impl Into<String>,
        policy: MergeTrainPolicy,
    ) -> Result<Self, MergeTrainError> {
        let mut state = Self::new(target_branch, policy)?;
        let repository = repository.into();
        let base_sha = base_sha.into();
        validate_ident("repository", &repository)?;
        validate_ident("base_sha", &base_sha)?;
        state.repository = Some(repository);
        state.target_base_sha = Some(base_sha);
        Ok(state)
    }

    /// Returns a read-only status summary snapshot evaluated at `now_ms`.
    #[must_use]
    pub fn status_at(&self, now_ms: u64) -> MergeTrainStatus {
        let queue = self
            .queued
            .iter()
            .enumerate()
            .map(|(index, entry)| QueuedEntryView {
                position: index.saturating_add(1),
                entry: entry.clone(),
            })
            .collect();
        MergeTrainStatus {
            schema_version: self.schema_version,
            repository: self.repository.clone(),
            target_branch: self.target_branch.clone(),
            target_base_sha: self.target_base_sha.clone(),
            paused: self.paused,
            paused_by: self.paused_by.clone(),
            paused_reason: self.paused_reason.clone(),
            paused_at_ms: self.paused_at_ms,
            active_batch: self.active_batch.clone(),
            bisect: self.bisect.clone(),
            queue,
            metrics: self.metrics,
            policy: self.policy.summary(),
            next_batch_preview: self.preview_next_batch(now_ms),
            recent_events: self.recent_events.clone(),
        }
    }

    /// Returns a read-only status summary snapshot.
    #[must_use]
    pub fn status(&self) -> MergeTrainStatus {
        self.status_at(0)
    }

    /// Appends one structured [`MergeTrainEvent`] to the bounded audit ring buffer,
    /// dropping the oldest entries when capacity exceeds [`MAX_RECENT_MERGE_TRAIN_EVENTS`].
    pub fn record_event(&mut self, event: MergeTrainEvent) {
        self.recent_events.push(event);
        if self.recent_events.len() > MAX_RECENT_MERGE_TRAIN_EVENTS {
            let overflow = self
                .recent_events
                .len()
                .saturating_sub(MAX_RECENT_MERGE_TRAIN_EVENTS);
            self.recent_events.drain(..overflow);
        }
    }

    /// Returns a pure read-only preview of the next speculative batch that would be
    /// selected from `queued` at `now_ms`, or `None` when the queue is empty.
    #[must_use]
    pub fn preview_next_batch(&self, now_ms: u64) -> Option<NextBatchPreview> {
        let oldest = self.queued.first()?;
        let plan = self.compute_batch_selection();
        let planned_prs = plan
            .selected_indices
            .iter()
            .filter_map(|&idx| self.queued.get(idx).map(|entry| entry.pr_number))
            .collect();
        let elapsed = now_ms.saturating_sub(oldest.enqueued_at_ms);
        let batch_full = self.queued.len() >= self.policy.max_batch_size;
        let wait_threshold_ms = self
            .policy
            .effective_wait_ms(self.is_idle_and_green_at(&plan, now_ms));
        let waited_enough = elapsed >= wait_threshold_ms;
        let flush_ready = batch_full || waited_enough;
        let wait_remaining_ms = if flush_ready {
            0
        } else {
            wait_threshold_ms.saturating_sub(elapsed)
        };
        Some(NextBatchPreview {
            planned_prs,
            skipped_prs: plan.skipped_prs,
            barrier_pr: plan.barrier_pr,
            wait_remaining_ms,
            flush_ready,
        })
    }

    pub(super) fn event_repository(&self) -> String {
        self.repository.clone().unwrap_or_default()
    }

    pub(super) fn invalidate_proofs_for_pr(&mut self, pr_number: u64) {
        self.commutativity_proofs
            .retain(|proof| proof.pr_a != pr_number && proof.pr_b != pr_number);
    }

    /// Returns total active PRs across queued, in-flight batch, and bisection pools.
    #[must_use]
    pub fn active_entry_count(&self) -> usize {
        self.queued
            .len()
            .saturating_add(self.in_flight_entries().len())
    }

    /// Returns `true` if `pr_number` is currently queued, in-flight, or under bisection.
    #[must_use]
    pub fn contains_pr(&self, pr_number: u64) -> bool {
        self.queued.iter().any(|e| e.pr_number == pr_number)
            || self
                .in_flight_entries()
                .iter()
                .any(|e| e.pr_number == pr_number)
    }

    /// Returns the 1-based FIFO position of `pr_number` in `queued`, if waiting.
    #[must_use]
    pub fn queue_position(&self, pr_number: u64) -> Option<usize> {
        self.queued
            .iter()
            .position(|entry| entry.pr_number == pr_number)
            .map(|idx| idx.saturating_add(1))
    }

    /// Applies one [`MergeTrainCommand`] atomically: on error, `self` is unchanged.
    pub fn apply(&mut self, command: MergeTrainCommand) -> Result<CommandOutcome, MergeTrainError> {
        let mut next = self.clone();
        let outcome = next.apply_in_place(command)?;
        *self = next;
        Ok(outcome)
    }

    /// Pure functional wrapper around [`MergeTrainState::apply`].
    pub fn transition(
        &self,
        command: MergeTrainCommand,
    ) -> Result<(Self, CommandOutcome), MergeTrainError> {
        let mut next = self.clone();
        let outcome = next.apply_in_place(command)?;
        Ok((next, outcome))
    }

    /// Evaluates the Vein / Octet / Kamacite proof-carrying admission gate using this
    /// train's configured `policy.vein_gate` (or the strict default if unset).
    #[must_use]
    pub fn evaluate_vein_gate(&self, input: &VeinMergeTrainGateInput) -> VeinMergeTrainGateVerdict {
        let default_cfg = ProofCertGateConfig::default_strict();
        let cfg = self.policy.vein_gate.as_ref().unwrap_or(&default_cfg);
        evaluate_vein_merge_train_gate(cfg, input)
    }

    /// Evaluates the Vein / Octet / Kamacite proof-carrying admission gate with cryptographic
    /// content-hash, `head_sha`, and Ed25519 signature bindings.
    #[must_use]
    pub fn evaluate_vein_gate_with_bindings(
        &self,
        input: &VeinMergeTrainGateInput,
        bindings: &ProofCertVerificationBindings,
    ) -> VeinMergeTrainGateVerdict {
        let default_cfg = ProofCertGateConfig::default_strict();
        let cfg = self.policy.vein_gate.as_ref().unwrap_or(&default_cfg);
        evaluate_vein_merge_train_gate_with_bindings(cfg, input, bindings)
    }
}
