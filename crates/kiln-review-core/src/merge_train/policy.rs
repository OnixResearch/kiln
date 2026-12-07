use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::conflict::{AllowlistRule, MechanicalAllowlist};
use super::error::MergeTrainError;
use super::validation::{is_forbidden_main_branch, validate_ident};
use super::{
    DEFAULT_BATCH_WAIT_MS, DEFAULT_GREEN_WINDOW_MS, DEFAULT_MAX_CONFLICT_ITERATIONS,
    DEFAULT_MAX_FIFO_SKIPS, DEFAULT_TARGET_BRANCH, MAX_BATCH_SIZE, MAX_BATCH_SIZE_CEILING,
    MAX_FIFO_SKIPS_CEILING, MAX_TRAIN_ENTRIES,
};

/// Strategy used to group queued pull requests into speculative CI batches.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchGroupingMode {
    /// Strictly preserve arrival order (`queued[..take_count]`).
    #[default]
    StrictFifo,
    /// Group non-overlapping pull requests around the FIFO head while bounding skips per entry.
    ConflictAware,
}

const fn default_max_fifo_skips() -> u32 {
    DEFAULT_MAX_FIFO_SKIPS
}

/// Policy bounds and safety guards for a merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainPolicy {
    pub allowed_targets: BTreeSet<String>,
    pub forbid_main_target: bool,
    pub max_train_entries: usize,
    pub max_batch_size: usize,
    pub batch_wait_ms: u64,
    pub green_window_ms: u64,
    pub max_conflict_iterations: u32,
    pub mechanical_allowlist: MechanicalAllowlist,
    #[serde(default)]
    pub grouping_mode: BatchGroupingMode,
    #[serde(default = "default_max_fifo_skips")]
    pub max_fifo_skips: u32,
}

impl Default for MergeTrainPolicy {
    fn default() -> Self {
        let mut allowed_targets = BTreeSet::new();
        allowed_targets.insert(DEFAULT_TARGET_BRANCH.to_string());
        Self {
            allowed_targets,
            forbid_main_target: true,
            max_train_entries: MAX_TRAIN_ENTRIES,
            max_batch_size: MAX_BATCH_SIZE,
            batch_wait_ms: DEFAULT_BATCH_WAIT_MS,
            green_window_ms: DEFAULT_GREEN_WINDOW_MS,
            max_conflict_iterations: DEFAULT_MAX_CONFLICT_ITERATIONS,
            mechanical_allowlist: MechanicalAllowlist::default(),
            grouping_mode: BatchGroupingMode::StrictFifo,
            max_fifo_skips: DEFAULT_MAX_FIFO_SKIPS,
        }
    }
}

impl MergeTrainPolicy {
    /// Validates all policy bounds and safety invariants.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        if self.allowed_targets.is_empty() {
            return Err(MergeTrainError::InvalidPolicy {
                field: "allowed_targets".to_string(),
                reason: "at least one allowed target branch must be configured".to_string(),
            });
        }
        for target in &self.allowed_targets {
            validate_ident("allowed_targets", target)?;
            if self.forbid_main_target && is_forbidden_main_branch(target) {
                return Err(MergeTrainError::TargetBranchForbidden {
                    target_branch: target.clone(),
                });
            }
        }
        if self.max_train_entries == 0 || self.max_train_entries > MAX_TRAIN_ENTRIES {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_train_entries".to_string(),
                reason: format!("must be in 1..={MAX_TRAIN_ENTRIES}"),
            });
        }
        if self.max_batch_size == 0 || self.max_batch_size > MAX_BATCH_SIZE_CEILING {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_batch_size".to_string(),
                reason: format!("must be in 1..={MAX_BATCH_SIZE_CEILING}"),
            });
        }
        if self.max_batch_size > self.max_train_entries {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_batch_size".to_string(),
                reason: "max_batch_size must not exceed max_train_entries".to_string(),
            });
        }
        if self.green_window_ms == 0 {
            return Err(MergeTrainError::InvalidPolicy {
                field: "green_window_ms".to_string(),
                reason: "green_window_ms must be greater than zero".to_string(),
            });
        }
        if self.max_fifo_skips > MAX_FIFO_SKIPS_CEILING {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_fifo_skips".to_string(),
                reason: format!("must be <= {MAX_FIFO_SKIPS_CEILING}"),
            });
        }
        self.mechanical_allowlist.validate()?;
        Ok(())
    }

    /// Validates that `target_branch` is permitted by this policy.
    pub fn check_target_branch(&self, target_branch: &str) -> Result<(), MergeTrainError> {
        validate_ident("target_branch", target_branch)?;
        if self.forbid_main_target && is_forbidden_main_branch(target_branch) {
            return Err(MergeTrainError::TargetBranchForbidden {
                target_branch: target_branch.to_string(),
            });
        }
        if !self.allowed_targets.contains(target_branch) {
            return Err(MergeTrainError::TargetBranchForbidden {
                target_branch: target_branch.to_string(),
            });
        }
        Ok(())
    }

    /// Returns a read-only policy summary snapshot for status responses.
    #[must_use]
    pub fn summary(&self) -> MergeTrainPolicySummary {
        MergeTrainPolicySummary {
            grouping_mode: self.grouping_mode,
            max_batch_size: self.max_batch_size,
            batch_wait_ms: self.batch_wait_ms,
            green_window_ms: self.green_window_ms,
            max_conflict_iterations: self.max_conflict_iterations,
            max_fifo_skips: self.max_fifo_skips,
            allowlist_rules_count: self.mechanical_allowlist.rules.len(),
            allowlist_rules: self.mechanical_allowlist.rules.clone(),
        }
    }
}

/// Read-only summary of active [`MergeTrainPolicy`] configuration for status views.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainPolicySummary {
    pub grouping_mode: BatchGroupingMode,
    pub max_batch_size: usize,
    pub batch_wait_ms: u64,
    pub green_window_ms: u64,
    pub max_conflict_iterations: u32,
    pub max_fifo_skips: u32,
    pub allowlist_rules_count: usize,
    pub allowlist_rules: Vec<AllowlistRule>,
}
