// r[impl kiln.storage.web_lock_free_io]
pub(crate) struct RefreshPlan {
    pub(crate) run_id: String,
    plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    previous_execution: Option<kiln_types::ExternalRef>,
    previous_sequence: Option<u64>,
    is_unknown: bool,
    is_known: bool,
    port: crate::engine::PortHandle,
}

pub(crate) enum RefreshOutcome {
    RecoveryIdentityMismatch,
    Observed {
        recovered_known: bool,
        result: Box<kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>>,
    },
}

// r[impl kiln.storage.web_lock_free_io]
pub(crate) fn execute_refresh(plan: &RefreshPlan) -> Result<RefreshOutcome, String> {
    let mut port = plan
        .port
        .lock()
        .map_err(|_| "project port mutex poisoned".to_owned())?;
    if !plan.is_known {
        match port.recover_dispatch(&plan.plan) {
            Ok(recovered) => {
                if kiln_ci_core::workflow::admit_workflow_observation(&plan.plan, &recovered).is_err()
                    || plan
                        .previous_execution
                        .as_ref()
                        .is_some_and(|prior| *prior != recovered.execution)
                {
                    return Ok(RefreshOutcome::RecoveryIdentityMismatch);
                }
                let result = port.observe(&plan.plan.effect_id);
                Ok(RefreshOutcome::Observed {
                    recovered_known: true,
                    result: Box::new(result),
                })
            }
            Err(error) => Ok(RefreshOutcome::Observed {
                recovered_known: false,
                result: Box::new(Err(error)),
            }),
        }
    } else if plan.is_unknown {
        Ok(RefreshOutcome::Observed {
            recovered_known: false,
            result: Box::new(port.reconcile(&plan.plan.effect_id)),
        })
    } else {
        Ok(RefreshOutcome::Observed {
            recovered_known: false,
            result: Box::new(port.observe(&plan.plan.effect_id)),
        })
    }
}

/// Snapshot-Operate-Commit poll loop step that releases `Mutex<Engine>` before
/// every `WorkflowPort` RPC (`recover_dispatch`, `reconcile`, `observe`,
/// `dispatch`, `control`).
// r[impl kiln.storage.web_lock_free_io]
pub fn poll_engine_lock_free(
    engine: &std::sync::Mutex<crate::engine::Engine>,
) -> Result<Vec<crate::engine::NotificationWork>, String> {
    let plans = {
        let guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        if guard.storage_failed {
            return Err("durable state is unavailable; restart requires recovery".into());
        }
        let ids: Vec<String> = guard
            .state
            .runs
            .iter()
            .filter(|(_, record)| !record.outcome().is_terminal() && !record.waiting())
            .map(|(id, _)| id.clone())
            .collect();
        let mut plans = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(plan) = guard.plan_refresh(&id)? {
                plans.push(plan);
            }
        }
        plans
    };
    for plan in plans {
        let outcome = execute_refresh(&plan)?;
        let mut guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        guard.commit_refresh(&plan, outcome)?;
    }
    {
        let mut guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        guard.sync_fanouts()?;
        guard.advance_fanouts()?;
    }
    crate::engine::Engine::dispatch_queued_lock_free(engine)?;
    let (notifications, pending_finishes, pending_supersede) = {
        let mut guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        guard.sync_fanouts()?;
        let failed: Vec<String> = guard
            .state
            .runs
            .values()
            .filter(|run| run.outcome().is_terminal())
            .filter(|run| {
                guard
                    .profile
                    .projects
                    .iter()
                    .find(|project| project.id == run.project_id)
                    .is_some_and(|project| project.retry_failed > 0)
            })
            .map(|run| run.id.clone())
            .collect();
        let mut notifications = guard.with_deferred_port_io(|engine| {
            for id in failed {
                engine.auto_retry_failed(&id)?;
            }
            engine.tick_automation()
        })?;
        notifications.extend(guard.tick_runbook_summary_notifications()?);
        let finishes = guard.take_pending_finishes();
        let supersede = guard.take_pending_supersede_cancels();
        (notifications, finishes, supersede)
    };
    if !pending_finishes.is_empty() {
        crate::engine::Engine::dispatch_queued_lock_free(engine)?;
        let mut guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        guard.complete_pending_finishes(pending_finishes)?;
    }
    if !pending_supersede.is_empty() {
        crate::engine::Engine::flush_supersede_cancels_lock_free(engine, pending_supersede);
    }
    {
        let mut guard = engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        guard.commit_group_if_expired()?;
    }
    Ok(notifications)
}

impl crate::engine::Engine {
    pub(crate) fn persist(&mut self) -> Result<(), String> {
        self.bump_version()?;
        if let Err(error) = self.store.save(&self.state, &self.profile.bounds) {
            self.storage_failed = true;
            return Err(error);
        }
        Ok(())
    }

    /// Advance the live version and queue the state delta into the bounded
    /// group commit window instead of committing it immediately. Used only for
    /// high-frequency worker log uploads, whose chunk rows already ride the
    /// same window; every other mutation still commits with `synchronous = FULL`.
    pub(crate) fn persist_group_committed(&mut self) -> Result<(), String> {
        self.bump_version()?;
        self.store.note_deferred_state();
        if self.store.deferred_state_due() {
            return self.commit_group();
        }
        Ok(())
    }

    /// Commit every group-queued log chunk and state delta in one WAL
    /// `IMMEDIATE` transaction pair under `synchronous = NORMAL`.
    pub(crate) fn commit_group(&mut self) -> Result<(), String> {
        if !self.store.has_deferred_state() {
            return Ok(());
        }
        if let Err(error) = self
            .store
            .save_group_commit(&self.state, &self.profile.bounds)
        {
            self.storage_failed = true;
            return Err(error);
        }
        Ok(())
    }

    /// Commit the group window if its flush interval has elapsed.
    pub(crate) fn commit_group_if_expired(&mut self) -> Result<(), String> {
        if self.store.deferred_state_expired() {
            return self.commit_group();
        }
        if let Err(error) = self.store.flush_expired_log_chunks() {
            self.storage_failed = true;
            return Err(error);
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Result<Vec<crate::engine::NotificationWork>, String> {
        if self.storage_failed {
            return Err("durable state is unavailable; restart requires recovery".into());
        }
        let ids: Vec<String> = self
            .state
            .runs
            .iter()
            .filter(|(_, record)| !record.outcome().is_terminal() && !record.waiting())
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.refresh(&id)?;
        }
        self.sync_fanouts()?;
        self.advance_fanouts()?;
        self.dispatch_queued()?;
        self.sync_fanouts()?;
        let failed: Vec<String> = self
            .state
            .runs
            .values()
            .filter(|run| run.outcome().is_terminal())
            .filter(|run| {
                self.profile
                    .projects
                    .iter()
                    .find(|project| project.id == run.project_id)
                    .is_some_and(|project| project.retry_failed > 0)
            })
            .map(|run| run.id.clone())
            .collect();
        for id in failed {
            self.auto_retry_failed(&id)?;
        }
        let mut notifications = self.tick_automation()?;
        notifications.extend(self.tick_runbook_summary_notifications()?);
        self.commit_group_if_expired()?;
        Ok(notifications)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_refresh(&self, id: &str) -> Result<Option<RefreshPlan>, String> {
        let record = self.state.runs.get(id).ok_or("run missing")?;
        if record.is_engine_owned_execution()
            || record.outcome().is_terminal()
            || record.waiting()
            || self.in_flight_dispatches.contains(id)
            || self.in_flight_controls.contains(id)
        {
            return Ok(None);
        }
        Ok(Some(RefreshPlan {
            run_id: id.to_owned(),
            plan: record.plan.clone(),
            previous_execution: record
                .observation
                .as_ref()
                .map(|obs| obs.execution.clone()),
            previous_sequence: record.observation.as_ref().map(|obs| obs.sequence),
            is_unknown: record.phase == "unknown",
            is_known: self.known.contains(id),
            port: self.port_handle(&record.project_id)?,
        }))
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn commit_refresh(
        &mut self,
        plan: &RefreshPlan,
        outcome: RefreshOutcome,
    ) -> Result<(), String> {
        let Some(record) = self.state.runs.get(&plan.run_id) else {
            return Ok(());
        };
        if record.is_engine_owned_execution()
            || record.outcome().is_terminal()
            || record.waiting()
            || record.plan.effect_id != plan.plan.effect_id
            || record.plan.attempt_id != plan.plan.attempt_id
        {
            return Ok(());
        }
        match outcome {
            RefreshOutcome::RecoveryIdentityMismatch => {
                self.fail_unknown(&plan.run_id, "recovery_identity")
            }
            RefreshOutcome::Observed {
                recovered_known,
                result,
            } => {
                let result = *result;
                if let Ok(ref observation) = result
                    && let Some(prior) = record.observation.as_ref()
                    && plan
                        .previous_sequence
                        .is_none_or(|previous| prior.sequence > previous)
                    && prior.execution == observation.execution
                    && observation.sequence < prior.sequence
                {
                    // A newer observation committed while Mutex<Engine> was dropped.
                    return Ok(());
                }
                if recovered_known {
                    self.known.insert(plan.run_id.clone());
                }
                self.accept(&plan.run_id, result)
            }
        }
    }

    pub(crate) fn refresh_or_commit_pre_refresh(&mut self, id: &str) -> Result<(), String> {
        if self
            .pre_refresh_outcome
            .as_ref()
            .is_some_and(|(plan, _)| plan.run_id == id)
            && let Some((plan, outcome)) = self.pre_refresh_outcome.take()
        {
            return self.commit_refresh(&plan, outcome);
        }
        if self.defer_port_io {
            return Ok(());
        }
        self.refresh(id)
    }

    // r[impl kiln.web.lifecycle]
    pub(crate) fn refresh(&mut self, id: &str) -> Result<(), String> {
        let Some(plan) = self.plan_refresh(id)? else {
            return Ok(());
        };
        let outcome = execute_refresh(&plan)?;
        self.commit_refresh(&plan, outcome)
    }

    pub(crate) fn fail_unknown(&mut self, id: &str, code: &str) -> Result<(), String> {
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        run.mark_unknown()?;
        run.phase = "unknown".into();
        run.error_code = Some(code.into());
        self.persist()
    }

    // r[impl kiln.web.deploy.cancellation] r[impl kiln.web.deploy.cancellation.scenario.race]
    // Outcomes come only from admitted observations; cancellation intent never rewrites completion.
    pub(crate) fn accept(
        &mut self,
        id: &str,
        result: kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>,
    ) -> Result<(), String> {
        let observation = match result {
            Err(failure) => return self.fail_unknown(id, failure_code(&failure)),
            Ok(observation) => observation,
        };
        let now = crate::engine::host_time_ms()?;
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        let outcome = kiln_ci_core::workflow::admit_workflow_observation(&run.plan, &observation);
        if outcome.is_err()
            || run.observation.as_ref().is_some_and(|prior| {
                prior.execution != observation.execution
                    || prior.sequence > observation.sequence
                    || (prior.sequence == observation.sequence && prior != &observation)
            })
        {
            return self.fail_unknown(id, "observation_conflict");
        }
        if run.observation.as_ref() == Some(&observation)
            && run.error_code.is_none()
            && outcome
                .as_ref()
                .is_ok_and(|admitted| run.outcome() == *admitted)
            && matches!(run.phase.as_str(), "active" | "terminal" | "unknown")
        {
            return Ok(());
        }
        update_observation_timing(run, &observation, now);
        apply_observation_outcome(run, &observation, outcome)?;
        run.observation = Some(observation);
        run.error_code = None;
        self.known.insert(id.to_string());
        self.persist()
    }
}

fn failure_code(failure: &kiln_provider_api::PortFailure) -> &'static str {
    match failure {
        kiln_provider_api::PortFailure::TimedOut(_) => "provider_timed_out",
        kiln_provider_api::PortFailure::Cancelled(_) => "provider_cancelled",
        kiln_provider_api::PortFailure::Unknown(_) => "provider_unknown",
        kiln_provider_api::PortFailure::Domain(_) => "provider_rejected",
        kiln_provider_api::PortFailure::Retryable(_) => "provider_retryable",
        kiln_provider_api::PortFailure::Infrastructure(_) => "provider_unavailable",
    }
}

fn update_observation_timing(
    run: &mut crate::engine::model::RunRecord,
    observation: &kiln_ci_core::workflow::WorkflowObservation,
    now: u64,
) {
    if run.created_at_ms.is_none() {
        return;
    }
    if run.started_at_ms.is_none()
        && matches!(
            observation.state,
            kiln_ci_core::workflow::WorkflowState::Running
                | kiln_ci_core::workflow::WorkflowState::Paused
        )
    {
        run.started_at_ms = Some(now);
    }
    if observation.state.is_terminal() && run.completed_at_ms.is_none() {
        run.completed_at_ms = Some(now);
    }
    for node in &observation.nodes {
        let timing = run
            .node_timing
            .entry(node.node_id.as_str().to_owned())
            .or_default();
        if node.state == kiln_ci_core::workflow::WorkflowNodeState::Running
            && timing.started_at_ms.is_none()
        {
            timing.started_at_ms = Some(now);
        }
        if node.state.is_terminal() && timing.completed_at_ms.is_none() {
            timing.completed_at_ms = Some(now);
        }
    }
}

fn apply_observation_outcome(
    run: &mut crate::engine::model::RunRecord,
    observation: &kiln_ci_core::workflow::WorkflowObservation,
    outcome: Result<kiln_ci_core::domain::Outcome, kiln_types::Diagnostic>,
) -> Result<(), String> {
    if observation.state.is_terminal() {
        run.complete(
            outcome.map_err(|_| "observation rejected")?,
            Some(observation.execution.clone()),
        )?;
        run.phase = "terminal".into();
    } else if observation.state == kiln_ci_core::workflow::WorkflowState::Unknown {
        run.mark_unknown()?;
        run.phase = "unknown".into();
    } else {
        if run.outcome() == kiln_ci_core::domain::Outcome::Unknown
            && matches!(
                observation.state,
                kiln_ci_core::workflow::WorkflowState::Running
                    | kiln_ci_core::workflow::WorkflowState::Paused
            )
        {
            run.apply(kiln_ci_core::domain::Command::ReconcileAttempt {
                attempt_id: run.plan.attempt_id.clone(),
                outcome: kiln_ci_core::domain::Outcome::Pending,
                external_reference: Some(observation.execution.clone()),
            })?;
        }
        run.phase = "active".into();
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) struct BarrierGate {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        armed: std::sync::atomic::AtomicBool,
    }

    impl BarrierGate {
        pub(crate) fn new() -> (
            std::sync::Arc<Self>,
            std::sync::mpsc::Receiver<()>,
            std::sync::mpsc::Sender<()>,
        ) {
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            (
                std::sync::Arc::new(Self {
                    entered: entered_tx,
                    release: std::sync::Mutex::new(release_rx),
                    armed: std::sync::atomic::AtomicBool::new(false),
                }),
                entered_rx,
                release_tx,
            )
        }

        pub(crate) fn arm(&self) {
            self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn wait_if_armed(&self) {
            if self
                .armed
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                let _ = self.entered.send(());
                if let Ok(rx) = self.release.lock() {
                    let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
                }
            }
        }
    }

    pub(crate) struct BlockingPort {
        profile: kiln_ci_core::provider::CapabilityProfile,
        last_plan: Option<kiln_ci_core::workflow::WorkflowEffectPlan>,
        seq: u64,
        complete_on_observe: bool,
        observe_gate: Option<std::sync::Arc<BarrierGate>>,
        control_gate: Option<std::sync::Arc<BarrierGate>>,
    }

    impl BlockingPort {
        pub(crate) fn new(
            profile: kiln_ci_core::provider::CapabilityProfile,
            complete_on_observe: bool,
            observe_gate: Option<std::sync::Arc<BarrierGate>>,
            control_gate: Option<std::sync::Arc<BarrierGate>>,
        ) -> Self {
            Self {
                profile,
                last_plan: None,
                seq: 0,
                complete_on_observe,
                observe_gate,
                control_gate,
            }
        }

        fn build_observation(
            &mut self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
            state: kiln_ci_core::workflow::WorkflowState,
            node_state: kiln_ci_core::workflow::WorkflowNodeState,
            outcome: kiln_ci_core::domain::Outcome,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            self.seq = self.seq.saturating_add(1);
            let execution =
                kiln_types::ExternalRef::new("lattice", "execution", "exec-lockfree-1")
                    .map_err(|_| {
                        kiln_provider_api::PortFailure::Infrastructure(
                            kiln_provider_api::InfrastructureFailure {
                                code: "bad_ref".into(),
                                message: "bad ref".into(),
                            },
                        )
                    })?;
            let workflow =
                kiln_types::ExternalRef::new("lattice", "workflow", "wf-lockfree-1")
                    .map_err(|_| {
                        kiln_provider_api::PortFailure::Infrastructure(
                            kiln_provider_api::InfrastructureFailure {
                                code: "bad_wf".into(),
                                message: "bad wf".into(),
                            },
                        )
                    })?;
            let adapter =
                kiln_types::ExternalRef::new("lattice", "adapter", "local").map_err(
                    |_| {
                        kiln_provider_api::PortFailure::Infrastructure(
                            kiln_provider_api::InfrastructureFailure {
                                code: "bad_adapter".into(),
                                message: "bad adapter".into(),
                            },
                        )
                    },
                )?;
            let receipt = if state.is_terminal() {
                Some(
                    kiln_types::ExternalRef::new("lattice", "receipt", "rcpt-lockfree-1")
                        .map_err(|_| {
                            kiln_provider_api::PortFailure::Infrastructure(
                                kiln_provider_api::InfrastructureFailure {
                                    code: "bad_receipt".into(),
                                    message: "bad receipt".into(),
                                },
                            )
                        })?,
                )
            } else {
                None
            };
            let node_receipt = if matches!(
                node_state,
                kiln_ci_core::workflow::WorkflowNodeState::Completed
                    | kiln_ci_core::workflow::WorkflowNodeState::Failed
                    | kiln_ci_core::workflow::WorkflowNodeState::Cancelled
            ) {
                Some(
                    kiln_types::ExternalRef::new("lattice", "node_receipt", "nrcpt-1")
                        .map_err(|_| {
                            kiln_provider_api::PortFailure::Infrastructure(
                                kiln_provider_api::InfrastructureFailure {
                                    code: "bad_node_receipt".into(),
                                    message: "bad node receipt".into(),
                                },
                            )
                        })?,
                )
            } else {
                None
            };
            let nodes = plan
                .nodes
                .iter()
                .map(|node| kiln_ci_core::workflow::WorkflowNodeObservation {
                    node_id: node.id.clone(),
                    state: node_state,
                    terminal: node_state.is_terminal(),
                    successful: node_state == kiln_ci_core::workflow::WorkflowNodeState::Completed,
                    adapter: adapter.clone(),
                    receipt: node_receipt.clone(),
                })
                .collect();
            Ok(kiln_ci_core::workflow::WorkflowObservation {
                effect_id: plan.effect_id.clone(),
                attempt_id: plan.attempt_id.clone(),
                candidate_id: plan.candidate_id.clone(),
                pipeline_revision_id: plan.pipeline_revision_id.clone(),
                workflow_policy_id: plan.workflow_policy_id.clone(),
                provider_profile: plan.provider_profile.clone(),
                idempotency_key: plan.idempotency_key.clone(),
                workflow,
                execution,
                sequence: self.seq,
                state,
                terminal: state.is_terminal(),
                successful: outcome == kiln_ci_core::domain::Outcome::Success,
                outcome,
                nodes,
                logs: Vec::new(),
                receipt,
            })
        }
    }

    impl kiln_provider_api::WorkflowPort for BlockingPort {
        fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
            &self.profile
        }

        fn dispatch(
            &mut self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            self.last_plan = Some(plan.clone());
            self.build_observation(
                plan,
                kiln_ci_core::workflow::WorkflowState::Running,
                kiln_ci_core::workflow::WorkflowNodeState::Running,
                kiln_ci_core::domain::Outcome::Pending,
            )
        }

        fn recover_dispatch(
            &mut self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            self.last_plan = Some(plan.clone());
            self.build_observation(
                plan,
                kiln_ci_core::workflow::WorkflowState::Running,
                kiln_ci_core::workflow::WorkflowNodeState::Running,
                kiln_ci_core::domain::Outcome::Pending,
            )
        }

        fn observe(
            &mut self,
            _id: &kiln_types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            if let Some(gate) = &self.observe_gate {
                gate.wait_if_armed();
            }
            let plan = self.last_plan.clone().ok_or_else(|| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "missing_plan".into(),
                        message: "missing plan".into(),
                    },
                )
            })?;
            if self.complete_on_observe {
                self.build_observation(
                    &plan,
                    kiln_ci_core::workflow::WorkflowState::Completed,
                    kiln_ci_core::workflow::WorkflowNodeState::Completed,
                    kiln_ci_core::domain::Outcome::Success,
                )
            } else {
                self.build_observation(
                    &plan,
                    kiln_ci_core::workflow::WorkflowState::Running,
                    kiln_ci_core::workflow::WorkflowNodeState::Running,
                    kiln_ci_core::domain::Outcome::Pending,
                )
            }
        }

        fn control(
            &mut self,
            _request: &kiln_ci_core::workflow::WorkflowControlRequest,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            if let Some(gate) = &self.control_gate {
                gate.wait_if_armed();
            }
            let plan = self.last_plan.clone().ok_or_else(|| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "missing_plan".into(),
                        message: "missing plan".into(),
                    },
                )
            })?;
            self.build_observation(
                &plan,
                kiln_ci_core::workflow::WorkflowState::Cancelled,
                kiln_ci_core::workflow::WorkflowNodeState::Cancelled,
                kiln_ci_core::domain::Outcome::Cancelled,
            )
        }

        fn read_log(
            &mut self,
            _request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }

        fn reconcile(
            &mut self,
            id: &kiln_types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            self.observe(id)
        }
    }

    fn init_git_repo(path: &std::path::Path) -> Result<(), String> {
        let repo = git2::Repository::init(path).map_err(|e| e.to_string())?;
        let blob = repo.blob(b"lockfree\n").map_err(|e| e.to_string())?;
        let mut builder = repo.treebuilder(None).map_err(|e| e.to_string())?;
        builder
            .insert("source.txt", blob, 0o100644)
            .map_err(|e| e.to_string())?;
        let tree_id = builder.write().map_err(|e| e.to_string())?;
        let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
        let sig = git2::Signature::new("test", "test@example.invalid", &git2::Time::new(0, 0))
            .map_err(|e| e.to_string())?;
        repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn build_profile(
        root: &std::path::Path,
    ) -> Result<crate::profile::ServiceProfile, String> {
        let repo_path = root.join("repo");
        init_git_repo(&repo_path)?;
        let op_path = root.join("operator.token");
        let wk_path = root.join("worker.token");
        for (path, ch) in [(&op_path, "a"), (&wk_path, "b")] {
            std::fs::write(path, ch.repeat(64)).map_err(|e| e.to_string())?;
            nix::sys::stat::fchmodat(
                nix::fcntl::AT_FDCWD,
                path,
                nix::sys::stat::Mode::S_IRUSR,
                nix::sys::stat::FchmodatFlags::FollowSymlink,
            )
            .map_err(|e| e.to_string())?;
        }
        let op = crate::engine::identity(&("lockfree-test-op", "job"))?;
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "lockfree-tests",
            "listen_address": "127.0.0.1:9443",
            "origin": "https://localhost:9443",
            "tls": {
                "certificate_path": root.join("cert.pem"),
                "private_key_path": root.join("key.pem"),
                "min_version": "TLS1.3"
            },
            "operator_token_file": op_path,
            "worker_token_file": wk_path,
            "state_directory": root.join("state"),
            "projects": [{
                "id": "fixture",
                "label": "Fixture",
                "repository_path": repo_path,
                "reference": "refs/heads/main",
                "source_limits": {
                    "max_entries": 32,
                    "max_path_bytes": 1024,
                    "max_file_bytes": 4096,
                    "max_total_bytes": 16384
                },
                "workflow": {
                    "socket_path": root.join("lattice.sock"),
                    "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                    "transport_limits": {
                        "maximum_frame_bytes": 1048576,
                        "maximum_log_bytes": 65536,
                        "maximum_connections": 4,
                        "read_deadline_milliseconds": 1000,
                        "write_deadline_milliseconds": 1000
                    },
                    "adapter_limits": {
                        "maximum_request_bytes": 1048576,
                        "maximum_response_bytes": 1048576
                    },
                    "policy_id": "reviewed-policy",
                    "provider_profile_id": "reviewed-lattice",
                    "platform": "linux-x86_64",
                    "nodes": [{
                        "id": "job",
                        "kind": "test",
                        "effect_class": "test",
                        "adapter_kind": "local",
                        "operation_identity": op.as_str()
                    }],
                    "edges": [],
                    "controls": { "cancel": true, "pause": false, "resume": false },
                    "bounds": {
                        "max_nodes": 8,
                        "max_edges": 16,
                        "max_log_references": 32,
                        "max_log_read_bytes": 4096,
                        "max_total_log_bytes": 65536
                    }
                }
            }],
            "bounds": {
                "max_request_bytes": 16384,
                "max_response_bytes": 1048576,
                "max_header_bytes": 4096,
                "max_connections": 4,
                "timeout_seconds": 2,
                "poll_interval_ms": 10,
                "max_projects": 2,
                "max_runs": 4,
                "max_artifact_bytes": 1024,
                "max_artifacts": 2,
                "max_run_artifact_bytes": 2048,
                "max_total_artifact_bytes": 4096,
                "max_log_read_bytes": 4096,
                "max_requests": 32,
                "max_events_per_run": 8,
                "max_state_bytes": 1048576
            }
        }))
        .map_err(|e| e.to_string())
    }

    fn operator_principal() -> crate::access::Principal {
        crate::access::Principal {
            id: "local:operator".into(),
            label: "Operator".into(),
            role: crate::engine::Role::Operator,
            agent: None,
        }
    }

    pub(crate) fn enroll_and_start_run(
        engine: &mut crate::engine::Engine,
    ) -> Result<(String, serde_json::Value), String> {
        let op = operator_principal();
        let enroll_body =
            serde_json::to_vec(&serde_json::json!({"request_id":"req-enroll","project_id":"fixture"}))
                .map_err(|e| e.to_string())?;
        let enroll = engine.api_as("POST", "/api/projects", &enroll_body, &op)?;
        assert_eq!(enroll.status, 200);
        let start_body =
            serde_json::to_vec(&serde_json::json!({"request_id":"req-start","project_id":"fixture"}))
                .map_err(|e| e.to_string())?;
        let started = engine.api_as("POST", "/api/runs", &start_body, &op)?;
        assert_eq!(started.status, 201);
        let view: serde_json::Value =
            serde_json::from_slice(&started.body).map_err(|e| e.to_string())?;
        let run_id = view
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing run id")?
            .to_owned();
        Ok((run_id, view))
    }

    // r[verify kiln.storage.web_lock_free_io]
    // r[verify kiln.storage.web_lock_free_io.scenario]
    #[test]
    fn poll_engine_lock_free_releases_mutex_during_blocking_observe() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let profile = build_profile(dir.path())?;
        let cap = profile
            .projects
            .first()
            .ok_or("missing fixture project")?
            .execution_capabilities(profile.bounds.max_runs)?;
        let (observe_gate, entered_rx, release_tx) = BarrierGate::new();
        let port = BlockingPort::new(cap, true, Some(std::sync::Arc::clone(&observe_gate)), None);
        let mut engine = crate::engine::Engine::open_with_ports(
            profile,
            std::collections::BTreeMap::from([(
                "fixture".to_owned(),
                Box::new(port) as Box<dyn kiln_provider_api::WorkflowPort + Send>,
            )]),
        )?;
        let (run_id, _) = enroll_and_start_run(&mut engine)?;
        observe_gate.arm();

        let engine_mutex = std::sync::Arc::new(std::sync::Mutex::new(engine));
        let poll_handle = {
            let engine_clone = std::sync::Arc::clone(&engine_mutex);
            std::thread::spawn(move || super::poll_engine_lock_free(&engine_clone))
        };

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "observe never entered blocking window".to_owned())?;

        // While observe() is actively blocked in provider I/O, concurrent reads must
        // acquire Mutex<Engine> immediately without waiting for observe() to finish.
        let started = std::time::Instant::now();
        let op = operator_principal();
        {
            let mut guard = engine_mutex
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            let session = guard.api_as("GET", "/api/session", &[], &op)?;
            assert_eq!(session.status, 200);
            let runs = guard.api_as("GET", "/api/runs", &[], &op)?;
            assert_eq!(runs.status, 200);
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "concurrent HTTP reads blocked on Engine mutex for {elapsed:?}"
        );

        let _ = release_tx.send(());
        let poll_result = poll_handle
            .join()
            .map_err(|_| "poll thread panicked".to_owned())?;
        poll_result?;

        let guard = engine_mutex
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        let run = guard.state.runs.get(&run_id).ok_or("run missing")?;
        assert_eq!(run.phase, "terminal");
        assert_eq!(run.outcome(), kiln_ci_core::domain::Outcome::Success);
        assert_eq!(run.observation.as_ref().map(|obs| obs.sequence), Some(2));
        Ok(())
    }

    // r[verify kiln.storage.web_lock_free_io]
    #[test]
    fn control_run_lock_free_releases_mutex_during_blocking_control() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let profile = build_profile(dir.path())?;
        let cap = profile
            .projects
            .first()
            .ok_or("missing fixture project")?
            .execution_capabilities(profile.bounds.max_runs)?;
        let (control_gate, entered_rx, release_tx) = BarrierGate::new();
        let port = BlockingPort::new(cap, false, None, Some(std::sync::Arc::clone(&control_gate)));
        let mut engine = crate::engine::Engine::open_with_ports(
            profile,
            std::collections::BTreeMap::from([(
                "fixture".to_owned(),
                Box::new(port) as Box<dyn kiln_provider_api::WorkflowPort + Send>,
            )]),
        )?;
        let (run_id, view) = enroll_and_start_run(&mut engine)?;
        let attempt_id = view
            .get("attempt_id")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing attempt_id")?
            .to_owned();
        let expected_revision = view
            .get("revision")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing revision")?;
        let execution = view.get("execution").cloned().ok_or("missing execution")?;
        // Pre-refresh inside control_run_lock_free advances sequence from 1 -> 2,
        // so pass expected_sequence = 2 to match post-refresh state.
        let control_body = serde_json::to_vec(&serde_json::json!({
            "request_id": "req-cancel-1",
            "attempt_id": attempt_id,
            "expected_revision": expected_revision,
            "expected_sequence": 2,
            "execution": execution,
            "action": "cancel"
        }))
        .map_err(|e| e.to_string())?;
        control_gate.arm();

        let engine_mutex = std::sync::Arc::new(std::sync::Mutex::new(engine));
        let control_handle = {
            let engine_clone = std::sync::Arc::clone(&engine_mutex);
            let run_id_clone = run_id.clone();
            std::thread::spawn(move || {
                crate::engine::Engine::control_run_lock_free(
                    &engine_clone,
                    &run_id_clone,
                    &control_body,
                )
            })
        };

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "control never entered blocking window".to_owned())?;

        let started = std::time::Instant::now();
        let op = operator_principal();
        {
            let mut guard = engine_mutex
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            let session = guard.api_as("GET", "/api/session", &[], &op)?;
            assert_eq!(session.status, 200);
            let runs = guard.api_as("GET", "/api/runs", &[], &op)?;
            assert_eq!(runs.status, 200);
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "concurrent HTTP reads blocked during port.control for {elapsed:?}"
        );

        let _ = release_tx.send(());
        let response = control_handle
            .join()
            .map_err(|_| "control thread panicked".to_owned())??;
        assert_eq!(response.status, 200);

        let guard = engine_mutex
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        let run = guard.state.runs.get(&run_id).ok_or("run missing")?;
        assert_eq!(run.phase, "terminal");
        assert_eq!(run.outcome(), kiln_ci_core::domain::Outcome::Cancelled);
        Ok(())
    }
}
