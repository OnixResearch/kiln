pub(super) mod bandit;

#[cfg(test)]
mod tests;

pub(super) struct EligibleCandidate<'a> {
    pub(super) candidate: &'a crate::model::CandidateState,
    pub(super) guidance: &'a crate::model::GuidanceRecord,
    /// Ranks after the declared decay; borrowed from the guidance record when the decay leaves
    /// them unchanged.
    pub(super) effective_ranks: alloc::borrow::Cow<'a, [i64]>,
}
/// Every selectable candidate in canonical candidate order; `choose_index` ranks them.
// r[impl campaign.selection.invalid]
// r[impl campaign.budgets.exhausted]
pub(super) fn eligible_candidates<'a>(
    state: &'a crate::frontier::FrontierState,
    profile: &crate::model::SelectionProfile,
) -> crate::error::CampaignResult<alloc::vec::Vec<crate::policy::ranking::EligibleCandidate<'a>>> {
    let mut out = alloc::vec::Vec::with_capacity(state.candidates().len());
    let remaining = crate::policy::capacity::Remaining::of(state);
    for candidate in state.candidates() {
        if !matches!(candidate.status, crate::model::CandidateStatus::Retained) {
            continue;
        }
        let Some(guidance) = &candidate.latest_guidance else {
            continue;
        };
        if !remaining.fit(&candidate.candidate.declared_costs)? {
            continue;
        }
        let effective_ranks = crate::policy::ranking::apply_decay(
            &guidance.ranks,
            candidate.selection_count,
            &profile.decay,
        )?;
        out.push(crate::policy::ranking::EligibleCandidate {
            candidate,
            guidance,
            effective_ranks,
        });
    }
    debug_assert!(out.len() <= state.candidates().len());
    debug_assert!(out.iter().all(|item| {
        matches!(
            item.candidate.status,
            crate::model::CandidateStatus::Retained
        ) && item.candidate.latest_guidance.is_some()
    }));
    Ok(out)
}
/// Index into `eligible` of the chosen candidate: the first under `compare_eligible`, or, on the
/// explore branch, the candidate at the drawn position of the exploration ordering. Both orders
/// are total (candidate identities are unique), so selecting the one position equals sorting
/// and indexing.
// r[impl campaign.entropy.valid]
// r[impl campaign.selection.valid]
pub(super) fn choose_index(
    eligible: &[crate::policy::ranking::EligibleCandidate<'_>],
    profile: &crate::model::SelectionProfile,
    entropy: Option<&crate::model::EntropyTicket>,
) -> crate::error::CampaignResult<usize> {
    let best = (0..eligible.len())
        .min_by(|left, right| {
            crate::policy::ranking::compare_eligible(&eligible[*left], &eligible[*right])
        })
        .ok_or(crate::error::CampaignError::MissingCandidate { candidate_id: None })?;
    debug_assert!(best < eligible.len());
    let Some((threshold, _, exploration_order)) = profile.mode.exploration() else {
        return Ok(best);
    };
    let entropy = entropy.ok_or(crate::error::CampaignError::InvalidEntropy)?;
    if entropy.explore_draw() % crate::model::ENTROPY_SCALE >= threshold {
        return Ok(best);
    }
    let minimum_count = if matches!(
        profile.mode,
        crate::model::SelectionMode::ExploratoryLeastSelected { .. }
    ) {
        eligible
            .iter()
            .map(|item| item.candidate.selection_count)
            .min()
    } else {
        None
    };
    let chosen = explored_index(
        eligible,
        exploration_order,
        minimum_count,
        entropy.index_draw(),
    )?;
    debug_assert!(chosen < eligible.len());
    Ok(chosen)
}
/// Index into `eligible` of the drawn candidate. Order the pool by undecayed guidance ranks
/// projected onto the declared dimensions (descending), then candidate identity (ascending).
/// The pool is all eligible candidates, or just those with the supplied minimum count.
fn explored_index(
    eligible: &[crate::policy::ranking::EligibleCandidate<'_>],
    exploration_order: &[u32],
    minimum_count: Option<u64>,
    draw: u64,
) -> crate::error::CampaignResult<usize> {
    let mut projected = alloc::vec::Vec::with_capacity(eligible.len());
    for (index, item) in eligible.iter().enumerate() {
        if minimum_count.is_some_and(|count| item.candidate.selection_count != count) {
            continue;
        }
        let mut ranks = alloc::vec::Vec::with_capacity(exploration_order.len());
        for dimension in exploration_order {
            let rank_position = usize::try_from(*dimension)
                .map_err(|_| crate::error::CampaignError::ArithmeticOverflow)?;
            let rank = item
                .guidance
                .ranks
                .get(rank_position)
                .copied()
                .ok_or(crate::error::CampaignError::InvalidGuidanceShape)?;
            ranks.push(rank);
        }
        projected.push((ranks, item.candidate.candidate.candidate_id, index));
    }
    let pool_count = crate::identity::usize_to_u64(projected.len())?;
    let position = draw
        .checked_rem(pool_count)
        .ok_or(crate::error::CampaignError::MissingCandidate { candidate_id: None })?;
    let position =
        usize::try_from(position).map_err(|_| crate::error::CampaignError::ArithmeticOverflow)?;
    debug_assert!(position < projected.len());
    let (_, (_, _, index), _) = projected.select_nth_unstable_by(position, |left, right| {
        right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1))
    });
    Ok(*index)
}
/// Total order of eligible candidates: effective ranks descending (lexicographic over the whole
/// vector), then candidate identity ascending. Every admitted rank vector has the campaign's one
/// rank shape, so this is exactly the reference ranking.
// r[impl campaign.guidance.valid]
pub(super) fn compare_eligible(
    left: &crate::policy::ranking::EligibleCandidate<'_>,
    right: &crate::policy::ranking::EligibleCandidate<'_>,
) -> core::cmp::Ordering {
    right
        .effective_ranks
        .cmp(&left.effective_ranks)
        .then_with(|| {
            left.candidate
                .candidate
                .candidate_id
                .cmp(&right.candidate.candidate.candidate_id)
        })
}
/// Ranks after the declared selection-count decay; borrowed unchanged when no decay applies.
// r[impl campaign.selection.decay]
pub(super) fn apply_decay<'a>(
    ranks: &'a [i64],
    count: u64,
    decay: &crate::model::SelectionCountDecay,
) -> crate::error::CampaignResult<alloc::borrow::Cow<'a, [i64]>> {
    if count == 0 {
        return Ok(alloc::borrow::Cow::Borrowed(ranks));
    }
    let first_rank = || {
        ranks
            .get(crate::model::RANK_FIRST_DIMENSION)
            .copied()
            .ok_or(crate::error::CampaignError::InvalidGuidanceShape)
    };
    let (first, adjusted) = match decay {
        crate::model::SelectionCountDecay::None => return Ok(alloc::borrow::Cow::Borrowed(ranks)),
        crate::model::SelectionCountDecay::SubtractFromFirstRank {
            penalty_per_selection,
        } => {
            let product = penalty_per_selection
                .checked_mul(count)
                .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
            let penalty = i64::try_from(product)
                .map_err(|_| crate::error::CampaignError::ArithmeticOverflow)?;
            let first = first_rank()?;
            let adjusted = first
                .checked_sub(penalty)
                .ok_or(crate::error::CampaignError::ArithmeticOverflow)?;
            (first, adjusted)
        }
        crate::model::SelectionCountDecay::RatioFromFirstRank { scale } => {
            let first = first_rank()?;
            (first, ratio(CountedRank { first, count }, *scale)?)
        }
        crate::model::SelectionCountDecay::PowerOfTwoFromFirstRank {
            selections_per_halving,
        } => {
            let first = first_rank()?;
            (
                first,
                halve(CountedRank { first, count }, *selections_per_halving)?,
            )
        }
    };
    if adjusted == first {
        return Ok(alloc::borrow::Cow::Borrowed(ranks));
    }
    let mut out = ranks.to_vec();
    out[crate::model::RANK_FIRST_DIMENSION] = adjusted;
    debug_assert_eq!(out.len(), ranks.len());
    Ok(alloc::borrow::Cow::Owned(out))
}

#[derive(Clone, Copy)]
struct CountedRank {
    first: i64,
    count: u64,
}

fn ratio(input: CountedRank, scale: u64) -> crate::error::CampaignResult<i64> {
    let CountedRank { first, count } = input;
    if first <= 0 {
        return Ok(first);
    }
    let scale = u128::from(scale);
    // A positive i64 times a u64 and the sum of two u64 values both fit in u128.
    let numerator = u128::from(first.unsigned_abs()).saturating_mul(scale);
    let denominator = scale.saturating_add(u128::from(count));
    let adjusted = numerator
        .checked_div(denominator)
        .ok_or(crate::error::CampaignError::InvalidConfig)?;
    i64::try_from(adjusted).map_err(|_| crate::error::CampaignError::ArithmeticOverflow)
}

fn halve(input: CountedRank, selections_per_halving: u64) -> crate::error::CampaignResult<i64> {
    let CountedRank { first, count } = input;
    if first <= 0 {
        return Ok(first);
    }
    let shift = count
        .checked_div(selections_per_halving)
        .ok_or(crate::error::CampaignError::InvalidConfig)?;
    // Guard the full u64 before shifting, so an extreme count cannot wrap the shift distance.
    Ok(if shift < u64::from(i64::BITS) {
        first >> shift
    } else {
        0
    })
}
