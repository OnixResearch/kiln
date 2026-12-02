//! Cross-check obligation completion against canonical checks and authoritative verdict.

use alloc::string::ToString;

/// Decide whether canonical checks and authoritative completion discharge the
/// contract's obligations, using the producer's evaluation of `evaluated`.
// r[impl kiln.selected_work.completion]
pub fn decide_obligation_completion(
    contract: &super::super::pact::AttemptSnapshotContract,
    evaluated: &super::super::model::AdmittedSelectedWork,
    candidate: &crate::types::ContentId,
    checks: &[super::types::CanonicalCheckObservation],
    authoritative: Option<&super::types::AuthoritativeCompletion>,
) -> crate::types::CoreResult<super::types::ObligationCompletion> {
    contract.verify()?;
    if checks.len() > super::super::model::MAX_CHECK_OBSERVATIONS {
        return Err(crate::hopper::backlog::refusal(
            "selected_work_check_bound",
            "selected_work.checks",
            "canonical check observations exceed their bound",
        ));
    }
    let bound = &contract.snapshot;
    let mut gaps = alloc::collections::BTreeSet::new();
    let scope = bound
        .plan()
        .map_or(bound.selection.change.as_str(), |plan| {
            plan.definition_id.as_str()
        });
    check_snapshot_alignment(bound, evaluated, scope, &mut gaps);
    let checks_used = match (bound.plan(), evaluated.plan()) {
        (Some(bound_plan), Some(plan)) => {
            if bound_plan.binding != plan.binding {
                record_gap(
                    &mut gaps,
                    scope,
                    super::types::GapReason::StalePolicy,
                    super::super::model::REPLAN_OWNER,
                    None,
                );
            } else if bound_plan.predicate != plan.predicate {
                record_gap(
                    &mut gaps,
                    scope,
                    super::types::GapReason::ChangedSelection,
                    super::super::model::REPLAN_OWNER,
                    None,
                );
            }
            super::matchup::obligation_gaps(bound, plan, candidate, checks, &mut gaps)
        }
        _ => {
            record_gap(
                &mut gaps,
                scope,
                super::types::GapReason::ObligationsNotExported,
                super::super::model::LIFECYCLE_OWNER,
                None,
            );
            alloc::vec::Vec::new()
        }
    };
    check_authoritative_completion(bound, candidate, scope, authoritative, &mut gaps);
    if gaps.is_empty()
        && let Some(plan) = evaluated.plan()
    {
        return Ok(super::types::ObligationCompletion::Complete {
            contract: contract.identity.clone(),
            snapshot: evaluated.snapshot.clone(),
            report: plan.evaluation.report.clone(),
            checks: checks_used,
        });
    }
    Ok(super::types::ObligationCompletion::Incomplete {
        contract: contract.identity.clone(),
        gaps: gaps.into_iter().collect(),
    })
}

pub(super) fn record_gap(
    gaps: &mut alloc::collections::BTreeSet<super::types::ObligationGap>,
    obligation: &str,
    reason: super::types::GapReason,
    owner: &str,
    condition: Option<&crate::types::ContentId>,
) {
    gaps.insert(super::types::ObligationGap {
        obligation: obligation.to_string(),
        reason,
        owner: owner.to_string(),
        condition: condition.cloned(),
    });
}

fn check_snapshot_alignment(
    bound: &super::super::model::AdmittedSelectedWork,
    evaluated: &super::super::model::AdmittedSelectedWork,
    scope: &str,
    gaps: &mut alloc::collections::BTreeSet<super::types::ObligationGap>,
) {
    if evaluated.selection != bound.selection
        || evaluated.cohort.verification_subject != bound.cohort.verification_subject
    {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StaleSubject,
            super::super::model::REPLAN_OWNER,
            None,
        );
    }
    if evaluated.cohort.context != bound.cohort.context {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StaleContext,
            super::super::model::REPLAN_OWNER,
            None,
        );
    }
    if evaluated.policy != bound.policy || evaluated.profile_identity != bound.profile_identity {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StalePolicy,
            super::super::model::REPLAN_OWNER,
            None,
        );
    }
}

fn check_authoritative_completion(
    bound: &super::super::model::AdmittedSelectedWork,
    candidate: &crate::types::ContentId,
    scope: &str,
    authoritative: Option<&super::types::AuthoritativeCompletion>,
    gaps: &mut alloc::collections::BTreeSet<super::types::ObligationGap>,
) {
    let Some(result) = authoritative else {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::AuthoritativeMissing,
            super::super::model::VERIFICATION_OWNER,
            None,
        );
        return;
    };
    if result.subject != bound.cohort.verification_subject {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StaleSubject,
            super::super::model::VERIFICATION_OWNER,
            None,
        );
    }
    if result.policy != bound.policy {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StalePolicy,
            super::super::model::VERIFICATION_OWNER,
            None,
        );
    }
    if &result.candidate != candidate {
        record_gap(
            gaps,
            scope,
            super::types::GapReason::StaleCandidate,
            super::super::model::VERIFICATION_OWNER,
            None,
        );
    }
    match result.verdict {
        super::types::AuthoritativeVerdict::Passed => {}
        super::types::AuthoritativeVerdict::Failed => record_gap(
            gaps,
            scope,
            super::types::GapReason::AuthoritativeFailed,
            super::super::model::VERIFICATION_OWNER,
            None,
        ),
        super::types::AuthoritativeVerdict::Unknown => record_gap(
            gaps,
            scope,
            super::types::GapReason::AuthoritativeUnknown,
            super::super::model::VERIFICATION_OWNER,
            None,
        ),
    }
}
