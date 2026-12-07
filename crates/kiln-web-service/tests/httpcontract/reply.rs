const MAX_OBSERVED_NODES: usize = 64;

pub fn make_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, id).map_err(|error| {
        kiln_provider_api::PortFailure::Unknown(kiln_provider_api::InfrastructureFailure {
            code: "fixture_ref_invalid".into(),
            message: format!("{error:?}"),
        })
    })
}

fn build_node_observations(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    state: &crate::mock::Backend,
    is_terminal: bool,
    node_state: kiln_ci_core::workflow::WorkflowNodeState,
) -> kiln_provider_api::PortResult<Vec<kiln_ci_core::workflow::WorkflowNodeObservation>> {
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        if nodes.len() >= MAX_OBSERVED_NODES {
            return Err(kiln_provider_api::PortFailure::Domain(
                kiln_types::Diagnostic::new(
                    "node_limit",
                    "workflow.nodes",
                    "Observed node limit exceeded",
                ),
            ));
        }
        let mapped_state = if state.is_terminal && state.failed_nodes.contains(node.id.as_str()) {
            kiln_ci_core::workflow::WorkflowNodeState::Failed
        } else if state.is_terminal && state.skipped_nodes.contains(node.id.as_str()) {
            kiln_ci_core::workflow::WorkflowNodeState::Skipped
        } else {
            node_state
        };
        let receipt = if is_terminal && !state.skipped_nodes.contains(node.id.as_str()) {
            Some(make_ref("lattice", "receipt", "node-receipt")?)
        } else {
            None
        };
        nodes.push(kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: mapped_state,
            terminal: is_terminal,
            successful: state.is_terminal
                && !state.is_cancelled
                && !state.failed_nodes.contains(node.id.as_str()),
            adapter: make_ref("lattice", "adapter", "local")?,
            receipt,
        });
    }
    Ok(nodes)
}

pub fn observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    state: &crate::mock::Backend,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    let is_terminal = state.is_terminal || state.is_cancelled;
    let node_state = if state.is_cancelled {
        kiln_ci_core::workflow::WorkflowNodeState::Cancelled
    } else if state.is_terminal {
        kiln_ci_core::workflow::WorkflowNodeState::Completed
    } else {
        kiln_ci_core::workflow::WorkflowNodeState::Running
    };
    let workflow_state = if state.is_cancelled {
        kiln_ci_core::workflow::WorkflowState::Cancelled
    } else if state.is_terminal && !state.failed_nodes.is_empty() {
        kiln_ci_core::workflow::WorkflowState::Failed
    } else if state.is_terminal {
        kiln_ci_core::workflow::WorkflowState::Completed
    } else {
        kiln_ci_core::workflow::WorkflowState::Running
    };
    let outcome = if state.is_cancelled {
        kiln_ci_core::domain::Outcome::Cancelled
    } else if state.is_terminal && !state.failed_nodes.is_empty() {
        kiln_ci_core::domain::Outcome::DomainFailure
    } else if state.is_terminal {
        kiln_ci_core::domain::Outcome::Success
    } else {
        kiln_ci_core::domain::Outcome::Pending
    };
    let receipt = if is_terminal {
        Some(make_ref("lattice", "receipt", "execution-receipt")?)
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
        workflow: make_ref("lattice", "workflow", "test-workflow")?,
        execution: make_ref("lattice", "execution", "original-execution")?,
        sequence: state.sequence,
        state: workflow_state,
        terminal: is_terminal,
        successful: state.is_terminal && !state.is_cancelled && state.failed_nodes.is_empty(),
        outcome,
        nodes: build_node_observations(plan, state, is_terminal, node_state)?,
        logs: Vec::new(),
        receipt,
    })
}
