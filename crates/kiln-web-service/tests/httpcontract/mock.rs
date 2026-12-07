pub struct Backend {
    pub plan: Option<kiln_ci_core::workflow::WorkflowEffectPlan>,
    pub dispatches: usize,
    pub recoveries: usize,
    pub observations: usize,
    pub controls: usize,
    pub sequence: u64,
    pub is_terminal: bool,
    pub should_disconnect: bool,
    pub is_cancelled: bool,
    pub should_disconnect_control: bool,
    pub should_timeout: bool,
    pub failed_nodes: std::collections::BTreeSet<String>,
    pub skipped_nodes: std::collections::BTreeSet<String>,
    pub registered_node_sets: Option<std::collections::BTreeSet<Vec<String>>>,
    /// Fail only the first N dispatch attempts, then observe success.
    pub fail_first_dispatches: Option<usize>,
}

impl Backend {
    pub fn new() -> Self {
        Self {
            plan: None,
            dispatches: 0,
            recoveries: 0,
            observations: 0,
            controls: 0,
            sequence: 0,
            is_terminal: false,
            should_disconnect: false,
            is_cancelled: false,
            should_disconnect_control: false,
            should_timeout: false,
            failed_nodes: std::collections::BTreeSet::new(),
            skipped_nodes: std::collections::BTreeSet::new(),
            registered_node_sets: None,
            fail_first_dispatches: None,
        }
    }
}

struct FakeWorkflow {
    profile: kiln_ci_core::provider::CapabilityProfile,
    backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

pub fn new_workflow_port(
    profile: kiln_ci_core::provider::CapabilityProfile,
    backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
) -> Box<dyn kiln_provider_api::WorkflowPort + Send> {
    Box::new(FakeWorkflow { profile, backend })
}

fn require_plan(
    state: &Backend,
) -> kiln_provider_api::PortResult<&kiln_ci_core::workflow::WorkflowEffectPlan> {
    state.plan.as_ref().ok_or_else(|| {
        kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
            "missing_plan",
            "workflow.plan",
            "Fixture plan absent",
        ))
    })
}

impl kiln_provider_api::WorkflowPort for FakeWorkflow {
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
        if state
            .fail_first_dispatches
            .is_some_and(|limit| state.dispatches > limit)
        {
            state.failed_nodes.clear();
        }
        let selected: Vec<String> = plan
            .nodes
            .iter()
            .map(|node| node.id.as_str().to_owned())
            .collect();
        if state
            .registered_node_sets
            .as_ref()
            .is_some_and(|sets| !sets.contains(&selected))
        {
            return Err(kiln_provider_api::PortFailure::Domain(
                kiln_types::Diagnostic::new(
                    "route_not_registered",
                    "workflow.nodes",
                    "No exact registered route for selected graph",
                ),
            ));
        }
        if state.should_disconnect {
            return Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "accepted_disconnect".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        if state.should_timeout {
            return Err(kiln_provider_api::PortFailure::TimedOut(
                kiln_provider_api::InfrastructureFailure {
                    code: "provider_deadline".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        crate::reply::observation(plan, &state)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.recoveries = state.recoveries.saturating_add(1);
        if state.plan.as_ref() != Some(plan) {
            return Err(kiln_provider_api::PortFailure::Domain(
                kiln_types::Diagnostic::new(
                    "plan_mismatch",
                    "workflow.plan",
                    "Recovered plan differs from dispatched plan",
                ),
            ));
        }
        crate::reply::observation(plan, &state)
    }

    fn observe(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.observations = state.observations.saturating_add(1);
        let plan = require_plan(&state)?;
        crate::reply::observation(plan, &state)
    }

    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.controls = state.controls.saturating_add(1);
        if request.expected_sequence != state.sequence {
            return Err(kiln_provider_api::PortFailure::Domain(
                kiln_types::Diagnostic::new(
                    "sequence_mismatch",
                    "workflow.control",
                    "Expected control sequence mismatch",
                ),
            ));
        }
        state.sequence = state.sequence.saturating_add(1);
        state.is_cancelled = true;
        if state.should_disconnect_control {
            return Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "accepted_control_disconnect".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        let plan = require_plan(&state)?;
        crate::reply::observation(plan, &state)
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
        let start = request.cursor.max(4);
        let retained = b"line\n";
        let retained_len = u64::try_from(retained.len()).map_err(|_| {
            kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                "log_length_overflow",
                "workflow.log",
                "Retained log length exceeds u64",
            ))
        })?;
        let offset = usize::try_from(start.saturating_sub(4).min(retained_len)).map_err(|_| {
            kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                "log_offset_overflow",
                "workflow.log",
                "Retained log offset exceeds usize",
            ))
        })?;
        let bytes: Vec<u8> = retained
            .iter()
            .skip(offset)
            .copied()
            .take(request.max_bytes)
            .collect();
        Ok(kiln_ci_core::workflow::WorkflowLogChunk {
            reference: kiln_ci_core::workflow::WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: crate::reply::make_ref("lattice", "log", "native-log")?,
                cursor: start,
                bytes: bytes.len(),
                truncated: false,
                gap_before: request.cursor < 4,
                retained: true,
            },
            bytes,
        })
    }
}
