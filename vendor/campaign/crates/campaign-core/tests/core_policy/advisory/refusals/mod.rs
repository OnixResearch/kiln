//! Advisory refusals: invalid terms, crossed or stale bindings, mandate limits, scope, and
//! atomic review.

mod scope;

fn denial<T: core::fmt::Debug>(
    result: campaign_core::CampaignResult<T>,
) -> Result<campaign_core::CampaignError, String> {
    crate::suite::fixture::denial(result)
}

fn derived(
    state: &campaign_core::FrontierState,
    terms: campaign_core::AdvisoryTerms,
) -> campaign_core::CampaignResult<campaign_core::AdvisoryMandate> {
    campaign_core::AdvisoryMandate {
        mandate_id: campaign_core::Id::absent(),
        campaign_id: state.admission().campaign_id,
        advisor_id: super::scenario::advisor(),
        terms,
    }
    .derive()
}

#[test]
// r[verify campaign.advisory.mandate.invalid]
fn invalid_terms_and_identities_are_refused() -> Result<(), String> {
    let (_events, state, _ids) = super::scenario::unguided(&[b"a"])?;
    let invalid = campaign_core::CampaignError::InvalidConfig;
    let mut zero_window = super::scenario::full_terms(0);
    assert_eq!(denial(derived(&state, zero_window.clone()))?, invalid);
    zero_window.brief_window = super::scenario::WIDE_WINDOW;
    zero_window.grants.clear();
    assert_eq!(denial(derived(&state, zero_window))?, invalid);
    let mut repeated = super::scenario::full_terms(super::scenario::WIDE_WINDOW);
    repeated.grants.push(repeated.grants[0]);
    assert_eq!(denial(derived(&state, repeated))?, invalid);
    let mut zero_limit = super::scenario::full_terms(super::scenario::WIDE_WINDOW);
    zero_limit.grants[0].max_per_proposal = 0;
    assert_eq!(denial(derived(&state, zero_limit))?, invalid);
    let mut double_stop = super::scenario::full_terms(super::scenario::WIDE_WINDOW);
    if let Some(stop) = double_stop.grants.last_mut() {
        stop.max_per_proposal = 2;
    }
    assert_eq!(denial(derived(&state, double_stop))?, invalid);
    let mut mandate = super::scenario::mandate(
        &state,
        super::scenario::full_terms(super::scenario::WIDE_WINDOW),
    )?;
    let mut anonymous = mandate.clone();
    anonymous.advisor_id = campaign_core::Id::absent();
    assert_eq!(
        denial(anonymous.clone().derive())?,
        campaign_core::CampaignError::MissingIdentity
    );
    anonymous.advisor_id = state.admission().adapter_id;
    assert_eq!(
        denial(anonymous.derive())?,
        campaign_core::CampaignError::CrossedIdentity
    );
    mandate.terms.grants.reverse();
    assert_eq!(
        denial(mandate.validate())?,
        campaign_core::CampaignError::MalformedIdentity
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.brief.crossed]
fn the_brief_refuses_crossed_or_malformed_mandates() -> Result<(), String> {
    let (_events, state, _ids) = super::scenario::unguided(&[b"a"])?;
    let mut foreign = super::scenario::mandate(
        &state,
        super::scenario::full_terms(super::scenario::WIDE_WINDOW),
    )?;
    foreign.campaign_id = crate::suite::admission::xid(campaign_core::IdKind::Campaign, b"other");
    let foreign = foreign.derive().map_err(crate::suite::fixture::err)?;
    assert_eq!(
        denial(campaign_core::brief_advisor(&state, &foreign))?,
        campaign_core::CampaignError::CrossedIdentity
    );
    let mut widened = super::scenario::mandate(&state, super::scenario::full_terms(1))?;
    widened.terms.brief_window = super::scenario::WIDE_WINDOW;
    assert_eq!(
        denial(campaign_core::brief_advisor(&state, &widened))?,
        campaign_core::CampaignError::MalformedIdentity
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.stale]
fn a_proposal_of_an_earlier_state_is_stale() -> Result<(), String> {
    let (events, state, ids) = super::scenario::unguided(&[b"a", b"b"])?;
    let manager = super::scenario::mandate(
        &state,
        super::scenario::full_terms(super::scenario::WIDE_WINDOW),
    )?;
    let mut advice =
        super::scenario::proposal(&super::scenario::brief(&state, &manager)?, &manager);
    advice.guidance = vec![super::scenario::score(
        &state,
        ids[0],
        1,
        super::scenario::RANK_MIDDLE,
    )];
    let (_events, later, _) =
        crate::suite::candidate::guide(events, &state, ids[1], super::scenario::RANK_TOP, 1)?;
    assert_eq!(
        denial(super::scenario::review(&later, &manager, advice.clone()))?,
        campaign_core::CampaignError::StaleState {
            current: Some(later.state_id()),
            presented: Some(state.state_id()),
        }
    );
    let fresh = super::scenario::review(&state, &manager, advice);
    assert!(
        fresh.is_ok(),
        "the same proposal is admitted against its own state"
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.crossed]
fn crossed_or_tampered_proposals_are_refused() -> Result<(), String> {
    let (_events, state, ids) = super::scenario::unguided(&[b"a", b"b"])?;
    let manager = super::scenario::mandate(
        &state,
        super::scenario::full_terms(super::scenario::WIDE_WINDOW),
    )?;
    let mut advice =
        super::scenario::proposal(&super::scenario::brief(&state, &manager)?, &manager);
    advice.guidance = vec![super::scenario::score(
        &state,
        ids[0],
        1,
        super::scenario::RANK_MIDDLE,
    )];
    let mut rival = manager.clone();
    rival.advisor_id = crate::suite::admission::xid(campaign_core::IdKind::Advisor, b"rival");
    let rival = rival.derive().map_err(crate::suite::fixture::err)?;
    let crossed = campaign_core::CampaignError::CrossedIdentity;
    assert_eq!(
        denial(super::scenario::review(&state, &rival, advice.clone()))?,
        crossed
    );
    let narrow = super::scenario::mandate(&state, super::scenario::full_terms(1))?;
    let mut other_brief = advice.clone();
    other_brief.brief_id = super::scenario::brief(&state, &narrow)?.brief_id;
    assert_eq!(
        denial(super::scenario::review(&state, &manager, other_brief))?,
        crossed
    );
    let mut tampered = advice.derive().map_err(crate::suite::fixture::err)?;
    tampered.proposal_id =
        crate::suite::admission::xid(campaign_core::IdKind::AdvisoryProposal, b"forged");
    assert_eq!(
        denial(campaign_core::review_advisory_proposal(
            &state,
            super::scenario::request(&manager, tampered)
        ))?,
        campaign_core::CampaignError::MalformedIdentity
    );
    Ok(())
}

#[test]
// r[verify campaign.advisory.review.crossed]
// r[verify campaign.advisory.review.unbriefed]
// r[verify campaign.advisory.review.order]
fn foreign_campaigns_and_never_admitted_candidates_are_refused() -> Result<(), String> {
    let (events, state, ids) = super::scenario::unguided(&[b"a"])?;
    let (_events, state, invalidated) =
        crate::suite::candidate::guide(events, &state, ids[0], super::scenario::RANK_MIDDLE, 1)?;
    let wide = super::scenario::full_terms(super::scenario::WIDE_WINDOW);
    let manager = super::scenario::mandate(&state, wide.clone())?;
    let other = crate::suite::admission::xid(campaign_core::IdKind::Campaign, b"other");
    let mut advice =
        super::scenario::proposal(&super::scenario::brief(&state, &manager)?, &manager);
    advice.guidance = vec![super::scenario::score(
        &state,
        ids[0],
        2,
        super::scenario::RANK_TOP,
    )];
    let mut foreign_mandate = manager.clone();
    foreign_mandate.campaign_id = other;
    let foreign_mandate = foreign_mandate
        .derive()
        .map_err(crate::suite::fixture::err)?;
    let crossed = campaign_core::CampaignError::CrossedIdentity;
    assert_eq!(
        denial(super::scenario::review(
            &state,
            &foreign_mandate,
            advice.clone()
        ))?,
        crossed
    );
    let mut foreign_advice = advice.clone();
    foreign_advice.campaign_id = other;
    assert_eq!(
        denial(super::scenario::review(&state, &manager, foreign_advice))?,
        crossed
    );
    let phantom = crate::suite::admission::xid(campaign_core::IdKind::Candidate, b"phantom");
    let mut phantom_advice = advice.clone();
    phantom_advice.guidance = vec![super::scenario::score(&state, phantom, 1, 1)];
    assert_eq!(
        denial(super::scenario::review(&state, &manager, phantom_advice))?,
        campaign_core::CampaignError::UnbriefedCandidate {
            candidate_id: Some(phantom)
        }
    );
    let first = super::scenario::revision(&state, ids[0], invalidated);
    let mut second = first.clone();
    second.reason_id = super::scenario::reason(b"revise-again");
    advice.guidance.clear();
    advice.revisions = vec![first.clone(), second.clone()];
    let forward = advice
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?;
    advice.revisions = vec![second, first];
    let backward = advice
        .clone()
        .derive()
        .map_err(crate::suite::fixture::err)?;
    assert_eq!(forward, backward);
    assert_eq!(
        denial(super::scenario::review(&state, &manager, advice))?,
        campaign_core::CampaignError::DuplicateIdentity
    );
    Ok(())
}
