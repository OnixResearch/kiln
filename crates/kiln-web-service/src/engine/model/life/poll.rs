impl crate::engine::Engine {
    pub(crate) fn persist(&mut self) -> Result<(), String> {
        self.state.version = self
            .state
            .version
            .checked_add(1)
            .ok_or("live version exhausted")?;
        if let Err(error) = self.store.save(&self.state, &self.profile.bounds) {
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
        if let Err(error) = self.store.flush_expired_log_chunks() {
            self.storage_failed = true;
            return Err(error);
        }
        Ok(notifications)
    }

    // r[impl kiln.web.lifecycle]
    pub(crate) fn refresh(&mut self, id: &str) -> Result<(), String> {
        let record = self.state.runs.get(id).ok_or("run missing")?;
        if record.is_engine_owned_execution() {
            return Ok(());
        }
        if record.outcome().is_terminal() || record.waiting() {
            return Ok(());
        }
        let plan = record.plan.clone();
        let project = record.project_id.clone();
        let previous = record.observation.clone();
        let is_unknown = record.phase == "unknown";
        let is_known = self.known.contains(id);
        let port = self.ports.get_mut(&project).ok_or("project port missing")?;
        let result = if !is_known {
            match port.recover_dispatch(&plan) {
                Ok(recovered) => {
                    if kiln_core::workflow::admit_workflow_observation(&plan, &recovered).is_err()
                        || previous
                            .as_ref()
                            .is_some_and(|prior| prior.execution != recovered.execution)
                    {
                        self.fail_unknown(id, "recovery_identity")?;
                        return Ok(());
                    }
                    self.known.insert(id.to_string());
                    port.observe(&plan.effect_id)
                }
                Err(error) => Err(error),
            }
        } else if is_unknown {
            port.reconcile(&plan.effect_id)
        } else {
            port.observe(&plan.effect_id)
        };
        self.accept(id, result)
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
        result: kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation>,
    ) -> Result<(), String> {
        let observation = match result {
            Err(failure) => return self.fail_unknown(id, failure_code(&failure)),
            Ok(observation) => observation,
        };
        let now = crate::engine::host_time_ms()?;
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        let outcome = kiln_core::workflow::admit_workflow_observation(&run.plan, &observation);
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
    observation: &kiln_core::workflow::WorkflowObservation,
    now: u64,
) {
    if run.created_at_ms.is_none() {
        return;
    }
    if run.started_at_ms.is_none()
        && matches!(
            observation.state,
            kiln_core::workflow::WorkflowState::Running
                | kiln_core::workflow::WorkflowState::Paused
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
        if node.state == kiln_core::workflow::WorkflowNodeState::Running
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
    observation: &kiln_core::workflow::WorkflowObservation,
    outcome: Result<kiln_core::domain::Outcome, kiln_core::types::Diagnostic>,
) -> Result<(), String> {
    if observation.state.is_terminal() {
        run.complete(
            outcome.map_err(|_| "observation rejected")?,
            Some(observation.execution.clone()),
        )?;
        run.phase = "terminal".into();
    } else if observation.state == kiln_core::workflow::WorkflowState::Unknown {
        run.mark_unknown()?;
        run.phase = "unknown".into();
    } else {
        if run.outcome() == kiln_core::domain::Outcome::Unknown
            && matches!(
                observation.state,
                kiln_core::workflow::WorkflowState::Running
                    | kiln_core::workflow::WorkflowState::Paused
            )
        {
            run.apply(kiln_core::domain::Command::ReconcileAttempt {
                attempt_id: run.plan.attempt_id.clone(),
                outcome: kiln_core::domain::Outcome::Pending,
                external_reference: Some(observation.execution.clone()),
            })?;
        }
        run.phase = "active".into();
    }
    Ok(())
}
