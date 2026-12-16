//! AST-migrating `.qual` annotation drift projection and Wave 4 durable
//! Lattice `Approval` checkpoint veto gate (`kiln.review.qual-annotation-veto.v1`).
//!
//! Enforces two non-negotiable governance invariants:
//! 1. `ANNOTATION_DRIFT=DRIFT_VETO` strictly overrides `REVIEW_CLASS=verified_derived`
//!    and forces Wave 4's durable Lattice `Approval` checkpoint to suspend.
//! 2. `prohibit_self_approval = true` is mandatory: any attempt to weaken the
//!    policy or self-approve (approver == author or approver == proposer) fails
//!    closed immediately.

use std::collections::BTreeSet;
use std::fmt;

use kiln_review_core::recipe_verification::ReviewSurfacePartition;
use serde::{Deserialize, Serialize};

/// Canonical schema version for `.qual` annotation drift veto decisions.
pub const QUAL_ANNOTATION_VETO_SCHEMA: &str = "kiln.review.qual-annotation-veto.v1";
/// Domain tag separating deterministic approval-checkpoint decision digests.
pub const QUAL_VETO_DECISION_DOMAIN: &str = "kiln.review.qual-annotation-veto.decision.v1";
/// Maximum `.qual` concerns evaluated in one candidate projection.
pub const MAX_QUAL_CONCERNS: usize = 1024;
/// Maximum UTF-8 byte length for identifiers and concern summaries.
pub const MAX_REVIEW_FIELD_BYTES: usize = 512;

/// `.qual` annotation drift classification emitted by Wave 5 governance checks.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationDriftStatus {
    /// No unresolved blocking `.qual` concern intersects the candidate's semantic delta.
    Clean,
    /// One or more unresolved blocking `.qual` concerns intersect the candidate's
    /// semantic delta; overrides `REVIEW_CLASS=verified_derived` and suspends Approval.
    DriftVeto,
}

impl AnnotationDriftStatus {
    /// Exact environment/gate signal string consumed by Lattice `Condition` nodes.
    #[must_use]
    pub const fn as_signal_str(self) -> &'static str {
        match self {
            Self::Clean => "ANNOTATION_DRIFT=CLEAN",
            Self::DriftVeto => "ANNOTATION_DRIFT=DRIFT_VETO",
        }
    }
}

/// Review surface class for Wave 4 conditional Approval bypass routing.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewClass {
    /// Pure mechanical derivation verified via clean replay (`REVIEW_CLASS=verified_derived`).
    VerifiedDerived,
    /// Irreducible creative/hand-authored residual delta.
    IrreducibleDelta,
    /// Fixed-output inference boundary requiring explicit provenance approval.
    FodPinnedBoundary,
    /// Signing ceremony (e.g. Noble `.text` release signing).
    SigningCeremony,
}

impl ReviewClass {
    /// Exact environment/gate signal string consumed by Wave 4's `Condition` node.
    #[must_use]
    pub const fn as_signal_str(self) -> &'static str {
        match self {
            Self::VerifiedDerived => "REVIEW_CLASS=verified_derived",
            Self::IrreducibleDelta => "REVIEW_CLASS=irreducible_delta",
            Self::FodPinnedBoundary => "REVIEW_CLASS=fod_pinned_boundary",
            Self::SigningCeremony => "REVIEW_CLASS=signing_ceremony",
        }
    }

    /// Maps `kiln-review-core`'s [`ReviewSurfacePartition`] into [`ReviewClass`].
    #[must_use]
    pub const fn from_partition(partition: ReviewSurfacePartition) -> Self {
        match partition {
            ReviewSurfacePartition::VerifiedDerived => Self::VerifiedDerived,
            ReviewSurfacePartition::IrreducibleDelta => Self::IrreducibleDelta,
            ReviewSurfacePartition::FodPinnedBoundary => Self::FodPinnedBoundary,
        }
    }
}

/// Severity of one AST-migrating `.qual` annotation concern.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualConcernSeverity {
    /// Unresolved blocking concern triggers `ANNOTATION_DRIFT=DRIFT_VETO`.
    BlockingConcern,
    /// Non-blocking informational note.
    AdvisoryNote,
}

/// Single `.qual` annotation attached to an AST symbol or file path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualConcern {
    pub concern_id: String,
    pub file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ast_symbol: Option<String>,
    pub severity: QualConcernSeverity,
    pub resolved: bool,
    pub summary: String,
}

/// Candidate's semantic delta footprint and Wave 4 review classification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticDeltaFootprint {
    pub candidate_id: String,
    pub author_actor: String,
    pub review_class: ReviewClass,
    pub artifact_digest: String,
    pub changed_files: BTreeSet<String>,
    pub changed_ast_symbols: BTreeSet<String>,
}

/// Wave 4 durable Lattice `Approval` checkpoint authority context.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalAuthorityContext {
    pub gate_id: String,
    pub proposer_actor: String,
    /// Mandatory Wave 4 invariant: MUST remain `true`.
    pub prohibit_self_approval: bool,
    /// Optional non-self approver attempting to resume a suspended checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver_actor: Option<String>,
    /// Canonical 64-hex BLAKE3 Basalt/UCAN approval receipt digest when resuming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_receipt_digest: Option<String>,
}

/// Reason why Wave 4's durable Lattice `Approval` checkpoint suspended execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalSuspendReason {
    /// `ANNOTATION_DRIFT=DRIFT_VETO` overrode `REVIEW_CLASS=verified_derived`.
    AnnotationDriftVetoOverride,
    /// Candidate review class requires human/operator approval even when drift is clean.
    ReviewClassRequiresApproval,
    /// Both `ANNOTATION_DRIFT=DRIFT_VETO` and non-`verified_derived` review class triggered.
    DriftVetoAndReviewClass,
}

/// Fail-closed policy or validation error for `.qual` veto / Approval evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationVetoError {
    InvalidIdentifier {
        field: String,
    },
    InvalidDigest {
        field: String,
    },
    TooManyConcerns {
        count: usize,
        max: usize,
    },
    /// `prohibit_self_approval` was set to `false`; Wave 4 policy fails closed.
    SelfApprovalPolicyWeakened,
    /// Approver matched either the candidate author or the checkpoint proposer.
    SelfApprovalProhibited {
        actor: String,
    },
    /// Approver attempted to resume without a valid canonical 64-hex approval receipt.
    MissingOrInvalidApprovalReceipt,
}

impl fmt::Display for AnnotationVetoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field } => {
                write!(f, "field '{field}' is empty, oversized, or invalid")
            }
            Self::InvalidDigest { field } => {
                write!(f, "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest")
            }
            Self::TooManyConcerns { count, max } => {
                write!(f, "qual concern count {count} exceeds bound {max}")
            }
            Self::SelfApprovalPolicyWeakened => {
                write!(f, "prohibit_self_approval must be true on Wave 4 Approval checkpoints")
            }
            Self::SelfApprovalProhibited { actor } => write!(
                f,
                "self-approval prohibited: actor '{actor}' cannot approve their own candidate"
            ),
            Self::MissingOrInvalidApprovalReceipt => write!(
                f,
                "resuming a suspended Approval checkpoint requires a canonical 64-hex approval_receipt_digest"
            ),
        }
    }
}

impl std::error::Error for AnnotationVetoError {}

/// Closed-world decision emitted by [`evaluate_qual_annotation_veto`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalCheckpointDecision {
    /// `REVIEW_CLASS=verified_derived` AND `ANNOTATION_DRIFT=CLEAN`: skip durable
    /// Approval via Wave 4's skipped-branch `Merge(First)` fast path.
    FastPathBypassAllowed {
        candidate_id: String,
        review_class: ReviewClass,
        annotation_drift: AnnotationDriftStatus,
        decision_digest: String,
    },
    /// Durable Lattice `Approval` checkpoint MUST suspend awaiting non-self Basalt/UCAN approval.
    SuspendedForApproval {
        candidate_id: String,
        gate_id: String,
        review_class: ReviewClass,
        annotation_drift: AnnotationDriftStatus,
        reason: ApprovalSuspendReason,
        matched_concern_ids: Vec<String>,
        prohibit_self_approval: bool,
        decision_digest: String,
    },
    /// Suspended checkpoint received a valid non-self Basalt/UCAN approval receipt and may resume.
    ApprovedToResume {
        candidate_id: String,
        gate_id: String,
        approver_actor: String,
        annotation_drift: AnnotationDriftStatus,
        matched_concern_ids: Vec<String>,
        approval_receipt_digest: String,
        decision_digest: String,
    },
    /// Policy violation (e.g. self-approval attempt, weakened policy, or invalid input).
    Rejected {
        candidate_id: String,
        reason: AnnotationVetoError,
    },
}

impl ApprovalCheckpointDecision {
    /// Returns `true` iff the candidate may bypass Approval on the fast path.
    #[must_use]
    pub const fn allows_fast_path_bypass(&self) -> bool {
        match self {
            Self::FastPathBypassAllowed { .. } => true,
            Self::SuspendedForApproval { .. }
            | Self::ApprovedToResume { .. }
            | Self::Rejected { .. } => false,
        }
    }

    /// Returns `true` iff the durable Lattice `Approval` checkpoint is suspended.
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        match self {
            Self::SuspendedForApproval { .. } => true,
            Self::FastPathBypassAllowed { .. }
            | Self::ApprovedToResume { .. }
            | Self::Rejected { .. } => false,
        }
    }
}

/// Projects open `.qual` concerns onto `delta` and evaluates Wave 4's conditional
/// durable Lattice `Approval` checkpoint.
///
/// - If any unresolved `BlockingConcern` matches a changed AST symbol or changed
///   file in `delta`, `ANNOTATION_DRIFT=DRIFT_VETO` is raised.
/// - `ANNOTATION_DRIFT=DRIFT_VETO` strictly overrides `REVIEW_CLASS=verified_derived`
///   and forces the durable `Approval` checkpoint to suspend.
/// - `prohibit_self_approval` MUST be `true`, and `approver_actor` MUST differ
///   from both `delta.author_actor` and `approval.proposer_actor`.
// r[impl derive.w4.approval_bypass]
// r[impl derive.w5.annotation_veto]
#[must_use]
pub fn evaluate_qual_annotation_veto(
    delta: &SemanticDeltaFootprint,
    concerns: &[QualConcern],
    approval: &ApprovalAuthorityContext,
) -> ApprovalCheckpointDecision {
    if let Err(reason) = validate_inputs(delta, concerns, approval) {
        return ApprovalCheckpointDecision::Rejected {
            candidate_id: delta.candidate_id.clone(),
            reason,
        };
    }

    // Project unresolved blocking `.qual` concerns onto the candidate's semantic delta.
    let mut matched_concerns: BTreeSet<String> = BTreeSet::new();
    for concern in concerns {
        if concern.resolved || concern.severity != QualConcernSeverity::BlockingConcern {
            continue;
        }
        let symbol_hit = concern
            .ast_symbol
            .as_ref()
            .is_some_and(|sym| delta.changed_ast_symbols.contains(sym));
        let file_hit = delta.changed_files.contains(&concern.file_path);
        if symbol_hit || file_hit {
            matched_concerns.insert(concern.concern_id.clone());
        }
    }

    let matched_concern_ids: Vec<String> = matched_concerns.into_iter().collect();
    let annotation_drift = if matched_concern_ids.is_empty() {
        AnnotationDriftStatus::Clean
    } else {
        AnnotationDriftStatus::DriftVeto
    };

    let requires_approval =
        annotation_drift == AnnotationDriftStatus::DriftVeto
            || delta.review_class != ReviewClass::VerifiedDerived;

    // Even if fast path would apply, validate any supplied approver actor against
    // self-approval so no caller can smuggle a self-approval record.
    if let Some(approver) = &approval.approver_actor {
        let normalized_approver = approver.trim();
        if normalized_approver.is_empty() || normalized_approver.len() > MAX_REVIEW_FIELD_BYTES {
            return ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::InvalidIdentifier {
                    field: "approval.approver_actor".to_owned(),
                },
            };
        }
        if normalized_approver == delta.author_actor.trim()
            || normalized_approver == approval.proposer_actor.trim()
        {
            return ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::SelfApprovalProhibited {
                    actor: normalized_approver.to_owned(),
                },
            };
        }
    }

    if !requires_approval {
        let decision_digest = compute_decision_digest(
            "fast_path_bypass",
            delta,
            approval,
            annotation_drift,
            &matched_concern_ids,
            None,
        );
        return ApprovalCheckpointDecision::FastPathBypassAllowed {
            candidate_id: delta.candidate_id.clone(),
            review_class: delta.review_class,
            annotation_drift,
            decision_digest,
        };
    }

    // Approval is required. If a non-self approver is present, validate their
    // canonical Basalt/UCAN approval receipt digest before resuming.
    if let Some(approver) = &approval.approver_actor {
        let Some(receipt_digest) = &approval.approval_receipt_digest else {
            return ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::MissingOrInvalidApprovalReceipt,
            };
        };
        if !kiln_types::is_hex64(receipt_digest) {
            return ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::MissingOrInvalidApprovalReceipt,
            };
        }
        let decision_digest = compute_decision_digest(
            "approved_to_resume",
            delta,
            approval,
            annotation_drift,
            &matched_concern_ids,
            Some(receipt_digest),
        );
        return ApprovalCheckpointDecision::ApprovedToResume {
            candidate_id: delta.candidate_id.clone(),
            gate_id: approval.gate_id.clone(),
            approver_actor: approver.clone(),
            annotation_drift,
            matched_concern_ids,
            approval_receipt_digest: receipt_digest.clone(),
            decision_digest,
        };
    }

    let reason = match (annotation_drift, delta.review_class) {
        (AnnotationDriftStatus::DriftVeto, ReviewClass::VerifiedDerived) => {
            ApprovalSuspendReason::AnnotationDriftVetoOverride
        }
        (AnnotationDriftStatus::DriftVeto, _) => ApprovalSuspendReason::DriftVetoAndReviewClass,
        (AnnotationDriftStatus::Clean, _) => ApprovalSuspendReason::ReviewClassRequiresApproval,
    };

    let decision_digest = compute_decision_digest(
        "suspended_for_approval",
        delta,
        approval,
        annotation_drift,
        &matched_concern_ids,
        None,
    );

    ApprovalCheckpointDecision::SuspendedForApproval {
        candidate_id: delta.candidate_id.clone(),
        gate_id: approval.gate_id.clone(),
        review_class: delta.review_class,
        annotation_drift,
        reason,
        matched_concern_ids,
        prohibit_self_approval: approval.prohibit_self_approval,
        decision_digest,
    }
}

fn validate_inputs(
    delta: &SemanticDeltaFootprint,
    concerns: &[QualConcern],
    approval: &ApprovalAuthorityContext,
) -> Result<(), AnnotationVetoError> {
    if !approval.prohibit_self_approval {
        return Err(AnnotationVetoError::SelfApprovalPolicyWeakened);
    }
    validate_field(&delta.candidate_id, "delta.candidate_id")?;
    validate_field(&delta.author_actor, "delta.author_actor")?;
    if !kiln_types::is_hex64(&delta.artifact_digest) {
        return Err(AnnotationVetoError::InvalidDigest {
            field: "delta.artifact_digest".to_owned(),
        });
    }
    validate_field(&approval.gate_id, "approval.gate_id")?;
    validate_field(&approval.proposer_actor, "approval.proposer_actor")?;
    if concerns.len() > MAX_QUAL_CONCERNS {
        return Err(AnnotationVetoError::TooManyConcerns {
            count: concerns.len(),
            max: MAX_QUAL_CONCERNS,
        });
    }
    for concern in concerns {
        validate_field(&concern.concern_id, "concern.concern_id")?;
        validate_field(&concern.file_path, "concern.file_path")?;
        validate_field(&concern.summary, "concern.summary")?;
        if let Some(sym) = &concern.ast_symbol {
            validate_field(sym, "concern.ast_symbol")?;
        }
    }
    Ok(())
}

fn validate_field(value: &str, field: &'static str) -> Result<(), AnnotationVetoError> {
    if value.trim().is_empty()
        || value.len() > MAX_REVIEW_FIELD_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(AnnotationVetoError::InvalidIdentifier {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn compute_decision_digest(
    outcome_tag: &str,
    delta: &SemanticDeltaFootprint,
    approval: &ApprovalAuthorityContext,
    drift: AnnotationDriftStatus,
    matched_concerns: &[String],
    receipt_digest: Option<&str>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        QUAL_VETO_DECISION_DOMAIN,
        QUAL_ANNOTATION_VETO_SCHEMA,
        outcome_tag,
        &delta.candidate_id,
        &delta.author_actor,
        delta.review_class.as_signal_str(),
        &delta.artifact_digest,
        &approval.gate_id,
        &approval.proposer_actor,
        drift.as_signal_str(),
    ] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    hasher.update(&[u8::from(approval.prohibit_self_approval)]);
    for cid in matched_concerns {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, cid.as_bytes());
    }
    if let Some(receipt) = receipt_digest {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, receipt.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn verified_derived_delta() -> SemanticDeltaFootprint {
        SemanticDeltaFootprint {
            candidate_id: "cand-w4-fastpath".to_owned(),
            author_actor: "agent-author-1".to_owned(),
            review_class: ReviewClass::VerifiedDerived,
            artifact_digest: hex64('a'),
            changed_files: BTreeSet::from(["crates/kiln-ci-core/src/replay_train.rs".to_owned()]),
            changed_ast_symbols: BTreeSet::from(["replay_train::admit_candidate".to_owned()]),
        }
    }

    fn default_approval() -> ApprovalAuthorityContext {
        ApprovalAuthorityContext {
            gate_id: "derive-world-wave4-creative-delta".to_owned(),
            proposer_actor: "agent-proposer-1".to_owned(),
            prohibit_self_approval: true,
            approver_actor: None,
            approval_receipt_digest: None,
        }
    }

    #[test]
    fn drift_veto_strictly_overrides_verified_derived_and_blocks_fast_path_bypass() {
        let delta = verified_derived_delta();
        let concerns = vec![QualConcern {
            concern_id: "qual-042".to_owned(),
            file_path: "crates/kiln-ci-core/src/other.rs".to_owned(),
            ast_symbol: Some("replay_train::admit_candidate".to_owned()),
            severity: QualConcernSeverity::BlockingConcern,
            resolved: false,
            summary: "AST-migrated safety concern on candidate admission".to_owned(),
        }];

        let decision = evaluate_qual_annotation_veto(&delta, &concerns, &default_approval());
        assert!(!decision.allows_fast_path_bypass());
        assert!(decision.is_suspended());
        match decision {
            ApprovalCheckpointDecision::SuspendedForApproval {
                review_class,
                annotation_drift,
                reason,
                matched_concern_ids,
                prohibit_self_approval,
                decision_digest,
                ..
            } => {
                assert_eq!(review_class, ReviewClass::VerifiedDerived);
                assert_eq!(annotation_drift, AnnotationDriftStatus::DriftVeto);
                assert_eq!(
                    annotation_drift.as_signal_str(),
                    "ANNOTATION_DRIFT=DRIFT_VETO"
                );
                assert_eq!(reason, ApprovalSuspendReason::AnnotationDriftVetoOverride);
                assert_eq!(matched_concern_ids, vec!["qual-042".to_owned()]);
                assert!(prohibit_self_approval);
                assert!(kiln_types::is_hex64(&decision_digest));
            }
            other => assert!(
                other.is_suspended(),
                "expected SuspendedForApproval, got {other:?}"
            ),
        }
    }

    #[test]
    fn rejects_self_approval_and_weakened_prohibit_self_approval_policy() {
        let delta = verified_derived_delta();
        let blocking_concern = vec![QualConcern {
            concern_id: "qual-099".to_owned(),
            file_path: "crates/kiln-ci-core/src/replay_train.rs".to_owned(),
            ast_symbol: None,
            severity: QualConcernSeverity::BlockingConcern,
            resolved: false,
            summary: "Open blocking concern".to_owned(),
        }];

        // Negative test 1: Author trying to self-approve fails closed even with valid receipt.
        let mut author_self = default_approval();
        author_self.approver_actor = Some(delta.author_actor.clone());
        author_self.approval_receipt_digest = Some(hex64('f'));
        assert_eq!(
            evaluate_qual_annotation_veto(&delta, &blocking_concern, &author_self),
            ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::SelfApprovalProhibited {
                    actor: delta.author_actor.clone(),
                },
            }
        );

        // Negative test 2: Proposer trying to self-approve fails closed.
        let mut proposer_self = default_approval();
        proposer_self.approver_actor = Some(proposer_self.proposer_actor.clone());
        proposer_self.approval_receipt_digest = Some(hex64('f'));
        assert_eq!(
            evaluate_qual_annotation_veto(&delta, &blocking_concern, &proposer_self),
            ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::SelfApprovalProhibited {
                    actor: proposer_self.proposer_actor.clone(),
                },
            }
        );

        // Negative test 3: Disabling `prohibit_self_approval` fails closed immediately.
        let mut weakened = default_approval();
        weakened.prohibit_self_approval = false;
        assert_eq!(
            evaluate_qual_annotation_veto(&delta, &[], &weakened),
            ApprovalCheckpointDecision::Rejected {
                candidate_id: delta.candidate_id.clone(),
                reason: AnnotationVetoError::SelfApprovalPolicyWeakened,
            }
        );

        // Positive contrast: Distinct non-self operator with canonical receipt resumes cleanly.
        let mut operator_approval = default_approval();
        operator_approval.approver_actor = Some("brittonr".to_owned());
        operator_approval.approval_receipt_digest = Some(hex64('b'));
        let resumed = evaluate_qual_annotation_veto(&delta, &blocking_concern, &operator_approval);
        assert!(matches!(
            resumed,
            ApprovalCheckpointDecision::ApprovedToResume {
                approver_actor,
                annotation_drift: AnnotationDriftStatus::DriftVeto,
                ..
            } if approver_actor == "brittonr"
        ));
    }

    #[test]
    fn allows_fast_path_bypass_only_when_verified_derived_and_annotation_drift_clean() {
        let delta = verified_derived_delta();
        // Resolved blocking concern and non-intersecting concern must not trigger false veto.
        let non_blocking_concerns = vec![
            QualConcern {
                concern_id: "qual-resolved".to_owned(),
                file_path: "crates/kiln-ci-core/src/replay_train.rs".to_owned(),
                ast_symbol: Some("replay_train::admit_candidate".to_owned()),
                severity: QualConcernSeverity::BlockingConcern,
                resolved: true,
                summary: "Already resolved".to_owned(),
            },
            QualConcern {
                concern_id: "qual-unrelated".to_owned(),
                file_path: "crates/other/src/lib.rs".to_owned(),
                ast_symbol: Some("other::fn".to_owned()),
                severity: QualConcernSeverity::BlockingConcern,
                resolved: false,
                summary: "Does not touch this candidate".to_owned(),
            },
            QualConcern {
                concern_id: "qual-advisory".to_owned(),
                file_path: "crates/kiln-ci-core/src/replay_train.rs".to_owned(),
                ast_symbol: None,
                severity: QualConcernSeverity::AdvisoryNote,
                resolved: false,
                summary: "Informational only".to_owned(),
            },
        ];

        let fast = evaluate_qual_annotation_veto(&delta, &non_blocking_concerns, &default_approval());
        assert!(fast.allows_fast_path_bypass());
        assert!(matches!(
            fast,
            ApprovalCheckpointDecision::FastPathBypassAllowed {
                review_class: ReviewClass::VerifiedDerived,
                annotation_drift: AnnotationDriftStatus::Clean,
                ..
            }
        ));

        // Even with CLEAN drift, creative/FOD review classes still suspend for Approval.
        let mut fod_delta = delta;
        fod_delta.review_class = ReviewClass::FodPinnedBoundary;
        let suspended = evaluate_qual_annotation_veto(&fod_delta, &[], &default_approval());
        assert!(!suspended.allows_fast_path_bypass());
        assert!(suspended.is_suspended());
    }
}
