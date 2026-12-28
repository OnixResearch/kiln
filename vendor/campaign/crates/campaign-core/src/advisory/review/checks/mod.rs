//! Binding, mandate, and scope checks that run before any advisory action is admitted.

/// Control events of one batch, prune, or stop request.
const ONE_EVENT: usize = 1;

/// Checks that the mandate and the proposal are canonical and bound to the current state, and
/// returns the brief of that state.
// r[impl campaign.advisory.review.crossed]
// r[impl campaign.advisory.review.stale]
// r[impl campaign.advisory.review.empty]
pub(super) fn check_binding(
    state: &crate::frontier::FrontierState,
    mandate: &crate::advisory::AdvisoryMandate,
    proposal: &crate::advisory::AdvisoryProposal,
) -> crate::error::CampaignResult<crate::advisory::AdvisoryBrief> {
    mandate.validate()?;
    proposal.validate()?;
    if state.stopped().is_some() {
        return Err(crate::error::CampaignError::CampaignStopped);
    }
    let campaign_id = state.admission().campaign_id;
    let is_this_campaign =
        mandate.campaign_id == campaign_id && proposal.campaign_id == campaign_id;
    let is_this_mandate =
        proposal.mandate_id == mandate.mandate_id && proposal.advisor_id == mandate.advisor_id;
    if !is_this_campaign || !is_this_mandate {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    state.require_current_state(proposal.campaign_id, proposal.state_id)?;
    let brief = crate::advisory::brief_advisor(state, mandate)?;
    if brief.brief_id != proposal.brief_id {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    debug_assert_eq!(brief.state_id, state.state_id());
    debug_assert_eq!(brief.mandate_id, mandate.mandate_id);
    Ok(brief)
}

/// Checks the proposal against the mandate's grants and returns its control-event count.
// r[impl campaign.advisory.review.ungranted]
// r[impl campaign.advisory.review.limit]
// r[impl campaign.advisory.review.empty]
pub(super) fn check_mandate(
    terms: &crate::advisory::AdvisoryTerms,
    proposal: &crate::advisory::AdvisoryProposal,
) -> crate::error::CampaignResult<usize> {
    let mut events = crate::model::EMPTY_COUNT;
    for action in crate::advisory::AdvisoryActionKind::ALL {
        if !proposal.holds(action) {
            continue;
        }
        let Some(maximum) = terms.max_per_proposal(action) else {
            return Err(crate::error::CampaignError::UngrantedAdvice { action });
        };
        if proposal.count(action)? > maximum {
            return Err(crate::error::CampaignError::AdviceLimitExceeded { action });
        }
        events = events
            .checked_add(action_events(proposal, action))
            .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
    }
    if events == crate::model::EMPTY_COUNT {
        return Err(crate::error::CampaignError::UnchangedState);
    }
    debug_assert!(events >= proposal.guidance.len());
    debug_assert!(events >= proposal.retirements.len());
    Ok(events)
}

/// Control events one held action kind produces: one per guidance record, revision, and
/// retirement, and one for the batch, the prune, and the stop request.
#[cfg_attr(
    dylint_lib = "octet",
    allow(
        tigerstyle::fragile_exhaustive_enum_match,
        reason = "ADVISORY owns the closed action vocabulary; a new action needs an explicit event count"
    )
)]
const fn action_events(
    proposal: &crate::advisory::AdvisoryProposal,
    action: crate::advisory::AdvisoryActionKind,
) -> usize {
    match action {
        crate::advisory::AdvisoryActionKind::Guidance => proposal.guidance.len(),
        crate::advisory::AdvisoryActionKind::Revision => proposal.revisions.len(),
        crate::advisory::AdvisoryActionKind::Retirement => proposal.retirements.len(),
        crate::advisory::AdvisoryActionKind::CandidateBatch
        | crate::advisory::AdvisoryActionKind::Prune
        | crate::advisory::AdvisoryActionKind::Stop => ONE_EVENT,
    }
}

/// Checks that each candidate is named by at most one guidance, revision, retirement, or prune
/// action, and only when the brief lists it or the proposal's batch newly admits it.
///
/// A batch record of a candidate the state already holds does not widen the scope: the batch
/// would only coalesce it or be refused, so it stays outside the advisor's view.
// r[impl campaign.advisory.review.duplicate]
// r[impl campaign.advisory.review.unbriefed]
pub(super) fn check_scope(
    state: &crate::frontier::FrontierState,
    brief: &crate::advisory::AdvisoryBrief,
    proposal: &crate::advisory::AdvisoryProposal,
) -> crate::error::CampaignResult<()> {
    let prune_targets = proposal
        .prune
        .as_ref()
        .map_or(&[][..], |prune| prune.candidates.as_slice());
    let mut named: alloc::vec::Vec<crate::identity::Id> = proposal
        .guidance
        .iter()
        .map(|record| record.candidate_id)
        .chain(
            proposal
                .revisions
                .iter()
                .map(|request| request.candidate_id),
        )
        .chain(
            proposal
                .retirements
                .iter()
                .map(|retirement| retirement.candidate_id),
        )
        .chain(prune_targets.iter().copied())
        .collect();
    named.sort();
    if !crate::identity::unique_sorted_ids(&named) {
        return Err(crate::error::CampaignError::DuplicateIdentity);
    }
    let unbriefed = named.iter().find(|candidate_id| {
        !is_briefed(brief, **candidate_id) && !is_new_in_batch(state, proposal, **candidate_id)
    });
    if let Some(candidate_id) = unbriefed {
        return Err(crate::error::CampaignError::UnbriefedCandidate {
            candidate_id: Some(*candidate_id),
        });
    }
    debug_assert!(crate::identity::unique_sorted_ids(&named));
    debug_assert!(named.len() >= proposal.guidance.len());
    Ok(())
}

/// Whether the brief lists `candidate_id`.
#[cfg_attr(
    dylint_lib = "octet",
    allow(
        tigerstyle::missing_const_fn,
        reason = "ADVISORY owns the scope check; iterator searches with closures cannot run in a const fn"
    )
)]
fn is_briefed(brief: &crate::advisory::AdvisoryBrief, candidate_id: crate::identity::Id) -> bool {
    brief
        .candidates
        .iter()
        .any(|entry| entry.candidate.candidate_id == candidate_id)
}

/// Whether the proposal's batch holds `candidate_id` and the state has not admitted it yet.
#[cfg_attr(
    dylint_lib = "octet",
    allow(
        tigerstyle::missing_const_fn,
        reason = "ADVISORY owns the scope check; iterator searches with closures cannot run in a const fn"
    )
)]
fn is_new_in_batch(
    state: &crate::frontier::FrontierState,
    proposal: &crate::advisory::AdvisoryProposal,
    candidate_id: crate::identity::Id,
) -> bool {
    state.candidate(candidate_id).is_err()
        && proposal
            .candidates
            .iter()
            .any(|record| record.candidate_id == candidate_id)
}
