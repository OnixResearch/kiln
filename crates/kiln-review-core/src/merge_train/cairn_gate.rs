//! Pure `#![no_std]` fail-closed Cairn change admission gate for Kiln's merge train.
//!
//! Ensures malformed or dependency-blocked Cairn changes (including invalid
//! `metadata.json`, missing `[serial]`/`[parallel]` task concurrency markers,
//! missing requirement links, or unresolved `external_depends_on` blockers)
//! cannot be admitted to the merge train.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::error::MergeTrainError;
use super::validation::validate_ident;

/// Policy controlling fail-closed Cairn change validation on merge-train admission.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnMergeTrainGateConfig {
    /// Master switch for fail-closed Cairn change admission checks.
    pub enabled: bool,
    /// When `true`, bare `MergeTrainCommand::Enqueue` carrying a `change_id`
    /// (or any enqueue when `require_change_id` is set) is refused unless
    /// `EnqueueWithCairnGate` supplies a passing [`CairnChangeAdmissionVerdict`].
    pub enforce_on_enqueue: bool,
    /// When `true`, every PR admitted to the merge train must bind a `change_id`.
    #[serde(default)]
    pub require_change_id: bool,
}

impl CairnMergeTrainGateConfig {
    /// Strict production Cairn merge-train admission gate: every PR with a
    /// `change_id` must carry a passing Cairn validation verdict on enqueue.
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            enabled: true,
            enforce_on_enqueue: true,
            require_change_id: false,
        }
    }

    /// Strict gate that also requires every enqueued PR to declare a `change_id`.
    #[must_use]
    pub const fn strict_require_change_id() -> Self {
        Self {
            enabled: true,
            enforce_on_enqueue: true,
            require_change_id: true,
        }
    }
}

/// Structured Cairn change validation verdict supplied to the pure merge-train gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnChangeAdmissionVerdict {
    pub change_id: String,
    pub passed: bool,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub unresolved_external_deps: Vec<String>,
}

impl CairnChangeAdmissionVerdict {
    /// Construct a passing admission verdict for `change_id`.
    #[must_use]
    pub fn passed(change_id: impl Into<String>) -> Self {
        Self {
            change_id: change_id.into(),
            passed: true,
            errors: Vec::new(),
            unresolved_external_deps: Vec::new(),
        }
    }

    /// Construct a failing admission verdict with structured diagnostics.
    #[must_use]
    pub fn rejected(
        change_id: impl Into<String>,
        errors: Vec<String>,
        unresolved_external_deps: Vec<String>,
    ) -> Self {
        Self {
            change_id: change_id.into(),
            passed: false,
            errors,
            unresolved_external_deps,
        }
    }
}

/// Fail-closed pure Cairn change admission evaluator for merge-train enqueue.
pub fn evaluate_cairn_change_admission(
    pr_number: u64,
    change_id: Option<&str>,
    verdict: Option<&CairnChangeAdmissionVerdict>,
    config: &CairnMergeTrainGateConfig,
) -> Result<(), MergeTrainError> {
    if !config.enabled {
        return Ok(());
    }

    let Some(expected_change_id) = change_id else {
        if config.require_change_id {
            return Err(MergeTrainError::CairnGateRejected {
                pr_number,
                change_id: String::new(),
                rejection_count: 1,
                summary: "PR is missing required Cairn change_id".to_string(),
            });
        }
        return Ok(());
    };

    validate_ident("change_id", expected_change_id)?;

    let Some(verdict) = verdict else {
        return Err(MergeTrainError::CairnGateRejected {
            pr_number,
            change_id: expected_change_id.to_string(),
            rejection_count: 1,
            summary: format!(
                "Cairn change `{expected_change_id}` requires a passing Cairn validation verdict before merge-train admission"
            ),
        });
    };

    if verdict.change_id != expected_change_id {
        return Err(MergeTrainError::CairnGateRejected {
            pr_number,
            change_id: expected_change_id.to_string(),
            rejection_count: 1,
            summary: format!(
                "Cairn verdict change_id `{}` does not match enqueue change_id `{expected_change_id}`",
                verdict.change_id
            ),
        });
    }

    let total_issues = verdict
        .errors
        .len()
        .saturating_add(verdict.unresolved_external_deps.len());

    if !verdict.passed || total_issues > 0 {
        let summary = if let Some(first_error) = verdict.errors.first() {
            first_error.clone()
        } else if let Some(first_dep) = verdict.unresolved_external_deps.first() {
            format!("unresolved external_depends_on blocker `{first_dep}`")
        } else {
            format!("Cairn change `{expected_change_id}` failed validation")
        };
        return Err(MergeTrainError::CairnGateRejected {
            pr_number,
            change_id: expected_change_id.to_string(),
            rejection_count: total_issues.max(1),
            summary,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn admits_valid_cairn_change_verdict_and_rejects_malformed_or_blocked() {
        let cfg = CairnMergeTrainGateConfig::strict();
        let passing = CairnChangeAdmissionVerdict::passed("cairn-100x-spine");
        assert_eq!(
            evaluate_cairn_change_admission(42, Some("cairn-100x-spine"), Some(&passing), &cfg),
            Ok(())
        );

        let missing_verdict =
            evaluate_cairn_change_admission(42, Some("cairn-100x-spine"), None, &cfg);
        assert!(matches!(
            missing_verdict,
            Err(MergeTrainError::CairnGateRejected { pr_number: 42, .. })
        ));

        let mismatched = CairnChangeAdmissionVerdict::passed("other-change");
        assert!(matches!(
            evaluate_cairn_change_admission(42, Some("cairn-100x-spine"), Some(&mismatched), &cfg),
            Err(MergeTrainError::CairnGateRejected { pr_number: 42, .. })
        ));

        let malformed = CairnChangeAdmissionVerdict::rejected(
            "cairn-100x-spine",
            vec!["cairn-100x-spine: metadata.json contains unknown field `depend_on`".to_string()],
            Vec::new(),
        );
        assert!(matches!(
            evaluate_cairn_change_admission(42, Some("cairn-100x-spine"), Some(&malformed), &cfg),
            Err(MergeTrainError::CairnGateRejected {
                pr_number: 42,
                rejection_count: 1,
                ..
            })
        ));

        // Even if `passed` was forged as `true`, unresolved external deps still fail closed!
        let forged_with_blocker = CairnChangeAdmissionVerdict {
            change_id: "cairn-100x-spine".to_string(),
            passed: true,
            errors: Vec::new(),
            unresolved_external_deps: vec!["OnixResearch/vein:fleet-index".to_string()],
        };
        assert!(matches!(
            evaluate_cairn_change_admission(
                42,
                Some("cairn-100x-spine"),
                Some(&forged_with_blocker),
                &cfg
            ),
            Err(MergeTrainError::CairnGateRejected {
                pr_number: 42,
                rejection_count: 1,
                ..
            })
        ));
    }
}
