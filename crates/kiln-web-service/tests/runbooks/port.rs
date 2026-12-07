pub struct Backend {
    pub plan: Option<kiln_ci_core::workflow::WorkflowEffectPlan>,
    pub sequence: u64,
    pub is_terminal: bool,
    pub is_cancelled: bool,
    pub is_failed: bool,
    pub dispatches: usize,
}

impl Backend {
    pub const fn new() -> Self {
        Self {
            plan: None,
            sequence: 0,
            is_terminal: false,
            is_cancelled: false,
            is_failed: false,
            dispatches: 0,
        }
    }
}

pub struct StubWorkflow {
    pub profile: kiln_ci_core::provider::CapabilityProfile,
    pub backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

fn infra_err(message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code: "fixture_error".into(),
        message: message.into(),
    })
}

fn make_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, id)
        .map_err(kiln_provider_api::PortFailure::Domain)
}

fn resolve_states(
    state: &Backend,
) -> (
    kiln_ci_core::workflow::WorkflowNodeState,
    kiln_ci_core::workflow::WorkflowState,
    kiln_ci_core::domain::Outcome,
) {
    if state.is_cancelled {
        (
            kiln_ci_core::workflow::WorkflowNodeState::Cancelled,
            kiln_ci_core::workflow::WorkflowState::Cancelled,
            kiln_ci_core::domain::Outcome::Cancelled,
        )
    } else if state.is_failed {
        (
            kiln_ci_core::workflow::WorkflowNodeState::Failed,
            kiln_ci_core::workflow::WorkflowState::Failed,
            kiln_ci_core::domain::Outcome::DomainFailure,
        )
    } else if state.is_terminal {
        (
            kiln_ci_core::workflow::WorkflowNodeState::Completed,
            kiln_ci_core::workflow::WorkflowState::Completed,
            kiln_ci_core::domain::Outcome::Success,
        )
    } else {
        (
            kiln_ci_core::workflow::WorkflowNodeState::Running,
            kiln_ci_core::workflow::WorkflowState::Running,
            kiln_ci_core::domain::Outcome::Pending,
        )
    }
}

fn observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    state: &Backend,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    let is_done = state.is_terminal || state.is_cancelled || state.is_failed;
    let is_ok = state.is_terminal && !state.is_cancelled && !state.is_failed;
    let (node_state, workflow_state, outcome) = resolve_states(state);
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        let receipt = if is_done {
            Some(make_ref("lattice", "receipt", "node-receipt")?)
        } else {
            None
        };
        nodes.push(kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: node_state,
            terminal: is_done,
            successful: is_ok,
            adapter: make_ref("lattice", "adapter", "local")?,
            receipt,
        });
    }
    let receipt = if is_done {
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
        workflow: make_ref("lattice", "workflow", "runbook-workflow")?,
        execution: make_ref("lattice", "execution", "runbook-execution")?,
        sequence: state.sequence,
        state: workflow_state,
        terminal: is_done,
        successful: is_ok,
        outcome,
        nodes,
        logs: Vec::new(),
        receipt,
    })
}

impl kiln_provider_api::WorkflowPort for StubWorkflow {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.dispatches = state.dispatches.saturating_add(1);
        state.plan = Some(plan.clone());
        observation(plan, &state)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let state = self.backend.lock();
        observation(plan, &state)
    }

    fn observe(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let state = self.backend.lock();
        let plan = state
            .plan
            .as_ref()
            .ok_or_else(|| infra_err("fixture plan missing"))?;
        observation(plan, &state)
    }

    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        assert_eq!(request.expected_sequence, state.sequence);
        state.sequence = state.sequence.saturating_add(1);
        state.is_cancelled = true;
        let plan = state
            .plan
            .as_ref()
            .ok_or_else(|| infra_err("fixture plan missing"))?
            .clone();
        observation(&plan, &state)
    }

    fn reconcile(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(id)
    }

    fn read_log(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        let bytes = b"runbook log\n";
        Ok(kiln_ci_core::workflow::WorkflowLogChunk {
            reference: kiln_ci_core::workflow::WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: make_ref("lattice", "log", "runbook-log")?,
                cursor: request.cursor,
                bytes: bytes.len(),
                truncated: false,
                gap_before: false,
                retained: true,
            },
            bytes: bytes.to_vec(),
        })
    }
}
