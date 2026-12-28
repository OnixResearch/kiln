//! `campaign.receipts.crossed`: a refusal receipt binds the state it was projected for.

/// A state holding one admitted candidate and the refusal of its resubmission under `Reject`.
fn refused() -> Result<
    (
        campaign_core::FrontierState,
        campaign_core::RefusalReceiptRequest,
    ),
    String,
> {
    let (events, state) = crate::suite::fixture::admitted_with(|_| {})?;
    let (events, state, _candidate) = crate::suite::candidate::admit(
        events,
        &state,
        b"history-refused",
        crate::suite::constants::COST_ONE,
    )?;
    let refusal = campaign_core::explain_admission_refusal(
        &state,
        vec![
            crate::suite::candidate::record(
                &state,
                b"history-refused",
                crate::suite::constants::COST_ONE,
            )
            .derive()
            .map_err(crate::suite::fixture::err)?,
        ],
        campaign_core::AdmissionRule {
            duplicate_candidate: campaign_core::DuplicateCandidateRule::Reject,
        },
        crate::suite::admission::xid(campaign_core::IdKind::CoalescingPolicy, b"coalesce"),
    )
    .map_err(crate::suite::fixture::err)?
    .ok_or("the resubmission is refused")?;
    let request = campaign_core::RefusalReceiptRequest {
        request_id: crate::suite::admission::xid(campaign_core::IdKind::Request, b"history"),
        refusal,
        profile: crate::suite::selection::ranked_profile()?,
    };
    assert_eq!(events.len(), 2);
    assert_eq!(state.control_event_count(), 2);
    assert_eq!(request.refusal.state_id, state.state_id());
    Ok((state, request))
}

/// The genuine state projects its refusal receipt, whose decision is the refusal.
#[test]
// r[verify campaign.receipts.crossed]
fn the_genuine_state_projects_its_refusal_receipt() -> Result<(), String> {
    let (state, request) = refused()?;
    let binding = crate::suite::admission::current_projection(&state)?;
    let receipt = campaign_core::project_refusal_receipt(&state, &request, &binding)
        .map_err(crate::suite::fixture::err)?;
    assert_eq!(receipt.decision_id, request.refusal.refusal_id);
    assert_eq!(receipt.state_id, state.state_id());
    Ok(())
}
