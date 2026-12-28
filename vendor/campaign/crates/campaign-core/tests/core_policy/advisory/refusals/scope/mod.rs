//! Advisory refusals of ungranted and over-limit actions, unbriefed or doubly named candidates,
//! partly admissible proposals, empty proposals, and stopped campaigns.

#[test]
// r[verify campaign.advisory.review.ungranted]
// r[verify campaign.advisory.review.limit]
fn ungranted_and_over_limit_actions_are_refused() -> Result<(), String> {
    let (_events, state, ids) = crate::suite::advisory::scenario::unguided(&[b"a", b"b", b"c"])?;
    let scorer_terms = crate::suite::advisory::scenario::terms(
        crate::suite::advisory::scenario::WIDE_WINDOW,
        &[
            campaign_core::AdvisoryActionKind::Guidance,
            campaign_core::AdvisoryActionKind::Prune,
        ],
    );
    let scorer = crate::suite::advisory::scenario::mandate(&state, scorer_terms.clone())?;
    let mut advice = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&state, &scorer)?,
        &scorer,
    );
    advice.retirements = vec![crate::suite::advisory::scenario::retirement(ids[0])];
    advice.stop_reason_id = Some(crate::suite::advisory::scenario::reason(b"stop"));
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state, &scorer, advice
        ))?,
        campaign_core::CampaignError::UngrantedAdvice {
            action: campaign_core::AdvisoryActionKind::Retirement
        }
    );
    let mut tight_terms = scorer_terms;
    for grant in &mut tight_terms.grants {
        grant.max_per_proposal = 1;
    }
    let tight = crate::suite::advisory::scenario::mandate(&state, tight_terms)?;
    let mut advice = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&state, &tight)?,
        &tight,
    );
    advice.prune = Some(campaign_core::AdvisoryPrune {
        candidates: vec![ids[1], ids[2]],
        reason_id: crate::suite::advisory::scenario::reason(b"prune"),
    });
    advice.guidance = vec![
        crate::suite::advisory::scenario::score(
            &state,
            ids[0],
            1,
            crate::suite::advisory::scenario::RANK_MIDDLE,
        ),
        crate::suite::advisory::scenario::score(
            &state,
            ids[0],
            1,
            crate::suite::advisory::scenario::RANK_TOP,
        ),
    ];
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state, &tight, advice
        ))?,
        campaign_core::CampaignError::AdviceLimitExceeded {
            action: campaign_core::AdvisoryActionKind::Guidance
        }
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.unbriefed]
// r[verify campaign.advisory.review.duplicate]
fn actions_need_a_briefed_candidate_and_one_action_each() -> Result<(), String> {
    let (_events, state, ids) = crate::suite::advisory::scenario::unguided(&[b"a", b"b"])?;
    let narrow = crate::suite::advisory::scenario::mandate(
        &state,
        crate::suite::advisory::scenario::full_terms(1),
    )?;
    let brief = crate::suite::advisory::scenario::brief(&state, &narrow)?;
    let listed = brief.candidates[0].candidate.candidate_id;
    let hidden = if listed == ids[0] { ids[1] } else { ids[0] };
    let mut advice = crate::suite::advisory::scenario::proposal(&brief, &narrow);
    advice.guidance = vec![crate::suite::advisory::scenario::score(
        &state,
        hidden,
        1,
        crate::suite::advisory::scenario::RANK_MIDDLE,
    )];
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state,
            &narrow,
            advice.clone()
        ))?,
        campaign_core::CampaignError::UnbriefedCandidate {
            candidate_id: Some(hidden)
        }
    );
    let fresh =
        crate::suite::candidate::record(&state, b"fresh", crate::suite::constants::COST_ONE);
    let fresh_id = fresh
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?
        .candidate_id;
    advice.candidates = vec![fresh];
    advice.guidance = vec![crate::suite::advisory::scenario::score(
        &state,
        fresh_id,
        1,
        crate::suite::advisory::scenario::RANK_MIDDLE,
    )];
    let admitted = crate::suite::advisory::scenario::review(&state, &narrow, advice.clone())
        .map_err(crate::suite::fixture::err)?;
    assert_eq!(admitted.events.len(), 2);
    advice.retirements = vec![crate::suite::advisory::scenario::retirement(fresh_id)];
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state, &narrow, advice
        ))?,
        campaign_core::CampaignError::DuplicateIdentity
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.unbriefed]
fn repeating_a_hidden_candidate_in_the_batch_does_not_widen_the_brief() -> Result<(), String> {
    let (_events, state, ids) = crate::suite::advisory::scenario::unguided(&[b"a", b"b"])?;
    let narrow = crate::suite::advisory::scenario::mandate(
        &state,
        crate::suite::advisory::scenario::full_terms(1),
    )?;
    let brief = crate::suite::advisory::scenario::brief(&state, &narrow)?;
    let listed = brief.candidates[0].candidate.candidate_id;
    let (hidden, label): (campaign_core::Id, &'static [u8]) = if listed == ids[0] {
        (ids[1], b"b")
    } else {
        (ids[0], b"a")
    };
    let mut advice = crate::suite::advisory::scenario::proposal(&brief, &narrow);
    advice.candidates = vec![crate::suite::candidate::record(
        &state,
        label,
        crate::suite::constants::COST_ONE,
    )];
    advice.retirements = vec![crate::suite::advisory::scenario::retirement(hidden)];
    let coalesce = campaign_core::AdmissionRule {
        duplicate_candidate: campaign_core::DuplicateCandidateRule::Coalesce,
    };
    let review = |advice: campaign_core::AdvisoryProposal| {
        let mut request = crate::suite::advisory::scenario::request(&narrow, advice.derive()?);
        request.admission_rule = coalesce;
        campaign_core::review_advisory_proposal(&state, request)
    };
    assert_eq!(
        super::denial(review(advice.clone()))?,
        campaign_core::CampaignError::UnbriefedCandidate {
            candidate_id: Some(hidden)
        }
    );
    advice.retirements = vec![crate::suite::advisory::scenario::retirement(listed)];
    let admitted = review(advice).map_err(crate::suite::fixture::err)?;
    let kinds: Vec<_> = admitted
        .events
        .iter()
        .map(crate::suite::advisory::scenario::event_kind)
        .collect();
    assert_eq!(kinds, ["batch", "retirement"]);
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.atomic]
fn a_refused_action_refuses_the_whole_proposal() -> Result<(), String> {
    let (events, state, ids) = crate::suite::advisory::scenario::unguided(&[b"a", b"b"])?;
    let (events, state, _) = crate::suite::candidate::guide(
        events,
        &state,
        ids[0],
        crate::suite::advisory::scenario::RANK_MIDDLE,
        1,
    )?;
    let manager = crate::suite::advisory::scenario::mandate(
        &state,
        crate::suite::advisory::scenario::full_terms(crate::suite::advisory::scenario::WIDE_WINDOW),
    )?;
    let mut lowered = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&state, &manager)?,
        &manager,
    );
    lowered.guidance = vec![
        crate::suite::advisory::scenario::score(
            &state,
            ids[1],
            1,
            crate::suite::advisory::scenario::RANK_TOP,
        ),
        crate::suite::advisory::scenario::score(
            &state,
            ids[0],
            crate::suite::advisory::scenario::SECOND_GENERATION,
            crate::suite::advisory::scenario::RANK_LOWEST,
        ),
    ];
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state, &manager, lowered
        ))?,
        campaign_core::CampaignError::NonImprovingRelaxation
    );
    let (events, state, selection) = crate::suite::fixture::published(events, &state)?;
    assert_eq!(selection.candidate_id, ids[0]);
    let mut busy_prune = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&state, &manager)?,
        &manager,
    );
    busy_prune.guidance = vec![crate::suite::advisory::scenario::score(
        &state,
        ids[1],
        1,
        crate::suite::advisory::scenario::RANK_TOP,
    )];
    busy_prune.prune = Some(campaign_core::AdvisoryPrune {
        candidates: vec![ids[0]],
        reason_id: crate::suite::advisory::scenario::reason(b"prune"),
    });
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state,
            &manager,
            busy_prune.clone()
        ))?,
        campaign_core::CampaignError::InvalidPruning
    );
    crate::suite::fixture::assert_unchanged(&events, &state)?;
    busy_prune.prune = None;
    let admitted = crate::suite::advisory::scenario::review(&state, &manager, busy_prune)
        .map_err(crate::suite::fixture::err)?;
    assert_eq!(admitted.events.len(), 1);
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.empty]
fn empty_proposals_and_stopped_campaigns_are_refused() -> Result<(), String> {
    let (events, state, ids) = crate::suite::advisory::scenario::unguided(&[b"a"])?;
    let manager = crate::suite::advisory::scenario::mandate(
        &state,
        crate::suite::advisory::scenario::full_terms(crate::suite::advisory::scenario::WIDE_WINDOW),
    )?;
    let empty = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&state, &manager)?,
        &manager,
    );
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &state, &manager, empty
        ))?,
        campaign_core::CampaignError::UnchangedState
    );
    let stop = campaign_core::admit_stop(
        &state,
        campaign_core::StopReason::ConsumerRequested {
            reason_id: crate::suite::advisory::scenario::reason(b"host-stop"),
        },
    )
    .map_err(crate::suite::fixture::err)?;
    let (_events, stopped) = crate::suite::fixture::append(events, stop)?;
    let mut advice = crate::suite::advisory::scenario::proposal(
        &crate::suite::advisory::scenario::brief(&stopped, &manager)?,
        &manager,
    );
    advice.guidance = vec![crate::suite::advisory::scenario::score(
        &stopped,
        ids[0],
        1,
        crate::suite::advisory::scenario::RANK_MIDDLE,
    )];
    assert_eq!(
        super::denial(crate::suite::advisory::scenario::review(
            &stopped, &manager, advice
        ))?,
        campaign_core::CampaignError::CampaignStopped
    );
    Ok(())
}
