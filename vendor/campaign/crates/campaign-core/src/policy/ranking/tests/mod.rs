//! The explore branch's defensive refusal of ranks that lack a projected dimension, beside the
//! exploit branch that never projects. Planning refuses such an exploration order first, and the
//! first guidance record fixes every later rank length, so no lineage reaches these candidates;
//! they are built here directly.

const THRESHOLD: u64 = 500_000;
const EXPLORE_DRAW: u64 = 0;
const EXPLOIT_DRAW: u64 = 999_999;
const FIRST_POSITION: u64 = 0;
const SECOND_POSITION: u64 = 1;
const PRESENT_DIMENSION: u32 = 0;
const MISSING_DIMENSION: u32 = 1;
const TOP_RANK: i64 = 30;
const LOWER_RANK: i64 = 20;
const SECOND_LEVEL: i64 = 1;

fn id(kind: crate::identity::IdKind, label: &[u8]) -> crate::identity::Id {
    crate::identity::derive_id(kind, label, &[])
}

fn record(label: &[u8]) -> crate::model::CandidateRecord {
    crate::model::CandidateRecord {
        candidate_id: id(crate::identity::IdKind::Candidate, label),
        campaign_id: id(crate::identity::IdKind::Campaign, b"explore-campaign"),
        parent_moment_id: id(crate::identity::IdKind::RootMoment, b"explore-root"),
        operation_profile_id: id(crate::identity::IdKind::OperationProfile, label),
        operation_schema_id: id(crate::identity::IdKind::OperationSchema, b"explore-schema"),
        source_adapter_id: id(crate::identity::IdKind::Adapter, b"explore-adapter"),
        depth: 1,
        cost_profile_id: id(crate::identity::IdKind::CostProfile, b"explore-cost"),
        declared_costs: alloc::vec::Vec::new(),
        operation_generation_profile_id: id(crate::identity::IdKind::Policy, b"explore-gen"),
    }
}

fn guided(label: &[u8], ranks: alloc::vec::Vec<i64>) -> crate::model::CandidateState {
    let candidate = record(label);
    let guidance = crate::model::GuidanceRecord {
        guidance_id: id(crate::identity::IdKind::GuidanceRecord, label),
        campaign_id: candidate.campaign_id,
        candidate_id: candidate.candidate_id,
        generation: 1,
        ranks,
        source_facts_id: id(crate::identity::IdKind::SourceFacts, label),
        ordering_profile_id: id(crate::identity::IdKind::GuidanceProfile, b"explore-order"),
        adapter_id: candidate.source_adapter_id,
    };
    crate::model::CandidateState {
        candidate,
        status: crate::model::CandidateStatus::Retained,
        selection_count: 0,
        latest_guidance: Some(guidance),
    }
}

/// The first guided candidate keeps two levels; the later, top-ranked one is cut to one.
fn cut_frontier() -> [crate::model::CandidateState; 2] {
    [
        guided(b"two-levels", alloc::vec![LOWER_RANK, SECOND_LEVEL]),
        guided(b"one-level", alloc::vec![TOP_RANK]),
    ]
}

fn eligible(
    states: &[crate::model::CandidateState],
) -> alloc::vec::Vec<super::EligibleCandidate<'_>> {
    states
        .iter()
        .filter_map(|candidate| {
            let guidance = candidate.latest_guidance.as_ref()?;
            Some(super::EligibleCandidate {
                candidate,
                guidance,
                effective_ranks: alloc::borrow::Cow::Borrowed(&guidance.ranks),
            })
        })
        .collect()
}

fn exploratory(order: alloc::vec::Vec<u32>) -> crate::model::SelectionProfile {
    crate::model::SelectionProfile {
        profile_id: crate::identity::Id::absent(),
        scheduling_policy_id: id(
            crate::identity::IdKind::SchedulingProfile,
            b"explore-schedule",
        ),
        admission_policy_id: id(crate::identity::IdKind::AdmissionPolicy, b"explore-admit"),
        coalescing_policy_id: id(
            crate::identity::IdKind::CoalescingPolicy,
            b"explore-coalesce",
        ),
        mode: crate::model::SelectionMode::Exploratory {
            threshold_parts_per_million: THRESHOLD,
            entropy_source_id: id(crate::identity::IdKind::EntropyProfile, b"explore-entropy"),
            exploration_order: order,
        },
        decay: crate::model::SelectionCountDecay::None,
        stopping: crate::model::StoppingRule {
            finding_limit: None,
            saturation_limit: None,
        },
        implementation: crate::discipline::PolicyImplementation::ProductionCompiled {
            policy_id: id(crate::identity::IdKind::Policy, b"explore-policy"),
        },
    }
}

/// Which branch a ticket's explore draw takes against `THRESHOLD`.
enum Branch {
    Explore,
    Exploit,
}

/// A ticket that takes `branch` and draws `index_draw`; the chooser reads only the two draws.
fn ticket(branch: &Branch, index_draw: u64) -> crate::model::EntropyTicket {
    let explore_draw = match branch {
        Branch::Explore => EXPLORE_DRAW,
        Branch::Exploit => EXPLOIT_DRAW,
    };
    let mut bytes = [0_u8; crate::identity::DIGEST_LENGTH];
    bytes[..crate::model::ENTROPY_PREFIX_BYTES].copy_from_slice(&explore_draw.to_le_bytes());
    bytes[crate::model::ENTROPY_PREFIX_BYTES..crate::model::ENTROPY_INDEX_DRAW_END]
        .copy_from_slice(&index_draw.to_le_bytes());
    crate::model::EntropyTicket {
        entropy_id: crate::identity::Id::absent(),
        campaign_id: crate::identity::Id::absent(),
        state_id: crate::identity::Id::absent(),
        profile_id: crate::identity::Id::absent(),
        source_id: crate::identity::Id::absent(),
        counter: 0,
        bytes,
    }
}

#[test]
fn the_explore_branch_refuses_ranks_that_lack_a_projected_dimension() {
    let states = cut_frontier();
    let eligible = eligible(&states);
    let profile = exploratory(alloc::vec![MISSING_DIMENSION]);
    let explore = ticket(&Branch::Explore, FIRST_POSITION);
    assert_eq!(
        super::explored_index(&eligible, &[MISSING_DIMENSION], None, FIRST_POSITION),
        Err(crate::error::CampaignError::InvalidGuidanceShape)
    );
    assert_eq!(
        super::choose_index(&eligible, &profile, Some(&explore)),
        Err(crate::error::CampaignError::InvalidGuidanceShape)
    );
}

#[test]
fn the_exploit_branch_selects_the_top_rank_without_projecting() {
    let states = cut_frontier();
    let eligible = eligible(&states);
    let exploit = ticket(&Branch::Exploit, FIRST_POSITION);
    let malformed = exploratory(alloc::vec![MISSING_DIMENSION]);
    assert_eq!(
        super::choose_index(&eligible, &malformed, Some(&exploit)),
        Ok(1)
    );
    let present = exploratory(alloc::vec![PRESENT_DIMENSION]);
    let explore = ticket(&Branch::Explore, SECOND_POSITION);
    assert_eq!(
        super::choose_index(&eligible, &present, Some(&explore)),
        Ok(0)
    );
    assert_eq!(
        super::explored_index(&eligible, &[PRESENT_DIMENSION], None, 2),
        Ok(1)
    );
}

#[test]
// r[verify campaign.methodology.policy]
fn ratio_decay_uses_the_full_integer_domain() -> crate::error::CampaignResult<()> {
    for (first, scale, count, expected) in [
        (13, 3, 0, 13),
        (13, 3, 2, 7),
        (i64::MAX, u64::MAX, 1, i64::MAX - 1),
        (i64::MAX, u64::MAX, u64::MAX, i64::MAX / 2),
        (i64::MAX, 1, u64::MAX, 0),
        (0, u64::MAX, u64::MAX, 0),
        (i64::MIN, u64::MAX, u64::MAX, i64::MIN),
    ] {
        let ranks = [first, SECOND_LEVEL];
        let actual = super::apply_decay(
            &ranks,
            count,
            &crate::model::SelectionCountDecay::RatioFromFirstRank { scale },
        )?;
        let (actual_first, untouched_ranks) = actual
            .split_first()
            .ok_or(crate::error::CampaignError::InvalidGuidanceShape)?;
        assert_eq!(*actual_first, expected);
        assert_eq!(untouched_ranks, &[SECOND_LEVEL]);
    }
    Ok(())
}

#[test]
// r[verify campaign.methodology.policy]
fn halving_decay_has_exact_edges_without_wrapping_the_shift() -> crate::error::CampaignResult<()> {
    for (first, selections_per_halving, count, expected) in [
        (13, 3, 0, 13),
        (13, 3, 2, 13),
        (13, 3, 3, 6),
        (13, 3, 6, 3),
        (i64::MAX, 1, 62, 1),
        (i64::MAX, 1, 63, 0),
        (i64::MAX, 1, 64, 0),
        (i64::MAX, 1, u64::MAX, 0),
        (i64::MAX, u64::MAX, u64::MAX, i64::MAX / 2),
        (0, u64::MAX, u64::MAX, 0),
        (i64::MIN, 1, u64::MAX, i64::MIN),
    ] {
        let ranks = [first, SECOND_LEVEL];
        let actual = super::apply_decay(
            &ranks,
            count,
            &crate::model::SelectionCountDecay::PowerOfTwoFromFirstRank {
                selections_per_halving,
            },
        )?;
        let (actual_first, untouched_ranks) = actual
            .split_first()
            .ok_or(crate::error::CampaignError::InvalidGuidanceShape)?;
        assert_eq!(*actual_first, expected);
        assert_eq!(untouched_ranks, &[SECOND_LEVEL]);
    }
    Ok(())
}

#[test]
// r[verify campaign.methodology.policy]
fn least_selected_explore_breaks_equal_projections_by_candidate_identity() {
    let [excluded, left, right] = [
        guided(b"high-previous-count", alloc::vec![TOP_RANK]),
        guided(b"tie-left", alloc::vec![LOWER_RANK]),
        guided(b"tie-right", alloc::vec![LOWER_RANK]),
    ];
    let excluded = crate::model::CandidateState {
        selection_count: 2,
        ..excluded
    };
    let (first_choice, second_choice) =
        if left.candidate.candidate_id < right.candidate.candidate_id {
            (1, 2)
        } else {
            (2, 1)
        };
    let states = [excluded, left, right];
    let eligible = eligible(&states);
    let mut profile = exploratory(alloc::vec![PRESENT_DIMENSION]);
    profile.mode = crate::model::SelectionMode::ExploratoryLeastSelected {
        threshold_parts_per_million: THRESHOLD,
        entropy_source_id: id(crate::identity::IdKind::EntropyProfile, b"explore-entropy"),
        exploration_order: alloc::vec![PRESENT_DIMENSION],
    };
    let first_draw = ticket(&Branch::Explore, FIRST_POSITION);
    assert_eq!(
        super::choose_index(&eligible, &profile, Some(&first_draw)),
        Ok(first_choice)
    );
    let wrapped_draw = ticket(&Branch::Explore, u64::MAX);
    assert_eq!(
        super::choose_index(&eligible, &profile, Some(&wrapped_draw)),
        Ok(second_choice)
    );
}
