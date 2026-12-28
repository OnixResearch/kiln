//! Deterministic reconstruction: replaying a history twice is equal, and every prefix of a valid
//! history reconstructs to the state recorded when that prefix was accepted, which equals the
//! state incremental control-event application reaches.

fn prefixes_rebuild_recorded_states(
    history: &crate::suite::interpreter::History,
) -> Result<(), String> {
    let first = crate::suite::fixture::observed(campaign_core::reconstruct(&history.events))?;
    let second = crate::suite::fixture::observed(campaign_core::reconstruct(&history.events))?;
    assert_eq!(first, second);
    assert_eq!(&first, history.state()?);
    let mut incremental: Option<campaign_core::FrontierState> = None;
    for (accepted, recorded) in history.checkpoints.iter().enumerate() {
        let prefix = history
            .events
            .get(..=accepted)
            .ok_or_else(|| String::from("every checkpoint has its prefix"))?;
        let replayed = crate::suite::fixture::observed(campaign_core::reconstruct(prefix))?;
        assert_eq!(&replayed, recorded);
        let advanced = match (incremental, prefix.last()) {
            (Some(previous), Some(event)) => crate::suite::fixture::observed(
                campaign_core::apply_control_event(previous, event),
            )?,
            _ => replayed.clone(),
        };
        assert_eq!(advanced, replayed);
        incremental = Some(advanced);
        let control_events = u64::try_from(prefix.len()).map_err(|error| format!("{error}"))?;
        assert_eq!(recorded.control_event_count(), control_events);
    }
    for planning in &history.plannings {
        assert!(
            history
                .checkpoints
                .iter()
                .any(|state| state == &planning.state)
        );
    }
    let last = history
        .events
        .last()
        .cloned()
        .ok_or_else(|| String::from("a history has its admission event"))?;
    let mut duplicated = history.events.clone();
    duplicated.push(last);
    assert_eq!(
        crate::suite::fixture::denied(campaign_core::reconstruct(&duplicated))?,
        campaign_core::CampaignError::DuplicateControlEvent
    );
    Ok(())
}

#[test]
// r[verify campaign.frontier.equal]
// r[verify campaign.functional_core.explicit]
fn every_history_prefix_reconstructs_its_recorded_state() -> Result<(), String> {
    crate::suite::config::check(
        crate::suite::config::HISTORY_CASES,
        &crate::suite::strategies::script(),
        |script| prefixes_rebuild_recorded_states(&crate::suite::interpreter::run(&script)?),
    )
}
