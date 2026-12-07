pub struct Backend {
    pub plan: Option<kiln_ci_core::workflow::WorkflowEffectPlan>,
    pub dispatches: usize,
    pub recoveries: usize,
    pub observations: usize,
    pub controls: usize,
    pub sequence: u64,
    pub is_terminal: bool,
    pub disconnect: bool,
    pub cancelled: bool,
    pub control_disconnect: bool,
    pub timeout: bool,
    pub failed_nodes: std::collections::BTreeSet<String>,
    pub skipped_nodes: std::collections::BTreeSet<String>,
    pub registered_node_sets: Option<std::collections::BTreeSet<Vec<String>>>,
    /// Fail only the first N dispatch attempts, then observe success.
    pub fail_first_dispatches: Option<usize>,
    /// Fail `recover_dispatch`, `observe`, and `reconcile` while set.
    pub reconcile_fail: bool,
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
            disconnect: false,
            cancelled: false,
            control_disconnect: false,
            timeout: false,
            failed_nodes: std::collections::BTreeSet::new(),
            skipped_nodes: std::collections::BTreeSet::new(),
            registered_node_sets: None,
            fail_first_dispatches: None,
            reconcile_fail: false,
        }
    }
}

pub struct Port {
    pub profile: kiln_ci_core::provider::CapabilityProfile,
    pub backend: std::sync::Arc<parking_lot::Mutex<Backend>>,
}

fn current_plan(
    state: &Backend,
) -> kiln_provider_api::PortResult<&kiln_ci_core::workflow::WorkflowEffectPlan> {
    state
        .plan
        .as_ref()
        .ok_or_else(|| crate::support::synth::infra_err("missing_plan", "fixture plan missing"))
}

impl kiln_provider_api::WorkflowPort for Port {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.dispatches += 1;
        state.plan = Some(plan.clone());
        if state
            .fail_first_dispatches
            .is_some_and(|limit| state.dispatches > limit)
        {
            state.failed_nodes.clear();
        }
        let selected: Vec<_> = plan
            .nodes
            .iter()
            .map(|n| n.id.as_str().to_owned())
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
        if state.disconnect {
            return Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "accepted_disconnect".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        if state.timeout {
            return Err(kiln_provider_api::PortFailure::TimedOut(
                kiln_provider_api::InfrastructureFailure {
                    code: "provider_deadline".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        crate::support::synth::observation(plan, &state)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.recoveries += 1;
        assert_eq!(state.plan.as_ref(), Some(plan));
        if state.reconcile_fail {
            return Err(crate::support::synth::infra_err(
                "provider_unreachable",
                "reconcile probe failed",
            ));
        }
        crate::support::synth::observation(plan, &state)
    }

    fn observe(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.observations += 1;
        if state.reconcile_fail {
            return Err(crate::support::synth::infra_err(
                "provider_unreachable",
                "observe probe failed",
            ));
        }
        crate::support::synth::observation(current_plan(&state)?, &state)
    }

    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut state = self.backend.lock();
        state.controls += 1;
        assert_eq!(request.expected_sequence, state.sequence);
        state.sequence += 1;
        state.cancelled = true;
        if state.control_disconnect {
            return Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "accepted_control_disconnect".into(),
                    message: "test boundary".into(),
                },
            ));
        }
        crate::support::synth::observation(current_plan(&state)?, &state)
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
        let retained_u64 = u64::try_from(retained.len())
            .map_err(|error| crate::support::synth::infra_err("len", format!("{error:?}")))?;
        let offset = usize::try_from((start - 4).min(retained_u64))
            .map_err(|error| crate::support::synth::infra_err("offset", format!("{error:?}")))?;
        let bytes = retained
            .iter()
            .skip(offset)
            .copied()
            .take(request.max_bytes)
            .collect::<Vec<_>>();
        Ok(kiln_ci_core::workflow::WorkflowLogChunk {
            reference: kiln_ci_core::workflow::WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: crate::support::synth::ext_ref("lattice", "log", "native-log")?,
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
