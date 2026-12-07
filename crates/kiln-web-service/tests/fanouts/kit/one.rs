pub(crate) type TestResult<T = ()> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortMode {
    Running,
    Success,
    DomainFailure,
    Unknown,
}

pub(crate) struct Backend {
    pub(crate) mode: PortMode,
    pub(crate) plans: std::collections::BTreeMap<String, kiln_ci_core::workflow::WorkflowEffectPlan>,
    pub(crate) dispatches: usize,
    pub(crate) controls: usize,
}

impl Backend {
    pub(crate) fn new() -> Self {
        Self {
            mode: PortMode::Running,
            plans: std::collections::BTreeMap::new(),
            dispatches: 0,
            controls: 0,
        }
    }
}

pub(crate) struct Port {
    pub(crate) profile: kiln_ci_core::provider::CapabilityProfile,
    pub(crate) backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

fn make_ref(
    provider: &str,
    kind: &str,
    value: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, value).map_err(|err| {
        kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
            "invalid_external_ref",
            "ref",
            &format!("{err:?}"),
        ))
    })
}

fn make_node_observations(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    mode: PortMode,
    node_state: kiln_ci_core::workflow::WorkflowNodeState,
    is_terminal: bool,
) -> kiln_provider_api::PortResult<Vec<kiln_ci_core::workflow::WorkflowNodeObservation>> {
    plan.nodes
        .iter()
        .map(|node| {
            let adapter = make_ref("lattice", "adapter", "local")?;
            let receipt = if is_terminal {
                Some(make_ref("lattice", "receipt", "node-receipt")?)
            } else {
                None
            };
            Ok(kiln_ci_core::workflow::WorkflowNodeObservation {
                node_id: node.id.clone(),
                state: node_state,
                terminal: is_terminal,
                successful: mode == PortMode::Success,
                adapter,
                receipt,
            })
        })
        .collect()
}

fn make_observation(
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    mode: PortMode,
) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
    if mode == PortMode::Unknown {
        return Err(kiln_provider_api::PortFailure::Unknown(
            kiln_provider_api::InfrastructureFailure {
                code: "provider_ambiguous".into(),
                message: "provider outcome ambiguous".into(),
            },
        ));
    }
    let is_terminal = matches!(mode, PortMode::Success | PortMode::DomainFailure);
    let node_state = match mode {
        PortMode::Running | PortMode::Unknown => kiln_ci_core::workflow::WorkflowNodeState::Running,
        PortMode::Success => kiln_ci_core::workflow::WorkflowNodeState::Completed,
        PortMode::DomainFailure => kiln_ci_core::workflow::WorkflowNodeState::Failed,
    };
    let state = match mode {
        PortMode::Running | PortMode::Unknown => kiln_ci_core::workflow::WorkflowState::Running,
        PortMode::Success => kiln_ci_core::workflow::WorkflowState::Completed,
        PortMode::DomainFailure => kiln_ci_core::workflow::WorkflowState::Failed,
    };
    let outcome = match mode {
        PortMode::Running | PortMode::Unknown => kiln_ci_core::domain::Outcome::Pending,
        PortMode::Success => kiln_ci_core::domain::Outcome::Success,
        PortMode::DomainFailure => kiln_ci_core::domain::Outcome::DomainFailure,
    };
    let nodes = make_node_observations(plan, mode, node_state, is_terminal)?;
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
        workflow: make_ref("lattice", "workflow", "fanout-wf")?,
        execution: make_ref("lattice", "execution", plan.effect_id.as_str())?,
        sequence: u64::from(is_terminal),
        state,
        terminal: is_terminal,
        successful: mode == PortMode::Success,
        outcome,
        nodes,
        logs: Vec::new(),
        receipt,
    })
}

impl kiln_provider_api::WorkflowPort for Port {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut guard = self.backend.lock();
        guard.dispatches = guard.dispatches.saturating_add(1);
        let key = plan.effect_id.as_str().to_owned();
        guard.plans.insert(key, plan.clone());
        make_observation(plan, guard.mode)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let guard = self.backend.lock();
        make_observation(plan, guard.mode)
    }

    fn observe(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let guard = self.backend.lock();
        let plan = guard.plans.get(id.as_str()).ok_or_else(|| {
            kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                "plan_missing",
                "observe",
                &format!("plan missing for {id:?}"),
            ))
        })?;
        make_observation(plan, guard.mode)
    }

    fn control(
        &mut self,
        _request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut guard = self.backend.lock();
        guard.controls = guard.controls.saturating_add(1);
        Err(kiln_provider_api::PortFailure::Domain(
            kiln_types::Diagnostic::new("control_unused", "control", "control unused"),
        ))
    }

    fn reconcile(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(id)
    }

    fn read_log(
        &mut self,
        _request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(kiln_provider_api::PortFailure::Domain(
            kiln_types::Diagnostic::new("logs_unused", "logs", "logs unused"),
        ))
    }
}
