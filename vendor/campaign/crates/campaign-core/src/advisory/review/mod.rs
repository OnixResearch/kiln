//! Mandate-bounded review of an advisory proposal into ordinary control events.

mod admission;
mod checks;

#[derive(Clone, Debug, Eq, PartialEq)]
/// Host request to review one advisory proposal.
// `AdvisoryReview` is the published Campaign core API name of the review request.
pub struct AdvisoryReview {
    /// Mandate the proposal claims.
    pub mandate: super::AdvisoryMandate,
    /// The advisor's proposal.
    pub proposal: super::AdvisoryProposal,
    /// Host's candidate admission rule for the proposal's batch.
    pub admission_rule: crate::model::AdmissionRule,
    /// Host's declared coalescing policy for the proposal's batch.
    pub coalescing_policy_id: crate::identity::Id,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// An admitted proposal: its control events in publication order and its receipt.
// `AdvisoryAdmission` is the published Campaign core API name of an admitted proposal.
pub struct AdvisoryAdmission {
    /// Control events in publication order; the first applies to the reviewed state and each
    /// later one to the state its predecessor produces.
    pub events: alloc::vec::Vec<crate::model::CampaignControlEvent>,
    /// Receipt binding the proposal to the events.
    pub receipt: super::AdvisoryReceipt,
}

/// Reviews one advisory proposal against the exact current state, its mandate, and the host's
/// admission rule and coalescing policy.
///
/// The whole proposal is admitted or refused. Checks run in this order, and the first refusal
/// answers: the mandate and the proposal must each equal their re-derivation; the campaign must
/// not be stopped (`CampaignStopped`); the mandate and the proposal must name this campaign, the
/// proposal must name the mandate and its advisor (`CrossedIdentity`); the proposal must name the
/// current state (`StaleState`) and the brief that [`brief_advisor`](super::brief_advisor)
/// projects for it (`CrossedIdentity`); the coalescing policy must be one; the proposal must hold
/// an action (`UnchangedState`); in canonical action order, every action kind it holds must be
/// granted (`UngrantedAdvice`) and within its grant limit (`AdviceLimitExceeded`); no candidate
/// may be named by two guidance, revision, retirement, or prune actions (`DuplicateIdentity`);
/// and every candidate an action names must be listed in the brief or newly admitted by the
/// proposal's own batch, not merely repeated in it (`UnbriefedCandidate`).
///
/// Admission then builds every action's control event with its existing entry point, against
/// the state the previous event produced: the batch with `admit_candidates`, guidance with
/// `admit_guidance`, revisions with `revise_guidance`, consumer-origin retirements with
/// `retire_candidate`, the prune as an explicit list with `prune_frontier`, and the stop request
/// as a `ConsumerRequested` stop with `admit_stop`. The first refusal of an entry point or of
/// event application refuses the whole proposal.
///
/// # Errors
///
/// Returns the first refusal described above.
// r[impl campaign.advisory.review]
// r[impl campaign.advisory.review.atomic]
// `review_advisory_proposal` is the published Campaign core API name of the proposal review.
pub fn review_advisory_proposal(
    state: &crate::frontier::FrontierState,
    review: AdvisoryReview,
) -> crate::error::CampaignResult<AdvisoryAdmission> {
    let AdvisoryReview {
        mandate,
        proposal,
        admission_rule,
        coalescing_policy_id,
    } = review;
    let brief = checks::check_binding(state, &mandate, &proposal)?;
    coalescing_policy_id.require_kind(crate::identity::IdKind::CoalescingPolicy)?;
    let admission_policy_id = admission_rule.admission_policy_id()?;
    let held_events = checks::check_mandate(&mandate.terms, &proposal)?;
    checks::check_scope(state, &brief, &proposal)?;
    let mut receipt = super::AdvisoryReceipt {
        receipt_id: crate::identity::Id::absent(),
        campaign_id: proposal.campaign_id,
        advisor_id: proposal.advisor_id,
        mandate_id: proposal.mandate_id,
        brief_id: proposal.brief_id,
        proposal_id: proposal.proposal_id,
        source_facts_id: proposal.source_facts_id,
        admission_policy_id,
        coalescing_policy_id,
        state_before_id: state.state_id(),
        state_after_id: state.state_id(),
        event_ids: alloc::vec::Vec::new(),
        non_claims: crate::model::NonClaim::ALL.to_vec(),
        advisory_non_claims: super::AdvisoryNonClaim::ALL.to_vec(),
    };
    let scratch = admission::Scratch {
        state: state.clone(),
        events: alloc::vec::Vec::with_capacity(held_events),
    };
    let scratch = admission::admit_batch(
        scratch,
        proposal.candidates,
        admission_rule,
        coalescing_policy_id,
    )?;
    let scratch = admission::admit_scores(scratch, proposal.guidance, proposal.revisions)?;
    let scratch = admission::admit_retirements(scratch, proposal.retirements)?;
    let scratch = admission::admit_prune(scratch, proposal.prune)?;
    let scratch = admission::admit_stop_request(scratch, proposal.stop_reason_id)?;
    receipt.state_after_id = scratch.state.state_id();
    receipt.event_ids = scratch
        .events
        .iter()
        .map(crate::model::CampaignControlEvent::event_id)
        .collect();
    receipt.receipt_id = super::derive_advisory_receipt_id(&receipt)?;
    debug_assert_eq!(receipt.event_ids.len(), scratch.events.len());
    debug_assert_ne!(receipt.state_after_id, receipt.state_before_id);
    Ok(AdvisoryAdmission {
        events: scratch.events,
        receipt,
    })
}
