//! Stale, unknown, crossed, and non-retained retirement requests fail without mutation.

fn edited(
    base: &campaign_core::RetirementRequest,
    edit: impl FnOnce(&mut campaign_core::RetirementRequest),
) -> campaign_core::RetirementRequest {
    let mut request = base.clone();
    edit(&mut request);
    request
}

fn other(kind: campaign_core::IdKind, label: &'static [u8]) -> campaign_core::Id {
    crate::suite::admission::xid(kind, label)
}

/// Each edit of a valid retirement with its refusal: a stale state names both states and an
/// unknown candidate names the candidate.
fn refusal_cases(
    valid: &campaign_core::RetirementRequest,
    admitted: &campaign_core::FrontierState,
    state: &campaign_core::FrontierState,
) -> [(
    campaign_core::RetirementRequest,
    campaign_core::CampaignError,
); 5] {
    let crossed = campaign_core::CampaignError::CrossedIdentity;
    let unknown = other(campaign_core::IdKind::Candidate, b"unknown");
    assert_ne!(admitted.state_id(), state.state_id());
    assert!(state.candidate(unknown).is_err());
    [
        (
            edited(valid, |request| request.state_id = admitted.state_id()),
            campaign_core::CampaignError::StaleState {
                current: Some(state.state_id()),
                presented: Some(admitted.state_id()),
            },
        ),
        (
            edited(valid, |request| request.candidate_id = unknown),
            campaign_core::CampaignError::MissingCandidate {
                candidate_id: Some(unknown),
            },
        ),
        (
            edited(valid, |request| {
                request.campaign_id = other(campaign_core::IdKind::Campaign, b"other-campaign");
            }),
            crossed.clone(),
        ),
        (
            edited(valid, |request| {
                request.policy_id = other(campaign_core::IdKind::Policy, b"other-policy");
            }),
            crossed.clone(),
        ),
        (
            edited(valid, |request| {
                request.adapter_id = other(campaign_core::IdKind::Adapter, b"other-adapter");
            }),
            crossed,
        ),
    ]
}

#[test]
// r[verify campaign.retirement.invalid]
fn stale_unknown_crossed_and_non_retained_requests_are_denied_without_mutation()
-> Result<(), String> {
    let (events, admitted) = crate::suite::admission::initial_state()?;
    let (events, state, candidate_id) = crate::suite::fixture::guided(
        events,
        &admitted,
        b"target",
        crate::suite::constants::RANK_HIGH,
    )?;
    let valid = crate::suite::fixture::retirement(
        &state,
        candidate_id,
        campaign_core::RetirementOrigin::Consumer,
    );
    for (request, expected) in refusal_cases(&valid, &admitted, &state) {
        assert_eq!(
            crate::suite::fixture::denial(campaign_core::retire_candidate(&state, request))?,
            expected
        );
        crate::suite::fixture::assert_unchanged(&events, &state)?;
    }
    let (events, retired, _retirement) = crate::suite::retirements::retire(
        events,
        &state,
        candidate_id,
        campaign_core::RetirementOrigin::Consumer,
    )?;
    let again = crate::suite::fixture::retirement(
        &retired,
        candidate_id,
        campaign_core::RetirementOrigin::Policy,
    );
    assert_eq!(
        crate::suite::fixture::denial(campaign_core::retire_candidate(&retired, again))?,
        campaign_core::CampaignError::InvalidRetirement
    );
    crate::suite::fixture::assert_unchanged(&events, &retired)
}

#[test]
// r[verify campaign.retirement.invalid]
fn replay_rejects_a_crossed_or_forged_retirement() -> Result<(), String> {
    let (events, state) = crate::suite::admission::initial_state()?;
    let (events, state, candidate_id) = crate::suite::fixture::guided(
        events,
        &state,
        b"forged",
        crate::suite::constants::RANK_HIGH,
    )?;
    let event = campaign_core::retire_candidate(
        &state,
        crate::suite::fixture::retirement(
            &state,
            candidate_id,
            campaign_core::RetirementOrigin::Consumer,
        ),
    )
    .map_err(crate::suite::fixture::err)?;
    let campaign_core::CampaignControlEvent::CandidateRetired(valid) = event else {
        return Err(String::from("expected a retirement event"));
    };
    let mut crossed_policy = valid.clone();
    crossed_policy.policy_id = other(campaign_core::IdKind::Policy, b"forged-policy");
    crossed_policy.invalidation_id =
        campaign_core::derive_retirement_invalidation_id(&crossed_policy)
            .map_err(crate::suite::fixture::err)?;
    crossed_policy.event_id = campaign_core::derive_event_id(
        &campaign_core::ControlEventKind::CandidateRetired,
        crossed_policy.campaign_id,
        crossed_policy.state_before_id,
        &[
            crossed_policy.candidate_id,
            crossed_policy.reason_id,
            crossed_policy.invalidation_id,
        ],
    )
    .map_err(crate::suite::fixture::err)?;
    assert_eq!(
        crate::suite::fixture::replay_denial(
            &events,
            campaign_core::CampaignControlEvent::CandidateRetired(crossed_policy)
        )?,
        campaign_core::CampaignError::CrossedIdentity
    );
    let mut forged_invalidation = valid;
    forged_invalidation.origin = campaign_core::RetirementOrigin::Policy;
    assert_eq!(
        crate::suite::fixture::replay_denial(
            &events,
            campaign_core::CampaignControlEvent::CandidateRetired(forged_invalidation)
        )?,
        campaign_core::CampaignError::MalformedIdentity
    );
    Ok(())
}
