struct RunBuildInput<'a> {
    fanout_id: String,
    ordinal: u64,
    runbook: &'a crate::runbooks::RunbookDefinition,
    principal_id: &'a str,
    request_id: &'a str,
    selectors: Vec<String>,
    limits: super::support::DispatchLimits,
    resolved_params: crate::runbooks::ResolvedParams,
    children: Vec<kiln_core::implementation::FanoutChild>,
    now_ms: u64,
}

impl crate::engine::Engine {
    pub(in crate::engine) fn dispatch_fanout(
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
        let req: crate::fanouts::FanoutDispatchRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(_) => return crate::engine::api::error(400, "request_invalid"),
        };
        if !crate::profile::identifier(&req.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint =
            crate::engine::identity(&("kiln.runbook-fanout.v1", id, &principal.id, &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        if let Some(response) = check_dispatch_capacity(self)? {
            return Ok(response);
        }
        self.admit_dispatch_request(&runbook, req, principal, fingerprint)
    }

    fn admit_dispatch_request(
        &mut self,
        runbook: &crate::runbooks::RunbookDefinition,
        req: crate::fanouts::FanoutDispatchRequest,
        principal: &crate::access::Principal,
        fingerprint: kiln_core::types::ContentId,
    ) -> Result<crate::engine::ApiResponse, String> {
        let limits = match super::support::resolve_limits(runbook, &req)? {
            Ok(parsed) => parsed,
            Err(response) => return Ok(response),
        };
        let resolved_params = match crate::runbooks::resolve_params(&runbook.params, &req.params) {
            Ok(resolved) => resolved,
            Err(err) => return crate::engine::api::error(400, err.code),
        };
        let (selectors, mut children) = match expand_targets(self, runbook, &req) {
            Ok(expanded) => expanded,
            Err((status, code)) => return crate::engine::api::error(status, code),
        };
        let now_ms = crate::engine::host_time_ms()?;
        if runbook.mode == crate::runbooks::RunbookMode::Mutating
            && let Some(response) = apply_mutating_claims(
                &self.fleet_claims,
                &mut children,
                limits.claim_policy,
                now_ms,
            )?
        {
            return Ok(response);
        }
        let fanout_id = super::support::derive_run_id(
            &self.profile.service_id,
            &runbook.id,
            &principal.id,
            &req.request_id,
            &selectors,
        )?;
        let ordinal = self
            .state
            .version
            .checked_add(1)
            .ok_or_else(|| "fanout ordinal overflow".to_owned())?;
        let fanout = build_run(RunBuildInput {
            fanout_id: fanout_id.clone(),
            ordinal,
            runbook,
            principal_id: &principal.id,
            request_id: &req.request_id,
            selectors,
            limits,
            resolved_params,
            children,
            now_ms,
        })?;
        self.persist_and_finish_dispatch(fanout_id, fanout, &req.request_id, fingerprint)
    }

    pub(in crate::engine) fn encode_fanout_dispatch_response(
        &self,
        fanout_id: &str,
        request_id: &str,
    ) -> Result<(u16, serde_json::Value), String> {
        let stored = self
            .state
            .fanouts
            .get(fanout_id)
            .ok_or_else(|| "fanout missing after admission".to_owned())?;
        let view = crate::fanouts::fanout_view(stored);
        let status = if view.counts.pending > 0 || view.counts.active > 0 {
            202
        } else {
            201
        };
        let response = crate::fanouts::FanoutDispatchResponse {
            schema: crate::fanouts::FANOUT_DISPATCH_RESULT_SCHEMA,
            request_id: request_id.to_owned(),
            replayed: false,
            fanout_id: fanout_id.to_owned(),
            fanout: view,
        };
        let encoded = serde_json::to_value(response)
            .map_err(|_| "fanout dispatch encoding failed".to_owned())?;
        Ok((status, encoded))
    }

    fn persist_and_finish_dispatch(
        &mut self,
        fanout_id: String,
        fanout: kiln_core::implementation::FanOutRun,
        request_id: &str,
        fingerprint: kiln_core::types::ContentId,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.state.fanouts.insert(fanout_id.clone(), fanout);
        self.reserve_request(
            request_id.to_owned(),
            fingerprint,
            fanout_id.clone(),
            crate::engine::model::RequestKind::FanoutDispatch,
        )?;
        self.advance_fanouts()?;
        if self.defer_port_io {
            self.sync_fanouts()?;
            self.pending_finishes
                .push(crate::engine::PendingRequestFinish::FanoutDispatch {
                    request_id: request_id.to_owned(),
                    fanout_id: fanout_id.clone(),
                });
            let (status, encoded) = self.encode_fanout_dispatch_response(&fanout_id, request_id)?;
            return crate::engine::api::json_response(status, encoded);
        }
        self.dispatch_queued()?;
        self.sync_fanouts()?;

        let (status, encoded) = self.encode_fanout_dispatch_response(&fanout_id, request_id)?;
        self.finish_request(request_id, status, encoded)
    }
}

fn check_dispatch_capacity(
    engine: &crate::engine::Engine,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if engine.state.requests.len() >= engine.profile.bounds.max_requests {
        return crate::engine::api::error(409, "request_retention").map(Some);
    }
    if engine.state.fanouts.len() >= kiln_core::implementation::MAX_FANOUT_RUNS {
        return crate::engine::api::error(409, "fanout_retention").map(Some);
    }
    Ok(None)
}

type ExpandedTargets = (Vec<String>, Vec<kiln_core::implementation::FanoutChild>);

fn expand_targets(
    engine: &crate::engine::Engine,
    runbook: &crate::runbooks::RunbookDefinition,
    req: &crate::fanouts::FanoutDispatchRequest,
) -> Result<ExpandedTargets, (u16, &'static str)> {
    crate::fanouts::expand_fanout_children(
        crate::fanouts::ExpandTargetRequest {
            runbook,
            service: &engine.profile,
            enrolled: &engine.state.enrolled,
            targets: &req.targets,
            target_globs: &req.target_globs,
            scope_path: req.scope_path.as_deref(),
        },
        super::support::resolve_source_for_target,
        crate::engine::runbooks::resolve_sha_target_source,
        crate::engine::runbooks::target_allows_reference,
    )
}

fn apply_mutating_claims(
    fleet_claims: &super::FleetClaimsSnapshot,
    children: &mut [kiln_core::implementation::FanoutChild],
    claim_policy: kiln_core::implementation::FanoutClaimPolicy,
    now_ms: u64,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    let live_claims = match fleet_claims {
        super::FleetClaimsSnapshot::Unavailable => {
            return crate::engine::api::error(503, "fleet_unavailable").map(Some);
        }
        super::FleetClaimsSnapshot::Unconfigured => &[][..],
        super::FleetClaimsSnapshot::Available(claims) => claims.as_slice(),
    };
    for child in children {
        let Some(scope) = &child.write_scope else {
            continue;
        };
        let Some(conflict) =
            kiln_core::implementation::find_claim_overlap(scope, live_claims, now_ms)
        else {
            continue;
        };
        match claim_policy {
            kiln_core::implementation::FanoutClaimPolicy::Refuse => {
                return crate::engine::api::json_response(
                    409,
                    serde_json::json!({
                        "code": "fleet_claim_conflict",
                        "message": format!(
                            "Target {} write scope {} conflicts with active fleet claim {}",
                            child.target,
                            scope.text(),
                            super::conflict_summary(&conflict),
                        ),
                    }),
                )
                .map(Some);
            }
            kiln_core::implementation::FanoutClaimPolicy::Skip => {
                child.status = kiln_core::implementation::FanoutChildStatus::Skipped;
                child.reason = Some(format!(
                    "fleet_claim_conflict:{}",
                    super::conflict_scope(&conflict)
                ));
            }
            kiln_core::implementation::FanoutClaimPolicy::Serialize => {}
        }
    }
    Ok(None)
}

fn build_run(input: RunBuildInput<'_>) -> Result<kiln_core::implementation::FanOutRun, String> {
    let params_json: std::collections::BTreeMap<String, serde_json::Value> = input
        .resolved_params
        .values
        .iter()
        .map(|(key, value)| (key.clone(), serde_json::json!(value)))
        .collect();
    let mut fanout = kiln_core::implementation::FanOutRun {
        schema: kiln_core::implementation::FANOUT_RUN_SCHEMA.to_owned(),
        id: input.fanout_id,
        ordinal: input.ordinal,
        runbook_id: input.runbook.id.clone(),
        mode: crate::fanouts::fanout_mode(input.runbook.mode),
        principal_id: input.principal_id.to_owned(),
        request_id: input.request_id.to_owned(),
        target_selectors: input.selectors,
        max_concurrency: input.limits.max_concurrency,
        budget: input.limits.budget,
        claim_policy: input.limits.claim_policy,
        admission: kiln_core::implementation::FanoutAdmissionState::Open,
        phase: kiln_core::implementation::FanoutPhase::Active,
        stop_reason: None,
        lattice_bundle_id: input.runbook.lattice.bundle_id.clone(),
        lattice_bundle_identity: input.runbook.lattice.bundle_identity.clone(),
        lattice_workflow_name: input.runbook.lattice.workflow_name.clone(),
        lattice_workflow_revision: input.runbook.lattice.workflow_revision.clone(),
        params_identity: input.resolved_params.identity,
        params: params_json,
        env_bindings: input.resolved_params.env_bindings,
        children: input.children,
        created_at_ms: input.now_ms,
        updated_at_ms: input.now_ms,
        completed_at_ms: None,
    };
    fanout.recompute_phase(input.now_ms);
    fanout
        .validate()
        .map_err(|diag| format!("fanout state invalid: {}", diag.code))?;
    Ok(fanout)
}
