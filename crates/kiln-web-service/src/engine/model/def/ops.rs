impl super::beta::RunRecord {
    pub(crate) fn is_independent_verification(&self) -> bool {
        self.plan.provider_profile.as_str() == crate::engine::verify::proof::VERIFIER_PROVIDER
    }

    pub(crate) fn is_canonical_nix_build(&self) -> bool {
        self.preview_build.is_some()
    }

    pub(crate) fn is_engine_owned_execution(&self) -> bool {
        self.is_independent_verification() || self.is_canonical_nix_build()
    }

    pub(crate) fn dispatch_binding(&self) -> kiln_provider_api::WorkflowDispatchBinding {
        kiln_provider_api::WorkflowDispatchBinding {
            run_id: self.id.clone(),
            project_id: self.project_id.clone(),
            source: self.source.clone(),
            untrusted: self.untrusted.clone(),
        }
    }

    pub fn restore(&mut self) -> Result<(), String> {
        kiln_ci_core::source::validate_resolution(&self.source)
            .map_err(|_| "stored source resolution rejected")?;
        kiln_ci_core::workflow::validate_workflow_plan(&self.plan)
            .map_err(|_| "stored workflow plan rejected")?;
        self.state = super::alpha::empty_state();
        for event in &self.events {
            self.state = kiln_ci_core::domain::evolve(&self.state, event)
                .map_err(|_| "stored canonical event history rejected")?;
        }
        let run_id =
            kiln_types::RunId::new(self.id.clone()).map_err(|_| "stored run id rejected")?;
        if self.state.runs.len() != 1
            || self.state.attempts.len() != 1
            || !self.state.attempts.contains_key(&self.plan.attempt_id)
            || !self.state.runs.contains_key(&run_id)
        {
            return Err("stored canonical identity conflict".into());
        }
        if let Some(obs) = &self.observation {
            kiln_ci_core::workflow::admit_workflow_observation(&self.plan, obs)
                .map_err(|_| "stored observation rejected")?;
        }
        crate::engine::verify::proof::validate_record_provenance(self)?;
        crate::engine::model::metrics::telem::validate(self)?;
        if let Some(runbook) = &self.runbook {
            crate::runbooks::validate_stored_binding(runbook)?;
        }
        Ok(())
    }

    /// Never dispatched: queued, or blocked awaiting untrusted-run approval.
    /// Waiting runs hold no project slot and are never observed or recovered.
    pub fn waiting(&self) -> bool {
        self.phase == "queued" || self.phase == crate::engine::verify::gate::AWAITING_APPROVAL
    }

    pub fn outcome(&self) -> kiln_ci_core::domain::Outcome {
        self.state
            .attempts
            .get(&self.plan.attempt_id)
            .map(|attempt| attempt.outcome)
            .unwrap_or(kiln_ci_core::domain::Outcome::Unknown)
    }

    pub fn apply(&mut self, command: kiln_ci_core::domain::Command) -> Result<(), String> {
        let envelope = kiln_ci_core::domain::CommandEnvelope {
            contract_version: kiln_types::CONTRACT_VERSION_V1,
            command_id: kiln_types::CommandId::new(format!(
                "web-command-{}-{}",
                self.plan.idempotency_key.as_str(),
                self.state.revision
            ))
            .map_err(|_| "command identity invalid")?,
            expected_revision: self.state.revision,
            command,
        };
        let decision =
            kiln_ci_core::domain::decide(&self.state, &envelope, super::alpha::default_limits())
                .map_err(|_| "canonical command rejected")?;
        let recorded_at = if self.created_at_ms.is_some() {
            Some(crate::engine::host_time_ms()?)
        } else {
            None
        };
        self.event_recorded_at_ms.resize(self.events.len(), None);
        self.events.reserve(decision.events.len());
        self.event_recorded_at_ms.reserve(decision.events.len());
        for event in decision.events {
            self.state = kiln_ci_core::domain::evolve(&self.state, &event)
                .map_err(|_| "canonical event rejected")?;
            self.events.push(event);
            self.event_recorded_at_ms.push(recorded_at);
        }
        Ok(())
    }

    pub fn mark_unknown(&mut self) -> Result<(), String> {
        if self.outcome() != kiln_ci_core::domain::Outcome::Unknown {
            self.apply(kiln_ci_core::domain::Command::RecordUnknown {
                attempt_id: self.plan.attempt_id.clone(),
                external_reference: self.observation.as_ref().map(|v| v.execution.clone()),
            })?;
        }
        Ok(())
    }

    pub fn complete(
        &mut self,
        outcome: kiln_ci_core::domain::Outcome,
        reference: Option<kiln_types::ExternalRef>,
    ) -> Result<(), String> {
        let command = if self.outcome() == kiln_ci_core::domain::Outcome::Unknown {
            kiln_ci_core::domain::Command::ReconcileAttempt {
                attempt_id: self.plan.attempt_id.clone(),
                outcome,
                external_reference: reference,
            }
        } else {
            kiln_ci_core::domain::Command::CompleteAttempt {
                attempt_id: self.plan.attempt_id.clone(),
                outcome,
                external_reference: reference,
                products: Vec::new(),
                metrics: Vec::new(),
            }
        };
        self.apply(command)
    }

    pub fn capabilities(&self) -> kiln_ci_core::workflow::WorkflowControls {
        if self.is_engine_owned_execution() {
            return kiln_ci_core::workflow::WorkflowControls {
                cancel: false,
                pause: false,
                resume: false,
            };
        }
        let is_available = self.phase == "active"
            && self.outcome() == kiln_ci_core::domain::Outcome::Pending
            && self.error_code.is_none();
        let state = self.observation.as_ref().map(|obs| obs.state);
        kiln_ci_core::workflow::WorkflowControls {
            cancel: self.phase == "queued"
                || self.phase == crate::engine::verify::gate::AWAITING_APPROVAL
                || (is_available && self.plan.controls.cancel),
            pause: is_available
                && self.plan.controls.pause
                && state == Some(kiln_ci_core::workflow::WorkflowState::Running),
            resume: is_available
                && self.plan.controls.resume
                && state == Some(kiln_ci_core::workflow::WorkflowState::Paused),
        }
    }

    fn node_view(&self, node: &kiln_ci_core::workflow::WorkflowNode) -> super::beta::NodeView {
        let timing = self.node_timing.get(node.id.as_str());
        let default_state = if self.phase == "queued"
            || self.phase == crate::engine::verify::gate::AWAITING_APPROVAL
        {
            kiln_ci_core::workflow::WorkflowNodeState::Pending
        } else {
            kiln_ci_core::workflow::WorkflowNodeState::Unknown
        };
        let state = self
            .observation
            .as_ref()
            .and_then(|obs| obs.nodes.iter().find(|entry| entry.node_id == node.id))
            .map(|entry| entry.state)
            .unwrap_or(default_state);
        super::beta::NodeView {
            id: node.id.as_str().to_string(),
            kind: node.kind.as_str().to_owned(),
            started_at_ms: timing.and_then(|entry| entry.started_at_ms),
            completed_at_ms: timing.and_then(|entry| entry.completed_at_ms),
            duration_ms: timing.and_then(|entry| {
                super::graph::duration(entry.started_at_ms, entry.completed_at_ms)
            }),
            state,
        }
    }

    pub fn view(&self) -> super::beta::RunView {
        super::beta::RunView {
            id: self.id.clone(),
            project_id: self.project_id.clone(),
            source_revision: self.source.exact_revision.native_id.as_str().to_string(),
            canonical_tree: self.source.canonical_tree.clone(),
            repository: self.source.repository.clone(),
            revision: self.state.revision,
            attempt_id: self.plan.attempt_id.clone(),
            outcome: self.outcome(),
            phase: self.phase.clone(),
            execution: self.observation.as_ref().map(|obs| obs.execution.clone()),
            sequence: self
                .observation
                .as_ref()
                .map(|obs| obs.sequence)
                .unwrap_or(0),
            nodes: self
                .plan
                .nodes
                .iter()
                .map(|node| self.node_view(node))
                .collect(),
            controls: self.capabilities(),
            error_code: self.error_code.clone(),
            superseded_by: self.superseded_by.clone(),
            superseded_revision: self.superseded_revision.clone(),
            ordinal: self.ordinal,
            parent_run_id: self.parent_run_id.clone(),
            auto_retry: self.auto_retry,
            selected_nodes: self.selected_nodes.clone(),
            edges: self.plan.edges.clone(),
            created_at_ms: self.created_at_ms,
            started_at_ms: self.started_at_ms,
            completed_at_ms: self.completed_at_ms,
            duration_ms: super::graph::duration(self.started_at_ms, self.completed_at_ms),
            report_summary: crate::engine::api::rep::summary(self),
            step_telemetry: self.step_telemetry.clone(),
            dirty_snapshot: self.dirty_snapshot.clone(),
            affected: self.affected.clone(),
            project_root: self.scope.as_ref().map(|scope| scope.root.clone()),
            scope_identity: self.scope.as_ref().map(|scope| scope.identity.clone()),
            untrusted: self
                .untrusted
                .as_ref()
                .map(kiln_ci_core::untrusted::UntrustedGate::summary),
            runbook: self.runbook.clone(),
            fanout_run_id: self.fanout_run_id.clone(),
            log_bounds: super::alpha::LogBounds {
                maximum_chunk_bytes: self.plan.bounds.max_log_read_bytes,
                maximum_total_bytes: self.plan.bounds.max_total_log_bytes,
                maximum_chunks: self.plan.bounds.max_log_references,
            },
        }
    }
}
