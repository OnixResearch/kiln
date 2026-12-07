impl crate::engine::Engine {
    pub(in crate::engine) fn control_fanout(
        &mut self,
        fanout_id: &str,
        action: &'static str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !crate::fanouts::valid_fanout_id(fanout_id) {
            return crate::engine::api::error(400, "fanout_id_invalid");
        }
        let Some(existing) = self.state.fanouts.get(fanout_id).cloned() else {
            return crate::engine::api::error(404, "fanout_not_found");
        };
        let runbook = match self.authorize_runbook_principal(&existing.runbook_id, principal)? {
            Ok(runbook) => runbook,
            Err(response) => return Ok(response),
        };
        let req: crate::fanouts::FanoutControlRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(_) => return crate::engine::api::error(400, "request_invalid"),
        };
        if !crate::profile::identifier(&req.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint = crate::engine::identity(&(
            "kiln.runbook-fanout-control.v1",
            fanout_id,
            action,
            &principal.id,
            &req,
        ))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
        }
        if action == "continue"
            && let Some(response) = verify_continue_preconditions(self, &runbook, &existing)?
        {
            return Ok(response);
        }
        self.apply_control_action(fanout_id, action, &req.request_id, fingerprint)
    }

    pub(in crate::engine) fn encode_fanout_control_response(
        &self,
        fanout_id: &str,
        action: &'static str,
        request_id: &str,
    ) -> Result<serde_json::Value, String> {
        let updated = self
            .state
            .fanouts
            .get(fanout_id)
            .ok_or_else(|| "fanout missing after control".to_owned())?;
        let response = crate::fanouts::FanoutControlResponse {
            schema: crate::fanouts::FANOUT_CONTROL_RESULT_SCHEMA,
            request_id: request_id.to_owned(),
            replayed: false,
            action,
            fanout_id: fanout_id.to_owned(),
            fanout: crate::fanouts::fanout_view(updated),
        };
        serde_json::to_value(response).map_err(|_| "fanout control encoding failed".to_owned())
    }

    fn apply_control_action(
        &mut self,
        fanout_id: &str,
        action: &'static str,
        request_id: &str,
        fingerprint: kiln_core::types::ContentId,
    ) -> Result<crate::engine::ApiResponse, String> {
        let now_ms = crate::engine::host_time_ms()?;
        let outcome = {
            let fanout = self
                .state
                .fanouts
                .get_mut(fanout_id)
                .ok_or_else(|| "fanout missing".to_owned())?;
            match action {
                "pause" => fanout.pause(now_ms),
                "continue" => fanout.continue_admission(now_ms),
                "cancel" => fanout.cancel(now_ms),
                _ => return crate::engine::api::error(400, "request_invalid"),
            }
        };
        if let Err(diag) = outcome {
            return crate::engine::api::error(409, &diag.code);
        }
        self.reserve_request(
            request_id.to_owned(),
            fingerprint,
            fanout_id.to_owned(),
            crate::engine::model::RequestKind::FanoutControl,
        )?;
        if action == "continue" {
            self.advance_fanouts()?;
            if self.defer_port_io {
                self.sync_fanouts()?;
                self.pending_finishes.push(
                    crate::engine::PendingRequestFinish::FanoutContinue {
                        request_id: request_id.to_owned(),
                        fanout_id: fanout_id.to_owned(),
                    },
                );
                let encoded =
                    self.encode_fanout_control_response(fanout_id, action, request_id)?;
                return crate::engine::api::json_response(200, encoded);
            }
            self.dispatch_queued()?;
        }
        self.sync_fanouts()?;

        let encoded = self.encode_fanout_control_response(fanout_id, action, request_id)?;
        self.finish_request(request_id, 200, encoded)
    }

    pub(in crate::engine) fn replay_fanout_fallback(
        &self,
        request_id: &str,
        kind: crate::engine::model::RequestKind,
        resource: &str,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        let Some(fanout) = self.state.fanouts.get(resource) else {
            return Ok(None);
        };
        let view = crate::fanouts::fanout_view(fanout);
        match kind {
            crate::engine::model::RequestKind::FanoutDispatch => {
                let status = if view.counts.pending > 0 || view.counts.active > 0 {
                    202
                } else {
                    201
                };
                let response = crate::fanouts::FanoutDispatchResponse {
                    schema: crate::fanouts::FANOUT_DISPATCH_RESULT_SCHEMA,
                    request_id: request_id.to_owned(),
                    replayed: true,
                    fanout_id: resource.to_owned(),
                    fanout: view,
                };
                crate::engine::api::json_response(status, response).map(Some)
            }
            crate::engine::model::RequestKind::FanoutControl => {
                let value = serde_json::to_value(crate::fanouts::FanoutControlResponse {
                    schema: crate::fanouts::FANOUT_CONTROL_RESULT_SCHEMA,
                    request_id: request_id.to_owned(),
                    replayed: true,
                    action: "control",
                    fanout_id: resource.to_owned(),
                    fanout: view,
                })
                .map_err(|_| "fanout control replay encoding failed".to_owned())?;
                crate::engine::api::json_response(
                    200,
                    crate::engine::runbooks::replay_response_with_flag(value),
                )
                .map(Some)
            }
            _ => Ok(None),
        }
    }
}

fn verify_continue_preconditions(
    engine: &crate::engine::Engine,
    runbook: &crate::runbooks::RunbookDefinition,
    existing: &kiln_core::implementation::FanOutRun,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if let Err(response) = engine.verify_configured_runbook_bundle(runbook)? {
        return Ok(Some(response));
    }
    if let Some(response) = verify_runbook_definition_matches(runbook, existing)? {
        return Ok(Some(response));
    }
    for child in existing
        .children
        .iter()
        .filter(|child| child.status == kiln_core::implementation::FanoutChildStatus::Pending)
    {
        if let Some(response) = verify_pending_child_allowed(engine, runbook, existing, child)? {
            return Ok(Some(response));
        }
    }
    if existing.mode == kiln_core::implementation::FanoutMode::Mutating
        && matches!(engine.fleet_claims, super::FleetClaimsSnapshot::Unavailable)
    {
        return crate::engine::api::error(503, "fleet_unavailable").map(Some);
    }
    Ok(None)
}

fn verify_runbook_definition_matches(
    runbook: &crate::runbooks::RunbookDefinition,
    existing: &kiln_core::implementation::FanOutRun,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if runbook
        .fanout
        .as_ref()
        .is_some_and(|config| !config.enabled)
    {
        return crate::engine::api::error(409, "fanout_disabled").map(Some);
    }
    if crate::fanouts::fanout_mode(runbook.mode) != existing.mode {
        return crate::engine::api::error(409, "runbook_mode_changed").map(Some);
    }
    let has_bundle_drift = runbook.lattice.bundle_id != existing.lattice_bundle_id
        || runbook.lattice.bundle_identity != existing.lattice_bundle_identity
        || runbook.lattice.workflow_name != existing.lattice_workflow_name
        || runbook.lattice.workflow_revision != existing.lattice_workflow_revision;
    if has_bundle_drift {
        return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
    }
    let Ok(resolved) = crate::runbooks::resolve_params(&runbook.params, &existing.params) else {
        return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
    };
    if resolved.identity != existing.params_identity
        || resolved.env_bindings != existing.env_bindings
    {
        return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
    }
    Ok(None)
}

fn verify_pending_child_allowed(
    engine: &crate::engine::Engine,
    runbook: &crate::runbooks::RunbookDefinition,
    existing: &kiln_core::implementation::FanOutRun,
    child: &kiln_core::implementation::FanoutChild,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    let Some(target_rule) = runbook.allowed_targets.iter().find(|rule| {
        rule.project_id == child.project_id
            && rule.repository.eq_ignore_ascii_case(&child.repository)
    }) else {
        return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
    };
    if let Some(response) = verify_child_reference(engine, target_rule, child)? {
        return Ok(Some(response));
    }
    verify_child_write_scope(runbook, existing, child)
}

fn verify_child_reference(
    engine: &crate::engine::Engine,
    target_rule: &crate::runbooks::RunbookTarget,
    child: &kiln_core::implementation::FanoutChild,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if !crate::runbooks::is_hex40(&child.resolved_reference) {
        if crate::engine::runbooks::target_allows_reference(target_rule, &child.resolved_reference)
            .is_none()
        {
            return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
        }
        return Ok(None);
    }
    if !target_rule.allow_commit_sha {
        return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
    }
    let Some(project) = crate::runbooks::match_project(&engine.profile, &child.project_id) else {
        return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
    };
    match crate::engine::runbooks::resolve_sha_target_source(
        project,
        target_rule,
        &child.resolved_reference,
    ) {
        Ok(_) => Ok(None),
        Err((503, code)) => crate::engine::api::error(503, code).map(Some),
        Err((_, _)) => crate::engine::api::error(409, "runbook_target_not_allowed").map(Some),
    }
}

fn verify_child_write_scope(
    runbook: &crate::runbooks::RunbookDefinition,
    existing: &kiln_core::implementation::FanOutRun,
    child: &kiln_core::implementation::FanoutChild,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if existing.mode != kiln_core::implementation::FanoutMode::Mutating {
        return Ok(None);
    }
    let Some(cfg) = &runbook.fanout else {
        return Ok(None);
    };
    if cfg.write_scopes.is_empty() {
        return Ok(None);
    }
    let Some(scope) = &child.write_scope else {
        return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
    };
    let is_still_allowed = cfg.write_scopes.iter().any(|declared| {
        kiln_core::fleet::parse_scope(&child.repository, declared)
            .is_ok_and(|declared_scope| kiln_core::fleet::contains_scope(&declared_scope, scope))
    });
    if !is_still_allowed {
        return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
    }
    Ok(None)
}
