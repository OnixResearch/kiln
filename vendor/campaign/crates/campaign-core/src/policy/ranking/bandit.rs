//! Deterministic integer upper-confidence selection over accepted rewards.

/// Prior for a candidate with no reported rewards, not applied to reported samples of zero.
const UNSAMPLED_MEAN: u128 = 32_767;

// r[impl campaign.methodology.policy]
pub(in crate::policy) fn choose(
    eligible: &[super::EligibleCandidate<'_>],
    state: &crate::frontier::FrontierState,
    weight: u16,
) -> crate::error::CampaignResult<usize> {
    debug_assert!(weight > 0);
    // The widened addition covers u64::MAX attempts. The squared bound is u16::MAX² * 64.
    let log_scale = u128::from(
        u128::from(state.selection_count())
            .saturating_add(1)
            .ilog2(),
    );
    let weight = u128::from(weight);
    let squared_budget = weight.saturating_mul(weight).saturating_mul(log_scale);
    let index = eligible
        .iter()
        .enumerate()
        .max_by_key(|(_, item)| {
            let id = item.candidate.candidate.candidate_id;
            let (is_untried, score) = rating(state, item.candidate, squared_budget);
            (
                is_untried,
                score,
                item.effective_ranks.as_ref(),
                core::cmp::Reverse(id),
            )
        })
        .map(|(index, _)| index)
        .ok_or(crate::error::CampaignError::MissingCandidate { candidate_id: None })?;
    debug_assert!(index < eligible.len());
    Ok(index)
}

fn rating(
    state: &crate::frontier::FrontierState,
    candidate: &crate::model::CandidateState,
    squared_budget: u128,
) -> (bool, u128) {
    let Some(squared_bonus) = squared_budget.checked_div(u128::from(candidate.selection_count))
    else {
        return (true, 0);
    };
    let (total, samples) = state.reward_tally(candidate.candidate.candidate_id);
    let mean = total
        .checked_div(u128::from(samples))
        .unwrap_or(UNSAMPLED_MEAN);
    (false, mean.saturating_add(squared_bonus.isqrt()))
}
