use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize};

use super::batch_id::BatchId;

/// Typed domain error returned by merge train validation and state transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum MergeTrainError {
    InvalidPolicy {
        field: String,
        reason: String,
    },
    InvalidInput {
        field: String,
        reason: String,
    },
    TargetBranchForbidden {
        target_branch: String,
    },
    TargetMismatch {
        expected: String,
        actual: String,
    },
    NotReviewed {
        pr_number: u64,
    },
    MissingGreenCi {
        pr_number: u64,
    },
    StaleGreenCi {
        pr_number: u64,
        age_ms: u64,
        green_window_ms: u64,
    },
    DuplicateEntry {
        pr_number: u64,
    },
    QueueFull {
        max_entries: usize,
    },
    EntryNotFound {
        pr_number: u64,
    },
    PositionOutOfRange {
        requested: usize,
        len: usize,
    },
    EmptyActor,
    ReasonTooLong {
        len: usize,
        max: usize,
    },
    NoActiveBatch,
    BatchNotFound {
        batch_id: BatchId,
    },
    BatchAlreadyInFlight {
        batch_id: BatchId,
    },
    StaleBatchBase {
        expected_base_sha: String,
        observed_base_sha: String,
    },
    TrainPaused,
    ConflictLimitExceeded {
        count: usize,
        max: usize,
    },
    InvalidConflictPath {
        path: String,
    },
    VeinGateRejected {
        pr_number: u64,
        gate_digest: String,
        rejection_count: usize,
        summary: String,
    },
    CairnGateRejected {
        pr_number: u64,
        change_id: String,
        rejection_count: usize,
        summary: String,
    },
}

impl MergeTrainError {
    /// Stable machine-readable error code for HTTP/RPC error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidPolicy { .. } => "invalid_policy",
            Self::InvalidInput { .. } => "invalid_input",
            Self::TargetBranchForbidden { .. } => "target_branch_forbidden",
            Self::TargetMismatch { .. } => "target_mismatch",
            Self::NotReviewed { .. } => "not_reviewed",
            Self::MissingGreenCi { .. } => "missing_green_ci",
            Self::StaleGreenCi { .. } => "stale_green_ci",
            Self::DuplicateEntry { .. } => "duplicate_entry",
            Self::QueueFull { .. } => "queue_full",
            Self::EntryNotFound { .. } => "entry_not_found",
            Self::PositionOutOfRange { .. } => "position_out_of_range",
            Self::EmptyActor => "empty_actor",
            Self::ReasonTooLong { .. } => "reason_too_long",
            Self::NoActiveBatch => "no_active_batch",
            Self::BatchNotFound { .. } => "batch_not_found",
            Self::BatchAlreadyInFlight { .. } => "batch_already_in_flight",
            Self::StaleBatchBase { .. } => "stale_batch_base",
            Self::TrainPaused => "train_paused",
            Self::ConflictLimitExceeded { .. } => "conflict_limit_exceeded",
            Self::InvalidConflictPath { .. } => "invalid_conflict_path",
            Self::VeinGateRejected { .. } => "vein_gate_rejected",
            Self::CairnGateRejected { .. } => "cairn_gate_rejected",
        }
    }

    /// Returns `true` when this error reflects a state conflict (suitable for HTTP 409)
    /// rather than malformed client input (HTTP 400).
    #[must_use]
    pub const fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::DuplicateEntry { .. }
                | Self::QueueFull { .. }
                | Self::BatchAlreadyInFlight { .. }
                | Self::StaleBatchBase { .. }
                | Self::TrainPaused
                | Self::NotReviewed { .. }
                | Self::MissingGreenCi { .. }
                | Self::StaleGreenCi { .. }
                | Self::VeinGateRejected { .. }
                | Self::CairnGateRejected { .. }
        )
    }
}

impl fmt::Display for MergeTrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicy { field, reason } => {
                write!(f, "invalid merge train policy ({field}): {reason}")
            }
            Self::InvalidInput { field, reason } => {
                write!(f, "invalid merge train input ({field}): {reason}")
            }
            Self::TargetBranchForbidden { target_branch } => {
                write!(
                    f,
                    "target branch '{target_branch}' is not allowed on merge train"
                )
            }
            Self::TargetMismatch { expected, actual } => {
                write!(
                    f,
                    "target branch mismatch: expected '{expected}', got '{actual}'"
                )
            }
            Self::NotReviewed { pr_number } => {
                write!(
                    f,
                    "PR #{pr_number} is not reviewed and cannot enter merge train"
                )
            }
            Self::MissingGreenCi { pr_number } => {
                write!(f, "PR #{pr_number} has no recorded green CI timestamp")
            }
            Self::StaleGreenCi {
                pr_number,
                age_ms,
                green_window_ms,
            } => write!(
                f,
                "PR #{pr_number} green CI is stale ({age_ms} ms > {green_window_ms} ms)"
            ),
            Self::DuplicateEntry { pr_number } => {
                write!(f, "PR #{pr_number} is already active in the merge train")
            }
            Self::QueueFull { max_entries } => {
                write!(f, "merge train queue is full (limit {max_entries})")
            }
            Self::EntryNotFound { pr_number } => {
                write!(f, "PR #{pr_number} is not in the merge train")
            }
            Self::PositionOutOfRange { requested, len } => {
                write!(
                    f,
                    "requested position {requested} is out of range 1..={len}"
                )
            }
            Self::EmptyActor => write!(f, "operator actor identity must not be empty"),
            Self::ReasonTooLong { len, max } => {
                write!(f, "reason length {len} exceeds maximum {max} bytes")
            }
            Self::NoActiveBatch => write!(f, "no active merge train batch in flight"),
            Self::BatchNotFound { batch_id } => {
                write!(f, "batch '{batch_id}' is not the active merge train batch")
            }
            Self::BatchAlreadyInFlight { batch_id } => {
                write!(f, "batch '{batch_id}' is already in flight")
            }
            Self::StaleBatchBase {
                expected_base_sha,
                observed_base_sha,
            } => write!(
                f,
                "stale batch base SHA: expected '{expected_base_sha}', observed '{observed_base_sha}'"
            ),
            Self::TrainPaused => write!(f, "merge train is paused"),
            Self::ConflictLimitExceeded { count, max } => {
                write!(f, "conflict count {count} exceeds maximum {max}")
            }
            Self::InvalidConflictPath { path } => {
                write!(f, "invalid repository-relative conflict path '{path}'")
            }
            Self::VeinGateRejected {
                pr_number,
                gate_digest,
                rejection_count,
                summary,
            } => write!(
                f,
                "PR #{pr_number} rejected by Vein merge-train gate (digest={gate_digest}, rejections={rejection_count}): {summary}"
            ),
            Self::CairnGateRejected {
                pr_number,
                change_id,
                rejection_count,
                summary,
            } => write!(
                f,
                "PR #{pr_number} rejected by Cairn merge-train gate (change_id={change_id}, rejections={rejection_count}): {summary}"
            ),
        }
    }
}
