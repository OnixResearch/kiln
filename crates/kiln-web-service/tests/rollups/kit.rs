pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone)]
pub struct ProjectBackend {
    pub outcome: Option<kiln_ci_core::domain::Outcome>,
    pub should_fail_unknown: bool,
    pub sequence: u64,
    pub plans: std::collections::BTreeMap<String, kiln_ci_core::workflow::WorkflowEffectPlan>,
}

impl ProjectBackend {
    pub fn empty() -> Self {
        Self {
            outcome: None,
            should_fail_unknown: false,
            sequence: 0,
            plans: std::collections::BTreeMap::new(),
        }
    }
}

pub type BackendMap =
    std::sync::Arc<parking_lot::Mutex<std::collections::BTreeMap<String, ProjectBackend>>>;

pub struct MultiPort {
    pub profile: kiln_ci_core::provider::CapabilityProfile,
    pub project_id: String,
    pub backends: BackendMap,
}

fn port_domain_err(message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
        "fixture_error",
        "fixture",
        message,
    ))
}

fn port_unknown_err() -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Unknown(kiln_provider_api::InfrastructureFailure {
        code: "provider_ambiguous".into(),
        message: "provider outcome ambiguous".into(),
    })
}

fn make_ext_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> kiln_provider_api::PortResult<kiln_types::ExternalRef> {
    kiln_types::ExternalRef::new(provider, kind, id)
        .map_err(kiln_provider_api::PortFailure::Domain)
}

fn map_states(
    outcome: kiln_ci_core::domain::Outcome,
) -> (
    kiln_ci_core::workflow::WorkflowNodeState,
    kiln_ci_core::workflow::WorkflowState,
) {
    match outcome {
        kiln_ci_core::domain::Outcome::Pending => (
            kiln_ci_core::workflow::WorkflowNodeState::Running,
            kiln_ci_core::workflow::WorkflowState::Running,
        ),
        kiln_ci_core::domain::Outcome::Success => (
            kiln_ci_core::workflow::WorkflowNodeState::Completed,
            kiln_ci_core::workflow::WorkflowState::Completed,
        ),
        kiln_ci_core::domain::Outcome::Cancelled => (
            kiln_ci_core::workflow::WorkflowNodeState::Cancelled,
            kiln_ci_core::workflow::WorkflowState::Cancelled,
        ),
        kiln_ci_core::domain::Outcome::Unknown => (
            kiln_ci_core::workflow::WorkflowNodeState::Unknown,
            kiln_ci_core::workflow::WorkflowState::Unknown,
        ),
        kiln_ci_core::domain::Outcome::DomainFailure
        | kiln_ci_core::domain::Outcome::Denied
        | kiln_ci_core::domain::Outcome::TimedOut
        | kiln_ci_core::domain::Outcome::ProviderError => (
            kiln_ci_core::workflow::WorkflowNodeState::Failed,
            kiln_ci_core::workflow::WorkflowState::Failed,
        ),
    }
}

impl MultiPort {
    fn observation_for(
        &self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        state: &ProjectBackend,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let outcome = state.outcome.unwrap_or(kiln_ci_core::domain::Outcome::Pending);
        let is_terminal = outcome.is_terminal();
        let is_successful = outcome == kiln_ci_core::domain::Outcome::Success;
        let (node_state, wf_state) = map_states(outcome);
        let mut nodes = Vec::with_capacity(plan.nodes.len());
        for node in &plan.nodes {
            let receipt = if is_terminal {
                Some(make_ext_ref("lattice", "receipt", "node-rcpt")?)
            } else {
                None
            };
            nodes.push(kiln_ci_core::workflow::WorkflowNodeObservation {
                node_id: node.id.clone(),
                state: node_state,
                terminal: is_terminal,
                successful: is_successful,
                adapter: make_ext_ref("lattice", "adapter", "local")?,
                receipt,
            });
        }
        let receipt = if is_terminal {
            Some(make_ext_ref("lattice", "receipt", "exec-rcpt")?)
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
            workflow: make_ext_ref("lattice", "workflow", "rollup-wf")?,
            execution: make_ext_ref("lattice", "execution", &format!("exec-{}", self.project_id))?,
            sequence: state.sequence,
            state: wf_state,
            terminal: is_terminal,
            successful: is_successful,
            outcome,
            nodes,
            logs: Vec::new(),
            receipt,
        })
    }
}

impl kiln_provider_api::WorkflowPort for MultiPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let mut map = self.backends.lock();
        let entry = map
            .entry(self.project_id.clone())
            .or_insert_with(ProjectBackend::empty);
        entry
            .plans
            .insert(plan.effect_id.as_str().to_owned(), plan.clone());
        entry.sequence = entry.sequence.saturating_add(1);
        if entry.should_fail_unknown {
            return Err(port_unknown_err());
        }
        self.observation_for(plan, entry)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let map = self.backends.lock();
        let entry = map
            .get(&self.project_id)
            .cloned()
            .unwrap_or_else(ProjectBackend::empty);
        if entry.should_fail_unknown {
            return Err(port_unknown_err());
        }
        self.observation_for(plan, &entry)
    }

    fn observe(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let map = self.backends.lock();
        let entry = map
            .get(&self.project_id)
            .cloned()
            .unwrap_or_else(ProjectBackend::empty);
        if entry.should_fail_unknown {
            return Err(port_unknown_err());
        }
        let plan = entry
            .plans
            .get(effect_id.as_str())
            .ok_or_else(|| port_domain_err("plan missing for effect"))?;
        self.observation_for(plan, &entry)
    }

    fn reconcile(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(effect_id)
    }

    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        self.observe(&request.effect_id)
    }

    fn read_log(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(kiln_provider_api::PortFailure::Domain(
            kiln_types::Diagnostic::new("not_supported", "logs", "not supported"),
        ))
    }
}
