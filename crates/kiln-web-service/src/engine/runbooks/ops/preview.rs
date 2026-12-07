fn parse_request(
    runbook: &crate::runbooks::RunbookDefinition,
    body: &[u8],
) -> Result<
    Result<(crate::runbooks::RunbookPreviewRequest, bool), crate::engine::ApiResponse>,
    String,
> {
    let req: crate::runbooks::RunbookPreviewRequest = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return crate::engine::api::error(400, "request_invalid").map(Err),
    };
    let is_single_mode = req.target.is_some();
    let is_fanout_mode = !req.targets.is_empty() || !req.target_globs.is_empty();
    if is_single_mode == is_fanout_mode {
        return crate::engine::api::error(400, "request_invalid").map(Err);
    }
    if let Some(scope) = req.scope_path.as_deref()
        && (runbook.mode == crate::runbooks::RunbookMode::ReadOnly
            || !crate::runbooks::valid_write_scope_path(scope))
    {
        return crate::engine::api::error(400, "fanout_scope_invalid").map(Err);
    }
    Ok(Ok((req, is_single_mode)))
}

struct ResolvedTarget<'a> {
    target_rule: &'a crate::runbooks::RunbookTarget,
    project: crate::profile::ProjectProfile,
    resolved_reference: String,
    source: kiln_ci_core::source::SourceResolution,
}

impl crate::engine::Engine {
    fn resolve_single_target<'a>(
        &self,
        runbook: &'a crate::runbooks::RunbookDefinition,
        raw_target: &str,
    ) -> Result<Result<ResolvedTarget<'a>, crate::engine::ApiResponse>, String> {
        let (repo, raw_ref) = match crate::runbooks::parse_target(raw_target) {
            Ok(parsed) => parsed,
            Err(code) => return crate::engine::api::error(400, code).map(Err),
        };
        let Some(target_rule) = crate::runbooks::resolve_target_rule(runbook, repo) else {
            return crate::engine::api::error(400, "runbook_target_not_allowed").map(Err);
        };
        let Some(project) =
            crate::runbooks::match_project(&self.profile, &target_rule.project_id).cloned()
        else {
            return crate::engine::api::error(404, "project_not_allowlisted").map(Err);
        };
        if !self.state.enrolled.contains(&project.id) {
            return crate::engine::api::error(409, "project_not_enrolled").map(Err);
        }
        let (resolved_reference, source) =
            match super::binding::resolve_target_source(&project, target_rule, raw_ref)? {
                Ok(pair) => pair,
                Err(response) => return Ok(Err(response)),
            };
        Ok(Ok(ResolvedTarget {
            target_rule,
            project,
            resolved_reference,
            source,
        }))
    }

    fn preview_single_target(
        &self,
        runbook: &crate::runbooks::RunbookDefinition,
        req: &crate::runbooks::RunbookPreviewRequest,
        now_ms: u64,
        max_runs_available: usize,
    ) -> Result<
        Result<
            (
                Vec<crate::runbooks::RunbookPreviewTarget>,
                crate::runbooks::RunbookPreviewBudget,
            ),
            crate::engine::ApiResponse,
        >,
        String,
    > {
        let Some(raw_target) = req.target.as_deref() else {
            return crate::engine::api::error(400, "request_invalid").map(Err);
        };
        let resolved = match self.resolve_single_target(runbook, raw_target)? {
            Ok(resolved) => resolved,
            Err(response) => return Ok(Err(response)),
        };
        let single_scope = match super::guard::resolve_single_scopes(
            runbook,
            resolved.target_rule,
            &resolved.project,
            req.scope_path.as_deref(),
        )? {
            Ok(scope) => scope,
            Err(response) => return Ok(Err(response)),
        };
        let check = super::guard::SingleClaimCheck {
            runbook,
            target_rule: resolved.target_rule,
            project: &resolved.project,
            derived: single_scope.derived.as_ref(),
            now_ms,
        };
        let claim_conflict = match self.single_claim_conflict(&check)? {
            Ok(conflict) => conflict,
            Err(response) => return Ok(Err(response)),
        };
        let target = crate::runbooks::RunbookPreviewTarget {
            project_id: resolved.project.id,
            repository: resolved.target_rule.repository.clone(),
            target: raw_target.to_owned(),
            resolved_reference: resolved.resolved_reference,
            source_revision: resolved.source.exact_revision.native_id.as_str().to_owned(),
            write_scopes: single_scope.write_scopes,
            claim_conflict,
        };
        let budget = crate::runbooks::RunbookPreviewBudget {
            max_concurrency: 1,
            budget_cap: 1,
            unit_cost: 1,
            estimated_units: 1,
            within_budget: max_runs_available >= 1,
            max_runs_available,
        };
        Ok(Ok((vec![target], budget)))
    }

    fn load_preview_registry(
        &self,
        id: &str,
        principal: &crate::access::Principal,
    ) -> Result<
        Result<
            (
                crate::runbooks::RunbookRegistry,
                crate::runbooks::RunbookDefinition,
            ),
            crate::engine::ApiResponse,
        >,
        String,
    > {
        if !crate::runbooks::valid_runbook_id(id) {
            return crate::engine::api::error(400, "runbook_id_invalid").map(Err);
        }
        match principal.role {
            crate::engine::Role::Worker => {
                return crate::engine::api::error(403, "worker_scope").map(Err);
            }
            crate::engine::Role::Viewer => {
                return crate::engine::api::error(403, "operator_required").map(Err);
            }
            crate::engine::Role::Operator => {}
        }
        let registry = match self.current_runbooks() {
            Ok(Some(registry)) => registry,
            Ok(None) => return crate::engine::api::error(404, "runbook_not_found").map(Err),
            Err(_) => return crate::engine::api::error(503, "runbooks_unavailable").map(Err),
        };
        let Some(runbook) = registry.find(id).cloned() else {
            return crate::engine::api::error(404, "runbook_not_found").map(Err);
        };
        Ok(Ok((registry, runbook)))
    }

    pub(crate) fn preview_runbook(
        &self,
        id: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let (registry, runbook) = match self.load_preview_registry(id, principal)? {
            Ok(pair) => pair,
            Err(response) => return Ok(response),
        };
        let is_bundle_pin_verified = match self.verify_configured_runbook_bundle(&runbook)? {
            Ok(is_verified) => is_verified,
            Err(response) => return Ok(response),
        };
        let (req, is_single_mode) = match parse_request(&runbook, body)? {
            Ok(pair) => pair,
            Err(response) => return Ok(response),
        };
        let resolved_params = match crate::runbooks::resolve_params(&runbook.params, &req.params) {
            Ok(resolved) => resolved,
            Err(err) => return crate::engine::api::error(400, err.code),
        };
        let now_ms = crate::engine::host_time_ms()?;
        let (can_dispatch, dispatch_refusal) = match registry.permits(principal, &runbook, now_ms) {
            Ok(()) => (true, None),
            Err(code) => (false, Some(code)),
        };
        let max_runs_available = self
            .profile
            .bounds
            .max_runs
            .saturating_sub(self.state.runs.len());
        let outcome = if is_single_mode {
            self.preview_single_target(&runbook, &req, now_ms, max_runs_available)?
        } else {
            self.preview_batch_targets(&runbook, &req, now_ms, max_runs_available)?
        };
        let (targets, budget) = match outcome {
            Ok(pair) => pair,
            Err(response) => return Ok(response),
        };
        super::binding::preview_response(
            runbook,
            super::binding::PreviewResponseContext {
                can_dispatch,
                dispatch_refusal,
                is_bundle_pin_verified,
                resolved_params,
                targets,
                budget,
            },
        )
    }
}
