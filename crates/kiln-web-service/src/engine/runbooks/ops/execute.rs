fn parse_dispatch_request(
    body: &[u8],
) -> Result<Result<crate::runbooks::DispatchRunbookRequest, crate::engine::ApiResponse>, String> {
    let req: crate::runbooks::DispatchRunbookRequest = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return crate::engine::api::error(400, "request_invalid").map(Err),
    };
    if !crate::profile::identifier(&req.request_id) {
        return crate::engine::api::error(400, "request_id_invalid").map(Err);
    }
    Ok(Ok(req))
}

fn build_binding(
    runbook: &crate::runbooks::RunbookDefinition,
    target: &str,
    source: &kiln_ci_core::source::SourceResolution,
    resolved_params: crate::runbooks::ResolvedParams,
) -> crate::runbooks::RunbookRunBinding {
    let mut source_env = std::collections::BTreeMap::new();
    source_env.insert("LATTICE_SOURCE_PROVIDER".to_owned(), "git".to_owned());
    source_env.insert(
        "LATTICE_SOURCE_REPOSITORY".to_owned(),
        source.repository.native_id.as_str().to_owned(),
    );
    source_env.insert(
        "LATTICE_SOURCE_REVISION".to_owned(),
        source.exact_revision.native_id.as_str().to_owned(),
    );
    crate::runbooks::RunbookRunBinding {
        runbook_id: runbook.id.clone(),
        mode: runbook.mode,
        approval_gate: runbook.approval_gate,
        target: target.to_owned(),
        lattice_bundle_id: runbook.lattice.bundle_id.clone(),
        lattice_bundle_identity: runbook.lattice.bundle_identity.clone(),
        lattice_workflow_name: runbook.lattice.workflow_name.clone(),
        lattice_workflow_revision: runbook.lattice.workflow_revision.clone(),
        params_identity: resolved_params.identity,
        params: resolved_params.values,
        env_bindings: resolved_params.env_bindings,
        source_env,
    }
}

impl crate::engine::Engine {
    fn resolve_dispatch_target(
        &self,
        runbook: &crate::runbooks::RunbookDefinition,
        target: &str,
    ) -> Result<
        Result<
            (
                crate::profile::ProjectProfile,
                kiln_ci_core::source::SourceResolution,
            ),
            crate::engine::ApiResponse,
        >,
        String,
    > {
        let (repo, raw_ref) = match crate::runbooks::parse_target(target) {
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
        match super::binding::resolve_target_source(&project, target_rule, raw_ref)? {
            Ok((_, source)) => Ok(Ok((project, source))),
            Err(response) => Ok(Err(response)),
        }
    }

    pub(crate) fn dispatch_runbook(
        &mut self,
        id: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !crate::runbooks::valid_runbook_id(id) {
            return crate::engine::api::error(400, "runbook_id_invalid");
        }
        let runbook = match self.authorize_runbook_principal(id, principal)? {
            Ok(runbook) => runbook,
            Err(response) => return Ok(response),
        };
        if let Err(response) = self.verify_configured_runbook_bundle(&runbook)? {
            return Ok(response);
        }
        let req = match parse_dispatch_request(body)? {
            Ok(req) => req,
            Err(response) => return Ok(response),
        };
        let fingerprint =
            crate::engine::identity(&("kiln.runbook-dispatch.v1", id, &principal.id, &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        let (project, source) = match self.resolve_dispatch_target(&runbook, &req.target)? {
            Ok(pair) => pair,
            Err(response) => return Ok(response),
        };
        let resolved_params = match crate::runbooks::resolve_params(&runbook.params, &req.params) {
            Ok(resolved) => resolved,
            Err(err) => return crate::engine::api::error(400, err.code),
        };
        let binding = build_binding(&runbook, &req.target, &source, resolved_params);
        let request_id = req.request_id.clone();
        let affected = crate::monorepo::manual_affected(&project)?;
        self.enqueue_inner(
            crate::engine::queue::RunSubmission {
                project: &project,
                request_id: &request_id,
                fingerprint,
                candidate: crate::engine::queue::CandidateSource {
                    resolution: source,
                    dirty_snapshot: None,
                },
                parent: None,
                selected: Vec::new(),
                affected,
                requested_reference: Some(binding.target.clone()),
                requested_pull_request: None,
                requested_trigger: None,
                auto_retry: None,
                runbook: Some(binding),
                request_kind: crate::engine::model::RequestKind::RunbookDispatch,
            },
            |run| {
                let Some(rb) = run.runbook.as_ref() else {
                    return Err("runbook binding missing".into());
                };
                serde_json::to_value(super::binding::dispatch_response(
                    &request_id,
                    false,
                    run,
                    rb,
                ))
                .map_err(|_| "runbook dispatch encoding failed".into())
            },
        )
    }
}
