/// Rebuilds the frontier state by replaying a control lineage from its `CampaignAdmitted`
/// event, applying every later event with [`apply_control_event`] in order.
///
/// # Errors
///
/// Returns `MissingAdmission` when the lineage is empty or does not start with
/// `CampaignAdmitted`; the identity, version, bound, and root errors of `admit_campaign` for an
/// invalid admission; `MalformedIdentity` when the admission event identity is not derived from
/// the admission; and the first error [`apply_control_event`] returns for a later event.
// r[impl campaign.frontier]
pub fn reconstruct(
    events: &[crate::model::CampaignControlEvent],
) -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    let (first, rest) = events
        .split_first()
        .ok_or(crate::error::CampaignError::MissingAdmission)?;
    let crate::model::CampaignControlEvent::CampaignAdmitted {
        event_id,
        admission,
    } = first
    else {
        return Err(crate::error::CampaignError::MissingAdmission);
    };
    let (event_id, admission) = (*event_id, admission.clone());
    admission.validate()?;
    let expected = crate::model::derive_campaign_event_id(&admission)?;
    if event_id != expected {
        return Err(crate::error::CampaignError::MalformedIdentity);
    }
    let known_moments = admission
        .roots
        .iter()
        .map(|root| crate::frontier::KnownMoment {
            moment_id: root.moment_id,
            depth: crate::frontier::ROOT_DEPTH,
        })
        .collect();
    let mut state = crate::frontier::FrontierState {
        admission,
        candidates: alloc::vec::Vec::new(),
        rewards: alloc::collections::BTreeMap::new(),
        outstanding: alloc::vec::Vec::new(),
        accepted_results: alloc::vec::Vec::new(),
        discoveries: alloc::vec::Vec::new(),
        known_moments,
        settled: alloc::vec::Vec::new(),
        reservations: alloc::vec::Vec::new(),
        payload_bindings: alloc::vec::Vec::new(),
        findings: alloc::vec::Vec::new(),
        stopped: None,
        control_event_ids: alloc::collections::BTreeSet::from([event_id]),
        reserved_resources: alloc::vec::Vec::new(),
        selection_count: crate::model::NO_SELECTIONS,
        guidance_record_count: crate::model::NO_SELECTIONS,
        stalled_results: 0,
        improved_while_outstanding: false,
        control_event_count: crate::model::UNIT_COST,
        rank_length: None,
        state_id: crate::frontier::chain::admission_state_id(event_id),
    };
    debug_assert_eq!(state.control_event_ids.len(), 1);
    debug_assert!(crate::policy::validation::keys_strictly_increasing(&state));
    for event in rest {
        state = apply_control_event(state, event)?;
    }
    Ok(state)
}

/// Applies one accepted control event to a reconstructed state: the exact per-event step of
/// `reconstruct`, exposed so hosts can advance state incrementally instead of rebuilding it.
///
/// The state was built by `reconstruct` or by this function, so it is current by construction and
/// is not re-verified. The event must be new, must not be an admission, must be admissible while
/// the campaign is open (or settle prior outstanding work after a stop), and must name the state
/// identity as its `state_before_id`. Every event also counts against `max_control_events`: after
/// it, every outstanding selection must still be able to settle and an open campaign must still be
/// able to record its stop.
///
/// The next state's identity is the chain framing of the input state identity and the event
/// identity, so applying an event never re-hashes the frontier. Folding this function over the
/// events after the admission equals `reconstruct` of the same prefix. The input state is
/// consumed; a caller that keeps a copy observes it unchanged on error.
///
/// # Errors
///
/// Returns `StaleState` for an event built against another state (including a lineage recorded
/// under an earlier state-identity framing), `DuplicateControlEvent` for an already-applied event,
/// `InvalidControlEventOrder` for a second admission, `CampaignStopped` for new work after a stop,
/// `ControlEventLimitReached` past the control-event bound, and the typed replay error of the
/// event's own validation.
// r[impl campaign.frontier]
// r[impl campaign.frontier.chained_identity]
// r[impl campaign.budgets.control_event_reserve]
// r[impl campaign.budgets.overflow]
pub fn apply_control_event(
    state: crate::frontier::FrontierState,
    event: &crate::model::CampaignControlEvent,
) -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    crate::frontier::replay::check_event_not_seen(&state, event.event_id())?;
    if matches!(
        event,
        crate::model::CampaignControlEvent::CampaignAdmitted { .. }
    ) {
        return Err(crate::error::CampaignError::InvalidControlEventOrder);
    }
    crate::frontier::retention::ensure_open_for_event(&state, event)?;
    let presented = event.state_before_id();
    if Some(state.state_id) != presented {
        return Err(crate::error::CampaignError::StaleState {
            current: Some(state.state_id),
            presented,
        });
    }
    crate::frontier::reserve::ensure_control_event_headroom(&state, control_event_effect(event))?;
    let before_count = state.control_event_count;
    let before_id = state.state_id;
    let mut next = crate::frontier::replay::apply_event(state, event)?;
    next.control_event_ids.insert(event.event_id());
    next.control_event_count = before_count
        .checked_add(crate::model::UNIT_COST)
        .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
    next.state_id = crate::frontier::chain::next_state_id(before_id, event.event_id());
    debug_assert!(crate::frontier::reserve::has_control_event_headroom(
        &next,
        crate::frontier::reserve::ControlEventEffect::SETTLEMENT
    )?);
    debug_assert!(crate::policy::validation::keys_strictly_increasing(&next));
    debug_assert!(next.has_control_event(event.event_id()));
    debug_assert_eq!(
        crate::identity::usize_to_u64(next.control_event_ids.len()),
        Ok(next.control_event_count)
    );
    Ok(next)
}
const fn control_event_effect(
    event: &crate::model::CampaignControlEvent,
) -> crate::frontier::reserve::ControlEventEffect {
    match event {
        crate::model::CampaignControlEvent::SelectionPublished(_) => {
            crate::frontier::reserve::ControlEventEffect::SELECTION
        }
        crate::model::CampaignControlEvent::ResultObserved(_)
        | crate::model::CampaignControlEvent::UnobservedClosed(_) => {
            crate::frontier::reserve::ControlEventEffect::SETTLEMENT
        }
        crate::model::CampaignControlEvent::StopAccepted(_) => {
            crate::frontier::reserve::ControlEventEffect::STOP
        }
        crate::model::CampaignControlEvent::CampaignAdmitted { .. }
        | crate::model::CampaignControlEvent::CandidatesAdmitted(_)
        | crate::model::CampaignControlEvent::GuidanceAdmitted(_)
        | crate::model::CampaignControlEvent::CandidateRetired(_)
        | crate::model::CampaignControlEvent::CandidatesPruned(_) => {
            crate::frontier::reserve::ControlEventEffect::NEW_WORK
        }
    }
}
pub(super) fn apply_event(
    state: crate::frontier::FrontierState,
    event: &crate::model::CampaignControlEvent,
) -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    match event {
        crate::model::CampaignControlEvent::CampaignAdmitted { .. } => {
            Err(crate::error::CampaignError::InvalidControlEventOrder)
        }
        crate::model::CampaignControlEvent::CandidatesAdmitted(batch) => {
            crate::frontier::admission::apply_candidates(state, batch)
        }
        crate::model::CampaignControlEvent::GuidanceAdmitted(event) => {
            crate::frontier::admission::apply_guidance(state, event)
        }
        crate::model::CampaignControlEvent::SelectionPublished(event) => {
            crate::frontier::dispatch::apply_selection(state, event)
        }
        crate::model::CampaignControlEvent::ResultObserved(event) => {
            crate::frontier::settlement::apply_result(state, event)
        }
        crate::model::CampaignControlEvent::UnobservedClosed(event) => {
            crate::frontier::settlement::apply_closure(state, event)
        }
        crate::model::CampaignControlEvent::CandidateRetired(event) => {
            crate::frontier::retention::apply_retirement(state, event)
        }
        crate::model::CampaignControlEvent::CandidatesPruned(event) => {
            crate::frontier::retention::apply_prune(state, event)
        }
        crate::model::CampaignControlEvent::StopAccepted(event) => {
            crate::frontier::retention::apply_stop(state, event)
        }
    }
}
pub(super) fn check_event_not_seen(
    state: &crate::frontier::FrontierState,
    event_id: crate::identity::Id,
) -> crate::error::CampaignResult<()> {
    event_id.require_kind(crate::identity::IdKind::Event)?;
    if state.has_control_event(event_id) {
        return Err(crate::error::CampaignError::DuplicateControlEvent);
    }
    Ok(())
}
