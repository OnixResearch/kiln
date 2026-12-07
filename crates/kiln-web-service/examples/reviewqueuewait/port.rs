#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reported {
    Running,
    Passed,
    Failed,
    Unknown,
}

pub(super) struct Execution {
    pub(super) plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub(super) sequence: u64,
    pub(super) reported: Reported,
    pub(super) dispatched_tick: u32,
}

pub(super) struct Backend {
    pub(super) tick: u32,
    pub(super) executions: std::collections::BTreeMap<String, Execution>,
    /// Exact candidate commit and tick of every dispatch, in order.
    pub(super) dispatches: Vec<(String, u32)>,
}

impl Backend {
    pub(super) fn new() -> Self {
        Self {
            tick: 0,
            executions: std::collections::BTreeMap::new(),
            dispatches: Vec::new(),
        }
    }
}

pub(super) struct ScriptedWorkflow {
    pub(super) profile: kiln_ci_core::provider::CapabilityProfile,
    pub(super) backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

fn reference(
    kind: &str,
    value: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new("lattice", kind, value)
        .map_err(kiln_provider_api::PortFailure::Domain)
}

pub(super) fn candidate_commit(plan: &kiln_ci_core::workflow::WorkflowEffectPlan) -> Option<String> {
    plan.source
        .as_ref()
        .map(|source| source.revision.native_id.as_str().to_owned())
}

fn node_observations(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    node_state: Option<kiln_ci_core::workflow::WorkflowNodeState>,
    is_terminal: bool,
    is_successful: bool,
) -> kiln_provider_api::PortResult<Vec<kiln_ci_core::workflow::WorkflowNodeObservation>> {
    let Some(node_state) = node_state else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        let receipt = if is_terminal {
            Some(reference("receipt", "queue-wait-node")?)
        } else {
            None
        };
        rows.push(kiln_ci_core::workflow::WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: node_state,
            terminal: is_terminal,
            successful: is_successful,
            adapter: reference("adapter", "local")?,
            receipt,
        });
    }
    Ok(rows)
}

fn observation(
    execution: &Execution,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    let plan = &execution.plan;
    let (state, node_state, outcome) = match execution.reported {
        Reported::Running => (
            kiln_ci_core::workflow::WorkflowState::Running,
            Some(kiln_ci_core::workflow::WorkflowNodeState::Running),
            kiln_ci_core::domain::Outcome::Pending,
        ),
        Reported::Passed => (
            kiln_ci_core::workflow::WorkflowState::Completed,
            Some(kiln_ci_core::workflow::WorkflowNodeState::Completed),
            kiln_ci_core::domain::Outcome::Success,
        ),
        Reported::Failed => (
            kiln_ci_core::workflow::WorkflowState::Failed,
            Some(kiln_ci_core::workflow::WorkflowNodeState::Failed),
            kiln_ci_core::domain::Outcome::DomainFailure,
        ),
        // A provider that cannot say what happened reports no node results.
        Reported::Unknown => (
            kiln_ci_core::workflow::WorkflowState::Unknown,
            None,
            kiln_ci_core::domain::Outcome::Unknown,
        ),
    };
    let is_terminal = state.is_terminal();
    let is_successful = execution.reported == Reported::Passed;
    let nodes = node_observations(plan, node_state, is_terminal, is_successful)?;
    let receipt = if is_terminal {
        Some(reference("receipt", "queue-wait-execution")?)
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
        workflow: reference("workflow", "queue-wait-workflow")?,
        execution: reference("execution", plan.effect_id.as_str())?,
        sequence: execution.sequence,
        state,
        terminal: is_terminal,
        successful: is_successful,
        outcome,
        nodes,
        logs: Vec::new(),
        receipt,
    })
}

fn unsupported() -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
        "unsupported",
        "queue_wait.fixture",
        "The queue-wait fixture admits workflow dispatch and observation only",
    ))
}

impl kiln_provider_api::WorkflowPort for ScriptedWorkflow {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }
    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut backend = self.backend.lock();
        let key = plan.effect_id.as_str().to_owned();
        if backend.executions.contains_key(&key) {
            return Err(unsupported());
        }
        let execution = Execution {
            plan: plan.clone(),
            sequence: 1,
            reported: Reported::Running,
            dispatched_tick: backend.tick,
        };
        let result = observation(&execution)?;
        if let Some(commit) = candidate_commit(plan) {
            let tick = backend.tick;
            backend.dispatches.push((commit, tick));
        }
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
