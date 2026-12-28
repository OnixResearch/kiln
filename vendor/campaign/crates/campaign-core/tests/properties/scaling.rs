//! Release Callgrind workloads; only the `count_*` wrappers are measured.

const SMOKE_CANDIDATES: u64 = 8;
const SMALL_CANDIDATES: u64 = 1_000;
const MEDIUM_CANDIDATES: u64 = 10_000;
const LARGE_CANDIDATES: u64 = 100_000;
const ONE_RANK: usize = 1;
const MAX_OUTSTANDING_SELECTIONS: u64 = 8;
const MAX_SELECTIONS: u64 = 8;
const MAX_DEPTH: u64 = 8;
const UNIT_COST: u64 = 1;
// History begins with campaign admission and the candidate batch, before any guidance.
const HISTORY_PREFIX_EVENTS: usize = 2;
// The control event bound also leaves room for selection, settlement, and stop.
const EXTRA_CONTROL_EVENTS: u64 = 5;
const NO_POLICY_STOPPING: campaign_core::StoppingRule = campaign_core::StoppingRule {
    finding_limit: None,
    saturation_limit: None,
};

struct Case {
    state: campaign_core::FrontierState,
    admission: campaign_core::CampaignControlEvent,
    batch: campaign_core::CampaignControlEvent,
}

impl Case {
    fn build(candidate_count: u64) -> Result<Self, String> {
        let limits = super::fixture::Limits {
            max_outstanding: MAX_OUTSTANDING_SELECTIONS,
            max_candidates: candidate_count,
            max_candidate_batch: candidate_count,
            max_selections: MAX_SELECTIONS,
            max_guidance_records: candidate_count,
            max_depth: MAX_DEPTH,
            max_control_events: candidate_count.saturating_add(EXTRA_CONTROL_EVENTS),
            rank_dimensions: ONE_RANK,
        };
        let mut bounds = super::fixture::bounds(&limits)?;
        bounds.max_retained_candidates = candidate_count;
        let projection = super::fixture::projection()?;
        let input = super::fixture::admission(
            super::fixture::observed(bounds.derive())?,
            vec![super::fixture::root(&projection, 0)],
            vec![campaign_core::ResourceAmount {
                dimension_id: super::fixture::dimension(0),
                amount: candidate_count,
            }],
            vec![super::fixture::schema(0)],
        )?;
        let (admission, state) = super::fixture::campaign(input)?;
        let root = *state
            .known_moments()
            .first()
            .ok_or_else(|| String::from("scaling campaign has no root"))?;
        let candidates = (0..candidate_count)
            .map(|label| {
                super::fixture::record(&state, label, root, super::fixture::costs(&[UNIT_COST]))
            })
            .collect();
        let batch = super::fixture::observed(campaign_core::admit_candidates(
            &state,
            candidates,
            super::fixture::rule(false),
            super::fixture::coalescing_policy(),
        ))?;
        Ok(Self {
            state,
            admission,
            batch,
        })
    }

    fn guided_history(
        self,
    ) -> Result<
        (
            Vec<campaign_core::CampaignControlEvent>,
            campaign_core::FrontierState,
        ),
        String,
    > {
        let mut state =
            super::fixture::observed(campaign_core::apply_control_event(self.state, &self.batch))?;
        let ids: Vec<_> = state
            .candidates()
            .iter()
            .map(|entry| entry.candidate.candidate_id)
            .collect();
        let mut events = Vec::with_capacity(ids.len().saturating_add(HISTORY_PREFIX_EVENTS));
        events.extend([self.admission, self.batch]);
        for (candidate, rank) in ids
            .into_iter()
            .zip((1..=super::fixture::RANK_LIMIT).cycle())
        {
            let guidance = super::fixture::guidance(
                &state,
                candidate,
                super::fixture::FIRST_GENERATION,
                vec![rank],
            );
            let event = super::fixture::observed(campaign_core::admit_guidance(&state, guidance))?;
            state = super::fixture::observed(campaign_core::apply_control_event(state, &event))?;
            events.push(event);
        }
        Ok((events, state))
    }
}

fn ranked_profile(policy_id: campaign_core::Id) -> Result<campaign_core::SelectionProfile, String> {
    let admission_policy_id =
        super::fixture::observed(super::fixture::rule(false).admission_policy_id())?;
    let profile = campaign_core::SelectionProfile {
        profile_id: campaign_core::Id::absent(),
        scheduling_policy_id: super::fixture::id(
            campaign_core::IdKind::SchedulingProfile,
            b"scaling-schedule",
            0,
        ),
        admission_policy_id,
        coalescing_policy_id: super::fixture::coalescing_policy(),
        mode: campaign_core::SelectionMode::Ranked,
        decay: campaign_core::SelectionCountDecay::None,
        stopping: NO_POLICY_STOPPING,
        implementation: campaign_core::PolicyImplementation::ProductionCompiled { policy_id },
    };
    super::fixture::observed(profile.derive())
}

fn ranked_request(
    state: &campaign_core::FrontierState,
) -> Result<campaign_core::SelectionRequest, String> {
    let admission = state.admission();
    Ok(campaign_core::SelectionRequest {
        request_id: super::fixture::id(campaign_core::IdKind::Request, b"scaling-request", 0),
        campaign_id: admission.campaign_id,
        state_id: state.state_id(),
        profile: ranked_profile(admission.policy_id)?,
        entropy: None,
        expected_generation: admission.projection.generation,
        expected_head_id: admission.projection.head_id,
    })
}

// These non-inlined functions delimit the instruction count: no fixture construction,
// state cloning, result assertions, or dropping the returned values inside the counted interval.
#[inline(never)]
fn count_apply(
    state: campaign_core::FrontierState,
    event: &campaign_core::CampaignControlEvent,
) -> campaign_core::CampaignResult<campaign_core::FrontierState> {
    std::hint::black_box(campaign_core::apply_control_event(
        std::hint::black_box(state),
        std::hint::black_box(event),
    ))
}

#[inline(never)]
fn count_reconstruct(
    events: &[campaign_core::CampaignControlEvent],
) -> campaign_core::CampaignResult<campaign_core::FrontierState> {
    std::hint::black_box(campaign_core::reconstruct(std::hint::black_box(events)))
}

#[inline(never)]
fn count_plan(
    state: &campaign_core::FrontierState,
    request: campaign_core::SelectionRequest,
) -> campaign_core::CampaignResult<campaign_core::DecisionPlan> {
    std::hint::black_box(campaign_core::plan_next(
        std::hint::black_box(state),
        std::hint::black_box(request),
        &state.admission().projection,
    ))
}

fn exercise_apply(candidate_count: u64) -> Result<(), String> {
    let case = Case::build(candidate_count)?;
    let state = super::fixture::observed(count_apply(case.state, &case.batch))?;
    assert_eq!(state.candidates().len() as u64, candidate_count);
    Ok(())
}

fn exercise_reconstruct(candidate_count: u64) -> Result<(), String> {
    let (events, expected) = Case::build(candidate_count)?.guided_history()?;
    let expected_events = candidate_count.saturating_add(HISTORY_PREFIX_EVENTS as u64);
    assert_eq!(events.len() as u64, expected_events);
    let state = super::fixture::observed(count_reconstruct(&events))?;
    assert_eq!(state, expected);
    Ok(())
}

fn exercise_plan(candidate_count: u64) -> Result<(), String> {
    let (_, state) = Case::build(candidate_count)?.guided_history()?;
    let plan = super::fixture::observed(count_plan(&state, ranked_request(&state)?))?;
    assert_eq!(plan.work.candidates_examined, candidate_count);
    assert_eq!(plan.work.eligible_candidates, candidate_count);
    assert!(matches!(
        plan.decision,
        campaign_core::NextDecision::Select(_)
    ));
    Ok(())
}

fn measure(
    operation: &str,
    candidate_count: u64,
    exercise: impl FnOnce(u64) -> Result<(), String>,
) -> Result<(), String> {
    exercise(candidate_count)?;
    eprintln!("adequacy-scaling: operation={operation} size={candidate_count}");
    Ok(())
}

// r[verify campaign.methodology.adequacy]
#[test]
fn fixtures_exercise_the_production_entry_points() -> Result<(), String> {
    exercise_apply(SMOKE_CANDIDATES)?;
    exercise_reconstruct(SMOKE_CANDIDATES)?;
    exercise_plan(SMOKE_CANDIDATES)
}

// r[verify campaign.methodology.adequacy]
#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn apply_1000() -> Result<(), String> {
    measure("apply", SMALL_CANDIDATES, exercise_apply)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn apply_10000() -> Result<(), String> {
    measure("apply", MEDIUM_CANDIDATES, exercise_apply)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn apply_100000() -> Result<(), String> {
    measure("apply", LARGE_CANDIDATES, exercise_apply)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn reconstruct_1000() -> Result<(), String> {
    measure("reconstruct", SMALL_CANDIDATES, exercise_reconstruct)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn reconstruct_10000() -> Result<(), String> {
    measure("reconstruct", MEDIUM_CANDIDATES, exercise_reconstruct)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn reconstruct_100000() -> Result<(), String> {
    measure("reconstruct", LARGE_CANDIDATES, exercise_reconstruct)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn plan_1000() -> Result<(), String> {
    measure("plan", SMALL_CANDIDATES, exercise_plan)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn plan_10000() -> Result<(), String> {
    measure("plan", MEDIUM_CANDIDATES, exercise_plan)
}

#[test]
#[ignore = "requires release binary under scripts/measure-adequacy.sh scaling"]
fn plan_100000() -> Result<(), String> {
    measure("plan", LARGE_CANDIDATES, exercise_plan)
}
