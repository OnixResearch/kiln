//! Normative precedence cases. Each row presents simultaneous invalid facts, not single-fault tests.

#[derive(Debug)]
enum InvalidFact {
    MissingRequestId,
    OutOfShapeOrder,
    CrossedProjection,
    StaleState,
    StaleGeneration,
}

const FIRST_RANK_DIMENSION: u32 = 0;
const MISSING_RANK_DIMENSION: u32 = 1;
const EXPLORE_THRESHOLD_PARTS_PER_MILLION: u64 = 1;
const GENERATION_STEP: u64 = 1;

// Rows are ordered by the checks on the planning path. The receipt, scheduling, and adapter
// paths have separate histories/authorities and are not asserted to share this order.
fn refusal_cases(
    current: campaign_core::identity::Id,
    stale: campaign_core::identity::Id,
) -> [(&'static [InvalidFact], campaign_core::error::CampaignError); 6] {
    assert_eq!(
        current.kind, stale.kind,
        "the stale ID must still be a state ID"
    );
    assert_ne!(
        current, stale,
        "the stale ID must identify a different state"
    );
    [
        (
            &[InvalidFact::MissingRequestId, InvalidFact::OutOfShapeOrder],
            campaign_core::error::CampaignError::MissingIdentity,
        ),
        (
            &[
                InvalidFact::OutOfShapeOrder,
                InvalidFact::CrossedProjection,
                InvalidFact::StaleState,
            ],
            campaign_core::error::CampaignError::InvalidConfig,
        ),
        (
            &[
                InvalidFact::CrossedProjection,
                InvalidFact::StaleState,
                InvalidFact::StaleGeneration,
            ],
            campaign_core::error::CampaignError::CrossedIdentity,
        ),
        (
            &[InvalidFact::StaleState, InvalidFact::StaleGeneration],
            campaign_core::error::CampaignError::StaleState {
                current: Some(current),
                presented: Some(stale),
            },
        ),
        (
            &[InvalidFact::StaleGeneration],
            campaign_core::error::CampaignError::StaleProjection,
        ),
        (&[], campaign_core::error::CampaignError::InvalidEntropy),
    ]
}

#[test]
// r[impl campaign.methodology.contract]
// r[verify campaign.methodology.contract]
fn selection_refuses_the_first_invalid_fact_even_after_stop() -> Result<(), String> {
    let (mut events, state, _, _) = crate::suite::planning_support::two_guided()?;
    let reason_id =
        crate::suite::admission::xid(campaign_core::identity::IdKind::Reason, b"precedence-stop");
    let stop = campaign_core::policy::admit_stop(
        &state,
        campaign_core::model::StopReason::ConsumerRequested { reason_id },
    );
    events.push(crate::suite::planning_support::observed(stop)?);
    let state = campaign_core::frontier::reconstruct(&events);
    let state = crate::suite::planning_support::observed(state)?;
    let stale_state_id =
        crate::suite::admission::xid(campaign_core::identity::IdKind::State, b"stale");
    let original_binding = state.admission().projection.clone();
    for (facts, expected) in refusal_cases(state.state_id(), stale_state_id) {
        let mut binding = original_binding.clone();
        let mut order = vec![FIRST_RANK_DIMENSION];
        let mut request_id = crate::suite::admission::xid(
            campaign_core::identity::IdKind::Request,
            b"precedence-request",
        );
        let mut state_id = state.state_id();
        let mut expected_generation = binding.generation;
        for fact in facts {
            match fact {
                InvalidFact::MissingRequestId => request_id = campaign_core::identity::Id::absent(),
                InvalidFact::OutOfShapeOrder => order = vec![MISSING_RANK_DIMENSION],
                InvalidFact::CrossedProjection => {
                    binding.control_domain_id = crate::suite::admission::xid(
                        campaign_core::identity::IdKind::ControlDomain,
                        b"cross",
                    );
                }
                InvalidFact::StaleState => state_id = stale_state_id,
                InvalidFact::StaleGeneration => {
                    expected_generation = expected_generation
                        .checked_add(GENERATION_STEP)
                        .ok_or("cannot advance the fixture projection generation")?;
                }
            }
        }
        let mode = campaign_core::model::SelectionMode::Exploratory {
            threshold_parts_per_million: EXPLORE_THRESHOLD_PARTS_PER_MILLION,
            entropy_source_id: state.admission().entropy_profile_id,
            exploration_order: order,
        };
        let profile = crate::suite::selection::profile(mode)?;
        binding = crate::suite::planning_support::observed(binding.derive())?;
        let mut request = crate::suite::selection::request_on(&state, profile, None, &binding);
        request.request_id = request_id;
        request.state_id = state_id;
        request.expected_generation = expected_generation;
        let plan = campaign_core::policy::plan_next(&state, request, &binding);
        let error = crate::suite::planning_support::denied(plan)?;
        assert_eq!(error, expected, "invalid facts: {facts:?}");
    }
    let plan = crate::suite::planning_support::ranked(&state)?;
    assert_eq!(
        state.stopped(),
        Some(&crate::suite::planning_support::stopped(&plan)?)
    );
    Ok(())
}
