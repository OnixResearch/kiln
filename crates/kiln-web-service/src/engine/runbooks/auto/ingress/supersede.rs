fn cancel_request_id(id: &str, new_run: &str) -> String {
    format!(
        "supersede-{}",
        blake3::hash(format!("{id}\0{new_run}").as_bytes()).to_hex()
    )
}

impl crate::engine::Engine {
    fn resolve_source_run(
        &self,
        source: &crate::automation::SourceRecord,
    ) -> Option<&crate::engine::model::RunRecord> {
        if let Some(id) = source.run_id.as_deref() {
            return self.state.runs.get(id);
        }
        if source.status != "reserved" {
            return None;
        }
        // Start may be durable before its source link. Resolve only
        // the exact typed reservation, never replay provider effects.
        let req_id = super::super::request_id(&source.id);
        let prior = self.state.requests.get(&req_id)?;
        if !matches!(prior.kind, crate::engine::model::RequestKind::Start) {
            return None;
        }
        let request = super::super::start_request(req_id, source);
        let fingerprint = crate::engine::identity(&("/api/runs", &request)).ok()?;
        if prior.fingerprint != fingerprint {
            return None;
        }
        self.state.runs.get(&prior.resource)
    }

    fn collect_superseded_runs(
        &self,
        reservation: &crate::automation::SourceRecord,
        new_run: &str,
        new_revision: &kiln_core::types::ExternalRef,
        new_ordinal: u64,
    ) -> (Vec<String>, Vec<String>) {
        let capacity = self.state.automation.sources.len();
        let mut queued = Vec::with_capacity(capacity);
        let mut active = Vec::with_capacity(capacity);
        // r[impl kiln.web.supersede.identity]
        // r[impl kiln.web.supersede.identity.scenario.origin]
        for source in self.state.automation.sources.values() {
            if source.kind != "trigger" || source.registration_id != reservation.registration_id {
                continue;
            }
            let Some(run) = self.resolve_source_run(source) else {
                continue;
            };
            // r[impl kiln.web.supersede.identity.scenario.reference]
            let is_same_scope = match reservation.pull_request {
                Some(pull_request) => run.requested_pull_request == Some(pull_request),
                None => {
                    run.requested_pull_request.is_none()
                        && run.requested_reference.as_deref()
                            == Some(reservation.reference.as_str())
                }
            };
            if run.id == new_run
                || run.ordinal >= new_ordinal
                || run.project_id != reservation.project_id
                || run.requested_trigger.as_deref() != Some(reservation.registration_id.as_str())
                || !is_same_scope
                || &run.source.exact_revision == new_revision
                || run.outcome().is_terminal()
            {
                continue;
            }
            // r[impl kiln.web.supersede.active.scenario.awaiting]
            if run.waiting() {
                if run.phase == "queued" {
                    queued.push(run.id.clone());
                }
            } else {
                active.push(run.id.clone());
            }
        }
        (active, queued)
    }

    fn cancel_active_superseded(&mut self, active: &[String], new_run: &str, new_revision: &str) {
        // r[impl kiln.web.supersede.active]
        for id in active {
            let req_id = cancel_request_id(id, new_run);
            let Some(run) = self.state.runs.get(id) else {
                continue;
            };
            let Some(observation) = run.observation.as_ref() else {
                continue;
            };
            let body = serde_json::json!({
                "request_id": req_id,
                "attempt_id": run.plan.attempt_id,
                "expected_revision": run.state.revision,
                "expected_sequence": observation.sequence,
                "execution": observation.execution,
                "action": "cancel"
            });
            let Ok(body) = serde_json::to_vec(&body) else {
                continue;
            };
            if self.defer_port_io {
                self.pending_supersede_cancels
                    .push(crate::engine::PendingSupersedeCancel {
                        run_id: id.clone(),
                        body,
                        new_run: new_run.to_owned(),
                        new_revision: new_revision.to_owned(),
                    });
                continue;
            }
            if let Ok(response) = self.control(id, &body)
                && response.status == 200
                && let Some(run) = self.state.runs.get_mut(id)
            {
                run.error_code = Some("superseded".into());
                run.superseded_by = Some(new_run.to_owned());
                run.superseded_revision = Some(new_revision.to_owned());
            }
        }
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn flush_supersede_cancels_lock_free(
        engine: &std::sync::Mutex<Self>,
        cancels: Vec<crate::engine::PendingSupersedeCancel>,
    ) {
        for cancel in cancels {
            if let Ok(response) =
                Self::control_run_lock_free(engine, &cancel.run_id, &cancel.body)
                && response.status == 200
                && let Ok(mut guard) = engine.lock()
                && let Some(run) = guard.state.runs.get_mut(&cancel.run_id)
            {
                run.error_code = Some("superseded".into());
                run.superseded_by = Some(cancel.new_run);
                run.superseded_revision = Some(cancel.new_revision);
                let _ = guard.persist();
            }
        }
    }

    fn cancel_queued_superseded(&mut self, queued: &[String], new_run: &str, new_revision: &str) {
        // r[impl kiln.web.supersede.cancel]
        for id in queued {
            let req_id = cancel_request_id(id, new_run);
            let body = serde_json::json!({
                "request_id": req_id,
                "action": "cancel",
                "reason": "superseded",
                "superseded_by": new_run,
                "superseded_revision": new_revision
            });
            let Ok(body) = serde_json::to_vec(&body) else {
                continue;
            };
            if let Some(run) = self.state.runs.get_mut(id) {
                run.superseded_by = Some(new_run.to_owned());
                run.superseded_revision = Some(new_revision.to_owned());
            }
            let was_cancelled = self
                .cancel_queued(id, &body)
                .is_ok_and(|response| response.status == 200);
            if !was_cancelled && let Some(run) = self.state.runs.get_mut(id) {
                run.superseded_by = None;
                run.superseded_revision = None;
            }
        }
    }

    pub(super) fn supersede_runs(
        &mut self,
        reservation: &crate::automation::SourceRecord,
        new_run: &str,
    ) {
        let Some((new_revision, new_ordinal)) = self
            .state
            .runs
            .get(new_run)
            .map(|run| (run.source.exact_revision.clone(), run.ordinal))
        else {
            return;
        };
        let (active, queued) =
            self.collect_superseded_runs(reservation, new_run, &new_revision, new_ordinal);
        let revision_str = new_revision.native_id.as_str();
        self.cancel_active_superseded(&active, new_run, revision_str);
        self.cancel_queued_superseded(&queued, new_run, revision_str);
    }
}
