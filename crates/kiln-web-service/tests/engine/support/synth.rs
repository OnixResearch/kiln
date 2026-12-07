pub fn infra_err(code: &str, message: impl Into<String>) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code: code.into(),
        message: message.into(),
    })
}

pub fn ext_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, id)
        .map_err(|error| infra_err("fixture_ref", format!("{error:?}")))
}

fn workflow_state(state: &crate::support::stub::Backend) -> kiln_ci_core::workflow::WorkflowState {
    if state.cancelled {
        kiln_ci_core::workflow::WorkflowState::Cancelled
    } else if state.is_terminal && !state.failed_nodes.is_empty() {
        kiln_ci_core::workflow::WorkflowState::Failed
    } else if state.is_terminal {
        kiln_ci_core::workflow::WorkflowState::Completed
    } else {
        kiln_ci_core::workflow::WorkflowState::Running
    }
}

fn workflow_outcome(state: &crate::support::stub::Backend) -> kiln_ci_core::domain::Outcome {
    if state.cancelled {
        kiln_ci_core::domain::Outcome::Cancelled
    } else if state.is_terminal && !state.failed_nodes.is_empty() {
        kiln_ci_core::domain::Outcome::DomainFailure
    } else if state.is_terminal {
        kiln_ci_core::domain::Outcome::Success
    } else {
        kiln_ci_core::domain::Outcome::Pending
    }
}

fn node_observation(
    node: &kiln_ci_core::workflow::WorkflowNode,
    state: &crate::support::stub::Backend,
    is_terminal: bool,
    base_node_state: kiln_ci_core::workflow::WorkflowNodeState,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowNodeObservation> {
    let node_state = if state.is_terminal && state.failed_nodes.contains(node.id.as_str()) {
        kiln_ci_core::workflow::WorkflowNodeState::Failed
    } else if state.is_terminal && state.skipped_nodes.contains(node.id.as_str()) {
        kiln_ci_core::workflow::WorkflowNodeState::Skipped
    } else {
        base_node_state
    };
    let receipt = if is_terminal && !state.skipped_nodes.contains(node.id.as_str()) {
        Some(ext_ref("lattice", "receipt", "node-receipt")?)
    } else {
        None
    };
    Ok(kiln_ci_core::workflow::WorkflowNodeObservation {
        node_id: node.id.clone(),
        state: node_state,
        terminal: is_terminal,
        successful: state.is_terminal
            && !state.cancelled
            && !state.failed_nodes.contains(node.id.as_str()),
        adapter: ext_ref("lattice", "adapter", "local")?,
        receipt,
    })
}

pub fn observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    state: &crate::support::stub::Backend,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    let is_terminal = state.is_terminal || state.cancelled;
    let base_node_state = if state.cancelled {
        kiln_ci_core::workflow::WorkflowNodeState::Cancelled
    } else if state.is_terminal {
        kiln_ci_core::workflow::WorkflowNodeState::Completed
    } else {
        kiln_ci_core::workflow::WorkflowNodeState::Running
    };
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        nodes.push(node_observation(node, state, is_terminal, base_node_state)?);
    }
    let receipt = if is_terminal {
        Some(ext_ref("lattice", "receipt", "execution-receipt")?)
    } else {
        None
    };
    Ok(kiln_ci_core::workflow::WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: ext_ref("lattice", "workflow", "test-workflow")?,
        execution: ext_ref("lattice", "execution", "original-execution")?,
        sequence: state.sequence,
        state: workflow_state(state),
        terminal: is_terminal,
        successful: state.is_terminal && !state.cancelled && state.failed_nodes.is_empty(),
        outcome: workflow_outcome(state),
        nodes,
        logs: Vec::new(),
        receipt,
    })
}
