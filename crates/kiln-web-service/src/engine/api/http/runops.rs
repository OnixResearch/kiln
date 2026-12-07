fn reconcile_note(
    is_still_unknown: bool,
    was_waiting: bool,
    was_engine_owned: bool,
    was_terminal: bool,
    is_now_terminal: bool,
) -> &'static str {
    if is_still_unknown {
        return "Provider remains unreachable or execution outcome is still unknown; do not blindly rerun.";
    }
    if was_waiting {
        return "Run has not been dispatched yet; no provider execution exists to reconcile.";
    }
    if was_engine_owned {
        return "Execution is engine-owned; no external provider reconciliation applies.";
    }
    if was_terminal {
        return "Run already has a terminal outcome.";
    }
    if is_now_terminal {
        return "Provider observation reconciled terminal execution state.";
    }
    "Provider observation refreshed; execution remains active."
}

impl crate::engine::Engine {
    pub(super) fn route_run(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
        run_route: (&str, Option<&str>, Option<&str>),
    ) -> Result<crate::engine::ApiResponse, String> {
        let (id, resource, artifact) = run_route;
        if !crate::profile::identifier(id) || id == "." || id == ".." {
            return crate::engine::api::error(400, "run_id_invalid");
        }
        if !self.state.runs.contains_key(id) {
            return crate::engine::api::error(404, "run_missing");
        }
        if let Some(response) = self.route_run_reads(ctx, id, resource, artifact)? {
            return Ok(response);
        }
        self.route_run_mutations(ctx, id, resource, artifact)
    }

    fn route_run_reads(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
        id: &str,
        resource: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        let is_empty = ctx.params.is_empty();
        match (ctx.method, resource, artifact) {
            ("GET", None, None) if is_empty => self.run_view_with_retries(id).map(Some),
            ("GET", Some("execution-binding"), None) if is_empty => {
                self.execution_binding_response(id).map(Some)
            }
            ("GET", Some("telemetry"), None) if is_empty => self.run_telemetry(id).map(Some),
            ("GET", Some("reports"), None) if is_empty => self.run_reports(id).map(Some),
            ("GET", Some("compare"), None) => self.compare_runs(id, ctx.params).map(Some),
            ("GET", Some("activity"), None) => self.activity(Some(id), ctx.params).map(Some),
            ("GET", Some("evidence"), None) if is_empty => self.evidence(id).map(Some),
            ("GET", Some("logs"), Some("download")) => self.download_logs(id, ctx.params).map(Some),
            ("GET", Some("logs"), None) => self.logs(id, ctx.params).map(Some),
            ("GET", Some("artifacts"), None) if is_empty => {
                let run = self.state.runs.get(id).ok_or("run missing")?;
                crate::engine::api::json_response(
                    200,
                    serde_json::json!({"artifacts": run.artifacts}),
                )
                .map(Some)
            }
            ("GET", Some("artifacts"), Some(artifact_id)) if is_empty => {
                self.download(id, artifact_id).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn route_run_mutations(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
        id: &str,
        resource: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let is_empty = ctx.params.is_empty();
        match (ctx.method, resource, artifact) {
            ("POST", Some("rerun"), None) if is_empty => self.rerun(id, ctx.body, ctx.principal),
            ("POST", Some("reconcile"), None) => {
                if !is_empty {
                    return crate::engine::api::error(400, "query_invalid");
                }
                self.reconcile_run(id, ctx.body)
            }
            ("POST", Some("approve"), None) if is_empty => {
                self.approve_untrusted(id, ctx.body, ctx.principal)
            }
            ("POST", Some("telemetry"), None) if is_empty => self.upload_telemetry(id, ctx.body),
            ("POST", Some("cache"), Some(operation @ ("restore" | "publish"))) if is_empty => {
                if let Some(denied) = self.untrusted_cache_denied(id) {
                    return denied;
                }
                self.cache_request(
                    ctx.principal.role,
                    &ctx.principal.id,
                    id,
                    operation,
                    ctx.body,
                )
            }
            ("POST", Some("reports"), None) if is_empty => self.upload_report(id, ctx.body),
            ("POST", Some("control"), None) if is_empty => self.control(id, ctx.body),
            ("POST", Some("logs"), None) if is_empty => self.upload_log(id, ctx.body),
            ("POST", Some("artifacts"), None) if is_empty => self.upload(id, ctx.body),
            _ => crate::engine::api::error(404, "route_missing"),
        }
    }

    fn execution_binding_response(&self, id: &str) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let is_cancel_requested = run.events.iter().any(|event| {
            matches!(
                event,
                kiln_ci_core::domain::Event::CancellationRequested { attempt_id, .. }
                    if *attempt_id == run.plan.attempt_id
            )
        });
        let mut bound = crate::worker::ExecutionBinding {
            plan: run.plan.clone(),
            binding: run.dispatch_binding(),
            execution: run.observation.as_ref().map(|o| o.execution.clone()),
            phase: run.phase.clone(),
            outcome: run.outcome(),
            cancel_requested: is_cancel_requested,
            log_bounds: crate::worker::LogBounds {
                maximum_chunk_bytes: run.plan.bounds.max_log_read_bytes,
                maximum_total_bytes: run.plan.bounds.max_total_log_bytes,
                maximum_chunks: run.plan.bounds.max_log_references,
            },
            runbook: run.runbook.clone(),
        };
        bound.log_bounds.maximum_chunk_bytes =
            bound.maximum_upload_chunk_bytes(self.profile.bounds.max_request_bytes)?;
        crate::engine::api::json_response(200, bound)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_pre_refresh_for_route(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        if self.storage_failed
            || method != "POST"
            || body.len() > self.profile.bounds.max_request_bytes
            || principal.role == crate::engine::Role::Viewer
            || principal.id.is_empty()
            || principal.id.len() > 256
            || principal.label.is_empty()
            || principal.label.len() > 256
        {
            return Ok(None);
        }
        let Ok((path, params)) = crate::engine::api::query(target) else {
            return Ok(None);
        };
        if !params.is_empty() {
            return Ok(None);
        }
        let Some(rest) = path.strip_prefix("/api/runs/") else {
            return Ok(None);
        };
        let mut parts = rest.split('/');
        let Some(id) = parts.next() else {
            return Ok(None);
        };
        let resource = parts.next();
        let sub = parts.next();
        if parts.next().is_some()
            || !crate::profile::identifier(id)
            || id == "."
            || id == ".."
            || !self.state.runs.contains_key(id)
        {
            return Ok(None);
        }
        match (principal.role, resource, sub) {
            (crate::engine::Role::Worker, Some("logs"), None) => {
                self.plan_upload_log_refresh(id, body)
            }
            (crate::engine::Role::Worker, Some("artifacts"), None) => {
                self.plan_upload_artifact_refresh(id, body)
            }
            (
                crate::engine::Role::Worker,
                Some("cache"),
                Some(operation @ ("restore" | "publish")),
            ) => self.plan_cache_request_refresh(
                principal.role,
                &principal.id,
                id,
                operation,
                body,
            ),
            (crate::engine::Role::Operator, Some("reconcile"), None) => {
                self.plan_reconcile_refresh(id, body)
            }
            (crate::engine::Role::Operator, Some("control"), None) => {
                self.plan_control_refresh(id, body)
            }
            _ => Ok(None),
        }
    }

    fn plan_reconcile_refresh(
        &self,
        id: &str,
        body: &[u8],
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        if !body.is_empty() {
            let Ok(req) = serde_json::from_slice::<super::wire::ReconcileRequest>(body) else {
                return Ok(None);
            };
            if let Some(request_id) = req.request_id.as_deref()
                && !crate::profile::identifier(request_id)
            {
                return Ok(None);
            }
        }
        self.plan_refresh(id)
    }

    // r[impl kiln.web.run_supersession_and_reconcile]
    pub(crate) fn reconcile_run(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        if !body.is_empty() {
            let req: super::wire::ReconcileRequest = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(_) => return crate::engine::api::error(400, "reconcile_invalid"),
            };
            if let Some(request_id) = req.request_id.as_deref()
                && !crate::profile::identifier(request_id)
            {
                return crate::engine::api::error(400, "request_id_invalid");
            }
        }
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let was_waiting = run.waiting();
        let was_engine_owned = run.is_engine_owned_execution();
        let was_terminal = run.outcome().is_terminal();
        self.refresh_or_commit_pre_refresh(id)?;
        let view = self.state.runs.get(id).ok_or("run missing")?.view();
        let outcome = view.outcome;
        let phase = view.phase.clone();
        let error_code = view.error_code.clone();
        let is_still_unknown = outcome == kiln_ci_core::domain::Outcome::Unknown || phase == "unknown";
        let is_reconciled = !is_still_unknown && !was_waiting && !was_engine_owned;
        let note = reconcile_note(
            is_still_unknown,
            was_waiting,
            was_engine_owned,
            was_terminal,
            outcome.is_terminal(),
        );
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "run": view,
                "reconciled": is_reconciled,
                "still_unknown": is_still_unknown,
                "outcome": outcome,
                "phase": phase,
                "error_code": error_code,
                "note": note,
            }),
        )
    }
}
