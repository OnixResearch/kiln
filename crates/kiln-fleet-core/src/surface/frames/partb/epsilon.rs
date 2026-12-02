//! Merge train conflict, event, queue entry, and status snapshot DTOs.

/// One conflicted file location reported inside [`MergeTrainEventDto`].
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainConflictLocationDto {
    pub path: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub line: Option<u32>,
}

/// One structured merge train lifecycle event returned inside [`MergeTrainStatusDto`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainEventDto {
    #[serde(default = "crate::support::zero_u16")]
    pub schema_version: u16,
    pub kind: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub repository: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub target_branch: alloc::string::String,
    #[serde(default = "crate::support::zero_u64")]
    pub timestamp_ms: u64,
    #[serde(default = "crate::support::none")]
    pub batch_id: Option<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub pr_numbers: alloc::vec::Vec<u64>,
    #[serde(default = "crate::support::none")]
    pub landed_sha: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub base_sha: Option<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub conflicts: alloc::vec::Vec<MergeTrainConflictLocationDto>,
    #[serde(default = "crate::support::none")]
    pub actor: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub details: Option<alloc::string::String>,
}

/// One admitted pull request waiting in or being tested by the merge train.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainEntryDto {
    pub pr_number: u64,
    pub repository: alloc::string::String,
    pub target_branch: alloc::string::String,
    pub head_sha: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub change_id: Option<alloc::string::String>,
    pub author: alloc::string::String,
    #[serde(default = "crate::support::false_flag")]
    pub reviewed: bool,
    #[serde(default = "crate::support::zero_u64")]
    pub last_green_ms: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub enqueued_at_ms: u64,
    #[serde(default = "crate::support::vec")]
    pub touched_paths: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::zero_u32")]
    pub fifo_skips: u32,
}

/// One queued merge-train entry paired with its 1-based FIFO position.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainQueuedEntryDto {
    pub position: usize,
    pub entry: MergeTrainEntryDto,
}

const fn default_metrics() -> super::delta::MergeTrainMetricsDto {
    super::delta::MergeTrainMetricsDto {
        enqueued_total: 0,
        landed_total: 0,
        auto_dequeued_sync_total: 0,
        mechanical_autofix_total: 0,
        logic_kickback_total: 0,
        batch_ci_runs_total: 0,
        bisect_ejected_total: 0,
        interacting_pair_ejected_total: 0,
        target_drift_invalidations_total: 0,
        total_wait_ms: 0,
        conflict_iterations_total: 0,
        conflict_aware_reorders_total: 0,
    }
}

/// Read-only status summary snapshot returned by `GET /v1/merge-train/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainStatusDto {
    #[serde(default = "crate::support::zero_u16")]
    pub schema_version: u16,
    #[serde(default = "crate::support::none")]
    pub repository: Option<alloc::string::String>,
    #[serde(default = "crate::support::empty_string")]
    pub target_branch: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub target_base_sha: Option<alloc::string::String>,
    #[serde(default = "crate::support::false_flag")]
    pub paused: bool,
    #[serde(default = "crate::support::none")]
    pub paused_by: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub paused_reason: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub paused_at_ms: Option<u64>,
    #[serde(default = "crate::support::none")]
    pub active_batch: Option<serde_json::Value>,
    #[serde(default = "crate::support::none")]
    pub bisect: Option<serde_json::Value>,
    #[serde(default = "crate::support::vec")]
    pub queue: alloc::vec::Vec<MergeTrainQueuedEntryDto>,
    #[serde(default = "default_metrics")]
    pub metrics: super::delta::MergeTrainMetricsDto,
    #[serde(default = "crate::support::none")]
    pub policy: Option<super::delta::MergeTrainPolicySummaryDto>,
    #[serde(default = "crate::support::none")]
    pub next_batch_preview: Option<super::delta::MergeTrainNextBatchPreviewDto>,
    #[serde(default = "crate::support::vec")]
    pub recent_events: alloc::vec::Vec<MergeTrainEventDto>,
}
