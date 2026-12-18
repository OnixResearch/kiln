use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};

use super::MERGE_TRAIN_EVENT_SCHEMA_VERSION;
use super::batch_id::BatchId;
use super::conflict::ConflictLocation;

/// Structured domain event kind for provider-neutral external merge train hooks.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeTrainEventKind {
    Enqueued,
    AutoDequeued,
    Dequeued,
    BatchPlanned,
    MechanicalRegenerated,
    LogicConflictKickback,
    BatchLanded,
    BatchFailedBisecting,
    CulpritEjected,
    TargetMoved,
    Paused,
    Resumed,
}

impl MergeTrainEventKind {
    /// Returns the stable `snake_case` identifier for this event kind.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Enqueued => "enqueued",
            Self::AutoDequeued => "auto_dequeued",
            Self::Dequeued => "dequeued",
            Self::BatchPlanned => "batch_planned",
            Self::MechanicalRegenerated => "mechanical_regenerated",
            Self::LogicConflictKickback => "logic_conflict_kickback",
            Self::BatchLanded => "batch_landed",
            Self::BatchFailedBisecting => "batch_failed_bisecting",
            Self::CulpritEjected => "culprit_ejected",
            Self::TargetMoved => "target_moved",
            Self::Paused => "paused",
            Self::Resumed => "resumed",
        }
    }
}

impl fmt::Display for MergeTrainEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Provider-neutral structured domain event emitted for configurable external hooks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEvent {
    pub schema_version: u16,
    pub kind: MergeTrainEventKind,
    pub repository: String,
    pub target_branch: String,
    pub timestamp_ms: u64,
    pub batch_id: Option<BatchId>,
    pub pr_numbers: Vec<u64>,
    pub landed_sha: Option<String>,
    pub base_sha: Option<String>,
    pub conflicts: Vec<ConflictLocation>,
    pub actor: Option<String>,
    pub details: Option<String>,
}

impl MergeTrainEvent {
    /// Creates a new [`MergeTrainEvent`] stamped with [`MERGE_TRAIN_EVENT_SCHEMA_VERSION`].
    #[must_use]
    pub fn new(
        kind: MergeTrainEventKind,
        repository: impl Into<String>,
        target_branch: impl Into<String>,
        timestamp_ms: u64,
    ) -> Self {
        Self {
            schema_version: MERGE_TRAIN_EVENT_SCHEMA_VERSION,
            kind,
            repository: repository.into(),
            target_branch: target_branch.into(),
            timestamp_ms,
            batch_id: None,
            pr_numbers: Vec::new(),
            landed_sha: None,
            base_sha: None,
            conflicts: Vec::new(),
            actor: None,
            details: None,
        }
    }

    /// Attaches a batch identifier to this event.
    #[must_use]
    pub fn with_batch_id(mut self, batch_id: BatchId) -> Self {
        self.batch_id = Some(batch_id);
        self
    }

    /// Attaches the ordered pull request numbers associated with this event.
    #[must_use]
    pub fn with_pr_numbers(mut self, pr_numbers: Vec<u64>) -> Self {
        self.pr_numbers = pr_numbers;
        self
    }

    /// Attaches the landed commit SHA to this event.
    #[must_use]
    pub fn with_landed_sha(mut self, landed_sha: impl Into<String>) -> Self {
        self.landed_sha = Some(landed_sha.into());
        self
    }

    /// Attaches the base commit SHA to this event.
    #[must_use]
    pub fn with_base_sha(mut self, base_sha: impl Into<String>) -> Self {
        self.base_sha = Some(base_sha.into());
        self
    }

    /// Attaches conflict locations to this event.
    #[must_use]
    pub fn with_conflicts(mut self, conflicts: Vec<ConflictLocation>) -> Self {
        self.conflicts = conflicts;
        self
    }

    /// Attaches the actor identity to this event.
    #[must_use]
    pub fn with_actor(mut self, actor: impl Into<String>) -> Self {
        self.actor = Some(actor.into());
        self
    }

    /// Attaches human-readable details to this event.
    #[must_use]
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }
}

/// Cumulative merge train counters and latency totals.
///
/// Note: `bisect_ejected_total` counts all PRs ejected via CI bisection, while
/// `interacting_pair_ejected_total` counts the subset specifically caused by
/// interacting pairs (`interacting_pair_ejected_total <= bisect_ejected_total`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainMetrics {
    pub enqueued_total: u64,
    pub landed_total: u64,
    pub auto_dequeued_sync_total: u64,
    pub mechanical_autofix_total: u64,
    pub logic_kickback_total: u64,
    pub batch_ci_runs_total: u64,
    pub bisect_ejected_total: u64,
    pub interacting_pair_ejected_total: u64,
    pub target_drift_invalidations_total: u64,
    pub total_wait_ms: u64,
    pub conflict_iterations_total: u64,
    pub conflict_aware_reorders_total: u64,
    #[serde(default)]
    pub commutative_batches_planned_total: u64,
    #[serde(default)]
    pub early_cutoff_reuses_total: u64,
}
