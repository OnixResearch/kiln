//! Test-only states for in-crate unit tests: an admitted state built through `reconstruct`, events
//! built through the public entry points, and edits that reach situations no control lineage
//! reaches (such as a known moment at depth `u64::MAX`).

/// Every count bound of the fixture admission.
const BOUND: u64 = 16;
/// The fixture's one resource budget.
const BUDGET: u64 = 8;
/// The fixture's rank-magnitude bound.
const RANK_MAGNITUDE: u64 = 1_000_000;
/// The admitted projection generation.
const GENERATION: u64 = 7;
/// Depth of a candidate under a root.
const ROOT_CHILD_DEPTH: u64 = 1;
/// Declared cost of every fixture candidate.
const COST: u64 = 1;
/// Generation of every fixture guidance record.
const GUIDANCE_GENERATION: u64 = 1;

/// A labelled identity of `kind`.
pub(crate) fn id(kind: crate::identity::IdKind, label: &[u8]) -> crate::identity::Id {
    crate::identity::derive_id(kind, label, &[])
}

fn projection() -> crate::error::CampaignResult<crate::model::ProjectionBinding> {
    crate::model::ProjectionBinding {
        projection_id: crate::identity::Id::absent(),
        graph_id: id(crate::identity::IdKind::Graph, b"fixture-graph"),
        control_branch_id: id(crate::identity::IdKind::ControlBranch, b"fixture-branch"),
        control_branch_name_id: id(crate::identity::IdKind::ControlBranch, b"fixture-name"),
        generation: GENERATION,
        head_id: id(crate::identity::IdKind::Head, b"fixture-head"),
        projection_schema_id: id(crate::identity::IdKind::Projection, b"fixture-schema"),
        adapter_id: id(crate::identity::IdKind::Adapter, b"fixture-adapter"),
        control_domain_id: id(crate::identity::IdKind::ControlDomain, b"fixture-domain"),
    }
    .derive()
}

fn bounds() -> crate::error::CampaignResult<crate::model::ExplorationBounds> {
    crate::model::ExplorationBounds {
        bounds_id: crate::identity::Id::absent(),
        max_roots: BOUND,
        max_candidates: BOUND,
        max_candidate_batch: BOUND,
        max_retained_candidates: BOUND,
        max_selections: BOUND,
        max_guidance_records: BOUND,
        max_outstanding: BOUND,
        max_depth: BOUND,
        max_child_moments: BOUND,
        max_derived_records: BOUND,
        max_rank_dimensions: BOUND,
        max_rank_magnitude: RANK_MAGNITUDE,
        max_findings: BOUND,
        max_control_events: BOUND,
        max_resource_dimensions: BOUND,
        max_operation_schemas: BOUND,
        max_prune_batch: BOUND,
    }
    .derive()
}

/// The admission event of the fixture campaign.
pub(crate) fn admission_event() -> crate::error::CampaignResult<crate::model::CampaignControlEvent>
{
    let projection = projection()?;
    let root = crate::model::RootMoment {
        moment_id: id(crate::identity::IdKind::RootMoment, b"fixture-root"),
        projection_id: projection.projection_id,
        adapter_id: projection.adapter_id,
    };
    assert_eq!(root.projection_id, projection.projection_id);
    assert_eq!(root.moment_id.kind, crate::identity::IdKind::RootMoment);
    crate::policy::admit_campaign(crate::model::CampaignAdmission {
        campaign_id: crate::identity::Id::absent(),
        schema_version: crate::model::CAMPAIGN_SCHEMA_VERSION,
        policy_id: id(crate::identity::IdKind::Policy, b"fixture-policy"),
        guidance_profile_id: id(
            crate::identity::IdKind::GuidanceProfile,
            b"fixture-guidance",
        ),
        entropy_profile_id: id(crate::identity::IdKind::EntropyProfile, b"fixture-entropy"),
        budget_profile_id: id(crate::identity::IdKind::BudgetProfile, b"fixture-budget"),
        adapter_id: projection.adapter_id,
        control_domain_id: projection.control_domain_id,
        bounds: bounds()?,
        resource_budgets: alloc::vec![crate::model::ResourceAmount {
            dimension_id: id(
                crate::identity::IdKind::ResourceDimension,
                b"fixture-resource"
            ),
            amount: BUDGET,
        }],
        roots: alloc::vec![root],
        operation_schema_ids: alloc::vec![id(
            crate::identity::IdKind::OperationSchema,
            b"fixture-operation-schema",
        )],
        projection,
    })
}

/// The admitted fixture state, reconstructed from its admission event.
pub(crate) fn admitted() -> crate::error::CampaignResult<crate::frontier::FrontierState> {
    crate::frontier::reconstruct(&[admission_event()?])
}

/// A candidate record under the first root, labelled by `label`, not yet derived.
pub(crate) fn candidate(
    state: &crate::frontier::FrontierState,
    label: &[u8],
) -> crate::model::CandidateRecord {
    let admission = state.admission();
    crate::model::CandidateRecord {
        candidate_id: crate::identity::Id::absent(),
        campaign_id: admission.campaign_id,
        parent_moment_id: admission.roots[0].moment_id,
        operation_profile_id: id(crate::identity::IdKind::OperationProfile, label),
        operation_schema_id: admission.operation_schema_ids[0],
        source_adapter_id: admission.adapter_id,
        depth: ROOT_CHILD_DEPTH,
        cost_profile_id: id(crate::identity::IdKind::CostProfile, label),
        declared_costs: alloc::vec![crate::model::ResourceAmount {
            dimension_id: admission.resource_budgets[0].dimension_id,
            amount: COST,
        }],
        operation_generation_profile_id: id(crate::identity::IdKind::Policy, b"fixture-generation"),
    }
}

/// The candidate-batch event admitting `record` under the `Reject` rule.
pub(crate) fn candidate_event(
    state: &crate::frontier::FrontierState,
    record: crate::model::CandidateRecord,
) -> crate::error::CampaignResult<crate::model::CampaignControlEvent> {
    crate::policy::admit_candidates(
        state,
        alloc::vec![record],
        crate::model::AdmissionRule {
            duplicate_candidate: crate::model::DuplicateCandidateRule::Reject,
        },
        id(
            crate::identity::IdKind::CoalescingPolicy,
            b"fixture-coalesce",
        ),
    )
}

/// The guidance event ranking `candidate_id` at `rank`.
pub(crate) fn guidance_event(
    state: &crate::frontier::FrontierState,
    candidate_id: crate::identity::Id,
    rank: i64,
) -> crate::error::CampaignResult<crate::model::CampaignControlEvent> {
    let admission = state.admission();
    crate::policy::admit_guidance(
        state,
        crate::model::GuidanceRecord {
            guidance_id: crate::identity::Id::absent(),
            campaign_id: admission.campaign_id,
            candidate_id,
            generation: GUIDANCE_GENERATION,
            ranks: alloc::vec![rank],
            source_facts_id: id(crate::identity::IdKind::SourceFacts, b"fixture-facts"),
            ordering_profile_id: admission.guidance_profile_id,
            adapter_id: admission.adapter_id,
        },
    )
}

impl crate::frontier::FrontierState {
    /// Test-only: the state with `moment` known as well, its identity unchanged.
    pub(crate) fn with_known_moment(mut self, moment: crate::frontier::KnownMoment) -> Self {
        self.known_moments = crate::identity::collection::inserted_sorted(
            core::mem::take(&mut self.known_moments),
            moment,
            |known| known.moment_id,
        );
        self
    }
    /// Test-only: the state with `selection` outstanding as well, its identity unchanged.
    pub(crate) fn with_outstanding(
        mut self,
        selection: crate::model::OutstandingSelection,
    ) -> Self {
        self.outstanding = crate::identity::collection::inserted_sorted(
            core::mem::take(&mut self.outstanding),
            selection,
            |outstanding| outstanding.selection_id,
        );
        self
    }
    /// Test-only: the state listing `result_id` as accepted as well, its identity unchanged.
    pub(crate) fn with_accepted_result(mut self, result_id: crate::identity::Id) -> Self {
        self.accepted_results = crate::identity::collection::inserted_sorted(
            core::mem::take(&mut self.accepted_results),
            result_id,
            |accepted| *accepted,
        );
        self
    }
}
