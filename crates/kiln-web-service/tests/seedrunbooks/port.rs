#[derive(Clone)]
pub struct Backend {
    pub dispatches: usize,
    pub plans: std::collections::BTreeMap<String, kiln_ci_core::workflow::WorkflowEffectPlan>,
    pub sequence: u64,
    pub is_terminal: bool,
}

impl Backend {
    pub fn new() -> Self {
        Self {
            dispatches: 0,
            plans: std::collections::BTreeMap::new(),
            sequence: 0,
            is_terminal: false,
        }
    }
}

pub struct StubWorkflow {
    pub profile: kiln_ci_core::provider::CapabilityProfile,
    pub project_id: String,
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

impl StubWorkflow {
    fn observation(
        &self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        seq: u64,
        is_terminal: bool,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut nodes = Vec::with_capacity(plan.nodes.len());
        for node in &plan.nodes {
            let receipt = if is_terminal {
                Some(make_ref("lattice", "receipt", "node-rcpt")?)
            } else {
                None
            };
            nodes.push(kiln_ci_core::workflow::WorkflowNodeObservation {
                node_id: node.id.clone(),
                state: if is_terminal {
                    kiln_ci_core::workflow::WorkflowNodeState::Completed
                } else {
                    kiln_ci_core::workflow::WorkflowNodeState::Running
                },
                terminal: is_terminal,
                successful: is_terminal,
                adapter: make_ref("lattice", "adapter", "local")?,
                receipt,
            });
        }
        let receipt = if is_terminal {
            Some(make_ref("lattice", "receipt", "exec-rcpt")?)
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
            workflow: make_ref("lattice", "workflow", "seed-wf")?,
            execution: make_ref("lattice", "execution", &format!("exec-{}", self.project_id))?,
            sequence: seq,
            state: if is_terminal {
                kiln_ci_core::workflow::WorkflowState::Completed
            } else {
                kiln_ci_core::workflow::WorkflowState::Running
            },
            terminal: is_terminal,
            successful: is_terminal,
            outcome: if is_terminal {
                kiln_ci_core::domain::Outcome::Success
            } else {
                kiln_ci_core::domain::Outcome::Pending
            },
            nodes,
            logs: Vec::new(),
            receipt,
        })
    }
}

impl kiln_provider_api::WorkflowPort for StubWorkflow {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut guard = self.backend.lock();
        guard.dispatches = guard.dispatches.saturating_add(1);
        guard.sequence = guard.sequence.saturating_add(1);
        guard
            .plans
            .insert(plan.effect_id.as_str().to_owned(), plan.clone());
        let seq = guard.sequence;
        let is_terminal = guard.is_terminal;
        self.observation(plan, seq, is_terminal)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let guard = self.backend.lock();
        self.observation(plan, guard.sequence, guard.is_terminal)
    }

    fn observe(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let guard = self.backend.lock();
        let plan = guard
            .plans
            .get(effect_id.as_str())
            .ok_or_else(|| infra_err("missing effect plan"))?;
        self.observation(plan, guard.sequence, guard.is_terminal)
    }

    fn reconcile(
        &mut self,
        id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(id)
    }

    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(&request.effect_id)
    }

    fn read_log(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        let bytes = b"seed log\n";
        Ok(kiln_ci_core::workflow::WorkflowLogChunk {
            reference: kiln_ci_core::workflow::WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: make_ref("lattice", "log", "seed-log")?,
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
