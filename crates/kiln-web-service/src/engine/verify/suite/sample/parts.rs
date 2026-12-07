//! Observation, provenance, and RunRecord state-transition builders for fixtures.

fn map_outcome_states(
    outcome: kiln_ci_core::domain::Outcome,
) -> (
    kiln_ci_core::workflow::WorkflowState,
    kiln_ci_core::workflow::WorkflowNodeState,
) {
    match outcome {
        kiln_ci_core::domain::Outcome::Success => (
            kiln_ci_core::workflow::WorkflowState::Completed,
            kiln_ci_core::workflow::WorkflowNodeState::Completed,
        ),
        kiln_ci_core::domain::Outcome::Unknown => (
            kiln_ci_core::workflow::WorkflowState::Unknown,
            kiln_ci_core::workflow::WorkflowNodeState::Unknown,
        ),
        kiln_ci_core::domain::Outcome::Pending
        | kiln_ci_core::domain::Outcome::DomainFailure
        | kiln_ci_core::domain::Outcome::Denied
        | kiln_ci_core::domain::Outcome::Cancelled
        | kiln_ci_core::domain::Outcome::TimedOut
        | kiln_ci_core::domain::Outcome::ProviderError => (
            kiln_ci_core::workflow::WorkflowState::Failed,
            kiln_ci_core::workflow::WorkflowNodeState::Failed,
        ),
    }
}

pub(super) fn build_observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    profile_id: &kiln_types::ContentId,
    execution: &kiln_types::ExternalRef,
    artifact_hash: &str,
    outcome: kiln_ci_core::domain::Outcome,
) -> Result<kiln_ci_core::workflow::WorkflowObservation, String> {
    let (workflow_state, node_state) = map_outcome_states(outcome);
    let receipt = kiln_types::ExternalRef::new("kiln", "check-evidence", artifact_hash)
        .map_err(crate::engine::verify::proof::debug_text)?;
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
        .map_err(crate::engine::verify::proof::debug_text)?,
        execution: execution.clone(),
        sequence: 1,
        state: workflow_state,
        terminal: outcome != kiln_ci_core::domain::Outcome::Unknown,
        successful: outcome == kiln_ci_core::domain::Outcome::Success,
        outcome,
        nodes: vec![kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: kiln_types::Alias::new("job")
                .map_err(crate::engine::verify::proof::debug_text)?,
            state: node_state,
            terminal: node_state.is_terminal(),
            successful: node_state.is_successful(),
            adapter: kiln_types::ExternalRef::new("kiln", "verifier", "fixture")
                .map_err(crate::engine::verify::proof::debug_text)?,
            receipt: node_state.is_terminal().then_some(receipt.clone()),
        }],
        logs: vec![],
        receipt: (outcome != kiln_ci_core::domain::Outcome::Unknown).then_some(receipt),
    };
    kiln_ci_core::workflow::admit_workflow_observation(plan, &observation)
        .map_err(crate::engine::verify::proof::debug_text)?;
    Ok(observation)
}

pub(super) fn build_provenance(
    service: &crate::engine::Engine,
    project: &crate::profile::ProjectProfile,
    handoff: kiln_impl_core::CandidateHandoff,
    observation: &kiln_ci_core::workflow::WorkflowObservation,
    outcome: kiln_ci_core::domain::Outcome,
) -> Result<crate::engine::verify::proof::Provenance, String> {
    let observation_identity = crate::engine::identity(observation)?;
    let independent_receipt = if outcome == kiln_ci_core::domain::Outcome::Success {
        Some(super::super::harness::content('1')?)
    } else {
        None
    };
    let root = std::fs::canonicalize(&project.repository_path)
        .map_err(crate::engine::verify::proof::debug_text)?;
    let subject = "2".repeat(64);
    let binding = crate::engine::verify::proof::provenance_binding(
        &crate::engine::verify::proof::BindingInput {
            service: &service.profile.service_id,
            alias: &handoff.repository,
            root: &root,
            handoff: &handoff,
            subject: &subject,
            observation: &observation_identity,
            receipt: independent_receipt.as_ref(),
        },
    )?;
    Ok(crate::engine::verify::proof::Provenance {
        service_id: service.profile.service_id.clone(),
        repository_alias: handoff.repository.clone(),
        acquisition_root: root,
        handoff,
        subject_hash: subject,
        observation_identity,
        independent_receipt,
        binding,
    })
}

pub(super) fn build_run_record(
    ids: (String, String),
    plan_bundle: (
        kiln_types::ContentId,
        kiln_ci_core::source::SourceResolution,
        kiln_ci_core::workflow::WorkflowEffectPlan,
    ),
    evidence_bundle: (
        kiln_ci_core::workflow::WorkflowObservation,
        crate::engine::verify::proof::Provenance,
    ),
    outcome: kiln_ci_core::domain::Outcome,
) -> crate::engine::model::RunRecord {
    let (id, project_id) = ids;
    let (pipeline_identity, source, plan) = plan_bundle;
    let (observation, provenance) = evidence_bundle;
    let phase = if outcome == kiln_ci_core::domain::Outcome::Unknown {
        "unknown"
    } else {
        "terminal"
    };
    crate::engine::model::RunRecord {
        id,
        ordinal: 1,
        project_id,
        pipeline_identity,
        source,
        requested_reference: None,
        requested_pull_request: None,
        requested_trigger: None,
        plan,
        events: vec![],
        event_recorded_at_ms: vec![],
        phase: phase.into(),
        observation: Some(observation),
        error_code: None,
        superseded_by: None,
        superseded_revision: None,
        artifacts: vec![],
        logs: vec![],
        created_at_ms: None,
        started_at_ms: None,
        completed_at_ms: None,
        parent_run_id: None,
        auto_retry: None,
        selected_nodes: vec![],
        node_timing: std::collections::BTreeMap::new(),
        reports: vec![],
        step_telemetry: vec![],
        dirty_snapshot: None,
        affected: None,
        scope: None,
        untrusted: None,
        implementation_verification: Some(provenance),
        preview_build: None,
        runbook: None,
        fanout_run_id: None,
        state: crate::engine::verify::proof::empty_domain_state(),
    }
}

pub(super) fn transition_record(
    record: &mut crate::engine::model::RunRecord,
    outcome: kiln_ci_core::domain::Outcome,
    execution: &kiln_types::ExternalRef,
) -> Result<(), String> {
    record.apply(kiln_ci_core::domain::Command::StartRun {
        run_id: kiln_types::RunId::new(record.id.clone())
            .map_err(crate::engine::verify::proof::debug_text)?,
        attempt_id: record.plan.attempt_id.clone(),
        provider_profile: record.plan.provider_profile.clone(),
        effect_id: record.plan.effect_id.clone(),
    })?;
    if outcome == kiln_ci_core::domain::Outcome::Unknown {
        record.mark_unknown()
    } else {
        record.complete(outcome, Some(execution.clone()))
    }
}
