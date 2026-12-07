//! Stored canonical native Nix build record revalidation.

pub(super) fn check_nix_build_record(
    profile: &crate::profile::ServiceProfile,
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    let evidence = run
        .preview_build
        .as_ref()
        .ok_or("canonical_nix_build_evidence_missing")?;
    let source = runs
        .get(&evidence.source_run_id)
        .ok_or("canonical_nix_build_source_missing")?;
    let project = profile
        .projects
        .iter()
        .find(|project| project.id == run.project_id)
        .ok_or("canonical_nix_build_project_missing")?;
    let config = project
        .canonical_nix_build
        .as_ref()
        .ok_or("canonical_nix_build_not_opted_in")?;
    check_source_binding(run_id, run, source, evidence, config)?;
    let source_workflow = source
        .observation
        .as_ref()
        .ok_or("canonical_nix_build_source_observation_missing")?;
    let derived = super::spec::derive_build_plan(super::spec::PlanInput {
        service_id: &profile.service_id,
        project_id: &project.id,
        source_run_id: evidence.source_run_id.as_str(),
        request_id: evidence.request_id.as_str(),
        config,
        source: &run.source,
        candidate_id: &source_workflow.candidate_id,
        source_context: source.plan.source.clone(),
        bounds: source.plan.bounds,
    })?;
    check_plan_binding(run, source, evidence, &derived, config)?;
    check_observation_binding(run, evidence, &derived.profile_identity)
}

fn check_source_binding(
    run_id: &str,
    run: &crate::engine::model::RunRecord,
    source: &crate::engine::model::RunRecord,
    evidence: &crate::engine::PreviewBuildEvidence,
    config: &crate::profile::CanonicalNixBuildProfile,
) -> Result<(), String> {
    if run.id != run_id
        || (run.phase != "terminal" && run.phase != "unknown")
        || source.phase != "terminal"
        || source.outcome() != kiln_ci_core::domain::Outcome::Success
        || !source.selected_nodes.is_empty()
        || source.dirty_snapshot.is_some()
        || source.untrusted.is_some()
        || crate::engine::verify::proof::validate_record_provenance(source).is_err()
        || source.source != run.source
        || source.source.exact_revision.native_id.as_str() != config.source_revision
        || source.project_id != run.project_id
        || run.parent_run_id.as_deref() != Some(evidence.source_run_id.as_str())
        || !crate::profile::identifier(&evidence.request_id)
    {
        return Err("canonical_nix_build_source_binding_invalid".into());
    }
    Ok(())
}

fn check_plan_binding(
    run: &crate::engine::model::RunRecord,
    source: &crate::engine::model::RunRecord,
    evidence: &crate::engine::PreviewBuildEvidence,
    derived: &super::spec::DerivedBuild,
    config: &crate::profile::CanonicalNixBuildProfile,
) -> Result<(), String> {
    let workflow_node = run
        .plan
        .nodes
        .first()
        .ok_or("canonical_nix_build_node_missing")?;
    if run.pipeline_identity != derived.pipeline_identity || run.scope.is_some() {
        return Err("canonical_nix_build_pipeline_binding_invalid".into());
    }
    if run.id != derived.run_id
        || evidence.profile_identity != derived.profile_identity
        || evidence.node_id != derived.node_id
        || evidence.plan != derived.build_plan
        || evidence.product_paths != derived.product_paths
        || run.plan.effect_id != derived.workflow_plan.effect_id
        || run.plan.attempt_id != derived.workflow_plan.attempt_id
        || run.plan.candidate_id != derived.workflow_plan.candidate_id
        || run.plan.pipeline_revision_id != derived.workflow_plan.pipeline_revision_id
        || run.plan.workflow_policy_id != derived.workflow_plan.workflow_policy_id
        || run.plan.provider_profile != derived.workflow_plan.provider_profile
        || run.plan.idempotency_key != derived.run_identity
        || run.plan.platform != derived.workflow_plan.platform
        || run.plan.source != source.plan.source
        || run.plan.bounds != source.plan.bounds
        || run.selected_nodes != vec![config.node_id.clone()]
        || run.plan.nodes.len() != 1
        || workflow_node.id != derived.node_id
        || workflow_node.kind.as_str() != "build"
        || workflow_node.effect_class != kiln_ci_core::workflow::WorkflowEffectClass::Build
        || workflow_node.adapter_kind.as_str() != "nix"
        || workflow_node.operation_identity != derived.operation_identity
        || !run.plan.edges.is_empty()
        || evidence.plan.effect_id != run.plan.effect_id
        || evidence.plan.attempt_id != run.plan.attempt_id
        || evidence.plan.pipeline_revision.as_str() != run.plan.pipeline_revision_id.as_str()
    {
        return Err("canonical_nix_build_plan_binding_invalid".into());
    }
    Ok(())
}

fn check_observation_binding(
    run: &crate::engine::model::RunRecord,
    evidence: &crate::engine::PreviewBuildEvidence,
    profile_identity: &kiln_types::ContentId,
) -> Result<(), String> {
    let Some(build) = evidence.observation.as_ref() else {
        if run.phase == "unknown"
            && run.outcome() == kiln_ci_core::domain::Outcome::Unknown
            && run.observation.is_none()
        {
            return Ok(());
        }
        return Err("canonical_nix_build_observation_missing".into());
    };
    kiln_ci_core::build::admit_build_evaluation(&evidence.plan, build)
        .map_err(|error| error.message)?;
    let expected_workflow =
        super::eval::build_workflow_observation(&run.plan, profile_identity, build)?;
    let expected_outcome = super::eval::build_domain_outcome(build.outcome);
    if run.observation.as_ref() != Some(&expected_workflow)
        || run.outcome() != expected_outcome
        || (expected_outcome == kiln_ci_core::domain::Outcome::Unknown && run.phase != "unknown")
        || (expected_outcome != kiln_ci_core::domain::Outcome::Unknown && run.phase != "terminal")
    {
        return Err("canonical_nix_build_workflow_observation_invalid".into());
    }
    Ok(())
}
