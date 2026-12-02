fn map_source_error(code: String) -> (u16, &'static str) {
    let status = if code == "source_unavailable" {
        503
    } else {
        400
    };
    let static_code = match code.as_str() {
        "source_unavailable" => "source_unavailable",
        "source_reference_not_admitted" => "source_reference_not_admitted",
        "source_revision_invalid" => "source_revision_invalid",
        "source_revision_unreachable" => "source_revision_unreachable",
        _ => "source_unavailable",
    };
    (status, static_code)
}

fn resolve_batch_limits(
    runbook: &crate::runbooks::RunbookDefinition,
    req: &crate::runbooks::RunbookPreviewRequest,
) -> Result<(u16, u64), &'static str> {
    let max_concurrency = req.max_concurrency.unwrap_or_else(|| {
        runbook
            .fanout
            .as_ref()
            .map_or(1, |cfg| cfg.default_max_concurrency)
    });
    let max_concurrency_limit = runbook
        .fanout
        .as_ref()
        .map_or(kiln_core::implementation::MAX_FANOUT_CONCURRENCY, |cfg| {
            cfg.max_concurrency_limit
        });
    if max_concurrency == 0 || max_concurrency > max_concurrency_limit {
        return Err("fanout_concurrency_invalid");
    }
    let budget_cap = req.budget_cap.unwrap_or_else(|| {
        runbook
            .fanout
            .as_ref()
            .map_or(16, |cfg| cfg.default_budget_cap)
    });
    let max_budget_cap = runbook
        .fanout
        .as_ref()
        .map_or(kiln_core::implementation::MAX_FANOUT_BUDGET_UNITS, |cfg| {
            cfg.max_budget_cap
        });
    if budget_cap == 0 || budget_cap > max_budget_cap {
        return Err("fanout_budget_invalid");
    }
    Ok((max_concurrency, budget_cap))
}

fn build_batch_target(
    child: &kiln_core::implementation::FanoutChild,
    is_mutating: bool,
    live_claims: &[kiln_core::fleet::FleetClaim],
    now_ms: u64,
) -> crate::runbooks::RunbookPreviewTarget {
    let claim_conflict = if is_mutating && let Some(scope) = &child.write_scope {
        kiln_core::implementation::find_claim_overlap(scope, live_claims, now_ms)
            .map(|conflict| crate::engine::fanouts::conflict_summary(&conflict))
    } else {
        None
    };
    let write_scopes = child
        .write_scope
        .as_ref()
        .map_or_else(Vec::new, |s| vec![s.text()]);
    crate::runbooks::RunbookPreviewTarget {
        project_id: child.project_id.clone(),
        repository: child.repository.clone(),
        target: child.target.clone(),
        resolved_reference: child.resolved_reference.clone(),
        source_revision: child.source_revision.clone(),
        write_scopes,
        claim_conflict,
    }
}

impl crate::engine::Engine {
    fn live_claims_for_batch(
        &self,
        is_mutating: bool,
    ) -> Result<Result<&[kiln_core::fleet::FleetClaim], crate::engine::ApiResponse>, String> {
        if !is_mutating {
            return Ok(Ok(&[]));
        }
        match &self.fleet_claims {
            crate::engine::fanouts::FleetClaimsSnapshot::Unavailable => {
                crate::engine::api::error(503, "fleet_unavailable").map(Err)
            }
            crate::engine::fanouts::FleetClaimsSnapshot::Unconfigured => Ok(Ok(&[])),
            crate::engine::fanouts::FleetClaimsSnapshot::Available(claims) => {
                Ok(Ok(claims.as_slice()))
            }
        }
    }

    pub(super) fn preview_batch_targets(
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
        let (max_concurrency, budget_cap) = match resolve_batch_limits(runbook, req) {
            Ok(limits) => limits,
            Err(code) => return crate::engine::api::error(400, code).map(Err),
        };
        let (_selectors, children) = match crate::fanouts::expand_fanout_children(
            crate::fanouts::ExpandTargetRequest {
                runbook,
                service: &self.profile,
                enrolled: &self.state.enrolled,
                targets: &req.targets,
                target_globs: &req.target_globs,
                scope_path: req.scope_path.as_deref(),
            },
            |project, reference| {
                crate::engine::queue::resolve_source(project, reference, None)
                    .map_err(map_source_error)
            },
            super::binding::resolve_sha_target_source,
            super::binding::target_allows_reference,
        ) {
            Ok(expanded) => expanded,
            Err((status, code)) => return crate::engine::api::error(status, code).map(Err),
        };
        let is_mutating = runbook.mode == crate::runbooks::RunbookMode::Mutating;
        let live_claims = match self.live_claims_for_batch(is_mutating)? {
            Ok(claims) => claims,
            Err(response) => return Ok(Err(response)),
        };
        let preview_targets: Vec<crate::runbooks::RunbookPreviewTarget> = children
            .iter()
            .map(|child| build_batch_target(child, is_mutating, live_claims, now_ms))
            .collect();
        let estimated_units = u64::try_from(preview_targets.len())
            .map_err(|_| "fanout target count overflow".to_owned())?;
        let budget = crate::runbooks::RunbookPreviewBudget {
            max_concurrency,
            budget_cap,
            unit_cost: 1,
            estimated_units,
            within_budget: estimated_units <= budget_cap,
            max_runs_available,
        };
        Ok(Ok((preview_targets, budget)))
    }
}
