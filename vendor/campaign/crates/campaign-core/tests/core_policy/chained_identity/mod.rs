//! `campaign.frontier.chained_identity`: the state identity chains the control lineage, so a
//! lineage recorded under the earlier whole-state identity framing no longer replays.

/// Versioned label of the state-identity chain.
const CHAIN_LABEL: &[u8] = b"frontier-state-chain-v1";

/// The admission-state identity (`eea0ddb1…0a8bec`) that the removed whole-state framing
/// (`frontier-state-v4`) derived for `crate::suite::admission::initial_state`, recorded before
/// that framing was removed.
const WHOLE_STATE_ADMISSION_DIGEST: [u8; campaign_core::DIGEST_LENGTH] = [
    0xee, 0xa0, 0xdd, 0xb1, 0xdc, 0x83, 0xcf, 0xea, 0x41, 0x2c, 0xf6, 0x5c, 0x5a, 0x13, 0x0b, 0xd1,
    0x48, 0x07, 0xb7, 0x70, 0x91, 0x7c, 0xcc, 0xfe, 0xf3, 0x49, 0x01, 0xa6, 0x92, 0x0a, 0x8b, 0xec,
];

/// The first candidate batch after the admission, re-derived as if computed from the state
/// `state_before_id`: every identity it carries that frames the state identity is re-derived.
fn batch_against(
    state: &campaign_core::FrontierState,
    state_before_id: campaign_core::Id,
) -> Result<campaign_core::CampaignControlEvent, String> {
    let honest = crate::suite::planning_support::batch(
        state,
        vec![crate::suite::candidate::record(
            state,
            b"chained-identity",
            crate::suite::constants::COST_ONE,
        )],
    )
    .map_err(crate::suite::fixture::err)?;
    let campaign_core::CampaignControlEvent::CandidatesAdmitted(mut batch) = honest else {
        return Err(format!("expected a candidate batch, got {honest:?}"));
    };
    batch.state_before_id = state_before_id;
    batch.event_id = batch
        .expected_event_id()
        .map_err(crate::suite::fixture::err)?;
    let event = campaign_core::CampaignControlEvent::CandidatesAdmitted(batch);
    assert_eq!(event.state_before_id(), Some(state_before_id));
    assert_eq!(
        event
            .expected_event_id()
            .map_err(crate::suite::fixture::err)?,
        event.event_id()
    );
    Ok(event)
}

/// The fixed test admission's state identity is the chain framing of its admission event
/// identity, not the pinned whole-state identity; a lineage whose first event after the admission
/// names the pinned identity is refused with `StaleState` by reconstruction and by control-event
/// application, while the same event built against the chained identity replays.
#[test]
// r[verify campaign.frontier.chained_identity]
fn a_lineage_recorded_under_the_whole_state_framing_is_stale_state() -> Result<(), String> {
    let (events, state) = crate::suite::admission::initial_state()?;
    let admission = events.first().ok_or("the admission event")?;
    let whole_state = campaign_core::Id {
        kind: campaign_core::IdKind::State,
        digest: WHOLE_STATE_ADMISSION_DIGEST,
    };
    assert_eq!(
        state.state_id(),
        campaign_core::derive_id(
            campaign_core::IdKind::State,
            CHAIN_LABEL,
            &[admission.event_id()]
        )
    );
    assert_ne!(state.state_id(), whole_state);
    let recorded = batch_against(&state, whole_state)?;
    let whole_state_refusal = campaign_core::CampaignError::StaleState {
        current: Some(state.state_id()),
        presented: Some(whole_state),
    };
    assert_eq!(
        crate::suite::fixture::replay_denial(&events, recorded.clone())?,
        whole_state_refusal
    );
    assert_eq!(
        campaign_core::apply_control_event(state.clone(), &recorded).map(|_| ()),
        Err(whole_state_refusal)
    );
    let current = batch_against(&state, state.state_id())?;
    let (_events, next) = crate::suite::fixture::append(events, current.clone())?;
    assert_eq!(
        next.state_id(),
        campaign_core::derive_id(
            campaign_core::IdKind::State,
            CHAIN_LABEL,
            &[state.state_id(), current.event_id()]
        )
    );
    Ok(())
}
