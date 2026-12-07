//! Outcome mapping, workflow observation assembly, and build finalization.

fn map_build_states(
    outcome: kiln_ci_core::build::BuildEvaluationOutcome,
) -> (
    kiln_ci_core::workflow::WorkflowState,
    kiln_ci_core::workflow::WorkflowNodeState,
    kiln_ci_core::domain::Outcome,
    bool,
) {
    match outcome {
        kiln_ci_core::build::BuildEvaluationOutcome::Success => (
            kiln_ci_core::workflow::WorkflowState::Completed,
            kiln_ci_core::workflow::WorkflowNodeState::Completed,
            kiln_ci_core::domain::Outcome::Success,
            true,
        ),
        kiln_ci_core::build::BuildEvaluationOutcome::Cancelled => (
            kiln_ci_core::workflow::WorkflowState::Cancelled,
            kiln_ci_core::workflow::WorkflowNodeState::Cancelled,
            kiln_ci_core::domain::Outcome::Cancelled,
            false,
        ),
        kiln_ci_core::build::BuildEvaluationOutcome::Unknown => (
            kiln_ci_core::workflow::WorkflowState::Unknown,
            kiln_ci_core::workflow::WorkflowNodeState::Unknown,
            kiln_ci_core::domain::Outcome::Unknown,
            false,
        ),
        kiln_ci_core::build::BuildEvaluationOutcome::Failed
        | kiln_ci_core::build::BuildEvaluationOutcome::TimedOut
        | kiln_ci_core::build::BuildEvaluationOutcome::ProviderError => (
            kiln_ci_core::workflow::WorkflowState::Failed,
            kiln_ci_core::workflow::WorkflowNodeState::Failed,
            kiln_ci_core::domain::Outcome::DomainFailure,
            false,
        ),
    }
}

pub(super) fn build_workflow_observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    profile_identity: &kiln_types::ContentId,
    build: &kiln_ci_core::build::BuildEvaluationObservation,
) -> Result<kiln_ci_core::workflow::WorkflowObservation, String> {
    let (state, node_state, outcome, is_successful) = map_build_states(build.outcome);
    let receipt = build
        .receipt_identity
        .as_ref()
        .map(|id| {
            kiln_types::ExternalRef::new("kiln", "native-nix-build-receipt", id.as_str())
                .map_err(|error| error.message)
        })
        .transpose()?;
    let node = plan
        .nodes
        .first()
        .ok_or("canonical_nix_build_node_missing")?;
    let execution = kiln_types::ExternalRef::new(
        "kiln",
        "native-nix-build-effect",
        plan.effect_id.as_str(),
    )
    .map_err(|error| error.message)?;
    let workflow = kiln_types::ExternalRef::new(
        "kiln",
        "native-nix-build-profile",
        profile_identity.as_str(),
    )
    .map_err(|error| error.message)?;
    let adapter = kiln_types::ExternalRef::new(
        "kiln",
        "native-nix-build-provider",
        plan.provider_profile.as_str(),
    )
    .map_err(|error| error.message)?;
    Ok(kiln_ci_core::workflow::WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow,
        execution,
        sequence: 1,
        state,
        terminal: state.is_terminal(),
        successful: is_successful,
        outcome,
        nodes: vec![kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: node_state,
            terminal: node_state.is_terminal(),
            successful: node_state.is_successful(),
            adapter,
            receipt: receipt.clone(),
        }],
        logs: vec![],
        receipt,
    })
}

pub(super) fn build_domain_outcome(
    outcome: kiln_ci_core::build::BuildEvaluationOutcome,
) -> kiln_ci_core::domain::Outcome {
    match outcome {
        kiln_ci_core::build::BuildEvaluationOutcome::Success => kiln_ci_core::domain::Outcome::Success,
        kiln_ci_core::build::BuildEvaluationOutcome::Cancelled => {
            kiln_ci_core::domain::Outcome::Cancelled
        }
        kiln_ci_core::build::BuildEvaluationOutcome::Unknown => kiln_ci_core::domain::Outcome::Unknown,
        kiln_ci_core::build::BuildEvaluationOutcome::Failed
        | kiln_ci_core::build::BuildEvaluationOutcome::TimedOut
        | kiln_ci_core::build::BuildEvaluationOutcome::ProviderError => {
            kiln_ci_core::domain::Outcome::DomainFailure
        }
    }
}

pub(super) fn build_reserved_record(
    derived: &super::spec::DerivedBuild,
    ordinal: u64,
    now: u64,
    meta: (&str, kiln_ci_core::source::SourceResolution, &str),
    keys: (&str, &str),
) -> crate::engine::model::RunRecord {
    let (project_id, source, node_name) = meta;
    let (source_run_id, request_id) = keys;
    crate::engine::model::RunRecord {
        id: derived.run_id.clone(),
        ordinal,
        project_id: project_id.to_owned(),
        pipeline_identity: derived.pipeline_identity.clone(),
        source,
        requested_reference: None,
        requested_pull_request: None,
        requested_trigger: None,
        plan: derived.workflow_plan.clone(),
        events: vec![],
        event_recorded_at_ms: vec![],
        phase: "dispatch_reserved".into(),
        observation: None,
        error_code: None,
        superseded_by: None,
        superseded_revision: None,
        artifacts: vec![],
        logs: vec![],
        created_at_ms: Some(now),
        started_at_ms: Some(now),
        completed_at_ms: None,
        parent_run_id: Some(source_run_id.to_owned()),
        auto_retry: None,
        selected_nodes: vec![node_name.to_owned()],
        node_timing: std::collections::BTreeMap::new(),
        reports: vec![],
        step_telemetry: vec![],
        dirty_snapshot: None,
        affected: None,
        scope: None,
        untrusted: None,
        implementation_verification: None,
        runbook: None,
        fanout_run_id: None,
        preview_build: Some(crate::engine::PreviewBuildEvidence {
            source_run_id: source_run_id.to_owned(),
            request_id: request_id.to_owned(),
            profile_identity: derived.profile_identity.clone(),
            node_id: derived.node_id.clone(),
            plan: derived.build_plan.clone(),
            product_paths: derived.product_paths.clone(),
            observation: None,
        }),
        state: crate::engine::verify::proof::empty_domain_state(),
    }
}

pub(super) fn finalize_canonical_nix_build(
    runs: &mut std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
    run_id: &str,
) -> Result<(), String> {
    let record = runs
        .get_mut(run_id)
        .ok_or("canonical_nix_build_record_missing")?;
    let build = record
        .preview_build
        .as_ref()
        .and_then(|evidence| evidence.observation.as_ref())
        .ok_or("canonical_nix_build_observation_missing")?;
    if record.outcome().is_terminal() {
        return Ok(());
    }
    let workflow = record
        .observation
        .as_ref()
        .ok_or("canonical_nix_build_workflow_observation_missing")?;
    let outcome = build_domain_outcome(build.outcome);
    if outcome == kiln_ci_core::domain::Outcome::Unknown {
        record.phase = "unknown".into();
        record.mark_unknown()?;
    } else {
        if outcome != kiln_ci_core::domain::Outcome::Success {
            record.error_code = Some("native_nix_build_failed".into());
        }
        record.phase = "terminal".into();
        record.completed_at_ms = Some(crate::engine::host_time_ms()?);
        record.complete(outcome, Some(workflow.execution.clone()))?;
    }
    Ok(())
}
