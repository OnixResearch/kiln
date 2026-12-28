#[test]
// r[verify campaign.methodology.policy]
fn depth_bands_keep_a_lower_ranked_lineage_without_pruning_outstanding_work() -> Result<(), String>
{
    let (events, state) = crate::suite::planning_support::admitted_with(|input| {
        input.bounds.max_retained_candidates = 2;
    })?;
    let (events, state, first) =
        crate::suite::planning_support::guided(events, &state, b"first-root", 30)?;
    let (events, state, second) =
        crate::suite::planning_support::guided(events, &state, b"second-root", 20)?;
    let (events, state, selection) =
        crate::suite::planning_support::select_and_publish(events, &state)?;
    assert_eq!(selection.candidate_id, first);
    let (events, state) = crate::suite::planning_support::settle(
        events,
        &state,
        &selection,
        (b"deep", b"depth-payload"),
        Vec::new(),
    )?;
    let discovered = state
        .discoveries()
        .first()
        .ok_or("expected child")?
        .child_moment_id;
    let mut record = crate::suite::candidate::record(&state, b"deep-option", 1);
    record.parent_moment_id = discovered;
    record.depth = 2;
    let deep = crate::suite::planning_support::observed(record.clone().derive())?.candidate_id;
    let batch = crate::suite::planning_support::observed(crate::suite::planning_support::batch(
        &state,
        vec![record],
    ))?;
    let (events, state) = crate::suite::fixture::append(events, batch)?;
    let (events, state, _) =
        crate::suite::planning_support::guide_ranks(events, &state, deep, &[1], 1)?;
    let (events, state, outstanding) =
        crate::suite::planning_support::select_and_publish(events, &state)?;
    assert_eq!(outstanding.candidate_id, first);

    let ranked = crate::suite::pruning::plan_request(&state, vec![0]);
    let mut diverse = ranked.clone();
    diverse.depth_band_width = Some(1);
    let ranked_plan = crate::suite::planning_support::observed(
        campaign_core::policy::plan_pruning(&state, ranked),
    )?
    .ok_or("expected prune")?;
    assert_eq!(ranked_plan.candidates, vec![deep]);
    let plan = crate::suite::planning_support::observed(campaign_core::policy::plan_pruning(
        &state,
        diverse.clone(),
    ))?
    .ok_or("expected diverse prune")?;
    assert_eq!(plan.candidates, vec![second]);
    assert_pruning_refuses_forgery(&state, &plan, deep)?;
    diverse.depth_band_width = Some(0);
    assert_eq!(
        campaign_core::policy::plan_pruning(&state, diverse),
        Err(campaign_core::error::CampaignError::InvalidConfig)
    );

    let event = crate::suite::planning_support::observed(campaign_core::policy::prune_frontier(
        &state, plan,
    ))?;
    let (_events, pruned) = crate::suite::fixture::append(events, event)?;
    assert_eq!(pruned.outstanding(), state.outstanding());
    assert_eq!(pruned.discoveries(), state.discoveries());
    Ok(())
}

fn assert_pruning_refuses_forgery(
    state: &campaign_core::frontier::FrontierState,
    plan: &campaign_core::model::PruneRequest,
    deep: campaign_core::identity::Id,
) -> Result<(), String> {
    let mut forged = plan.clone();
    forged.candidates = vec![deep];
    assert_eq!(
        campaign_core::policy::prune_frontier(state, forged.clone()),
        Err(campaign_core::error::CampaignError::InvalidPruning)
    );
    let forged = crate::suite::pruning::forged_prune(state, forged)?;
    assert_eq!(
        campaign_core::frontier::apply_control_event(state.clone(), &forged),
        Err(campaign_core::error::CampaignError::InvalidPruning)
    );
    Ok(())
}
