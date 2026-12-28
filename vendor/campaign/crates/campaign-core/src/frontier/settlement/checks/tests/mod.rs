//! Settlement checks over situations no control lineage reaches, built through the test-only
//! fixture.

/// Ordinal of the fixture's one outstanding selection.
const FIRST_ORDINAL: u64 = 1;

fn id(kind: crate::identity::IdKind, label: &[u8]) -> crate::identity::Id {
    crate::frontier::fixture::id(kind, label)
}

/// An outstanding selection under the first root and the derived result that settles it.
fn outstanding_with_result(
    state: &crate::frontier::FrontierState,
) -> crate::error::CampaignResult<(
    crate::model::OutstandingSelection,
    crate::model::ResultObservation,
)> {
    let admission = state.admission();
    let selection = crate::model::OutstandingSelection {
        selection_id: id(crate::identity::IdKind::Selection, b"duplicate-selection"),
        candidate_id: id(crate::identity::IdKind::Candidate, b"duplicate-candidate"),
        parent_moment_id: admission.roots[0].moment_id,
        operation_id: id(crate::identity::IdKind::Operation, b"duplicate-operation"),
        ordinal: FIRST_ORDINAL,
        reserved_costs: alloc::vec::Vec::new(),
    };
    let observation = crate::model::ResultObservation {
        result_id: crate::identity::Id::absent(),
        campaign_id: admission.campaign_id,
        selection_id: selection.selection_id,
        parent_moment_id: selection.parent_moment_id,
        operation_id: selection.operation_id,
        adapter_id: admission.adapter_id,
        payload_id: id(crate::identity::IdKind::EventPayload, b"duplicate-payload"),
        children: alloc::vec::Vec::new(),
        findings: alloc::vec::Vec::new(),
        derived_records: alloc::vec::Vec::new(),
        reward: None,
    }
    .derive()?;
    assert_eq!(observation.selection_id, selection.selection_id);
    assert_eq!(observation.result_id.kind, crate::identity::IdKind::Result);
    Ok((selection, observation))
}

/// A state that already lists the pending result as accepted while its selection is still
/// outstanding (keys still strictly increasing) refuses the result as `DuplicateResult` at intake
/// and at replay, so applying it can neither trip a debug assertion nor list the result twice. No
/// lineage lists an accepted result without settling its selection, so the state is built through
/// the test-only fixture.
#[test]
// r[verify campaign.observations.duplicate]
fn a_state_already_listing_the_result_as_accepted_refuses_it_as_a_duplicate()
-> crate::error::CampaignResult<()> {
    let admitted = crate::frontier::fixture::admitted()?;
    let (selection, observation) = outstanding_with_result(&admitted)?;
    let outstanding = admitted.with_outstanding(selection);
    assert!(crate::policy::admit_result(&outstanding, observation.clone()).is_ok());
    let forged = outstanding.with_accepted_result(observation.result_id);
    assert_eq!(
        crate::policy::admit_result(&forged, observation.clone()),
        Err(crate::error::CampaignError::DuplicateResult)
    );
    let campaign_id = forged.admission().campaign_id;
    let event = crate::model::CampaignControlEvent::ResultObserved(crate::model::ResultEvent {
        event_id: crate::model::derive_event_id(
            &crate::model::ControlEventKind::ResultObserved,
            campaign_id,
            forged.state_id(),
            &[observation.result_id],
        )?,
        campaign_id,
        state_before_id: forged.state_id(),
        observation,
    });
    assert_eq!(
        crate::frontier::apply_control_event(forged, &event),
        Err(crate::error::CampaignError::DuplicateResult)
    );
    Ok(())
}
