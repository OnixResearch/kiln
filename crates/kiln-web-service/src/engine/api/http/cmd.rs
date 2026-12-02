struct ControlDispatch {
    request_id: String,
    fingerprint: kiln_core::types::ContentId,
    project: String,
    request: kiln_core::workflow::WorkflowControlRequest,
}

fn validate_control_target(
    run: &crate::engine::model::RunRecord,
    req: &super::wire::ControlRequest,
    max_events_per_run: usize,
) -> Result<Result<kiln_core::workflow::WorkflowControlAction, crate::engine::ApiResponse>, String>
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
        "cancel" if caps.cancel => kiln_core::workflow::WorkflowControlAction::Cancel,
        "pause" if caps.pause => kiln_core::workflow::WorkflowControlAction::Pause,
        "resume" if caps.resume => kiln_core::workflow::WorkflowControlAction::Resume,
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

impl crate::engine::Engine {
    // r[impl kiln.web.controls]
    pub(crate) fn control(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let is_queued_action = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .is_some_and(|v| {
                v.get("attempt_id").is_none()
                    && v.get("action").and_then(serde_json::Value::as_str) == Some("cancel")
            });
        if self.state.runs.get(id).is_some_and(|r| r.waiting()) || is_queued_action {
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
        self.refresh(id)?;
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
            request: kiln_core::workflow::WorkflowControlRequest {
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
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        if dispatch.request.action == kiln_core::workflow::WorkflowControlAction::Cancel {
            run.apply(kiln_core::domain::Command::Cancel {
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
        let result = self
            .ports
            .get_mut(&dispatch.project)
            .ok_or("project port missing")?
            .control(&dispatch.request);
        self.accept(id, result)?;
        let is_unknown = self.state.runs.get(id).ok_or("run missing")?.phase == "unknown";
        if is_unknown {
            return self.finish_request(
                &dispatch.request_id,
                503,
                serde_json::json!({
                    "code": "control_unknown",
                    "message": "Control acceptance is ambiguous; observe before a new action",
                }),
            );
        }
        let encoded = serde_json::to_value(self.state.runs.get(id).ok_or("run missing")?.view())
            .map_err(|_| "run view encoding failed")?;
        self.finish_request(&dispatch.request_id, 200, encoded)
    }
}
