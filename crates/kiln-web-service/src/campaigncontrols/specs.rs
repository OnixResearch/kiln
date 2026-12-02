const GOALS: [kiln_core::implementation::campaign::CompletionGoal; 4] = [
    kiln_core::implementation::campaign::CompletionGoal::VerifiedCandidate,
    kiln_core::implementation::campaign::CompletionGoal::VerifiedPullRequest,
    kiln_core::implementation::campaign::CompletionGoal::IntegratedChange,
    kiln_core::implementation::campaign::CompletionGoal::NativeLifecycleComplete,
];

#[derive(serde::Serialize)]
struct MemberPreview<'a> {
    member: String,
    change: &'a str,
    tasks: &'a [String],
    prerequisite_inclusion: bool,
    profile: &'a kiln_core::implementation::campaign::WorkflowProfile,
    profile_version: &'a kiln_core::types::ContentId,
    policy: &'a kiln_core::types::ContentId,
    repository_instructions: &'a kiln_core::types::ContentId,
    integration_policy: &'a kiln_core::types::ContentId,
    goal: kiln_core::implementation::campaign::CompletionGoal,
    goal_supported: bool,
    required_checks: &'a [String],
    required_reviews: &'a [String],
    context: &'a [kiln_core::implementation::campaign::DecisionContextBinding],
}

#[derive(serde::Serialize)]
struct ExistingCampaign {
    store_version: u64,
    selection_identity: kiln_core::types::ContentId,
    same_selection: bool,
}

#[derive(serde::Serialize)]
struct DefinitionPreview<'a> {
    definition_identity: &'a kiln_core::types::ContentId,
    campaign_id: &'a str,
    revision: u64,
    repository: &'a str,
    delivery_route: crate::implementation_campaign::NativeDeliveryRoute,
    offered_goals: Vec<kiln_core::implementation::campaign::CompletionGoal>,
    members: Vec<MemberPreview<'a>>,
    max_concurrency: u16,
    max_outstanding_decisions: u16,
    parent_budget_id: &'a kiln_core::types::ContentId,
    agent_definition: &'a kiln_core::types::ContentId,
    require_one_writer_per_repository: bool,
    existing: Option<ExistingCampaign>,
    can_start: bool,
    refusals: Vec<&'static str>,
}

#[derive(serde::Serialize)]
struct DefinitionsResponse<'a> {
    schema: &'static str,
    principal: &'a str,
    definitions: Vec<DefinitionPreview<'a>>,
    non_claims: [&'static str; 4],
}

fn member_preview(
    binding: &kiln_core::implementation::campaign::MemberBinding,
    route: crate::implementation_campaign::NativeDeliveryRoute,
) -> MemberPreview<'_> {
    let (change, tasks): (&str, &[String]) = match &binding.selector {
        kiln_core::implementation::campaign::MemberSelector::WholeChange { change } => {
            (change, &[])
        }
        kiln_core::implementation::campaign::MemberSelector::Tasks { change, tasks } => {
            (change, tasks)
        }
    };
    MemberPreview {
        member: kiln_core::implementation::campaign::selector_key(&binding.selector),
        change,
        tasks,
        prerequisite_inclusion: binding.prerequisite_inclusion,
        profile: &binding.profile,
        profile_version: &binding.profile_version,
        policy: &binding.policy,
        repository_instructions: &binding.repository_instructions,
        integration_policy: &binding.integration_policy,
        goal: binding.goal,
        goal_supported: crate::implementation_campaign::route_supports_goal(route, binding.goal),
        required_checks: &binding.required_checks,
        required_reviews: &binding.required_reviews,
        context: &binding.context,
    }
}

// r[impl kiln.implementation.campaign.controls.scenario.start]
// r[impl kiln.implementation.campaign.controls.scenario.endpoints]
pub(super) fn definitions(
    profile: &super::cfg::Profile,
    request: &super::ControlRequest<'_>,
) -> super::ControlResponse {
    let Ok(loaded) = super::cfg::read_definitions(profile) else {
        return super::failure(503, "campaign_controls_unavailable");
    };
    let Ok(observation) =
        kiln_implementer::campaign::CampaignObservation::open(&profile.campaign_database)
    else {
        return super::failure(503, "campaign_store_unavailable");
    };
    let grant = (request.role == crate::engine::Role::Operator)
        .then(|| profile.grant(request.principal, request.now_ms))
        .flatten();
    let mut previews = Vec::with_capacity(loaded.len());
    for definition in &loaded {
        let Ok(preview) = build_definition_preview(&observation, grant, definition) else {
            return super::failure(503, "campaign_store_unavailable");
        };
        previews.push(preview);
    }
    super::respond(
        200,
        &DefinitionsResponse {
            schema: super::DEFINITIONS_SCHEMA,
            principal: request.principal,
            definitions: previews,
            non_claims: super::NON_CLAIMS,
        },
    )
}

fn build_definition_preview<'a>(
    observation: &kiln_implementer::campaign::CampaignObservation,
    grant: Option<&super::cfg::Grant>,
    definition: &'a super::cfg::LoadedDefinition,
) -> Result<DefinitionPreview<'a>, ()> {
    let contract = &definition.contract;
    let existing = observation.inspect(&contract.campaign_id).map_err(|_| ())?;
    let existing = existing.map(|(state, store_version)| ExistingCampaign {
        store_version,
        same_selection: state.selection_identity == definition.identity,
        selection_identity: state.selection_identity,
    });
    let mut refusals = Vec::with_capacity(3);
    if !grant.is_some_and(|grant| {
        grant.permits(
            &contract.campaign_id,
            kiln_implementer::campaign::OperatorCommandKind::Start,
        )
    }) {
        refusals.push("start_not_granted");
    }
    if existing.is_some() {
        refusals.push("campaign_exists");
    }
    if definition.unsupported_goal() {
        refusals.push("endpoint_unsupported");
    }
    Ok(DefinitionPreview {
        definition_identity: &definition.identity,
        campaign_id: &contract.campaign_id,
        revision: contract.revision,
        repository: &contract.repository,
        delivery_route: definition.route,
        offered_goals: GOALS
            .into_iter()
            .filter(|goal| {
                crate::implementation_campaign::route_supports_goal(definition.route, *goal)
            })
            .collect(),
        members: contract
            .members
            .iter()
            .map(|member| member_preview(member, definition.route))
            .collect(),
        max_concurrency: contract.max_concurrency,
        max_outstanding_decisions: contract.max_outstanding_decisions,
        parent_budget_id: &contract.parent_budget_id,
        agent_definition: &contract.agent_definition,
        require_one_writer_per_repository: contract.require_one_writer_per_repository,
        existing,
        can_start: refusals.is_empty(),
        refusals,
    })
}
