/// Admits consumer-supplied integer guidance for one retained candidate as a relaxation-only
/// update: a first record (discovery), a strict lexicographic improvement, or a coalesced
/// duplicate of the latest record; returns the `GuidanceAdmitted` control event.
///
/// # Errors
///
/// Returns `CampaignStopped` once the campaign stopped; `ControlEventLimitReached` without
/// control-event headroom; `MissingIdentity`, `CrossedIdentity`, or `MalformedIdentity` for an
/// absent, wrong-kind, foreign, or non-canonical identity, profile, or adapter;
/// `InvalidGuidanceShape` for empty ranks, a rank above `max_rank_magnitude`, or a length other
/// than the campaign's rank shape; `MissingCandidate`, `CandidateRetired`, or `CandidatePruned`
/// when the candidate is unknown or not retained; `StaleGuidance` when the generation does not
/// increase; `NonImprovingRelaxation` when the ranks are not strictly better; and
/// `BoundExceeded` when rank dimensions or guidance records exceed their bound.
// r[impl campaign.guidance]
pub fn admit_guidance(
    state: &crate::frontier::FrontierState,
    guidance: crate::model::GuidanceRecord,
) -> crate::error::CampaignResult<crate::model::CampaignControlEvent> {
    crate::policy::validation::ensure_open_for_new_work(state)?;
    let guidance = guidance.derive()?;
    let index = crate::frontier::validation::validate_guidance_shape(state, &guidance)?;
    let dynamics = crate::model::GuidanceDynamics::relaxation(
        state.candidates()[index].latest_guidance.as_ref(),
        &guidance,
    )?;
    record_event(state, guidance, dynamics)
}
/// Admits an explicit revision that invalidates the latest guidance record of one candidate
/// and installs its successor without requiring a rank improvement; returns the
/// `GuidanceAdmitted` control event.
///
/// # Errors
///
/// Returns the stop, headroom, identity, shape, candidate-status, and bound errors of
/// [`admit_guidance`]; `CrossedIdentity` when the request and successor name different
/// candidates or the reason is not a `Reason` identity; `MissingGuidance` when the candidate has
/// no latest record; and `StaleGuidance` when the invalidated record is not the latest or the
/// generation does not increase.
// r[impl campaign.guidance.revision]
pub fn revise_guidance(
    state: &crate::frontier::FrontierState,
    request: crate::model::GuidanceRevisionRequest,
) -> crate::error::CampaignResult<crate::model::CampaignControlEvent> {
    crate::policy::validation::ensure_open_for_new_work(state)?;
    let successor = request.successor.derive()?;
    if request.candidate_id != successor.candidate_id {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    let index = crate::frontier::validation::validate_guidance_shape(state, &successor)?;
    let dynamics = crate::model::GuidanceDynamics::revision(
        state.candidates()[index].latest_guidance.as_ref(),
        &successor,
        request.invalidated_guidance_id,
        request.reason_id,
    )?;
    record_event(state, successor, dynamics)
}
// r[impl campaign.guidance.invalid]
// r[impl campaign.guidance.coalesced]
fn record_event(
    state: &crate::frontier::FrontierState,
    guidance: crate::model::GuidanceRecord,
    dynamics: crate::model::GuidanceDynamics,
) -> crate::error::CampaignResult<crate::model::CampaignControlEvent> {
    if dynamics.adds_record() {
        crate::frontier::validation::next_guidance_record_count(state)?;
    }
    let mut event = crate::model::GuidanceEvent {
        event_id: crate::identity::Id::absent(),
        campaign_id: state.admission().campaign_id,
        state_before_id: state.state_id(),
        admission_outcomes_id: dynamics.outcomes_id(guidance.guidance_id)?,
        guidance,
        dynamics,
    };
    event.event_id = event.expected_event_id()?;
    debug_assert_eq!(event.guidance.campaign_id, state.admission().campaign_id);
    Ok(crate::model::CampaignControlEvent::GuidanceAdmitted(event))
}
