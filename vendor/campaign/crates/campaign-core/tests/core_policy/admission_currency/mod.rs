//! Entry points accept the states reconstruction builds without re-verifying them: hosts obtain
//! states only from reconstruction and control-event application.

type History = crate::suite::fixture::History;

/// An admitted outstanding bound of one with one selection outstanding and a second guided
/// candidate: the honest planner waits for capacity.
fn at_capacity() -> Result<
    (
        History,
        campaign_core::FrontierState,
        campaign_core::SelectionDecision,
    ),
    String,
> {
    let (events, state) = crate::suite::fixture::admitted_with(|bounds| {
        bounds.max_outstanding = 1;
    })?;
    let (events, state, first) =
        crate::suite::fixture::selected(events, &state, b"currency-admission-first")?;
    let (events, state, _second) = crate::suite::planning_support::guided(
        events,
        &state,
        b"currency-admission-second",
        crate::suite::planning_support::RANK_TOP,
    )?;
    assert_eq!(state.outstanding().len(), 1);
    Ok((events, state, first))
}

/// The plan, request, and binding a receipt for `state` is projected under.
fn receipt_inputs(
    state: &campaign_core::FrontierState,
) -> Result<
    (
        campaign_core::SelectionRequest,
        campaign_core::ProjectionBinding,
    ),
    String,
> {
    let binding = crate::suite::admission::current_projection(state)?;
    let request = crate::suite::selection::request_on(
        state,
        crate::suite::selection::ranked_profile()?,
        None,
        &binding,
    );
    Ok((request, binding))
}

/// The reconstructed state at capacity, whose admission re-derives, is accepted by every entry
/// point (the planner waits for capacity, the receipt projects, the stop and the result are
/// admitted, the cache derives), and replaying its history reproduces it.
#[test]
// r[verify campaign.identity.sealed_state]
fn a_reconstructed_state_is_accepted_at_every_entry_point() -> Result<(), String> {
    let (events, state, first) = at_capacity()?;
    assert_eq!(state.admission().validate(), Ok(()));
    assert_eq!(
        crate::suite::fixture::plan_decision(&state)?,
        campaign_core::NextDecision::Wait(campaign_core::WaitReason::AwaitingCapacity)
    );
    let (request, binding) = receipt_inputs(&state)?;
    let plan = campaign_core::plan_next(&state, request.clone(), &binding)
        .map_err(crate::suite::fixture::err)?;
    campaign_core::project_receipt(&state, &plan, &request, &binding)
        .map_err(crate::suite::fixture::err)?;
    campaign_core::derive_cache(&state, &binding).map_err(crate::suite::fixture::err)?;
    let stop = campaign_core::admit_stop(
        &state,
        campaign_core::StopReason::ConsumerRequested {
            reason_id: crate::suite::admission::xid(
                campaign_core::IdKind::Reason,
                b"currency-stop",
            ),
        },
    )
    .map_err(crate::suite::fixture::err)?;
    let result = campaign_core::admit_result(
        &state,
        crate::suite::fixture::observation(&state, &first, Vec::new()),
    )
    .map_err(crate::suite::fixture::err)?;
    let settled = campaign_core::apply_control_event(state.clone(), &result)
        .map_err(crate::suite::fixture::err)?;
    assert!(settled.outstanding().is_empty());
    let stopped = campaign_core::apply_control_event(state.clone(), &stop)
        .map_err(crate::suite::fixture::err)?;
    assert!(stopped.stopped().is_some());
    assert_eq!(
        campaign_core::reconstruct(&events).map_err(crate::suite::fixture::err)?,
        state
    );
    Ok(())
}
