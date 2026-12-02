//! Observation mapping and reference helpers for the non-executing workflow simulator.

pub(crate) fn unavailable(message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code: "example_simulator".into(),
        message: message.into(),
    })
}

pub(crate) fn reference(
    kind: &str,
    name: &str,
) -> kiln_provider_api::PortResult<kiln_core::types::ExternalRef> {
    kiln_core::types::ExternalRef::new("example-simulator", kind, name)
        .map_err(|error| unavailable(&format!("Example reference rejected: {error:?}")))
}

fn node_observation(
    plan: &kiln_core::workflow::WorkflowEffectPlan,
    exec_state: kiln_core::workflow::WorkflowState,
    node: &kiln_core::workflow::WorkflowNode,
) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowNodeObservation> {
    let state = match exec_state {
        kiln_core::workflow::WorkflowState::Completed => {
            kiln_core::workflow::WorkflowNodeState::Completed
        }
        kiln_core::workflow::WorkflowState::Failed if node.id.as_str() == "test" => {
            kiln_core::workflow::WorkflowNodeState::Failed
        }
        kiln_core::workflow::WorkflowState::Failed if node.id.as_str() == "package" => {
            kiln_core::workflow::WorkflowNodeState::Skipped
        }
        kiln_core::workflow::WorkflowState::Failed => {
            kiln_core::workflow::WorkflowNodeState::Completed
        }
        kiln_core::workflow::WorkflowState::Cancelled => {
            kiln_core::workflow::WorkflowNodeState::Cancelled
        }
        kiln_core::workflow::WorkflowState::Paused => {
            kiln_core::workflow::WorkflowNodeState::Paused
        }
        kiln_core::workflow::WorkflowState::Unknown => {
            kiln_core::workflow::WorkflowNodeState::Unknown
        }
        _ => kiln_core::workflow::WorkflowNodeState::Running,
    };
    let receipt = if matches!(
        state,
        kiln_core::workflow::WorkflowNodeState::Completed
            | kiln_core::workflow::WorkflowNodeState::Failed
            | kiln_core::workflow::WorkflowNodeState::Cancelled
    ) {
        Some(reference(
            "receipt",
            &format!("{}-{}", plan.effect_id.as_str(), node.id.as_str()),
        )?)
    } else {
        None
    };
    Ok(kiln_core::workflow::WorkflowNodeObservation {
        node_id: node.id.clone(),
        state,
        terminal: state.is_terminal(),
        successful: state.is_successful(),
        adapter: reference("adapter", "non-executing")?,
        receipt,
    })
}

pub(crate) fn build(
    execution: &crate::pipeline::sim::Execution,
) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
    let plan = &execution.plan;
    let is_terminal = execution.state.is_terminal();
    let is_success = execution.state == kiln_core::workflow::WorkflowState::Completed;
    let nodes = plan
        .nodes
        .iter()
        .map(|node| node_observation(plan, execution.state, node))
        .collect::<kiln_provider_api::PortResult<Vec<_>>>()?;
    let receipt = if is_terminal {
        Some(reference("receipt", plan.effect_id.as_str())?)
    } else {
        None
    };
    Ok(kiln_core::workflow::WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: reference("workflow", "synthetic-checks")?,
        execution: reference("execution", plan.effect_id.as_str())?,
        sequence: execution.sequence,
        state: execution.state,
        terminal: is_terminal,
        successful: is_success,
        outcome: match execution.state {
            kiln_core::workflow::WorkflowState::Completed => kiln_core::domain::Outcome::Success,
            kiln_core::workflow::WorkflowState::Failed => kiln_core::domain::Outcome::DomainFailure,
            kiln_core::workflow::WorkflowState::Cancelled => kiln_core::domain::Outcome::Cancelled,
            kiln_core::workflow::WorkflowState::Unknown => kiln_core::domain::Outcome::Unknown,
            _ => kiln_core::domain::Outcome::Pending,
        },
        nodes,
        logs: Vec::new(),
        receipt,
    })
}
