pub(crate) mod checks;

pub(super) fn apply_result(
    mut state: crate::frontier::FrontierState,
    event: &crate::model::ResultEvent,
) -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    if event.campaign_id != state.admission.campaign_id {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    let observation = event.observation.clone().derive()?;
    if observation != event.observation {
        return Err(crate::error::CampaignError::MalformedIdentity);
    }
    let outstanding_index =
        crate::frontier::settlement::checks::validate_observation(&state, &observation)?;
    let expected = crate::model::derive_event_id(
        &crate::model::ControlEventKind::ResultObserved,
        event.campaign_id,
        event.state_before_id,
        &[observation.result_id],
    )?;
    if expected != event.event_id {
        return Err(crate::error::CampaignError::MalformedIdentity);
    }
    let candidate_id = state.outstanding[outstanding_index].candidate_id;
    let child_depth = state.candidate(candidate_id)?.candidate.depth;
    debug_assert!(outstanding_index < state.outstanding.len());
    if let Some(reward) = observation.reward {
        let (total, samples) = state.rewards.entry(candidate_id).or_default();
        *total = total
            .checked_add(u128::from(reward))
            .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
        *samples = samples
            .checked_add(1)
            .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
    }
    Ok(record_observation(
        state,
        &observation,
        outstanding_index,
        child_depth,
    ))
}

/// Records one validated result. Lookups binary search the canonical (sorted) entries, and new
/// entries are inserted at their canonical position; the result's children, payloads and findings
/// are unique within it (validated), so no key repeats.
// r[impl campaign.fd.identity]
// r[impl campaign.fd.reservation]
// r[impl campaign.fork]
fn record_observation(
    mut state: crate::frontier::FrontierState,
    observation: &crate::model::ResultObservation,
    outstanding_index: usize,
    child_depth: u64,
) -> crate::frontier::FrontierState {
    debug_assert_eq!(
        state
            .outstanding
            .get(outstanding_index)
            .map(|selection| selection.selection_id),
        Some(observation.selection_id)
    );
    debug_assert!(
        state
            .accepted_results
            .binary_search(&observation.result_id)
            .is_err()
    );
    let prior_discoveries = state.discoveries.len();
    state = record_children(state, observation, child_depth);
    state = update_stall_count(state, prior_discoveries);
    state = record_findings(state, observation);
    state.payload_bindings = crate::identity::collection::inserted_sorted(
        core::mem::take(&mut state.payload_bindings),
        crate::frontier::PayloadBinding {
            payload_id: observation.payload_id,
            owner_id: observation.result_id,
        },
        |binding| binding.payload_id,
    );
    state.accepted_results = crate::identity::collection::inserted_sorted(
        core::mem::take(&mut state.accepted_results),
        observation.result_id,
        |id| *id,
    );
    let settled = state.outstanding.remove(outstanding_index);
    debug_assert_eq!(settled.selection_id, observation.selection_id);
    settle(state, settled.selection_id, observation.result_id)
}

const fn update_stall_count(
    mut state: crate::frontier::FrontierState,
    prior_discoveries: usize,
) -> crate::frontier::FrontierState {
    if state.admission.bounds.max_outstanding == 1 {
        if state.discoveries.len() > prior_discoveries || state.improved_while_outstanding {
            state.stalled_results = 0;
        } else {
            // Each increment settles a distinct admitted selection, whose count fits in u64.
            state.stalled_results = state.stalled_results.saturating_add(1);
        }
        state.improved_while_outstanding = false;
    }
    state
}

/// Records one settled selection with the result or closure that settled it.
fn settle(
    mut state: crate::frontier::FrontierState,
    selection_id: crate::identity::Id,
    settlement_id: crate::identity::Id,
) -> crate::frontier::FrontierState {
    state.settled = crate::identity::collection::inserted_sorted(
        core::mem::take(&mut state.settled),
        crate::frontier::Settlement {
            selection_id,
            settlement_id,
        },
        |settlement| settlement.selection_id,
    );
    state
}

/// Records the result's child moments, reservations, child payload bindings, and first
/// discoveries; a rediscovered child keeps its known moment, payload binding, and discovery.
fn record_children(
    mut state: crate::frontier::FrontierState,
    observation: &crate::model::ResultObservation,
    child_depth: u64,
) -> crate::frontier::FrontierState {
    let known_moments = state.known_moments.len();
    let discoveries = state.discoveries.len();
    for child in &observation.children {
        if !state.has_known_moment(child.child_moment_id) {
            state.known_moments = crate::identity::collection::inserted_sorted(
                core::mem::take(&mut state.known_moments),
                crate::frontier::KnownMoment {
                    moment_id: child.child_moment_id,
                    depth: child_depth,
                },
                |moment| moment.moment_id,
            );
        }
        state.reservations = crate::identity::collection::inserted_sorted(
            core::mem::take(&mut state.reservations),
            child.reservation_id,
            |id| *id,
        );
        if state.payload_owner(child.event_payload_id).is_none() {
            state.payload_bindings = crate::identity::collection::inserted_sorted(
                core::mem::take(&mut state.payload_bindings),
                crate::frontier::PayloadBinding {
                    payload_id: child.event_payload_id,
                    owner_id: child.child_moment_id,
                },
                |binding| binding.payload_id,
            );
        }
        if state.discovery(child.child_moment_id).is_none() {
            state.discoveries = crate::identity::collection::inserted_sorted(
                core::mem::take(&mut state.discoveries),
                crate::frontier::StableDiscovery {
                    child_moment_id: child.child_moment_id,
                    discovery_id: child.discovery_id,
                    event_payload_id: child.event_payload_id,
                    first_result_id: observation.result_id,
                },
                |discovery| discovery.child_moment_id,
            );
        }
    }
    debug_assert!(state.known_moments.len() >= known_moments);
    debug_assert!(state.discoveries.len() >= discoveries);
    state
}

/// Records the result's findings that are not accepted yet; a re-reported finding repeats its
/// accepted source facts (validated) and is recorded once.
fn record_findings(
    mut state: crate::frontier::FrontierState,
    observation: &crate::model::ResultObservation,
) -> crate::frontier::FrontierState {
    let accepted_findings = state.findings.len();
    for finding in &observation.findings {
        let is_accepted = crate::identity::collection::sorted_position(
            &state.findings,
            finding.finding_id,
            |existing| existing.finding_id,
        )
        .is_some();
        if !is_accepted {
            state.findings = crate::identity::collection::inserted_sorted(
                core::mem::take(&mut state.findings),
                finding.clone(),
                |existing| existing.finding_id,
            );
        }
    }
    debug_assert!(state.findings.len() >= accepted_findings);
    debug_assert!(
        state.findings.len() <= accepted_findings.saturating_add(observation.findings.len())
    );
    state
}

pub(super) fn apply_closure(
    mut state: crate::frontier::FrontierState,
    event: &crate::model::ClosureEvent,
) -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    if event.campaign_id != state.admission.campaign_id {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    let outstanding_index =
        crate::frontier::settlement::checks::validate_closure(&state, &event.closure)?;
    let expected = crate::model::derive_event_id(
        &crate::model::ControlEventKind::UnobservedClosed,
        event.campaign_id,
        event.state_before_id,
        &[
            event.closure.closure_id,
            event.closure.selection_id,
            event.closure.reason_id,
        ],
    )?;
    if expected != event.event_id {
        return Err(crate::error::CampaignError::MalformedIdentity);
    }
    state.stalled_results = 0;
    state.improved_while_outstanding = false;
    let removed = state.outstanding.remove(outstanding_index);
    debug_assert_eq!(removed.selection_id, event.closure.selection_id);
    debug_assert!(event.closure.uncertainty_acknowledged);
    Ok(settle(
        state,
        removed.selection_id,
        event.closure.closure_id,
    ))
}
