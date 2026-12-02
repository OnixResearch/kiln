//! Deterministic replay of frozen plan review cases into a comparison receipt.

use alloc::string::ToString;

const RECEIPT_NON_CLAIMS: [&str; 3] = [
    "Synthetic cases show the review mechanism and its accounting, not a measured quality gain.",
    "Accepting the first revision unchanged stands in for skim-and-approve; no reviewer behaviour was observed.",
    "An unavailable case is not a pass.",
];

/// Replay every frozen case through the review rules and classify it. A case
/// whose commands are refused fails the receipt.
// r[impl kiln.implementation.plan_review.comparison]
// r[impl kiln.implementation.plan_review.comparison.scenario.frozen]
pub fn plan_review_receipt(
    cases: &super::records::PlanCases,
) -> crate::types::CoreResult<super::records::PlanReviewReceipt> {
    let mut ids = alloc::collections::BTreeSet::new();
    if cases.schema != super::model::PLAN_CASES_SCHEMA
        || !super::diff::is_valid_name(&cases.reviewer)
        || cases.cases.is_empty()
        || cases.cases.len() > super::model::MAX_PLAN_CASES
        || !cases
            .cases
            .iter()
            .all(|case| super::diff::is_valid_name(&case.id) && ids.insert(case.id.as_str()))
    {
        return Err(case_refusal());
    }
    let reviewers = alloc::collections::BTreeSet::from([cases.reviewer.clone()]);
    let mut counts = super::records::CaseCounts::default();
    let mut results = alloc::vec::Vec::with_capacity(cases.cases.len());
    for case in &cases.cases {
        let (first, outcome) = run_case(&cases.work_identity, &reviewers, case)?;
        let count = match outcome {
            super::records::CaseOutcome::Changed { .. } => &mut counts.changed,
            super::records::CaseOutcome::Prevented { .. } => &mut counts.prevented,
            super::records::CaseOutcome::Unchanged { .. } => &mut counts.unchanged,
            super::records::CaseOutcome::Unavailable { .. } => &mut counts.unavailable,
        };
        *count = count.checked_add(1).ok_or_else(case_refusal)?;
        results.push(super::records::CaseResult {
            id: case.id.clone(),
            provenance: case.provenance,
            first,
            outcome,
        });
    }
    let encoded = serde_json::to_vec(cases).map_err(|_| case_refusal())?;
    Ok(super::records::PlanReviewReceipt {
        schema: super::model::PLAN_RECEIPT_SCHEMA.to_string(),
        cases: crate::content_identity(&encoded)?,
        results,
        counts,
        non_claims: RECEIPT_NON_CLAIMS.iter().map(ToString::to_string).collect(),
    })
}

fn run_case(
    work: &crate::types::ContentId,
    reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
    case: &super::records::PlanCase,
) -> crate::types::CoreResult<(Option<crate::types::ContentId>, super::records::CaseOutcome)> {
    let count = u32::try_from(case.revisions.len()).map_err(|_| case_refusal())?;
    let is_in_range = |revision: u32| (1..=count).contains(&revision);
    if !case
        .annotations
        .iter()
        .all(|item| is_in_range(item.revision))
        || !case
            .resolutions
            .iter()
            .all(|item| is_in_range(item.revision))
        || !case.decisions.iter().all(|item| is_in_range(item.revision))
    {
        return Err(case_refusal());
    }
    let mut thread = super::model::PlanThread::default();
    let mut previous = None;
    let mut first = None;
    for (revision, steps) in (1..=count).zip(&case.revisions) {
        let plan = super::model::ImplementationPlan {
            schema: super::model::PLAN_SCHEMA.to_string(),
            work_identity: work.clone(),
            revision,
            previous: previous.clone(),
            author: case.author.clone(),
            steps: steps.clone(),
        };
        let identity = thread.propose(work, &plan)?;
        first.get_or_insert_with(|| identity.clone());
        apply_revision_events(&mut thread, reviewers, case, revision, &identity)?;
        previous = Some(identity);
    }
    classify_case(&thread, first, case.decisions.is_empty())
}

fn apply_revision_events(
    thread: &mut super::model::PlanThread,
    reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
    case: &super::records::PlanCase,
    revision: u32,
    identity: &crate::types::ContentId,
) -> crate::types::CoreResult<()> {
    for item in case
        .annotations
        .iter()
        .filter(|item| item.revision == revision)
    {
        thread.annotate(
            reviewers,
            &super::model::PlanAnnotation {
                id: item.id.clone(),
                plan: identity.clone(),
                reviewer: first_reviewer(reviewers)?,
                region: item.region.clone(),
                note: item.note.clone(),
                blocking: item.blocking,
            },
        )?;
    }
    for item in case
        .resolutions
        .iter()
        .filter(|item| item.revision == revision)
    {
        thread.resolve(
            reviewers,
            &super::model::PlanResolution {
                annotation: item.annotation.clone(),
                plan: identity.clone(),
                reviewer: first_reviewer(reviewers)?,
            },
        )?;
    }
    for item in case
        .decisions
        .iter()
        .filter(|item| item.revision == revision)
    {
        thread.decide(
            reviewers,
            &super::model::PlanDecision {
                plan: identity.clone(),
                reviewer: first_reviewer(reviewers)?,
                verdict: item.verdict,
            },
        )?;
    }
    Ok(())
}

fn classify_case(
    thread: &super::model::PlanThread,
    first: Option<crate::types::ContentId>,
    has_no_decisions: bool,
) -> crate::types::CoreResult<(Option<crate::types::ContentId>, super::records::CaseOutcome)> {
    let Some(first_identity) = first.clone() else {
        return Ok((
            None,
            super::records::CaseOutcome::Unavailable {
                reason: super::records::UnavailableReason::MissingPlan,
            },
        ));
    };
    if has_no_decisions {
        return Ok((
            first,
            super::records::CaseOutcome::Unavailable {
                reason: super::records::UnavailableReason::NotReviewed,
            },
        ));
    }
    let outcome = match thread.gate()? {
        super::model::PlanGate::Accepted { plan } if plan == first_identity => {
            super::records::CaseOutcome::Unchanged { accepted: plan }
        }
        super::model::PlanGate::Accepted { plan } => {
            let initial = thread.plans.first().ok_or_else(case_refusal)?;
            let accepted = thread.plans.last().ok_or_else(case_refusal)?;
            super::records::CaseOutcome::Changed {
                comparison: super::diff::compare_plans(initial, accepted)?,
                accepted: plan,
            }
        }
        gate @ (super::model::PlanGate::NoPlan
        | super::model::PlanGate::Unresolved { .. }
        | super::model::PlanGate::Unreviewed { .. }
        | super::model::PlanGate::ChangesRequested { .. }) => {
            super::records::CaseOutcome::Prevented { gate }
        }
    };
    Ok((first, outcome))
}

fn first_reviewer(
    reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
) -> crate::types::CoreResult<alloc::string::String> {
    reviewers.first().cloned().ok_or_else(case_refusal)
}

fn case_refusal() -> crate::types::Diagnostic {
    super::diff::refusal(
        "implementation_plan_cases",
        "plan_review.cases",
        "plan-review cases are malformed or over bound",
    )
}
