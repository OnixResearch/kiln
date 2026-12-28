//! Shared advisory scenarios: terms, mandates, briefs, proposals, and reviews.

/// Brief window wide enough for every candidate these scenarios admit.
pub(crate) const WIDE_WINDOW: u64 = 8;
/// A brief window one narrower than [`WIDE_WINDOW`].
pub(crate) const NARROWER_WINDOW: u64 = 7;
/// Grant limit of every non-stop action in the scenarios' terms.
pub(crate) const GRANT_MAXIMUM: u64 = 8;
/// Guidance generation of a successor record.
pub(crate) const SECOND_GENERATION: u64 = 2;
pub(crate) const RANK_MIDDLE: i64 = 15;
pub(crate) const RANK_LOWEST: i64 = 1;
pub(crate) const RANK_TOP: i64 = 30;

/// Terms granting `actions` with [`GRANT_MAXIMUM`], the stop with its fixed limit.
pub(crate) fn terms(
    window: u64,
    actions: &[campaign_core::AdvisoryActionKind],
) -> campaign_core::AdvisoryTerms {
    campaign_core::AdvisoryTerms {
        brief_window: window,
        grants: actions
            .iter()
            .map(|&action| campaign_core::AdvisoryGrant {
                action,
                max_per_proposal: if action == campaign_core::AdvisoryActionKind::Stop {
                    campaign_core::STOP_GRANT_LIMIT
                } else {
                    GRANT_MAXIMUM
                },
            })
            .collect(),
    }
}

/// The full-manager terms: every action kind granted.
pub(crate) fn full_terms(window: u64) -> campaign_core::AdvisoryTerms {
    terms(window, &campaign_core::AdvisoryActionKind::ALL)
}

pub(crate) fn advisor() -> campaign_core::Id {
    crate::suite::admission::xid(campaign_core::IdKind::Advisor, b"campaign-manager")
}

pub(crate) fn mandate(
    state: &campaign_core::FrontierState,
    terms: campaign_core::AdvisoryTerms,
) -> Result<campaign_core::AdvisoryMandate, String> {
    campaign_core::AdvisoryMandate {
        mandate_id: campaign_core::Id::absent(),
        campaign_id: state.admission().campaign_id,
        advisor_id: advisor(),
        terms,
    }
    .derive()
    .map_err(crate::suite::fixture::err)
}

pub(crate) fn brief(
    state: &campaign_core::FrontierState,
    mandate: &campaign_core::AdvisoryMandate,
) -> Result<campaign_core::AdvisoryBrief, String> {
    campaign_core::brief_advisor(state, mandate).map_err(crate::suite::fixture::err)
}

/// An empty proposal bound to `brief` under `mandate`.
pub(crate) fn proposal(
    brief: &campaign_core::AdvisoryBrief,
    mandate: &campaign_core::AdvisoryMandate,
) -> campaign_core::AdvisoryProposal {
    campaign_core::AdvisoryProposal {
        proposal_id: campaign_core::Id::absent(),
        campaign_id: brief.campaign_id,
        state_id: brief.state_id,
        brief_id: brief.brief_id,
        mandate_id: mandate.mandate_id,
        advisor_id: mandate.advisor_id,
        source_facts_id: crate::suite::admission::xid(
            campaign_core::IdKind::SourceFacts,
            b"advisor-output",
        ),
        candidates: Vec::new(),
        guidance: Vec::new(),
        revisions: Vec::new(),
        retirements: Vec::new(),
        prune: None,
        stop_reason_id: None,
    }
}

/// A guidance record the advisor proposes for one candidate.
pub(crate) fn score(
    state: &campaign_core::FrontierState,
    candidate_id: campaign_core::Id,
    generation: u64,
    rank: i64,
) -> campaign_core::GuidanceRecord {
    campaign_core::GuidanceRecord {
        guidance_id: campaign_core::Id::absent(),
        campaign_id: state.admission().campaign_id,
        candidate_id,
        generation,
        ranks: vec![rank],
        source_facts_id: crate::suite::admission::xid(
            campaign_core::IdKind::SourceFacts,
            b"advisor-score",
        ),
        ordering_profile_id: state.admission().guidance_profile_id,
        adapter_id: state.admission().adapter_id,
    }
}

pub(crate) fn reason(label: &'static [u8]) -> campaign_core::Id {
    crate::suite::admission::xid(campaign_core::IdKind::Reason, label)
}

pub(crate) fn retirement(candidate_id: campaign_core::Id) -> campaign_core::AdvisoryRetirement {
    campaign_core::AdvisoryRetirement {
        candidate_id,
        reason_id: reason(b"retire"),
    }
}

/// An explicit revision of `candidate_id` to the lowest rank at the second generation.
pub(crate) fn revision(
    state: &campaign_core::FrontierState,
    candidate_id: campaign_core::Id,
    invalidated_guidance_id: campaign_core::Id,
) -> campaign_core::GuidanceRevisionRequest {
    campaign_core::GuidanceRevisionRequest {
        candidate_id,
        successor: score(state, candidate_id, SECOND_GENERATION, RANK_LOWEST),
        invalidated_guidance_id,
        reason_id: reason(b"revise"),
    }
}

/// An explicit prune of `candidates`.
pub(crate) fn prune(candidates: &[campaign_core::Id]) -> campaign_core::AdvisoryPrune {
    campaign_core::AdvisoryPrune {
        candidates: candidates.to_vec(),
        reason_id: reason(b"prune"),
    }
}

/// Derives `proposal` and reviews it under the suite's reject rule and coalescing policy.
pub(crate) fn review(
    state: &campaign_core::FrontierState,
    mandate: &campaign_core::AdvisoryMandate,
    proposal: campaign_core::AdvisoryProposal,
) -> campaign_core::CampaignResult<campaign_core::AdvisoryAdmission> {
    campaign_core::review_advisory_proposal(state, request(mandate, proposal.derive()?))
}

/// A review request for an already derived proposal.
pub(crate) fn request(
    mandate: &campaign_core::AdvisoryMandate,
    proposal: campaign_core::AdvisoryProposal,
) -> campaign_core::AdvisoryReview {
    campaign_core::AdvisoryReview {
        mandate: mandate.clone(),
        proposal,
        admission_rule: campaign_core::AdmissionRule {
            duplicate_candidate: campaign_core::DuplicateCandidateRule::Reject,
        },
        coalescing_policy_id: crate::suite::admission::xid(
            campaign_core::IdKind::CoalescingPolicy,
            b"coalesce",
        ),
    }
}

/// Admits one unguided candidate per label; returns their identities in label order.
pub(crate) fn unguided(
    labels: &[&'static [u8]],
) -> Result<
    (
        crate::suite::fixture::History,
        campaign_core::FrontierState,
        Vec<campaign_core::Id>,
    ),
    String,
> {
    let (mut events, mut state) = crate::suite::admission::initial_state()?;
    let mut ids = Vec::with_capacity(labels.len());
    for label in labels {
        let (next_events, next_state, candidate_id) = crate::suite::candidate::admit(
            events,
            &state,
            label,
            crate::suite::constants::COST_ONE,
        )?;
        events = next_events;
        state = next_state;
        ids.push(candidate_id);
    }
    Ok((events, state, ids))
}

/// Short label of a control event's kind.
pub(crate) fn event_kind(event: &campaign_core::CampaignControlEvent) -> &'static str {
    match event {
        campaign_core::CampaignControlEvent::CandidatesAdmitted(_) => "batch",
        campaign_core::CampaignControlEvent::GuidanceAdmitted(_) => "guidance",
        campaign_core::CampaignControlEvent::CandidateRetired(_) => "retirement",
        campaign_core::CampaignControlEvent::CandidatesPruned(_) => "prune",
        campaign_core::CampaignControlEvent::StopAccepted(_) => "stop",
        campaign_core::CampaignControlEvent::CampaignAdmitted { .. }
        | campaign_core::CampaignControlEvent::SelectionPublished(_)
        | campaign_core::CampaignControlEvent::ResultObserved(_)
        | campaign_core::CampaignControlEvent::UnobservedClosed(_) => "other",
    }
}

/// Candidates of the guidance events, in event order.
pub(crate) fn guided_candidates(
    events: &[campaign_core::CampaignControlEvent],
) -> Vec<campaign_core::Id> {
    events
        .iter()
        .filter_map(|event| {
            if let campaign_core::CampaignControlEvent::GuidanceAdmitted(guidance) = event {
                Some(guidance.guidance.candidate_id)
            } else {
                None
            }
        })
        .collect()
}
