//! Replay and refusal controls for opt-in adaptive search rules.

mod retention;
mod stop_precedence;

const SATURATION_LIMIT: u64 = 2;
const FIRST_RANK: i64 = 20;
const IMPROVED_RANK: i64 = 21;
const IMPROVED_GUIDANCE_GENERATION: u64 = 2;
const SATURATION_CONTROL_EVENTS: u64 = 32;

type PublishedSelection = (
    crate::suite::planning_support::Events,
    campaign_core::frontier::FrontierState,
    campaign_core::model::SelectionDecision,
);

fn publish(
    events: crate::suite::planning_support::Events,
    state: &campaign_core::frontier::FrontierState,
    profile: &campaign_core::model::SelectionProfile,
) -> Result<PublishedSelection, String> {
    let plan = crate::suite::planning_support::plan_with(state, profile.clone(), None);
    let plan = crate::suite::planning_support::observed(plan)?;
    let decision = crate::suite::planning_support::selected(&plan)?;
    let event = campaign_core::model::SelectionEvent::new(decision.clone(), profile.clone(), None);
    let published = campaign_core::model::CampaignControlEvent::SelectionPublished(
        crate::suite::planning_support::observed(event)?,
    );
    let (events, state) = crate::suite::fixture::append(events, published)?;
    Ok((events, state, decision))
}

fn settle(
    events: crate::suite::planning_support::Events,
    state: &campaign_core::frontier::FrontierState,
    selection: &campaign_core::model::SelectionDecision,
    report_child: bool,
    reward: Option<u16>,
) -> Result<crate::suite::planning_support::History, String> {
    // Using the same child ID and payload tests that a repeat is not progress.
    let (child, payload) = (b"progress-child", b"progress-payload");
    let mut result = crate::suite::observation::result_for(state, selection, child, payload)?;
    if !report_child {
        result.children.clear();
    }
    result.reward = reward;
    let event = campaign_core::policy::admit_result(state, result);
    let event = crate::suite::planning_support::observed(event)?;
    crate::suite::fixture::append(events, event)
}

#[test]
// r[verify campaign.stop.saturation]
// r[verify campaign.selection.valid]
// r[verify campaign.methodology.policy]
fn saturation_counts_observed_stalls_and_resets_on_improvement_or_unknown() -> Result<(), String> {
    let (events, state) = crate::suite::planning_support::admitted_with(|input| {
        input.bounds.max_outstanding = 1;
        input.bounds.max_control_events = SATURATION_CONTROL_EVENTS;
    })?;
    let (events, state, candidate) =
        crate::suite::planning_support::guided(events, &state, b"saturation", FIRST_RANK)?;
    let profile = crate::suite::planning_support::profile_with(|profile| {
        profile.stopping.saturation_limit = Some(SATURATION_LIMIT);
    })?;
    let reason = campaign_core::model::StopReason::SaturationReached {
        stalled_result_count: SATURATION_LIMIT,
    };
    assert_eq!(
        campaign_core::policy::admit_stop(&state, reason.clone()),
        Err(campaign_core::error::CampaignError::InvalidStop)
    );

    let (events, state, first) = publish(events, &state, &profile)?;
    let (events, state) = settle(events, &state, &first, true, None)?;
    assert_eq!(state.stalled_results(), Some(0));
    let (events, state, again) = publish(events, &state, &profile)?;
    let (events, state) = settle(events, &state, &again, true, None)?;
    assert_eq!(state.stalled_results(), Some(1));

    let history = reset_stalls_on_improvement_and_unknown((events, state), candidate, &profile)?;
    record_stop_after_stalls_and_assert_discovery_receipt(history, profile, reason)
}

fn reset_stalls_on_improvement_and_unknown(
    (events, state): crate::suite::planning_support::History,
    candidate: campaign_core::identity::Id,
    profile: &campaign_core::model::SelectionProfile,
) -> Result<crate::suite::planning_support::History, String> {
    let (events, state, improved) = publish(events, &state, profile)?;
    let (events, state, _) = crate::suite::planning_support::guide_ranks(
        events,
        &state,
        candidate,
        &[IMPROVED_RANK],
        IMPROVED_GUIDANCE_GENERATION,
    )?;
    let (events, state) = settle(events, &state, &improved, false, None)?;
    assert_eq!(
        state.stalled_results(),
        Some(0),
        "improvement during a pick counts"
    );
    let (events, state, idle) = publish(events, &state, profile)?;
    let (events, state) = settle(events, &state, &idle, false, None)?;
    assert_eq!(state.stalled_results(), Some(1));
    let (events, state, unknown) = publish(events, &state, profile)?;
    let closure = crate::suite::fixture::closure(&state, &unknown, b"unknown", true)?;
    let event = crate::suite::planning_support::observed(campaign_core::policy::close_unobserved(
        &state, closure,
    ))?;
    let (events, state) = crate::suite::fixture::append(events, event)?;
    assert_eq!(state.stalled_results(), Some(0));
    Ok((events, state))
}

fn record_stop_after_stalls_and_assert_discovery_receipt(
    (mut events, mut state): crate::suite::planning_support::History,
    profile: campaign_core::model::SelectionProfile,
    reason: campaign_core::model::StopReason,
) -> Result<(), String> {
    for _ in 0..SATURATION_LIMIT {
        let (next, selected_state, selection) = publish(events, &state, &profile)?;
        (events, state) = settle(next, &selected_state, &selection, false, None)?;
    }
    assert_eq!(state.stalled_results(), Some(SATURATION_LIMIT));
    let mut without_saturation = profile.clone();
    without_saturation.stopping.saturation_limit = None;
    let without_saturation = crate::suite::planning_support::observed(without_saturation.derive())?;
    let continue_plan = crate::suite::planning_support::observed(
        crate::suite::planning_support::plan_with(&state, without_saturation, None),
    )?;
    assert!(matches!(
        continue_plan.decision,
        campaign_core::model::NextDecision::Select(_)
    ));
    let plan = crate::suite::planning_support::plan_with(&state, profile, None);
    let plan = crate::suite::planning_support::observed(plan)?;
    assert_eq!(
        crate::suite::planning_support::stopped(&plan)?.reason,
        reason
    );
    let frequencies = campaign_core::model::DiscoveryStatistics {
        sightings: 10,
        singletons: 4,
        doubletons: 3,
    };
    assert_eq!(
        campaign_core::model::report_residual_discovery(&state, frequencies),
        Err(campaign_core::error::CampaignError::InvalidStop)
    );
    let event = crate::suite::planning_support::observed(campaign_core::policy::admit_stop(
        &state, reason,
    ))?;
    let (_events, state) = crate::suite::fixture::append(events, event)?;
    let replayed = crate::suite::planning_support::ranked(&state)?;
    assert_eq!(
        state.stopped(),
        Some(&crate::suite::planning_support::stopped(&replayed)?),
        "the replayed stop is returned with the rule disabled"
    );
    let receipt = campaign_core::model::report_residual_discovery(&state, frequencies);
    let receipt = crate::suite::planning_support::observed(receipt)?;
    assert_eq!(receipt.estimate(), (4, 10));
    assert_eq!(
        Some(receipt.stop_id),
        state.stopped().map(|stop| stop.stop_id)
    );
    // Four singletons and three doubletons already account for ten sightings. One more would
    // itself be a singleton and cannot coexist with the reported frequencies.
    assert_eq!(
        campaign_core::model::report_residual_discovery(
            &state,
            campaign_core::model::DiscoveryStatistics {
                sightings: 11,
                ..frequencies
            },
        ),
        Err(campaign_core::error::CampaignError::InvalidReceiptClaim)
    );
    assert_eq!(
        campaign_core::model::report_residual_discovery(
            &state,
            campaign_core::model::DiscoveryStatistics {
                doubletons: u64::MAX,
                ..frequencies
            },
        ),
        Err(campaign_core::error::CampaignError::InvalidReceiptClaim)
    );
    Ok(())
}

#[test]
// r[verify campaign.methodology.policy]
fn pipelined_campaigns_cannot_use_a_sequential_saturation_rule() -> Result<(), String> {
    let (_, state) = crate::suite::planning_support::admitted_with(|input| {
        input.bounds.max_outstanding = 2;
    })?;
    let profile = crate::suite::planning_support::profile_with(|profile| {
        profile.stopping.saturation_limit = Some(SATURATION_LIMIT);
    })?;
    assert_eq!(
        crate::suite::planning_support::plan_with(&state, profile, None),
        Err(campaign_core::error::CampaignError::InvalidConfig)
    );
    Ok(())
}

#[test]
// r[verify campaign.methodology.policy]
fn bandit_tries_both_candidates_before_using_bound_integer_rewards() -> Result<(), String> {
    let (events, state, best_rank, lower_rank) = crate::suite::planning_support::two_guided()?;
    let profile = crate::suite::planning_support::profile_with(|profile| {
        profile.decay = campaign_core::model::SelectionCountDecay::None;
        profile.mode = campaign_core::model::SelectionMode::RewardBandit {
            exploration_weight: 1,
        };
    })?;
    let (events, state, first) = publish(events, &state, &profile)?;
    assert_eq!(first.candidate_id, best_rank);
    let (events, state) = settle(events, &state, &first, false, Some(0))?;
    let (events, state, second) = publish(events, &state, &profile)?;
    assert_eq!(second.candidate_id, lower_rank);
    let mut result = crate::suite::fixture::observation(&state, &second, Vec::new());
    result.reward = Some(u16::MAX);
    let event = crate::suite::planning_support::observed(campaign_core::policy::admit_result(
        &state, result,
    ))?;
    let campaign_core::model::CampaignControlEvent::ResultObserved(mut altered) = event.clone()
    else {
        return Err("expected a result event".into());
    };
    altered.observation.reward = Some(0);
    assert_eq!(
        campaign_core::frontier::apply_control_event(
            state,
            &campaign_core::model::CampaignControlEvent::ResultObserved(altered),
        ),
        Err(campaign_core::error::CampaignError::MalformedIdentity)
    );
    let (events, state) = crate::suite::fixture::append(events, event)?;
    assert_eq!(state.reward_tally(best_rank), (0, 1));
    assert_eq!(state.reward_tally(lower_rank), (u128::from(u16::MAX), 1));
    let (events, state, third) = publish(events, &state, &profile)?;
    assert_eq!(third.candidate_id, lower_rank);
    let closure = crate::suite::fixture::closure(&state, &third, b"unknown-reward", true)?;
    let event = crate::suite::planning_support::observed(campaign_core::policy::close_unobserved(
        &state, closure,
    ))?;
    let (_events, closed) = crate::suite::fixture::append(events, event)?;
    assert_eq!(closed.reward_tally(lower_rank), (u128::from(u16::MAX), 1));
    assert!(matches!(
        crate::suite::planning_support::observed(crate::suite::planning_support::plan_with(
            &closed, profile, None,
        ))?
        .decision,
        campaign_core::model::NextDecision::Select(_)
    ));
    Ok(())
}
