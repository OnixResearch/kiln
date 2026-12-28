//! Advisory seam: mandates, briefs, proposal review, and receipts.

mod refusals;
pub(crate) mod scenario;

#[test]
// r[verify campaign.advisory.mandate]
// r[verify campaign.advisory.mandate.valid]
fn equal_terms_in_any_grant_order_give_equal_mandates() -> Result<(), String> {
    let (_events, state, _ids) = scenario::unguided(&[b"a"])?;
    let forward = scenario::mandate(&state, scenario::full_terms(scenario::WIDE_WINDOW))?;
    let mut reversed_terms = scenario::full_terms(scenario::WIDE_WINDOW);
    reversed_terms.grants.reverse();
    let reversed = scenario::mandate(&state, reversed_terms)?;
    assert_eq!(forward, reversed);
    let actions: Vec<_> = forward
        .terms
        .grants
        .iter()
        .map(|grant| grant.action)
        .collect();
    assert_eq!(actions, campaign_core::AdvisoryActionKind::ALL.to_vec());
    forward.validate().map_err(crate::suite::fixture::err)?;
    let narrower = scenario::mandate(&state, scenario::full_terms(scenario::NARROWER_WINDOW))?;
    assert_ne!(narrower.mandate_id, forward.mandate_id);
    let mut scorer = scenario::full_terms(scenario::WIDE_WINDOW);
    scorer.grants.pop();
    assert_ne!(
        scenario::mandate(&state, scorer)?.mandate_id,
        forward.mandate_id
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.brief]
// r[verify campaign.advisory.brief.window]
fn the_brief_lists_unguided_then_ranked_candidates_within_its_window() -> Result<(), String> {
    let (events, state, ids) = scenario::unguided(&[b"a", b"b", b"c", b"d", b"e"])?;
    let (events, state, _) =
        crate::suite::candidate::guide(events, &state, ids[2], scenario::RANK_MIDDLE, 1)?;
    let (events, state, _) =
        crate::suite::candidate::guide(events, &state, ids[3], scenario::RANK_TOP, 1)?;
    let (events, state, _) = crate::suite::retirements::retire(
        events,
        &state,
        ids[4],
        campaign_core::RetirementOrigin::Consumer,
    )?;
    let (_events, state, selection) = crate::suite::fixture::published(events, &state)?;
    assert_eq!(selection.candidate_id, ids[3]);
    let narrow = scenario::mandate(&state, scenario::full_terms(3))?;
    let brief = scenario::brief(&state, &narrow)?;
    let mut unguided_ids = [ids[0], ids[1]];
    unguided_ids.sort();
    let listed: Vec<_> = brief
        .candidates
        .iter()
        .map(|entry| entry.candidate.candidate_id)
        .collect();
    assert_eq!(listed, vec![unguided_ids[0], unguided_ids[1], ids[3]]);
    assert_eq!(brief.omitted_candidates, 1);
    assert_eq!(brief.retired_candidates, 1);
    assert_eq!(brief.pruned_candidates, 0);
    assert_eq!(brief.outstanding_selections, 1);
    let outstanding: Vec<_> = brief
        .candidates
        .iter()
        .map(|entry| entry.has_outstanding_selection)
        .collect();
    assert_eq!(outstanding, vec![false, false, true]);
    assert_eq!(
        brief.remaining_budgets[0]
            .amount
            .checked_add(crate::suite::constants::COST_ONE),
        Some(crate::suite::constants::BUDGET_TOTAL)
    );
    assert_eq!(brief.state_id, state.state_id());
    assert_eq!(brief.mandate_id, narrow.mandate_id);
    Ok(())
}

#[test]
// r[verify campaign.advisory.brief.deterministic]
fn equal_states_and_mandates_give_equal_briefs() -> Result<(), String> {
    let (events, state, ids) = scenario::unguided(&[b"a", b"b"])?;
    let wide = scenario::mandate(&state, scenario::full_terms(scenario::WIDE_WINDOW))?;
    assert_eq!(
        scenario::brief(&state, &wide)?,
        scenario::brief(&state, &wide)?
    );
    let narrow = scenario::mandate(&state, scenario::full_terms(1))?;
    assert_ne!(
        scenario::brief(&state, &narrow)?.brief_id,
        scenario::brief(&state, &wide)?.brief_id
    );
    let (_events, later, _) =
        crate::suite::candidate::guide(events, &state, ids[0], scenario::RANK_MIDDLE, 1)?;
    assert_ne!(
        scenario::brief(&later, &wide)?.brief_id,
        scenario::brief(&state, &wide)?.brief_id
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review]
// r[verify campaign.advisory.review.valid]
// r[verify campaign.advisory.boundary.replay]
// r[verify campaign.advisory.receipts]
fn a_full_manager_proposal_admits_ordered_ordinary_events() -> Result<(), String> {
    let (events, state, ids) = scenario::unguided(&[b"a", b"b", b"c", b"d"])?;
    let (events, state, a_guidance) =
        crate::suite::candidate::guide(events, &state, ids[0], scenario::RANK_MIDDLE, 1)?;
    let (events, state, _) =
        crate::suite::candidate::guide(events, &state, ids[1], scenario::RANK_TOP, 1)?;
    let manager = scenario::mandate(&state, scenario::full_terms(scenario::WIDE_WINDOW))?;
    let (advice, new_id) = full_manager_advice(&state, &manager, &ids, a_guidance)?;
    let admission =
        scenario::review(&state, &manager, advice).map_err(crate::suite::fixture::err)?;
    let kinds: Vec<_> = admission.events.iter().map(scenario::event_kind).collect();
    assert_eq!(kinds, FULL_MANAGER_EVENTS);
    let mut scored = [ids[2], new_id];
    scored.sort();
    assert_eq!(
        scenario::guided_candidates(&admission.events),
        vec![scored[0], scored[1], ids[0]]
    );
    check_removals(&admission.events, ids[1])?;
    let event_ids: Vec<_> = admission
        .events
        .iter()
        .map(campaign_core::CampaignControlEvent::event_id)
        .collect();
    assert_eq!(admission.receipt.event_ids, event_ids);
    campaign_core::validate_advisory_receipt(&admission.receipt)
        .map_err(crate::suite::fixture::err)?;
    let mut replayed = events;
    replayed.extend(admission.events);
    let after = campaign_core::reconstruct(&replayed).map_err(crate::suite::fixture::err)?;
    assert_eq!(after.state_id(), admission.receipt.state_after_id);
    assert_eq!(
        after.stopped().map(|stop| stop.reason.clone()),
        Some(campaign_core::StopReason::ConsumerRequested {
            reason_id: scenario::reason(b"stop")
        })
    );
    Ok(())
}

/// Event kinds of the full-manager proposal in admission order.
const FULL_MANAGER_EVENTS: [&str; 7] = [
    "batch",
    "guidance",
    "guidance",
    "guidance",
    "retirement",
    "prune",
    "stop",
];

/// A proposal holding every action kind: a new candidate and its score, a score for `ids[2]`, a
/// revision of `ids[0]`, a retirement of `ids[3]`, a prune of `ids[1]`, and a stop request.
fn full_manager_advice(
    state: &campaign_core::FrontierState,
    manager: &campaign_core::AdvisoryMandate,
    ids: &[campaign_core::Id],
    invalidated_guidance_id: campaign_core::Id,
) -> Result<(campaign_core::AdvisoryProposal, campaign_core::Id), String> {
    let new_record =
        crate::suite::candidate::record(state, b"new", crate::suite::constants::COST_ONE);
    let new_id = new_record
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?
        .candidate_id;
    let mut advice = scenario::proposal(&scenario::brief(state, manager)?, manager);
    advice.candidates = vec![new_record];
    advice.guidance = vec![
        scenario::score(state, ids[2], 1, scenario::RANK_MIDDLE),
        scenario::score(state, new_id, 1, scenario::RANK_LOWEST),
    ];
    advice.revisions = vec![scenario::revision(state, ids[0], invalidated_guidance_id)];
    advice.retirements = vec![scenario::retirement(ids[3])];
    advice.prune = Some(scenario::prune(&[ids[1]]));
    advice.stop_reason_id = Some(scenario::reason(b"stop"));
    for action in campaign_core::AdvisoryActionKind::ALL {
        assert!(advice.holds(action));
    }
    let guidance = campaign_core::AdvisoryActionKind::Guidance;
    assert_eq!(
        advice.count(guidance).map_err(crate::suite::fixture::err)?,
        2
    );
    Ok((advice, new_id))
}

/// Checks the consumer-origin retirement and the explicit prune of `pruned_id`.
fn check_removals(
    events: &[campaign_core::CampaignControlEvent],
    pruned_id: campaign_core::Id,
) -> Result<(), String> {
    let Some(campaign_core::CampaignControlEvent::CandidateRetired(retired)) = events.get(4) else {
        return Err(String::from("the fifth event retires"));
    };
    assert_eq!(retired.origin, campaign_core::RetirementOrigin::Consumer);
    let Some(campaign_core::CampaignControlEvent::CandidatesPruned(pruned)) = events.get(5) else {
        return Err(String::from("the sixth event prunes"));
    };
    assert_eq!(pruned.pruned_candidates, vec![pruned_id]);
    assert_eq!(pruned.retention_profile_id, None);
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.order]
// r[verify campaign.advisory.receipts.deterministic]
fn equal_proposals_in_any_input_order_admit_equal_events() -> Result<(), String> {
    let (_events, state, ids) = scenario::unguided(&[b"a", b"b", b"c"])?;
    let manager = scenario::mandate(&state, scenario::full_terms(scenario::WIDE_WINDOW))?;
    let mut forward = scenario::proposal(&scenario::brief(&state, &manager)?, &manager);
    forward.guidance = vec![
        scenario::score(&state, ids[0], 1, scenario::RANK_MIDDLE),
        scenario::score(&state, ids[1], 1, scenario::RANK_TOP),
    ];
    forward.retirements = vec![scenario::retirement(ids[2])];
    let mut backward = forward.clone();
    backward.guidance.reverse();
    let derived = forward
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?;
    let derived_backward = backward
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?;
    assert_eq!(derived, derived_backward);
    let first = scenario::review(&state, &manager, forward).map_err(crate::suite::fixture::err)?;
    let second =
        scenario::review(&state, &manager, backward).map_err(crate::suite::fixture::err)?;
    assert_eq!(first, second);
    assert_eq!(first.receipt.proposal_id, derived.proposal_id);
    Ok(())
}

#[test]
// r[verify campaign.advisory.receipts.non_claims]
fn receipts_keep_every_non_claim() -> Result<(), String> {
    let (_events, state, ids) = scenario::unguided(&[b"a"])?;
    let manager = scenario::mandate(&state, scenario::full_terms(scenario::WIDE_WINDOW))?;
    let mut advice = scenario::proposal(&scenario::brief(&state, &manager)?, &manager);
    advice.guidance = vec![scenario::score(&state, ids[0], 1, scenario::RANK_MIDDLE)];
    let receipt = scenario::review(&state, &manager, advice)
        .map_err(crate::suite::fixture::err)?
        .receipt;
    assert_eq!(receipt.non_claims, campaign_core::NonClaim::ALL.to_vec());
    assert_eq!(
        receipt.advisory_non_claims,
        campaign_core::AdvisoryNonClaim::ALL.to_vec()
    );
    let mut dropped = receipt.clone();
    dropped.advisory_non_claims.pop();
    assert_eq!(
        crate::suite::fixture::denial(campaign_core::derive_advisory_receipt_id(&dropped))?,
        campaign_core::CampaignError::InvalidReceiptClaim
    );
    let mut reordered = receipt.clone();
    reordered.non_claims.reverse();
    assert_eq!(
        crate::suite::fixture::denial(campaign_core::validate_advisory_receipt(&reordered))?,
        campaign_core::CampaignError::InvalidReceiptClaim
    );
    let mut tampered = receipt;
    tampered.receipt_id = crate::suite::admission::xid(campaign_core::IdKind::Receipt, b"forged");
    assert_eq!(
        crate::suite::fixture::denial(campaign_core::validate_advisory_receipt(&tampered))?,
        campaign_core::CampaignError::MalformedIdentity
    );
    Ok(())
}
