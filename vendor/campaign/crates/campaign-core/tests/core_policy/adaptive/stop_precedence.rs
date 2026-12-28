//! A reached saturation threshold competes with existing bounds and outstanding work.

use crate::suite::planning_support as support;

const ONE_STALL: u64 = 1;
const ONE_FINDING: u64 = 1;
// Five events after the first result; two slots remain, not the three required to select.
const CONTROL_LIMIT: u64 = 7;

fn one_stalled_result(
    selection_bound: Option<u64>,
    control_bound: Option<u64>,
) -> Result<support::History, String> {
    let (events, state) = support::admitted_with(|input| {
        input.bounds.max_outstanding = 1;
        if let Some(bound) = selection_bound {
            input.bounds.max_selections = bound;
        }
        if let Some(bound) = control_bound {
            input.bounds.max_control_events = bound;
        }
    })?;
    let (events, state, _) = support::guided(events, &state, b"stall", super::FIRST_RANK)?;
    let (events, state, selection) = support::select_and_publish(events, &state)?;
    let mut result = crate::suite::fixture::observation(&state, &selection, Vec::new());
    result
        .findings
        .push(crate::suite::fixture::finding(b"finding-during-stall"));
    let event = support::observed(campaign_core::admit_result(&state, result))?;
    let (events, state) = crate::suite::fixture::append(events, event)?;
    assert_eq!(state.stalled_results(), Some(ONE_STALL));
    assert_eq!(state.findings().len(), 1);
    Ok((events, state))
}

#[test]
// r[verify campaign.stop.precedence]
// r[verify campaign.stop.saturation]
fn resource_and_finding_limits_beat_a_simultaneously_reached_stall_limit() -> Result<(), String> {
    let profile = support::profile_with(|profile| {
        profile.stopping.finding_limit = Some(ONE_FINDING);
        profile.stopping.saturation_limit = Some(ONE_STALL);
    })?;
    let reason_id = support::observed(profile.stopping.policy_reason_id())?
        .ok_or("expected a finding-limit reason")?;
    for (selections, control_events, expected) in [
        (
            Some(ONE_STALL),
            None,
            campaign_core::StopReason::SelectionLimitReached,
        ),
        (
            None,
            Some(CONTROL_LIMIT),
            campaign_core::StopReason::ControlEventLimitReached,
        ),
        (
            None,
            None,
            campaign_core::StopReason::PolicyRequested { reason_id },
        ),
    ] {
        let (_, state) = one_stalled_result(selections, control_events)?;
        let plan = support::observed(support::plan_with(&state, profile.clone(), None))?;
        assert_eq!(support::stopped(&plan)?.reason, expected);
    }
    Ok(())
}

#[test]
// r[verify campaign.wait]
// r[verify campaign.stop.saturation]
fn switching_to_saturation_waits_for_work_selected_under_another_profile() -> Result<(), String> {
    let (events, state) = one_stalled_result(None, None)?;
    let (_, pending, _) = support::select_and_publish(events, &state)?;
    let profile = support::profile_with(|profile| {
        profile.stopping.saturation_limit = Some(ONE_STALL);
    })?;
    let request = support::observed(support::plan_with(&pending, profile, None))?;
    assert_eq!(
        request.decision,
        campaign_core::NextDecision::Wait(campaign_core::WaitReason::AwaitingResults)
    );
    assert_eq!(
        campaign_core::admit_stop(
            &pending,
            campaign_core::StopReason::SaturationReached {
                stalled_result_count: ONE_STALL
            },
        ),
        Err(campaign_core::CampaignError::InvalidStop)
    );
    Ok(())
}
