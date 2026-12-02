//! Explicitly non-executing, in-process workflow simulator implementing `WorkflowPort`.

mod obs;

const INTERACTIVE_POLLS: u8 = 8;

pub(crate) struct Execution {
    pub(crate) plan: kiln_core::workflow::WorkflowEffectPlan,
    pub(crate) state: kiln_core::workflow::WorkflowState,
    pub(crate) sequence: u64,
    pub(crate) remaining: Option<u8>,
}

pub(crate) struct State {
    pub(crate) executions: std::collections::BTreeMap<String, Execution>,
    pub(crate) is_interactive: bool,
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            executions: std::collections::BTreeMap::new(),
            is_interactive: false,
        }
    }
}

pub(crate) struct Port {
    pub(crate) profile: kiln_core::provider::CapabilityProfile,
    pub(crate) state: std::sync::Arc<std::sync::Mutex<State>>,
}

impl kiln_provider_api::WorkflowPort for Port {
    fn profile(&self) -> &kiln_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| obs::unavailable("Simulator lock unavailable"))?;
        let remaining = guard.is_interactive.then_some(INTERACTIVE_POLLS);
        let execution = guard
            .executions
            .entry(plan.effect_id.as_str().into())
            .or_insert_with(|| Execution {
                plan: plan.clone(),
                state: kiln_core::workflow::WorkflowState::Running,
                sequence: 1,
                remaining,
            });
        if execution.plan != *plan {
            return Err(obs::unavailable("Effect identity conflict"));
        }
        obs::build(execution)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
        self.dispatch(plan)
    }

    fn observe(
        &mut self,
        effect: &kiln_core::types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| obs::unavailable("Simulator lock unavailable"))?;
        let execution = guard
            .executions
            .get_mut(effect.as_str())
            .ok_or_else(|| obs::unavailable("Effect not retained"))?;
        if execution.state == kiln_core::workflow::WorkflowState::Running
            && let Some(remaining) = &mut execution.remaining
        {
            *remaining = remaining.saturating_sub(1);
            if *remaining == 0 {
                execution.state = kiln_core::workflow::WorkflowState::Completed;
                execution.sequence += 1;
            }
        }
        obs::build(execution)
    }

    fn reconcile(
        &mut self,
        effect: &kiln_core::types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
        self.observe(effect)
    }

    fn control(
        &mut self,
        request: &kiln_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| obs::unavailable("Simulator lock unavailable"))?;
        let execution = guard
            .executions
            .get_mut(request.effect_id.as_str())
            .ok_or_else(|| obs::unavailable("Effect not retained"))?;
        let expected_ref = obs::reference("execution", request.effect_id.as_str())?;
        if request.expected_sequence != execution.sequence
            || request.execution != expected_ref
            || execution.state.is_terminal()
        {
            return Err(obs::unavailable("Stale simulator control identity"));
        }
        execution.state = match request.action {
            kiln_core::workflow::WorkflowControlAction::Cancel => {
                kiln_core::workflow::WorkflowState::Cancelled
            }
            kiln_core::workflow::WorkflowControlAction::Pause => {
                kiln_core::workflow::WorkflowState::Paused
            }
            kiln_core::workflow::WorkflowControlAction::Resume => {
                kiln_core::workflow::WorkflowState::Running
            }
        };
        execution.sequence += 1;
        obs::build(execution)
    }

    fn read_log(
        &mut self,
        request: &kiln_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowLogChunk> {
        let guard = self
            .state
            .lock()
            .map_err(|_| obs::unavailable("Simulator lock unavailable"))?;
        let execution = guard
            .executions
            .get(request.effect_id.as_str())
            .ok_or_else(|| obs::unavailable("Effect not retained"))?;
        let expected_ref = obs::reference("execution", request.effect_id.as_str())?;
        if request.execution != expected_ref
            || !execution
                .plan
                .nodes
                .iter()
                .any(|node| node.id == request.node_id)
        {
            return Err(obs::unavailable("Log identity not retained"));
        }
        let content = b"[synthetic example] No source command was executed.\nInspect a seeded completed run for captured stdout, stderr and reports.\n";
        let content_len =
            u64::try_from(content.len()).map_err(|_| obs::unavailable("Log size overflow"))?;
        let cursor = usize::try_from(request.cursor.min(content_len))
            .map_err(|_| obs::unavailable("Log cursor overflow"))?;
        let end = cursor.saturating_add(request.max_bytes).min(content.len());
        let bytes = content
            .get(cursor..end)
            .ok_or_else(|| obs::unavailable("Log cursor outside retained output"))?
            .to_vec();
        let cursor_u64 =
            u64::try_from(cursor).map_err(|_| obs::unavailable("Log cursor exceeds u64"))?;
        Ok(kiln_core::workflow::WorkflowLogChunk {
            reference: kiln_core::workflow::WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: obs::reference("log", request.effect_id.as_str())?,
                cursor: cursor_u64,
                bytes: bytes.len(),
                truncated: false,
                gap_before: false,
                retained: true,
            },
            bytes,
        })
    }
}

pub(crate) fn set_state(
    state: &std::sync::Arc<std::sync::Mutex<State>>,
    run: &serde_json::Value,
    target_state: kiln_core::workflow::WorkflowState,
) -> crate::app::Result {
    let mut guard = state.lock().map_err(|_| "Simulator lock unavailable")?;
    let execution = guard
        .executions
        .values_mut()
        .find(|execution| {
            execution.plan.attempt_id.as_str()
                == run
                    .get("attempt_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
        })
        .ok_or("Run has no simulated execution")?;
    execution.state = target_state;
    execution.sequence += 1;
    execution.remaining = None;
    Ok(())
}
