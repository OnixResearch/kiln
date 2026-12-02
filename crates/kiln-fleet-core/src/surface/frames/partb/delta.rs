//! Merge train control requests, metrics, policy, and next-batch preview DTOs.

/// Request payload for `POST /v1/merge-train/pause`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainPauseRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub actor: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/merge-train/resume`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainResumeRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub actor: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/merge-train/flush`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainFlushRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub actor: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/merge-train/dequeue`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainDequeueRequest {
    pub pr_number: u64,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub actor: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
}

/// Cumulative merge train counters returned inside [`super::epsilon::MergeTrainStatusDto`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainMetricsDto {
    #[serde(default = "crate::support::zero_u64")]
    pub enqueued_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub landed_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub auto_dequeued_sync_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub mechanical_autofix_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub logic_kickback_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub batch_ci_runs_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub bisect_ejected_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub interacting_pair_ejected_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub target_drift_invalidations_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub total_wait_ms: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub conflict_iterations_total: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub conflict_aware_reorders_total: u64,
}

/// Path matcher for deterministic allowlisting of mechanically regenerable files.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "pattern", rename_all = "snake_case")]
pub enum MergeTrainPathMatchRuleDto {
    /// Matches one exact repository-relative path (e.g. `"Cargo.lock"`).
    Exact(alloc::string::String),
    /// Matches paths ending with the given suffix (e.g. `"*.lock"`).
    GlobSuffix(alloc::string::String),
    /// Matches paths inside a directory prefix.
    Prefix(alloc::string::String),
}

/// One mechanical conflict allowlist rule returned inside [`MergeTrainPolicySummaryDto`].
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainAllowlistRuleDto {
    pub matcher: MergeTrainPathMatchRuleDto,
    pub regenerator_id: alloc::string::String,
}

/// Read-only merge train policy summary returned inside [`super::epsilon::MergeTrainStatusDto`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainPolicySummaryDto {
    #[serde(default = "crate::support::empty_string")]
    pub grouping_mode: alloc::string::String,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub max_batch_size: usize,
    #[serde(default = "crate::support::zero_u64")]
    pub batch_wait_ms: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub green_window_ms: u64,
    #[serde(default = "crate::support::zero_u32")]
    pub max_conflict_iterations: u32,
    #[serde(default = "crate::support::zero_u32")]
    pub max_fifo_skips: u32,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub allowlist_rules_count: usize,
    #[serde(default = "crate::support::vec")]
    pub allowlist_rules: alloc::vec::Vec<MergeTrainAllowlistRuleDto>,
}

/// One queued PR skipped during conflict-aware next-batch selection preview.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainSkippedPrPreviewDto {
    pub pr_number: u64,
    #[serde(default = "crate::support::vec")]
    pub overlapping_paths: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub overlapping_prs: alloc::vec::Vec<u64>,
    #[serde(default = "crate::support::zero_u32")]
    pub fifo_skips: u32,
    #[serde(default = "crate::support::false_flag")]
    pub is_barrier: bool,
}

/// Pure preview of the next speculative batch that would be selected from the queue.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeTrainNextBatchPreviewDto {
    #[serde(default = "crate::support::vec")]
    pub planned_prs: alloc::vec::Vec<u64>,
    #[serde(default = "crate::support::vec")]
    pub skipped_prs: alloc::vec::Vec<MergeTrainSkippedPrPreviewDto>,
    #[serde(default = "crate::support::none")]
    pub barrier_pr: Option<u64>,
    #[serde(default = "crate::support::zero_u64")]
    pub wait_remaining_ms: u64,
    #[serde(default = "crate::support::false_flag")]
    pub flush_ready: bool,
}
