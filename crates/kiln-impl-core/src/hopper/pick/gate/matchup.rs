//! Producer obligation leaf and canonical check matching.

pub(super) fn obligation_gaps(
    bound: &super::super::model::AdmittedSelectedWork,
    plan: &super::super::model::ObligationPlan,
    candidate: &crate::types::ContentId,
    checks: &[super::types::CanonicalCheckObservation],
    gaps: &mut alloc::collections::BTreeSet<super::types::ObligationGap>,
) -> alloc::vec::Vec<crate::types::ContentId> {
    collect_producer_gaps(plan, gaps);
    // Kiln cross-checks every contributing leaf the producer counted as
    // satisfied, and explains the evidence state behind every remaining one.
    let considered: alloc::collections::BTreeSet<&str> = plan
        .evaluation
        .satisfied
        .iter()
        .map(alloc::string::String::as_str)
        .chain(
            plan.evaluation
                .remaining
                .iter()
                .map(|item| item.id.as_str()),
        )
        .collect();
    let total_evidence: usize = plan.nodes.iter().map(|node| node.evidence.len()).sum();
    let mut used = alloc::vec::Vec::with_capacity(total_evidence);
    for node in plan
        .nodes
        .iter()
        .filter(|node| node.contributing_leaf() && considered.contains(node.id.as_str()))
    {
        for requirement in &node.evidence {
            match resolve_requirement_check(bound, candidate, requirement, checks) {
                Ok(check_id) => used.push(check_id),
                Err(reason) => super::assess::record_gap(
                    gaps,
                    &node.id,
                    reason,
                    super::super::model::VERIFICATION_OWNER,
                    Some(&node.condition),
                ),
            }
        }
    }
    used.sort();
    used.dedup();
    used
}

fn collect_producer_gaps(
    plan: &super::super::model::ObligationPlan,
    gaps: &mut alloc::collections::BTreeSet<super::types::ObligationGap>,
) {
    let evaluation = &plan.evaluation;
    if !evaluation.successful_delivery
        || !matches!(
            evaluation.outcome,
            super::super::model::ObligationOutcome::Proved
                | super::super::model::ObligationOutcome::ExceptionAccepted
        )
    {
        super::assess::record_gap(
            gaps,
            &plan.definition_id,
            super::types::GapReason::ProducerNotDelivered,
            super::super::model::LIFECYCLE_OWNER,
            None,
        );
    }
    for remaining in &evaluation.remaining {
        let node = plan.node(&remaining.id);
        let owner = node
            .and_then(|node| node.evidence.first())
            .map_or(super::super::model::LIFECYCLE_OWNER, |item| {
                item.owner.as_str()
            });
        super::assess::record_gap(
            gaps,
            &remaining.id,
            super::types::GapReason::ProducerRemaining,
            owner,
            node.map(|node| &node.condition),
        );
    }
    for node in plan
        .nodes
        .iter()
        .filter(|node| node.selection == super::super::model::NodeSelection::SelectionMissing)
    {
        super::assess::record_gap(
            gaps,
            &node.id,
            super::types::GapReason::SelectionMissing,
            super::super::model::LIFECYCLE_OWNER,
            Some(&node.condition),
        );
    }
}

fn resolve_requirement_check(
    bound: &super::super::model::AdmittedSelectedWork,
    candidate: &crate::types::ContentId,
    requirement: &super::super::model::EvidenceRequirement,
    checks: &[super::types::CanonicalCheckObservation],
) -> Result<crate::types::ContentId, super::types::GapReason> {
    let matching = checks.iter().filter(|check| {
        check.predicate == requirement.predicate
            && check.requirement_id == requirement.requirement_id
            && check.revision == requirement.accepted_revision
    });
    let mut stale = None;
    let mut best: Option<&super::types::CanonicalCheckObservation> = None;
    for check in matching {
        if let Some(reason) = stale_check_reason(bound, candidate, check) {
            stale = stale.or(Some(reason));
            continue;
        }
        let is_accepted = is_check_accepted(requirement.kind, check.state);
        if is_accepted || best.is_none() {
            best = Some(check);
        }
        if is_accepted {
            break;
        }
    }
    match best {
        Some(check) if is_check_accepted(requirement.kind, check.state) => Ok(check.check.clone()),
        Some(check) => Err(check_failure_reason(check.state)),
        None => Err(stale.unwrap_or(super::types::GapReason::MissingCheck)),
    }
}

fn stale_check_reason(
    bound: &super::super::model::AdmittedSelectedWork,
    candidate: &crate::types::ContentId,
    check: &super::types::CanonicalCheckObservation,
) -> Option<super::types::GapReason> {
    if check.subject != bound.cohort.verification_subject {
        return Some(super::types::GapReason::StaleSubject);
    }
    if check.context != bound.cohort.context {
        return Some(super::types::GapReason::StaleContext);
    }
    if check.policy != bound.policy {
        return Some(super::types::GapReason::StalePolicy);
    }
    if &check.candidate != candidate {
        return Some(super::types::GapReason::StaleCandidate);
    }
    None
}

const fn is_check_accepted(
    kind: super::super::model::EvidenceKind,
    state: super::types::CheckState,
) -> bool {
    match kind {
        super::super::model::EvidenceKind::Evidence => {
            matches!(state, super::types::CheckState::Passed)
        }
        super::super::model::EvidenceKind::Applicability => matches!(
            state,
            super::types::CheckState::Passed | super::types::CheckState::Failed
        ),
    }
}

const fn check_failure_reason(state: super::types::CheckState) -> super::types::GapReason {
    match state {
        super::types::CheckState::Failed => super::types::GapReason::FailedCheck,
        super::types::CheckState::Skipped => super::types::GapReason::SkippedCheck,
        super::types::CheckState::Interrupted => super::types::GapReason::InterruptedCheck,
        super::types::CheckState::Unknown | super::types::CheckState::Passed => {
            super::types::GapReason::UnknownCheck
        }
    }
}
