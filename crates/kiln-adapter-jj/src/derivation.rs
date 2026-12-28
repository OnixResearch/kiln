//! Purely-functional commit-derivation recording, receipt verification,
//! intent-preserving Jujutsu rebase replay planning, and BLAKE3 `tree_id`
//! early-cutoff short-circuiting.
//!
//! Shares core derivation recording, receipt verification, and rebase planning
//! with [`kiln_ci_core::commit_derivation`] while adding Jujutsu-specific
//! `commit_id` / `change_id` entry bindings.

use std::collections::BTreeMap;
use std::fmt;

use kiln_ci_core::commit_derivation::{
    self as core_drv, CommitDerivationError, CommitDerivationIndex, RebasePolicy,
    RebaseStepDisposition,
};
pub use kiln_ci_core::commit_derivation::{
    COMMIT_DERIVATION_DRV_DOMAIN, COMMIT_DERIVATION_RECEIPT_DOMAIN, COMMIT_DERIVATION_SCHEMA,
    CommitDerivationInput, CommitDerivationMode, CommitDerivationReceipt, CommitDerivationRecord,
    MAX_DERIVATION_PARENTS, MAX_REBASE_CHAIN_STEPS,
};
use kiln_ci_core::source::valid_jujutsu_change_id;
use serde::{Deserialize, Serialize};

/// Maximum number of `drv_id -> tree_id` mappings admitted into a local cache.
pub const MAX_KNOWN_TREE_CACHE_ENTRIES: usize = core_drv::MAX_KNOWN_TREE_INDEX_ENTRIES;

/// Bounded `drv_id -> tree_id` cache for Jujutsu rebase early-cutoff short-circuiting.
pub type DerivationTreeCache = CommitDerivationIndex;

/// Controls whether FOD commits reuse pinned outputs or re-infer during rebase.
pub type JjRebasePolicy = RebasePolicy;

/// Planned action for a single revision in a Jujutsu derivation rebase.
pub type JjRebaseAction = RebaseStepDisposition;

/// Typed fail-closed error for Jujutsu commit-derivation recording and rebase replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JjDerivationError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidCommitId {
        value: String,
    },
    InvalidChangeId {
        value: String,
    },
    TooManyParents {
        count: usize,
        max: usize,
    },
    UnsortedOrDuplicateParents,
    UnpinnedFodOutput,
    ExpectedTreeIdMismatch {
        expected: String,
        actual: String,
    },
    DrvIdMismatch {
        expected: String,
        actual: String,
    },
    TamperedTreeId {
        expected: String,
        actual: String,
    },
    TamperedReceipt {
        field: String,
    },
    EquivocationDetected {
        drv_id: String,
        existing_tree_id: String,
        conflicting_tree_id: String,
    },
    CacheBoundExceeded {
        count: usize,
        max: usize,
    },
    EmptyRebaseStack,
    RebaseStackTooLong {
        count: usize,
        max: usize,
    },
    BrokenRebaseChain {
        step_index: usize,
        expected_parent_tree_id: String,
    },
    EncodingFailed,
}

impl From<CommitDerivationError> for JjDerivationError {
    fn from(error: CommitDerivationError) -> Self {
        match error {
            CommitDerivationError::InvalidSchemaVersion { actual } => {
                Self::InvalidSchemaVersion { actual }
            }
            CommitDerivationError::InvalidDigest { field } => Self::InvalidDigest { field },
            CommitDerivationError::TooManyParents { count, max } => {
                Self::TooManyParents { count, max }
            }
            CommitDerivationError::UnsortedOrDuplicateParents => Self::UnsortedOrDuplicateParents,
            CommitDerivationError::UnpinnedFodOutput => Self::UnpinnedFodOutput,
            CommitDerivationError::UnexpectedFodProvenance
            | CommitDerivationError::InvalidFodProvenance { .. } => Self::EncodingFailed,
            CommitDerivationError::ExpectedTreeIdMismatch { expected, actual } => {
                Self::ExpectedTreeIdMismatch { expected, actual }
            }
            CommitDerivationError::DrvIdMismatch { expected, actual } => {
                Self::DrvIdMismatch { expected, actual }
            }
            CommitDerivationError::TamperedTreeId { expected, actual } => {
                Self::TamperedTreeId { expected, actual }
            }
            CommitDerivationError::TamperedReceipt { field } => Self::TamperedReceipt { field },
            CommitDerivationError::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            } => Self::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            },
            CommitDerivationError::IndexBoundExceeded { count, max } => {
                Self::CacheBoundExceeded { count, max }
            }
            CommitDerivationError::EmptyRebaseStack => Self::EmptyRebaseStack,
            CommitDerivationError::RebaseStackTooLong { count, max } => {
                Self::RebaseStackTooLong { count, max }
            }
            CommitDerivationError::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            } => Self::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            },
            CommitDerivationError::EncodingFailed => Self::EncodingFailed,
        }
    }
}

impl fmt::Display for JjDerivationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => {
                write!(
                    f,
                    "invalid commit derivation schema_version '{actual}'; expected '{COMMIT_DERIVATION_SCHEMA}'"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidCommitId { value } => {
                write!(f, "invalid jj commit_id '{value}'")
            }
            Self::InvalidChangeId { value } => {
                write!(f, "invalid jj change_id '{value}'")
            }
            Self::TooManyParents { count, max } => {
                write!(f, "parent_tree_ids count {count} exceeds bound {max}")
            }
            Self::UnsortedOrDuplicateParents => {
                write!(f, "parent_tree_ids must be strictly ascending and unique")
            }
            Self::UnpinnedFodOutput => {
                write!(
                    f,
                    "fod_inference derivation must declare a canonical pinned expected_tree_id"
                )
            }
            Self::ExpectedTreeIdMismatch { expected, actual } => {
                write!(
                    f,
                    "expected_tree_id '{expected}' does not match materialized tree_id '{actual}'"
                )
            }
            Self::DrvIdMismatch { expected, actual } => {
                write!(
                    f,
                    "drv_id '{actual}' does not match canonical derivation digest '{expected}'"
                )
            }
            Self::TamperedTreeId { expected, actual } => {
                write!(
                    f,
                    "tampered tree_id: expected '{expected}', observed '{actual}'"
                )
            }
            Self::TamperedReceipt { field } => {
                write!(
                    f,
                    "commit derivation receipt failed verification on '{field}'"
                )
            }
            Self::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            } => {
                write!(
                    f,
                    "equivocation for drv_id '{drv_id}': existing tree_id '{existing_tree_id}' conflicts with '{conflicting_tree_id}'"
                )
            }
            Self::CacheBoundExceeded { count, max } => {
                write!(f, "derivation tree cache size {count} exceeds bound {max}")
            }
            Self::EmptyRebaseStack => {
                write!(f, "rebase stack must contain at least one derivation")
            }
            Self::RebaseStackTooLong { count, max } => {
                write!(f, "rebase stack length {count} exceeds bound {max}")
            }
            Self::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            } => {
                write!(
                    f,
                    "rebase chain step {step_index} does not reference prior tree_id '{expected_parent_tree_id}'"
                )
            }
            Self::EncodingFailed => write!(f, "failed to encode canonical derivation framing"),
        }
    }
}

impl std::error::Error for JjDerivationError {}

/// Binding between a Jujutsu revision (`commit_id`, `change_id`) and its
/// attested [`CommitDerivationRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjCommitDerivationEntry {
    pub commit_id: String,
    pub change_id: String,
    pub derivation: CommitDerivationRecord,
    pub receipt: CommitDerivationReceipt,
}

impl JjCommitDerivationEntry {
    /// Construct and verify a Jujutsu commit-derivation binding.
    pub fn record(
        commit_id: String,
        change_id: String,
        derivation: CommitDerivationRecord,
    ) -> Result<Self, JjDerivationError> {
        let receipt = CommitDerivationReceipt::emit(&derivation)?;
        let entry = Self {
            commit_id,
            change_id,
            derivation,
            receipt,
        };
        entry.validate()?;
        Ok(entry)
    }

    /// Fail-closed validation of `commit_id`, `change_id`, derivation record, and receipt.
    pub fn validate(&self) -> Result<(), JjDerivationError> {
        if self.commit_id.len() != crate::cli::COMMIT_ID_HEX
            || !self
                .commit_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(JjDerivationError::InvalidCommitId {
                value: self.commit_id.clone(),
            });
        }
        if !valid_jujutsu_change_id(&self.change_id) {
            return Err(JjDerivationError::InvalidChangeId {
                value: self.change_id.clone(),
            });
        }
        self.receipt
            .verify(&self.derivation)
            .map_err(JjDerivationError::from)
    }
}

/// Planned rebase step for a single derivation in a Jujutsu stack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjRebaseStep {
    pub step_index: usize,
    pub original_drv_id: String,
    pub original_tree_id: String,
    pub mode: CommitDerivationMode,
    pub action: JjRebaseAction,
}

/// Intent-preserving Jujutsu derivation rebase plan with early-cutoff accounting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjDerivationRebasePlan {
    pub new_base_tree_id: String,
    pub steps: Vec<JjRebaseStep>,
    pub replayed_count: usize,
    pub short_circuited_count: usize,
    pub cutoff_step_index: Option<usize>,
    pub final_tree_id: Option<String>,
}

/// Plan an intent-preserving Jujutsu rebase of `stack` onto `new_base_tree_id`,
/// short-circuiting downstream steps via `tree_id` early cutoff when a rebased
/// step converges to an already-known `tree_id`.
// r[impl derive.vcs.rebase_replay]
// r[impl derive.vcs.early_cutoff]
// r[impl derive.vcs.fod]
pub fn plan_derivation_rebase(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
    observed_replay_trees: &BTreeMap<String, String>,
    cache: &DerivationTreeCache,
    policy: JjRebasePolicy,
) -> Result<JjDerivationRebasePlan, JjDerivationError> {
    let plan = core_drv::plan_derivation_rebase(
        stack,
        new_base_tree_id,
        observed_replay_trees,
        cache,
        policy,
    )?;
    Ok(JjDerivationRebasePlan {
        new_base_tree_id: plan.new_base_tree_id,
        steps: plan
            .steps
            .into_iter()
            .map(|step| JjRebaseStep {
                step_index: step.step_index,
                original_drv_id: step.original_drv_id,
                original_tree_id: step.original_tree_id,
                mode: step.mode,
                action: step.disposition,
            })
            .collect(),
        replayed_count: plan.replayed_count,
        short_circuited_count: plan.short_circuited_count,
        cutoff_step_index: plan.cutoff_step_index,
        final_tree_id: plan.final_tree_id,
    })
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::commit_derivation::compute_receipt_digest;

    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn commit_hex(ch: char) -> String {
        ch.to_string().repeat(crate::cli::COMMIT_ID_HEX)
    }

    fn hermetic(parent: &str, recipe: &str, tool: &str, tree: &str) -> CommitDerivationRecord {
        CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![parent.to_owned()],
                mode: CommitDerivationMode::HermeticRecipe,
                recipe_digest: recipe.to_owned(),
                tool_closure_digest: tool.to_owned(),
                expected_tree_id: None,
                fod_provenance: None,
            },
            tree.to_owned(),
        )
        .unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.vcs.schema]
    // r[verify derive.vcs.verify]
    #[test]
    fn jj_commit_derivation_entry_validates_and_rejects_tampered_tree_id_receipt() {
        let rec = hermetic(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        let entry = JjCommitDerivationEntry::record(
            commit_hex('a'),
            "kzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_owned(),
            rec.clone(),
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(entry.validate().is_ok());

        let mut tampered = entry;
        tampered.receipt.tree_id = hex('f');
        tampered.receipt.receipt_digest = compute_receipt_digest(
            &rec.drv_id,
            &hex('f'),
            rec.mode,
            &rec.recipe_digest,
            &rec.tool_closure_digest,
            rec.expected_tree_id.as_deref(),
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            tampered.validate(),
            Err(JjDerivationError::TamperedTreeId { .. })
        ));
    }

    // r[verify derive.vcs.fod]
    #[test]
    fn jj_rejects_unpinned_fod_output_and_reuses_pinned_fod_on_rebase() {
        let err = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        )
        .map_err(JjDerivationError::from);
        assert_eq!(err, Err(JjDerivationError::UnpinnedFodOutput));

        let fod = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('0')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('a'),
                tool_closure_digest: hex('9'),
                expected_tree_id: Some(hex('2')),
                fod_provenance: None,
            },
            hex('2'),
        )
        .unwrap_or_else(|_| unreachable!());
        let downstream = hermetic(&fod.tree_id, &hex('b'), &hex('9'), &hex('3'));
        let mut cache = DerivationTreeCache::new();
        assert!(cache.insert_record(&fod).is_ok());
        assert!(cache.insert_record(&downstream).is_ok());

        // Default rebase (re_infer_fod = false) reuses FOD pinned tree_id and
        // immediately early-cutoffs downstream.
        let plan = plan_derivation_rebase(
            &[fod.clone(), downstream.clone()],
            &hex('e'),
            &BTreeMap::new(),
            &cache,
            JjRebasePolicy {
                re_infer_fod: false,
            },
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(plan.replayed_count, 0);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.final_tree_id, Some(downstream.tree_id.clone()));

        // Explicit --re-infer schedules FOD replay.
        let re_infer_plan = plan_derivation_rebase(
            &[fod, downstream],
            &hex('e'),
            &BTreeMap::new(),
            &cache,
            JjRebasePolicy { re_infer_fod: true },
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(re_infer_plan.replayed_count, 2);
        assert_eq!(re_infer_plan.short_circuited_count, 0);
    }

    // r[verify derive.vcs.rebase_replay]
    // r[verify derive.vcs.early_cutoff]
    #[test]
    fn jj_plan_derivation_rebase_short_circuits_on_tree_id_convergence() {
        let d0 = hermetic(&hex('0'), &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));
        let d2 = hermetic(&d1.tree_id, &hex('5'), &hex('9'), &hex('6'));

        let mut cache = DerivationTreeCache::new();
        assert!(cache.insert_record(&d0).is_ok());
        assert!(cache.insert_record(&d1).is_ok());
        assert!(cache.insert_record(&d2).is_ok());

        let new_base = hex('c');
        let d0_rebased_drv = CommitDerivationRecord::compute_drv_id(
            std::slice::from_ref(&new_base),
            &d0.recipe_digest,
            &d0.tool_closure_digest,
            d0.mode,
        )
        .unwrap_or_else(|_| unreachable!());

        let mut observed = BTreeMap::new();
        // Rebased D0 converges to its original tree_id.
        observed.insert(d0_rebased_drv, d0.tree_id.clone());

        let plan = plan_derivation_rebase(
            &[d0, d1, d2.clone()],
            &new_base,
            &observed,
            &cache,
            JjRebasePolicy::default(),
        )
        .unwrap_or_else(|_| unreachable!());

        assert_eq!(plan.replayed_count, 1);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.cutoff_step_index, Some(1));
        assert_eq!(plan.final_tree_id, Some(d2.tree_id));
        assert!(matches!(
            plan.steps.get(1).map(|s| &s.action),
            Some(JjRebaseAction::EarlyCutoffShortCircuit { .. })
        ));
        assert!(matches!(
            plan.steps.get(2).map(|s| &s.action),
            Some(JjRebaseAction::EarlyCutoffShortCircuit { .. })
        ));
    }
}
