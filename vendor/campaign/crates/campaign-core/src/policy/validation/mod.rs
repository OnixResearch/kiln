/// Whether every keyed vector of the state, the admission's and the nested ones included (each
/// candidate's declared costs, each outstanding selection's reserved costs, and a recorded budget
/// stop's dimensions), has strictly increasing keys.
///
/// Reconstruction and control-event application keep this by construction (sorted insertion);
/// they check it as a debug assertion after every application, so release builds skip the scan.
// r[impl campaign.cache]
// r[impl campaign.budgets.fit]
#[must_use]
pub(crate) fn keys_strictly_increasing(state: &crate::frontier::FrontierState) -> bool {
    admission_keys_strictly_increasing(state.admission())
        && frontier_keys_strictly_increasing(state)
        && nested_keys_strictly_increasing(state)
}
/// Whether every keyed vector nested in the state's candidates, outstanding selections, and
/// recorded stop has strictly increasing keys, as intake and replay derive them.
fn nested_keys_strictly_increasing(state: &crate::frontier::FrontierState) -> bool {
    let by_dimension = |cost: &crate::model::ResourceAmount| cost.dimension_id;
    state.candidates().iter().all(|candidate| {
        crate::identity::collection::strictly_increasing_by_key(
            &candidate.candidate.declared_costs,
            by_dimension,
        )
    }) && state.outstanding().iter().all(|selection| {
        crate::identity::collection::strictly_increasing_by_key(
            &selection.reserved_costs,
            by_dimension,
        )
    }) && state.stopped().is_none_or(|stop| {
        let crate::model::StopReason::BudgetExhausted { dimensions } = &stop.reason else {
            return true;
        };
        crate::identity::collection::strictly_increasing_by_key(dimensions, |id| *id)
    })
}
fn admission_keys_strictly_increasing(admission: &crate::model::CampaignAdmission) -> bool {
    crate::identity::collection::strictly_increasing_by_key(&admission.roots, |root| root.moment_id)
        && crate::identity::collection::strictly_increasing_by_key(
            &admission.resource_budgets,
            |budget| budget.dimension_id,
        )
        && crate::identity::collection::strictly_increasing_by_key(
            &admission.operation_schema_ids,
            |schema_id| *schema_id,
        )
}
fn frontier_keys_strictly_increasing(state: &crate::frontier::FrontierState) -> bool {
    crate::identity::collection::strictly_increasing_by_key(state.candidates(), |candidate| {
        candidate.candidate.candidate_id
    }) && crate::identity::collection::strictly_increasing_by_key(
        state.outstanding(),
        |selection| selection.selection_id,
    ) && crate::identity::collection::strictly_increasing_by_key(state.accepted_results(), |id| *id)
        && crate::identity::collection::strictly_increasing_by_key(
            state.discoveries(),
            |discovery| discovery.child_moment_id,
        )
        && crate::identity::collection::strictly_increasing_by_key(
            state.known_moments(),
            |moment| moment.moment_id,
        )
        && crate::identity::collection::strictly_increasing_by_key(state.settled(), |settlement| {
            settlement.selection_id
        })
        && crate::identity::collection::strictly_increasing_by_key(state.reservations(), |id| *id)
        && crate::identity::collection::strictly_increasing_by_key(
            state.payload_bindings(),
            |binding| binding.payload_id,
        )
        && crate::identity::collection::strictly_increasing_by_key(state.findings(), |finding| {
            finding.finding_id
        })
        && crate::identity::collection::strictly_increasing_by_key(
            state.reserved_resources(),
            |resource| resource.dimension_id,
        )
}
/// New work (candidates, guidance, revisions, retirements, prunes) needs an open campaign and
/// control-event headroom for the event, every outstanding settlement, and a stop.
// r[impl campaign.budgets.control_event_reserve]
// r[impl campaign.stop.terminal]
pub(super) fn ensure_open_for_new_work(
    state: &crate::frontier::FrontierState,
) -> crate::error::CampaignResult<()> {
    if state.stopped().is_some() {
        return Err(crate::error::CampaignError::CampaignStopped);
    }
    crate::frontier::reserve::ensure_control_event_headroom(
        state,
        crate::frontier::reserve::ControlEventEffect::NEW_WORK,
    )
}
/// Checks declared rank-dimension indices (an exploration or retention order) against the rank
/// shape: every index lies below `max_rank_dimensions` and, once the first guidance record has
/// fixed the campaign's rank-vector length, below that length (`InvalidConfig` otherwise).
///
/// Every later guidance record must keep the fixed length, so an order naming a dimension beyond
/// it can never be served; refusing it here, before any entropy draw is consulted, keeps the
/// planner's answer independent of the draw.
// r[impl campaign.guidance.declared_order]
pub(super) fn validate_declared_rank_dimensions(
    state: &crate::frontier::FrontierState,
    dimensions: &[u32],
) -> crate::error::CampaignResult<()> {
    let bound = state.admission().bounds.max_rank_dimensions;
    let dimension_count = match state.rank_length() {
        Some(shape) => crate::identity::usize_to_u64(shape)?.min(bound),
        None => bound,
    };
    if dimensions
        .iter()
        .any(|index| u64::from(*index) >= dimension_count)
    {
        return Err(crate::error::CampaignError::InvalidConfig);
    }
    debug_assert!(dimension_count <= bound);
    Ok(())
}
