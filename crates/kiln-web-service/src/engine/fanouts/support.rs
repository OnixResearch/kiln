pub(super) struct DispatchLimits {
    pub(super) max_concurrency: u16,
    pub(super) budget: kiln_core::implementation::FanoutBudget,
    pub(super) claim_policy: kiln_core::implementation::FanoutClaimPolicy,
}

pub(super) fn resolve_limits(
    runbook: &crate::runbooks::RunbookDefinition,
    req: &crate::fanouts::FanoutDispatchRequest,
) -> Result<Result<DispatchLimits, crate::engine::ApiResponse>, String> {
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
        return crate::engine::api::error(400, "fanout_concurrency_invalid").map(Err);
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
        return crate::engine::api::error(400, "fanout_budget_invalid").map(Err);
    }
    let budget = match kiln_core::implementation::FanoutBudget::new(budget_cap, 1) {
        Ok(parsed) => parsed,
        Err(_) => return crate::engine::api::error(400, "fanout_budget_invalid").map(Err),
    };
    let claim_policy = req
        .claim_policy
        .unwrap_or(kiln_core::implementation::FanoutClaimPolicy::Refuse);
    Ok(Ok(DispatchLimits {
        max_concurrency,
        budget,
        claim_policy,
    }))
}

pub(super) fn resolve_source_for_target(
    project: &crate::profile::ProjectProfile,
    reference: &str,
) -> Result<kiln_core::source::SourceResolution, (u16, &'static str)> {
    crate::engine::queue::resolve_source(project, reference, None).map_err(|code| {
        let status = if code == "source_unavailable" {
            503
        } else {
            400
        };
        let static_code = match code.as_str() {
            "source_reference_not_admitted" => "source_reference_not_admitted",
            "source_revision_invalid" => "source_revision_invalid",
            "source_revision_unreachable" => "source_revision_unreachable",
            _ => "source_unavailable",
        };
        (status, static_code)
    })
}

pub(super) fn derive_run_id(
    service_id: &str,
    runbook_id: &str,
    principal_id: &str,
    request_id: &str,
    selectors: &[String],
) -> Result<String, String> {
    let hash = crate::engine::identity(&(
        kiln_core::implementation::FANOUT_RUN_SCHEMA,
        service_id,
        runbook_id,
        principal_id,
        request_id,
        selectors,
    ))?;
    Ok(format!("rb-fanout-{}", hash.as_str()))
}

pub(super) fn extract_active_write_scope(
    engine: &crate::engine::Engine,
    run: &crate::engine::model::RunRecord,
) -> Option<kiln_core::fleet::FleetScope> {
    if run.is_engine_owned_execution() || run.outcome() != kiln_core::domain::Outcome::Pending {
        return None;
    }
    if let Some(fanout_id) = &run.fanout_run_id {
        return engine
            .state
            .fanouts
            .get(fanout_id)
            .and_then(|fanout| {
                fanout
                    .children
                    .iter()
                    .find(|child| child.run_id.as_deref() == Some(run.id.as_str()))
            })
            .and_then(|child| child.write_scope.clone());
    }
    let rb = run.runbook.as_ref()?;
    if rb.mode != crate::runbooks::RunbookMode::Mutating {
        return None;
    }
    let project = engine
        .profile
        .projects
        .iter()
        .find(|item| item.id == run.project_id)?;
    let repo = run.source.repository.native_id.as_str();
    if !repo.contains('/') {
        return None;
    }
    let root = project
        .scope
        .as_ref()
        .map_or(".", |scope| scope.root.as_str());
    kiln_core::fleet::parse_scope(repo, root).ok()
}

pub(super) fn build_child_binding(
    fanout: &kiln_core::implementation::FanOutRun,
    child: &kiln_core::implementation::FanoutChild,
    approval_gate: crate::runbooks::ApprovalGate,
) -> crate::runbooks::RunbookRunBinding {
    let source_env = std::collections::BTreeMap::from([
        ("LATTICE_SOURCE_PROVIDER".to_owned(), "git".to_owned()),
        (
            "LATTICE_SOURCE_REPOSITORY".to_owned(),
            child.source.repository.native_id.as_str().to_owned(),
        ),
        (
            "LATTICE_SOURCE_REVISION".to_owned(),
            child.source_revision.clone(),
        ),
    ]);
    let params = fanout
        .params
        .iter()
        .filter_map(|(key, value)| {
            serde_json::from_value::<crate::runbooks::ParamValue>(value.clone())
                .ok()
                .map(|param_value| (key.clone(), param_value))
        })
        .collect();
    crate::runbooks::RunbookRunBinding {
        runbook_id: fanout.runbook_id.clone(),
        mode: match fanout.mode {
            kiln_core::implementation::FanoutMode::ReadOnly => {
                crate::runbooks::RunbookMode::ReadOnly
            }
            kiln_core::implementation::FanoutMode::Mutating => {
                crate::runbooks::RunbookMode::Mutating
            }
        },
        approval_gate,
        target: child.target.clone(),
        lattice_bundle_id: fanout.lattice_bundle_id.clone(),
        lattice_bundle_identity: fanout.lattice_bundle_identity.clone(),
        lattice_workflow_name: fanout.lattice_workflow_name.clone(),
        lattice_workflow_revision: fanout.lattice_workflow_revision.clone(),
        params_identity: fanout.params_identity.clone(),
        params,
        env_bindings: fanout.env_bindings.clone(),
        source_env,
    }
}
