//! Bounded brief of one frontier state, projected for an external advisor.

/// Frame label of every brief identity.
const FRAME_LABEL: &[u8] = b"advisory-brief-v1";

/// Count of a tally that has seen nothing yet.
const NONE_COUNTED: u64 = 0;

#[derive(Clone, Debug, Eq, PartialEq)]
/// One retained candidate as a brief lists it.
pub struct BriefedCandidate {
    /// The admitted candidate record.
    pub candidate: crate::model::CandidateRecord,
    /// Selections of the candidate so far.
    pub selection_count: u64,
    /// Whether one of the candidate's selections is outstanding; such a candidate cannot be
    /// pruned until the selection settles.
    pub has_outstanding_selection: bool,
    /// The candidate's latest guidance record, if it has one.
    pub latest_guidance: Option<crate::model::GuidanceRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Bounded projection of one frontier state that an external advisor reads.
///
/// It lists at most the mandate's brief window of retained candidates: candidates without
/// guidance first in canonical identity order, then guided candidates by their latest ranks,
/// compared lexicographically from the first dimension, highest first, with canonical identity as
/// the final tie-break. Retired and pruned candidates are counted, not listed. The brief is a
/// pure function of the state and the mandate, so review re-derives it to check that a proposal
/// was made from the current state.
// r[impl campaign.advisory.brief]
// `AdvisoryBrief` is the published Campaign core API name of the advisory brief.
pub struct AdvisoryBrief {
    /// Content identity of the brief.
    pub brief_id: crate::identity::Id,
    /// Campaign of the briefed state.
    pub campaign_id: crate::identity::Id,
    /// The briefed frontier state.
    pub state_id: crate::identity::Id,
    /// Mandate whose brief window the brief follows.
    pub mandate_id: crate::identity::Id,
    /// The campaign's admitted exploration bounds.
    pub bounds: crate::model::ExplorationBounds,
    /// Listed retained candidates in brief order.
    pub candidates: alloc::vec::Vec<BriefedCandidate>,
    /// Retained candidates beyond the brief window.
    pub omitted_candidates: u64,
    /// Retired candidates.
    pub retired_candidates: u64,
    /// Pruned candidates.
    pub pruned_candidates: u64,
    /// Outstanding selections.
    pub outstanding_selections: u64,
    /// Selections published so far.
    pub selection_count: u64,
    /// Counted guidance records.
    pub guidance_record_count: u64,
    /// Applied control events, the admission included.
    pub control_event_count: u64,
    /// Accepted results.
    pub accepted_results: u64,
    /// Accepted findings.
    pub findings: u64,
    /// Budget left in every admitted dimension after its reserved costs, in canonical dimension
    /// order.
    pub remaining_budgets: alloc::vec::Vec<crate::model::ResourceAmount>,
    /// The recorded stop, if any.
    pub stop: Option<crate::model::StopDecision>,
}

/// Retained candidates in brief order, before the window applies, with the removal tallies.
struct Ordered<'state> {
    retained: alloc::vec::Vec<&'state crate::model::CandidateState>,
    retired: u64,
    pruned: u64,
}

/// Projects the bounded brief of `state` under `mandate`.
///
/// # Errors
///
/// Returns the mandate's typed error when it is malformed, `CrossedIdentity` for a mandate of
/// another campaign, and `ArithmeticOverflow` when a count or a remaining budget cannot be
/// represented.
// r[impl campaign.advisory.brief]
// r[impl campaign.advisory.brief.crossed]
// `brief_advisor` is the published Campaign core API name of the brief projection.
pub fn brief_advisor(
    state: &crate::frontier::FrontierState,
    mandate: &super::AdvisoryMandate,
) -> crate::error::CampaignResult<AdvisoryBrief> {
    mandate.validate()?;
    if mandate.campaign_id != state.admission().campaign_id {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    let ordered = ordered(state)?;
    let retained_count = crate::identity::usize_to_u64(ordered.retained.len())?;
    let listed_count = core::cmp::min(retained_count, mandate.terms.brief_window);
    let omitted_candidates = retained_count
        .checked_sub(listed_count)
        .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
    let listed_len = usize::try_from(listed_count)
        .map_err(|_| crate::error::CampaignError::ArithmeticOverflow)?;
    let mut candidates = alloc::vec::Vec::with_capacity(listed_len);
    for entry in ordered.retained.iter().take(listed_len) {
        candidates.push(BriefedCandidate {
            candidate: entry.candidate.clone(),
            selection_count: entry.selection_count,
            has_outstanding_selection: state
                .has_outstanding_for_candidate(entry.candidate.candidate_id),
            latest_guidance: entry.latest_guidance.clone(),
        });
    }
    let mut brief = AdvisoryBrief {
        brief_id: crate::identity::Id::absent(),
        campaign_id: state.admission().campaign_id,
        state_id: state.state_id(),
        mandate_id: mandate.mandate_id,
        bounds: state.admission().bounds.clone(),
        candidates,
        omitted_candidates,
        retired_candidates: ordered.retired,
        pruned_candidates: ordered.pruned,
        outstanding_selections: crate::identity::usize_to_u64(state.outstanding().len())?,
        selection_count: state.selection_count(),
        guidance_record_count: state.guidance_record_count(),
        control_event_count: state.control_event_count(),
        accepted_results: crate::identity::usize_to_u64(state.accepted_results().len())?,
        findings: crate::identity::usize_to_u64(state.findings().len())?,
        remaining_budgets: remaining_budgets(state)?,
        stop: state.stopped().cloned(),
    };
    brief.brief_id = derive_identity(&brief)?;
    debug_assert_eq!(brief.candidates.len(), listed_len);
    debug_assert_eq!(brief.brief_id.kind, crate::identity::IdKind::AdvisoryBrief);
    Ok(brief)
}

/// Splits the candidates into retained ones in brief order and the retired and pruned tallies.
// r[impl campaign.advisory.brief.window]
fn ordered(state: &crate::frontier::FrontierState) -> crate::error::CampaignResult<Ordered<'_>> {
    let mut unguided = alloc::vec::Vec::with_capacity(state.candidates().len());
    let mut guided = alloc::vec::Vec::with_capacity(state.candidates().len());
    let mut retired = NONE_COUNTED;
    let mut pruned = NONE_COUNTED;
    for entry in state.candidates() {
        match (&entry.status, &entry.latest_guidance) {
            (crate::model::CandidateStatus::Retained, None) => unguided.push(entry),
            (crate::model::CandidateStatus::Retained, Some(guidance)) => {
                guided.push((guidance.ranks.as_slice(), entry));
            }
            (crate::model::CandidateStatus::Retired { .. }, _) => {
                retired = retired
                    .checked_add(crate::model::UNIT_COST)
                    .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
            }
            (crate::model::CandidateStatus::Pruned { .. }, _) => {
                pruned = pruned
                    .checked_add(crate::model::UNIT_COST)
                    .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
            }
        }
    }
    // Candidates arrive in canonical identity order, so the unguided list already is, and the
    // stable sort keeps that order among equal ranks.
    guided.sort_by(|(left_ranks, _), (right_ranks, _)| right_ranks.cmp(left_ranks));
    let mut retained = unguided;
    retained.extend(guided.into_iter().map(|(_, entry)| entry));
    debug_assert!(retained.len() <= state.candidates().len());
    debug_assert!(
        retained
            .iter()
            .all(|entry| matches!(entry.status, crate::model::CandidateStatus::Retained))
    );
    Ok(Ordered {
        retained,
        retired,
        pruned,
    })
}

/// Budget left in every admitted dimension after the state's reserved costs.
fn remaining_budgets(
    state: &crate::frontier::FrontierState,
) -> crate::error::CampaignResult<alloc::vec::Vec<crate::model::ResourceAmount>> {
    let budgets = &state.admission().resource_budgets;
    let mut remaining = alloc::vec::Vec::with_capacity(budgets.len());
    for budget in budgets {
        let reserved = state
            .reserved_resources()
            .iter()
            .find(|resource| resource.dimension_id == budget.dimension_id)
            .map_or(crate::model::NO_SELECTIONS, |resource| resource.amount);
        remaining.push(crate::model::ResourceAmount {
            dimension_id: budget.dimension_id,
            amount: budget
                .amount
                .checked_sub(reserved)
                .ok_or(crate::error::CampaignError::ArithmeticOverflow)?,
        });
    }
    Ok(remaining)
}

/// Derives the brief identity from every listed fact.
// r[impl campaign.advisory.brief.deterministic]
fn derive_identity(brief: &AdvisoryBrief) -> crate::error::CampaignResult<crate::identity::Id> {
    crate::identity::derive_id_with(
        crate::identity::IdKind::AdvisoryBrief,
        FRAME_LABEL,
        |writer| {
            let mut writer = writer
                .id(brief.campaign_id)
                .id(brief.state_id)
                .id(brief.mandate_id)
                .id(brief.bounds.bounds_id)
                .seq_len(crate::identity::usize_to_u64(brief.candidates.len())?);
            for entry in &brief.candidates {
                writer = writer
                    .id(entry.candidate.candidate_id)
                    .u64(entry.selection_count)
                    .bool(entry.has_outstanding_selection)
                    .option_id(
                        entry
                            .latest_guidance
                            .as_ref()
                            .map(|guidance| guidance.guidance_id),
                    );
            }
            writer = writer
                .u64(brief.omitted_candidates)
                .u64(brief.retired_candidates)
                .u64(brief.pruned_candidates)
                .u64(brief.outstanding_selections)
                .u64(brief.selection_count)
                .u64(brief.guidance_record_count)
                .u64(brief.control_event_count)
                .u64(brief.accepted_results)
                .u64(brief.findings);
            writer = crate::model::write_resources(writer, &brief.remaining_budgets)?;
            Ok(writer.option_id(brief.stop.as_ref().map(|stop| stop.stop_id)))
        },
    )
}
