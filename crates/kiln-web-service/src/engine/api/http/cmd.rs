struct ControlDispatch {
    request_id: String,
    fingerprint: kiln_types::ContentId,
    project: String,
    request: kiln_ci_core::workflow::WorkflowControlRequest,
}

fn validate_control_target(
    run: &crate::engine::model::RunRecord,
    req: &super::wire::ControlRequest,
    max_events_per_run: usize,
) -> Result<Result<kiln_ci_core::workflow::WorkflowControlAction, crate::engine::ApiResponse>, String>
{
    let caps = run.capabilities();
    if run.plan.attempt_id != req.attempt_id
        || run.state.revision != req.expected_revision
        || run
            .observation
            .as_ref()
            .is_none_or(|o| o.execution != req.execution || o.sequence != req.expected_sequence)
    {
        return Ok(Err(crate::engine::api::error(409, "control_stale")?));
    }
    let action = match req.action.as_str() {
        "cancel" if caps.cancel => kiln_ci_core::workflow::WorkflowControlAction::Cancel,
        "pause" if caps.pause => kiln_ci_core::workflow::WorkflowControlAction::Pause,
        "resume" if caps.resume => kiln_ci_core::workflow::WorkflowControlAction::Resume,
        _ => return Ok(Err(crate::engine::api::error(409, "control_unsupported")?)),
    };
    if run.events.len().saturating_add(3) > max_events_per_run {
        return Ok(Err(crate::engine::api::error(
            409,
            "canonical_event_retention",
        )?));
    }
    Ok(Ok(action))
}

fn is_queued_cancel_payload(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| {
            v.get("attempt_id").is_none()
                && v.get("action").and_then(serde_json::Value::as_str) == Some("cancel")
        })
}

impl crate::engine::Engine {
    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_control_refresh(
        &self,
        id: &str,
        body: &[u8],
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        let Some(run) = self.state.runs.get(id) else {
            return Ok(None);
        };
        if run.waiting() || is_queued_cancel_payload(body) {
            return Ok(None);
        }
        let Ok(req) = serde_json::from_slice::<super::wire::ControlRequest>(body) else {
            return Ok(None);
        };
        if !crate::profile::identifier(&req.request_id) {
            return Ok(None);
        }
        let fingerprint = crate::engine::identity(&(id, &req))?;
        if self
            .request_replay(&req.request_id, &fingerprint)?
            .is_some()
        {
            return Ok(None);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return Ok(None);
        }
        self.plan_refresh(id)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn execute_control(
        pending: &crate::engine::PendingControl,
    ) -> Result<kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>, String>
    {
        let mut port = pending
            .port
            .lock()
            .map_err(|_| "project port mutex poisoned".to_owned())?;
        Ok(port.control(&pending.request))
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn commit_control(
        &mut self,
        pending: crate::engine::PendingControl,
        result: Result<
            kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>,
            String,
        >,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.in_flight_controls.remove(&pending.run_id);
        let result = result?;
        self.accept(&pending.run_id, result)?;
        let is_unknown = self
            .state
            .runs
            .get(&pending.run_id)
            .ok_or("run missing")?
            .phase
            == "unknown";
        if is_unknown {
            return self.finish_request(
                &pending.request_id,
                503,
                serde_json::json!({
                    "code": "control_unknown",
                    "message": "Control acceptance is ambiguous; observe before a new action",
                }),
            );
        }
        let encoded = serde_json::to_value(
            self.state
                .runs
                .get(&pending.run_id)
                .ok_or("run missing")?
                .view(),
        )
        .map_err(|_| "run view encoding failed")?;
        self.finish_request(&pending.request_id, 200, encoded)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn control_run_lock_free(
        engine: &std::sync::Mutex<Self>,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let refresh_plan = {
            let guard = engine
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            guard.plan_control_refresh(id, body)?
        };
        let pre_refresh = match refresh_plan {
            Some(plan) => {
                let outcome = crate::engine::model::life::poll::execute_refresh(&plan)?;
                Some((plan, outcome))
            }
            None => None,
        };
        let (response, pending_control) = {
            let mut guard = engine
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            guard.with_pre_refresh_outcome(pre_refresh, |engine| {
                engine.with_deferred_port_io(|engine| {
                    let response = engine.control(id, body)?;
                    Ok::<_, String>((response, engine.take_pending_control()))
                })
            })?
        };
        if let Some(pending) = pending_control {
            let result = Self::execute_control(&pending);
            let mut guard = engine
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            return guard.commit_control(pending, result);
        }
        Ok(response)
    }

    // r[impl kiln.web.controls]
    pub(crate) fn control(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        if self.state.runs.get(id).is_some_and(|r| r.waiting()) || is_queued_cancel_payload(body) {
            return self.cancel_queued(id, body);
        }
        let req: super::wire::ControlRequest = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "control_invalid"),
        };
        if !crate::profile::identifier(&req.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint = crate::engine::identity(&(id, &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
        }
        // Refresh before exact identity checks; observation never mutates the provider.
        self.refresh_or_commit_pre_refresh(id)?;
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let action =
            match validate_control_target(run, &req, self.profile.bounds.max_events_per_run)? {
                Ok(v) => v,
                Err(resp) => return Ok(resp),
            };
        let dispatch = ControlDispatch {
            request_id: req.request_id,
            fingerprint,
            project: run.project_id.clone(),
            request: kiln_ci_core::workflow::WorkflowControlRequest {
                effect_id: run.plan.effect_id.clone(),
                execution: req.execution,
                expected_sequence: req.expected_sequence,
                action,
            },
        };
        self.apply_and_dispatch_control(id, dispatch)
    }

    fn apply_and_dispatch_control(
        &mut self,
        id: &str,
        dispatch: ControlDispatch,
    ) -> Result<crate::engine::ApiResponse, String> {
        let port = self.port_handle(&dispatch.project)?;
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        if dispatch.request.action == kiln_ci_core::workflow::WorkflowControlAction::Cancel {
            run.apply(kiln_ci_core::domain::Command::Cancel {
                attempt_id: run.plan.attempt_id.clone(),
                effect_id: run.plan.effect_id.clone(),
            })?;
        }
        run.phase = "control_reserved".into();
        self.reserve_request(
            dispatch.request_id.clone(),
            dispatch.fingerprint,
            id.to_string(),
            crate::engine::model::RequestKind::Control,
        )?;
        let pending = crate::engine::PendingControl {
            run_id: id.to_string(),
            request_id: dispatch.request_id,
            request: dispatch.request,
            port,
        };
        if self.defer_port_io {
            self.in_flight_controls.insert(id.to_string());
            self.pending_control = Some(pending);
            return crate::engine::api::json_response(200, serde_json::json!({}));
        }
        let result = Self::execute_control(&pending);
        self.commit_control(pending, result)
    }
}
