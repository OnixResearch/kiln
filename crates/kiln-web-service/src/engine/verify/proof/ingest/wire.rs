//! Source acquisition, workflow plan validation, and observation construction.

pub(in crate::engine::verify::proof) struct ObservedPlan {
    pub(in crate::engine::verify::proof) observation: kiln_ci_core::workflow::WorkflowObservation,
    pub(in crate::engine::verify::proof) execution: kiln_types::ExternalRef,
    pub(in crate::engine::verify::proof) is_unknown: bool,
    pub(in crate::engine::verify::proof) outcome: kiln_ci_core::domain::Outcome,
}

pub(in crate::engine::verify::proof) fn acquire_source_and_plan(
    project: &crate::profile::ProjectProfile,
    handoff: &kiln_impl_core::CandidateHandoff,
    run_identity: &kiln_types::ContentId,
    executed: &kiln_implementer::verification::VerificationRun,
    checks: &[kiln_review_core::change_review::CiCheck],
) -> Result<
    (
        kiln_ci_core::source::SourceResolution,
        kiln_types::ContentId,
        kiln_ci_core::workflow::WorkflowEffectPlan,
    ),
    String,
> {
    let source_provider =
        kiln_types::ProviderProfileId::new(format!("web-git-{}", project.id))
            .map_err(super::super::debug_text)?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        project.repository_path.clone(),
        handoff.candidate.native_id.as_str().into(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            source_provider.clone(),
            project.source_limits.clone(),
        ),
    )
    .map_err(|_| "canonical verifier source adapter unavailable")?;
    let source = kiln_adapter_git::resolve_and_acquire(&adapter, source_provider)
        .map_err(|_| "canonical verifier source acquisition unavailable")?;
    let has_matching_tree = matches!(
        &source.native_facts,
        kiln_ci_core::source::SourceNativeFacts::Git(facts) if facts.native_tree == handoff.tree
    );
    if source.exact_revision != handoff.candidate || !has_matching_tree {
        return Err(
            "canonical source acquisition differs from independently verified commit/tree".into(),
        );
    }
    let pipeline = crate::engine::identity(&project.workflow)?;
    let context = kiln_ci_core::workflow::WorkflowSourceContext {
        provider: kiln_types::Alias::new("git").map_err(super::super::debug_text)?,
        repository: source.repository.clone(),
        revision: kiln_types::ExternalRef::new(
            "git",
            "revision",
            handoff.candidate.native_id.as_str(),
        )
        .map_err(super::super::debug_text)?,
    };
    let mut plan =
        crate::engine::model::workflow_plan(project, run_identity, &pipeline, Some(context))?;
    // Use exactly the reviewed project node set. Acceptance-only checks can
    // never masquerade as an unrelated project's complete configured CI.
    super::super::graph::validate_reviewed_nodes(executed.profile(), checks, &plan)?;
    plan.provider_profile =
        kiln_types::ProviderProfileId::new(super::super::VERIFIER_PROVIDER)
            .map_err(super::super::debug_text)?;
    kiln_ci_core::workflow::validate_workflow_plan(&plan).map_err(super::super::debug_text)?;
    Ok((source, pipeline, plan))
}

fn classify_outcome(
    is_unknown: bool,
    is_successful: bool,
) -> (
    kiln_ci_core::domain::Outcome,
    kiln_ci_core::workflow::WorkflowState,
) {
    if is_unknown {
        (
            kiln_ci_core::domain::Outcome::Unknown,
            kiln_ci_core::workflow::WorkflowState::Unknown,
        )
    } else if is_successful {
        (
            kiln_ci_core::domain::Outcome::Success,
            kiln_ci_core::workflow::WorkflowState::Completed,
        )
    } else {
        (
            kiln_ci_core::domain::Outcome::DomainFailure,
            kiln_ci_core::workflow::WorkflowState::Failed,
        )
    }
}

pub(in crate::engine::verify::proof) fn build_observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    run_identity: &kiln_types::ContentId,
    executed: &kiln_implementer::verification::VerificationRun,
    checks: &[kiln_review_core::change_review::CiCheck],
    is_successful: bool,
) -> Result<ObservedPlan, String> {
    let execution = kiln_types::ExternalRef::new(
        "kiln",
        "independent-verification",
        run_identity.as_str(),
    )
    .map_err(super::super::debug_text)?;
    let profile_id = executed.profile().identity()?;
    let nodes = plan
        .nodes
        .iter()
        .map(|node| build_node_observation(node, checks, profile_id.as_str()))
        .collect::<Result<Vec<_>, String>>()?;
    let is_unknown = nodes
        .iter()
        .any(|node| node.state == kiln_ci_core::workflow::WorkflowNodeState::Unknown);
    let (outcome, state) = classify_outcome(is_unknown, is_successful);
    let receipt = (!is_unknown)
        .then(|| {
            kiln_types::ExternalRef::new(
                "kiln",
                "verification-observation",
                run_identity.as_str(),
            )
            .map_err(super::super::debug_text)
        })
        .transpose()?;
    let observation = kiln_ci_core::workflow::WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: kiln_types::ExternalRef::new(
            "kiln",
            "verification-profile",
            profile_id.as_str(),
        )
        .map_err(super::super::debug_text)?,
        execution: execution.clone(),
        sequence: 1,
        state,
        terminal: !is_unknown,
        successful: is_successful,
        outcome,
        nodes,
        logs: vec![],
        receipt,
    };
    kiln_ci_core::workflow::admit_workflow_observation(plan, &observation)
        .map_err(super::super::debug_text)?;
    Ok(ObservedPlan {
        observation,
        execution,
        is_unknown,
        outcome,
    })
}

fn build_node_observation(
    node: &kiln_ci_core::workflow::WorkflowNode,
    checks: &[kiln_review_core::change_review::CiCheck],
    profile_id: &str,
) -> Result<kiln_ci_core::workflow::WorkflowNodeObservation, String> {
    let check = checks
        .iter()
        .find(|check| check.name == node.id.as_str())
        .ok_or("canonical node check missing")?;
    let state = match check.outcome.as_str() {
        "pass" => kiln_ci_core::workflow::WorkflowNodeState::Completed,
        "fail" => kiln_ci_core::workflow::WorkflowNodeState::Failed,
        "cancelled" => kiln_ci_core::workflow::WorkflowNodeState::Cancelled,
        _ => kiln_ci_core::workflow::WorkflowNodeState::Unknown,
    };
    let receipt = if state.is_terminal() {
        Some(
            kiln_types::ExternalRef::new(
                "kiln",
                "check-evidence",
                check
                    .artifact_digest
                    .as_deref()
                    .ok_or("terminal check has no retained artifact")?,
            )
            .map_err(super::super::debug_text)?,
        )
    } else {
        None
    };
    Ok(kiln_ci_core::workflow::WorkflowNodeObservation {
        node_id: node.id.clone(),
        state,
        terminal: state.is_terminal(),
        successful: state.is_successful(),
        adapter: kiln_types::ExternalRef::new("kiln", "verifier", profile_id)
            .map_err(super::super::debug_text)?,
        receipt,
    })
}
