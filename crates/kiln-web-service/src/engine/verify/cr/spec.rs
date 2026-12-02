//! Pure identity and plan derivation for canonical native Nix builds.

pub(super) struct PlanInput<'a> {
    pub(super) service_id: &'a str,
    pub(super) project_id: &'a str,
    pub(super) source_run_id: &'a str,
    pub(super) request_id: &'a str,
    pub(super) config: &'a crate::profile::CanonicalNixBuildProfile,
    pub(super) source: &'a kiln_core::source::SourceResolution,
    pub(super) candidate_id: &'a kiln_core::types::CandidateId,
    pub(super) source_context: Option<kiln_core::workflow::WorkflowSourceContext>,
    pub(super) bounds: kiln_core::workflow::WorkflowBounds,
}

pub(super) struct DerivedBuild {
    pub(super) profile_identity: kiln_core::types::ContentId,
    pub(super) operation_identity: kiln_core::types::ContentId,
    pub(super) pipeline_identity: kiln_core::types::ContentId,
    pub(super) run_identity: kiln_core::types::ContentId,
    pub(super) run_id: String,
    pub(super) node_id: kiln_core::types::Alias,
    pub(super) workflow_plan: kiln_core::workflow::WorkflowEffectPlan,
    pub(super) build_plan: kiln_core::build::BuildEffectPlan,
    pub(super) product_paths: std::collections::BTreeMap<String, String>,
}

struct BuildIds {
    profile_identity: kiln_core::types::ContentId,
    operation_identity: kiln_core::types::ContentId,
    pipeline_identity: kiln_core::types::ContentId,
    run_identity: kiln_core::types::ContentId,
    effect_id: kiln_core::types::EffectId,
    attempt_id: kiln_core::types::AttemptId,
    pipeline_revision_id: kiln_core::types::PipelineRevisionId,
    provider_profile: kiln_core::types::ProviderProfileId,
    workflow_policy_id: kiln_core::types::PolicyId,
    platform: kiln_core::types::Alias,
    node_id: kiln_core::types::Alias,
}

pub(super) fn derive_build_plan(input: PlanInput<'_>) -> Result<DerivedBuild, String> {
    let ids = build_identities(&input)?;
    let run_id = format!("web-nix-build-{}", ids.run_identity.as_str());
    let workflow_plan = build_workflow_plan(&ids, &input)?;
    let build_plan = build_effect_plan(&ids, &input)?;
    let product_paths = input
        .config
        .profile
        .expected_outputs
        .iter()
        .map(|output| {
            (
                output.name.as_str().to_owned(),
                output.path.to_string_lossy().into_owned(),
            )
        })
        .collect();
    Ok(DerivedBuild {
        profile_identity: ids.profile_identity,
        operation_identity: ids.operation_identity,
        pipeline_identity: ids.pipeline_identity,
        run_identity: ids.run_identity,
        run_id,
        node_id: ids.node_id,
        workflow_plan,
        build_plan,
        product_paths,
    })
}

fn build_workflow_plan(
    ids: &BuildIds,
    input: &PlanInput<'_>,
) -> Result<kiln_core::workflow::WorkflowEffectPlan, String> {
    Ok(kiln_core::workflow::WorkflowEffectPlan {
        effect_id: ids.effect_id.clone(),
        attempt_id: ids.attempt_id.clone(),
        candidate_id: input.candidate_id.clone(),
        pipeline_revision_id: ids.pipeline_revision_id.clone(),
        workflow_policy_id: ids.workflow_policy_id.clone(),
        provider_profile: ids.provider_profile.clone(),
        idempotency_key: ids.run_identity.clone(),
        platform: ids.platform.clone(),
        source: input.source_context.clone(),
        nodes: vec![kiln_core::workflow::WorkflowNode {
            id: ids.node_id.clone(),
            kind: kiln_core::types::Alias::new("build").map_err(|error| error.message)?,
            effect_class: kiln_core::workflow::WorkflowEffectClass::Build,
            adapter_kind: kiln_core::types::Alias::new("nix").map_err(|error| error.message)?,
            operation_identity: ids.operation_identity.clone(),
        }],
        edges: vec![],
        controls: kiln_core::workflow::WorkflowControls {
            cancel: false,
            pause: false,
            resume: false,
        },
        bounds: input.bounds,
    })
}

fn build_effect_plan(
    ids: &BuildIds,
    input: &PlanInput<'_>,
) -> Result<kiln_core::build::BuildEffectPlan, String> {
    let required_products = input
        .config
        .profile
        .expected_outputs
        .iter()
        .map(|output| {
            kiln_core::types::Alias::new(output.name.as_str()).map_err(|error| error.message)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(kiln_core::build::BuildEffectPlan {
        effect_id: ids.effect_id.clone(),
        attempt_id: ids.attempt_id.clone(),
        idempotency_key: ids.run_identity.clone(),
        candidate_id: input.candidate_id.clone(),
        pipeline_revision: ids.pipeline_revision_id.clone(),
        plan_identity: input.config.profile.plan_identity.clone(),
        policy_identity: input.config.profile.policy_identity.clone(),
        provider_profile: ids.provider_profile.clone(),
        platform: ids.platform.clone(),
        required_products,
        constraints: None,
    })
}

fn build_identities(input: &PlanInput<'_>) -> Result<BuildIds, String> {
    let profile_identity = crate::engine::identity(&input.config.profile)?;
    let operation_identity =
        crate::profile::canonical_nix_build_operation_identity(input.project_id, input.config)?;
    let pipeline_identity = crate::engine::identity(&(
        "kiln.web.canonical-nix-build.pipeline.v1",
        input.project_id,
        input.config,
    ))?;
    let run_identity = crate::engine::identity(&(
        "kiln.web.canonical-nix-build.run.v1",
        input.service_id,
        input.project_id,
        input.source_run_id,
        input.request_id,
        &profile_identity,
        &operation_identity,
        input.source,
    ))?;
    let effect_id =
        kiln_core::types::EffectId::new(format!("web-effect-{}", run_identity.as_str()))
            .map_err(|error| error.message)?;
    let attempt_id =
        kiln_core::types::AttemptId::new(format!("web-attempt-{}", run_identity.as_str()))
            .map_err(|error| error.message)?;
    let pipeline_revision_id = kiln_core::types::PipelineRevisionId::new(format!(
        "web-pipeline-{}",
        pipeline_identity.as_str()
    ))
    .map_err(|error| error.message)?;
    let provider_profile =
        kiln_core::types::ProviderProfileId::new(input.config.profile.provider_profile_id.clone())
            .map_err(|error| error.message)?;
    let workflow_policy_id = kiln_core::types::PolicyId::new(format!(
        "nix-build-{}",
        input.config.profile.policy_identity.as_str()
    ))
    .map_err(|error| error.message)?;
    let platform = kiln_core::types::Alias::new(input.config.profile.platform.clone())
        .map_err(|error| error.message)?;
    let node_id = kiln_core::types::Alias::new(input.config.node_id.clone())
        .map_err(|error| error.message)?;
    Ok(BuildIds {
        profile_identity,
        operation_identity,
        pipeline_identity,
        run_identity,
        effect_id,
        attempt_id,
        pipeline_revision_id,
        provider_profile,
        workflow_policy_id,
        platform,
        node_id,
    })
}
