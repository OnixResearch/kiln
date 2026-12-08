type RunRoute<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

fn parse_run_route(path: &str) -> Option<RunRoute<'_>> {
    let rest = path.strip_prefix("/api/runs/")?;
    let mut parts = rest.split('/');
    let id = parts.next()?;
    let resource = parts.next();
    let artifact = parts.next();
    if id.is_empty() || parts.next().is_some() {
        None
    } else {
        Some((id, resource, artifact))
    }
}

fn check_worker_gate(
    ctx: &super::wire::RequestCtx<'_>,
    run_route: Option<RunRoute<'_>>,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    let role = ctx.principal.role;
    // A worker may look up one exact revision (`project_id` + `source_revision`) or
    // discover its project's runs (`project_id` alone). The role filter in
    // `matches_run_spec` restricts either to active, non-terminal runs; no other
    // query parameter (paging, search, outcome) is admitted for workers.
    let is_worker_lookup = ctx.method == "GET"
        && ctx.path == "/api/runs"
        && ctx.params.contains_key("project_id")
        && match ctx.params.len() {
            1 => true,
            2 => ctx.params.contains_key("source_revision"),
            _ => false,
        };
    let is_execution_binding = matches!(run_route, Some((_, Some("execution-binding"), None)));
    if is_execution_binding {
        if !matches!(
            role,
            crate::engine::Role::Worker | crate::engine::Role::Operator
        ) {
            return crate::engine::api::error(403, "execution_binding_scope").map(Some);
        }
        if ctx.method != "GET" || !ctx.params.is_empty() {
            return crate::engine::api::error(400, "request_invalid").map(Some);
        }
    }
    let is_worker_upload = ctx.method == "POST"
        && matches!(
            run_route,
            Some(
                (
                    _,
                    Some("artifacts" | "logs" | "reports" | "telemetry"),
                    None
                ) | (_, Some("cache"), Some("restore" | "publish"))
            )
        );
    // r[impl kiln.web.authentication]
    if role == crate::engine::Role::Worker
        && !is_worker_lookup
        && !is_execution_binding
        && !is_worker_upload
    {
        return crate::engine::api::error(403, "worker_scope").map(Some);
    }
    if role != crate::engine::Role::Worker && is_worker_upload {
        return crate::engine::api::error(403, "worker_only").map(Some);
    }
    Ok(None)
}

fn single_segment<'a>(path: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    let seg = path.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if !seg.is_empty() && !seg.contains('/') {
        Some(seg)
    } else {
        None
    }
}

impl crate::engine::Engine {
    pub(crate) fn route_with_work(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        principal: &crate::access::Principal,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<crate::engine::ApiResponse, String> {
        let role = principal.role;
        if body.len() > self.profile.bounds.max_request_bytes {
            return crate::engine::api::error(400, "request_bound");
        }
        let (path, params) = match crate::engine::api::query(target) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "query_invalid"),
        };
        if let Some(response) = self.snapshot_route(method, target, body, role)? {
            return Ok(response);
        }
        if path == "/api/workers/heartbeat" {
            if method != "POST" || !params.is_empty() {
                return crate::engine::api::error(400, "request_invalid");
            }
            return self.worker_heartbeat(principal, body, crate::engine::host_time_ms()?);
        }
        let ctx = super::wire::RequestCtx {
            method,
            path,
            params: &params,
            body,
            principal,
        };
        let run_route = parse_run_route(path);
        if let Some(response) = check_worker_gate(&ctx, run_route)? {
            return Ok(response);
        }
        if method == "GET" && !body.is_empty() {
            return crate::engine::api::error(400, "unexpected_body");
        }
        if path == "/api/automation" {
            return self.automation_route(method, target, body, role);
        }
        if let Some(response) = self.route_runbooks(&ctx, impl_work)? {
            return Ok(response);
        }
        self.route_core(&ctx, run_route)
    }

    fn route_core(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
        run_route: Option<RunRoute<'_>>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if ctx.method == "GET"
            && let Some(response) = self.dashboard_route(ctx.path, ctx.params)?
        {
            return Ok(response);
        }
        if ctx.method == "POST" && ctx.path == "/api/runs" && ctx.params.is_empty() {
            return self.start_run(ctx.body);
        }
        if ctx.path == "/api/projects" && ctx.params.is_empty() {
            if ctx.method == "GET" {
                return self.route_list_projects();
            }
            if ctx.method == "POST" {
                return self.route_enroll_project(ctx);
            }
        }
        if ctx.method == "GET" && ctx.path == "/api/runs" {
            return self.cached_run_list(ctx.params, ctx.principal.role);
        }
        if ctx.method == "GET" && ctx.path == "/api/live" {
            return self.route_live(ctx.params);
        }
        if let Some(parts) = run_route {
            return self.route_run(ctx, parts);
        }
        crate::engine::api::error(404, "route_missing")
    }

    fn route_runbooks(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        if ctx.method == "GET" {
            return self.route_runbooks_get(ctx, impl_work);
        }
        if ctx.method == "POST" && ctx.params.is_empty() {
            return self.route_runbooks_post(ctx);
        }
        Ok(None)
    }

    fn route_runbooks_get(
        &self,
        ctx: &super::wire::RequestCtx<'_>,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        if ctx.path == "/api/runbooks" && ctx.params.is_empty() {
            return self.list_runbooks(ctx.principal).map(Some);
        }
        if ctx.path == "/api/runbooks/dispatches" {
            return self
                .list_runbook_dispatches(ctx.params, impl_work)
                .map(Some);
        }
        if let Some(run_id) = single_segment(ctx.path, "/api/runbooks/dispatches/", "/rollup") {
            return self
                .get_dispatch_rollup(run_id, ctx.params, impl_work)
                .map(Some);
        }
        if ctx.path == "/api/runbooks/fanouts" {
            return self.list_fanouts(ctx.params).map(Some);
        }
        if let Some(fanout_id) = single_segment(ctx.path, "/api/runbooks/fanouts/", "/rollup") {
            return self
                .get_fanout_rollup(fanout_id, ctx.params, impl_work)
                .map(Some);
        }
        if ctx.params.is_empty()
            && let Some(fanout_id) = single_segment(ctx.path, "/api/runbooks/fanouts/", "")
        {
            return self.get_fanout(fanout_id).map(Some);
        }
        Ok(None)
    }

    fn route_runbooks_post(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        if let Some(rest) = ctx.path.strip_prefix("/api/runbooks/fanouts/")
            && let Some((fanout_id, raw_action)) = rest.split_once('/')
            && !fanout_id.is_empty()
            && !fanout_id.contains('/')
            && let Some(action) = match raw_action {
                "pause" => Some("pause"),
                "continue" => Some("continue"),
                "cancel" => Some("cancel"),
                _ => None,
            }
        {
            return self
                .control_fanout(fanout_id, action, ctx.body, ctx.principal)
                .map(Some);
        }
        if let Some(runbook_id) = single_segment(ctx.path, "/api/runbooks/", "/preview") {
            return self
                .preview_runbook(runbook_id, ctx.body, ctx.principal)
                .map(Some);
        }
        if let Some(runbook_id) = single_segment(ctx.path, "/api/runbooks/", "/fanout") {
            return self
                .dispatch_fanout(runbook_id, ctx.body, ctx.principal)
                .map(Some);
        }
        if let Some(runbook_id) = single_segment(ctx.path, "/api/runbooks/", "/dispatch") {
            return self
                .dispatch_runbook(runbook_id, ctx.body, ctx.principal)
                .map(Some);
        }
        Ok(None)
    }
}
