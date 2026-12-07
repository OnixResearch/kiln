pub(super) struct Execution {
    pub(super) plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub(super) sequence: u64,
    pub(super) succeeded: Option<bool>,
}

pub(super) struct Backend {
    pub(super) executions: std::collections::BTreeMap<String, Execution>,
    pub(super) dispatches: usize,
}

impl Backend {
    pub(super) fn new() -> Self {
        Self {
            executions: std::collections::BTreeMap::new(),
            dispatches: 0,
        }
    }
}

pub(super) struct Port {
    pub(super) profile: kiln_ci_core::provider::CapabilityProfile,
    pub(super) backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

fn port_err(code: &str, message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
        code,
        "queue.fixture",
        message,
    ))
}

fn external_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, id)
        .map_err(|error| port_err("invalid_ref", &format!("fixture failed: {error:?}")))
}

fn observation(
    execution: &Execution,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    let plan = &execution.plan;
    let is_terminal = execution.succeeded.is_some();
    let is_success = execution.succeeded == Some(true);
    let node_state = match execution.succeeded {
        None => kiln_ci_core::workflow::WorkflowNodeState::Running,
        Some(true) => kiln_ci_core::workflow::WorkflowNodeState::Completed,
        Some(false) => kiln_ci_core::workflow::WorkflowNodeState::Failed,
    };
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        let receipt = if is_terminal {
            Some(external_ref("lattice", "receipt", "queue-node")?)
        } else {
            None
        };
        nodes.push(kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: node_state,
            terminal: is_terminal,
            successful: is_success,
            adapter: external_ref("lattice", "adapter", "local")?,
            receipt,
        });
    }
    let receipt = if is_terminal {
        Some(external_ref("lattice", "receipt", "queue-execution")?)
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
        workflow: external_ref("lattice", "workflow", "queue-workflow")?,
        execution: external_ref("lattice", "execution", plan.effect_id.as_str())?,
        sequence: execution.sequence,
        state: match execution.succeeded {
            None => kiln_ci_core::workflow::WorkflowState::Running,
            Some(true) => kiln_ci_core::workflow::WorkflowState::Completed,
            Some(false) => kiln_ci_core::workflow::WorkflowState::Failed,
        },
        terminal: is_terminal,
        successful: is_success,
        outcome: match execution.succeeded {
            None => kiln_ci_core::domain::Outcome::Pending,
            Some(true) => kiln_ci_core::domain::Outcome::Success,
            Some(false) => kiln_ci_core::domain::Outcome::DomainFailure,
        },
        nodes,
        logs: Vec::new(),
        receipt,
    })
}

fn unsupported() -> kiln_provider_api::PortFailure {
    port_err(
        "unsupported",
        "Queue fixture admits workflow dispatch and observation only",
    )
}

impl kiln_provider_api::WorkflowPort for Port {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut backend = self.backend.lock();
        backend.dispatches += 1;
        let key = plan.effect_id.as_str().to_owned();
        if backend.executions.contains_key(&key) {
            return Err(port_err(
                "duplicate_dispatch",
                "queue must not redispatch an accepted effect",
            ));
        }
        let execution = Execution {
            plan: plan.clone(),
            sequence: 1,
            succeeded: None,
        };
        let result = observation(&execution)?;
        backend.executions.insert(key, execution);
        Ok(result)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let backend = self.backend.lock();
        let execution = backend
            .executions
            .get(plan.effect_id.as_str())
            .ok_or_else(unsupported)?;
        if &execution.plan != plan {
            return Err(port_err("plan_mismatch", "recovered plan differed"));
        }
        observation(execution)
    }

    fn observe(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let backend = self.backend.lock();
        let execution = backend
            .executions
            .get(id.as_str())
            .ok_or_else(unsupported)?;
        observation(execution)
    }

    fn reconcile(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(id)
    }

    fn control(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unsupported())
    }

    fn read_log(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(unsupported())
    }
}
