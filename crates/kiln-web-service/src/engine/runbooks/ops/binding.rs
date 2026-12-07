pub(super) struct PreviewResponseContext {
    pub(super) can_dispatch: bool,
    pub(super) dispatch_refusal: Option<&'static str>,
    pub(super) is_bundle_pin_verified: bool,
    pub(super) resolved_params: crate::runbooks::ResolvedParams,
    pub(super) targets: Vec<crate::runbooks::RunbookPreviewTarget>,
    pub(super) budget: crate::runbooks::RunbookPreviewBudget,
}

pub(crate) fn dispatch_response(
    request_id: &str,
    is_replayed: bool,
    run: &crate::engine::model::RunRecord,
    rb: &crate::runbooks::RunbookRunBinding,
) -> crate::runbooks::RunbookDispatchResponse {
    crate::runbooks::RunbookDispatchResponse {
        schema: crate::runbooks::RUNBOOK_DISPATCH_RESULT_SCHEMA,
        request_id: request_id.to_owned(),
        replayed: is_replayed,
        runbook_id: rb.runbook_id.clone(),
        mode: rb.mode,
        approval_gate: rb.approval_gate,
        target: rb.target.clone(),
        project_id: run.project_id.clone(),
        source_revision: run.source.exact_revision.native_id.as_str().to_owned(),
        lattice_bundle_id: rb.lattice_bundle_id.clone(),
        lattice_bundle_identity: rb.lattice_bundle_identity.clone(),
        lattice_workflow_name: rb.lattice_workflow_name.clone(),
        lattice_workflow_revision: rb.lattice_workflow_revision.clone(),
        params_identity: rb.params_identity.clone(),
        params: rb.params.clone(),
        env_bindings: rb.env_bindings.clone(),
        source_env: rb.source_env.clone(),
        run_id: run.id.clone(),
        run: run.view(),
    }
}

pub(crate) fn replay_response_with_flag(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(object) = value.as_object_mut() {
        object.insert("replayed".into(), serde_json::json!(true));
    }
    value
}

pub(crate) fn target_allows_reference(
    target_rule: &crate::runbooks::RunbookTarget,
    raw_ref: &str,
) -> Option<String> {
    target_rule
        .references
        .iter()
        .find(|r| r.as_str() == raw_ref)
        .cloned()
        .or_else(|| {
            (!raw_ref.starts_with("refs/"))
                .then(|| format!("refs/heads/{raw_ref}"))
                .filter(|candidate| target_rule.references.iter().any(|r| r == candidate))
        })
}

pub(crate) fn resolve_sha_target_source(
    project: &crate::profile::ProjectProfile,
    target_rule: &crate::runbooks::RunbookTarget,
    raw_ref: &str,
) -> Result<kiln_ci_core::source::SourceResolution, (u16, &'static str)> {
    let mut is_unavailable = false;
    let mut last_error = "source_revision_unreachable";
    for candidate_ref in &target_rule.references {
        match crate::engine::queue::resolve_source(project, candidate_ref, Some(raw_ref)) {
            Ok(source) => return Ok(source),
            Err(code) if code == "source_unavailable" => {
                is_unavailable = true;
            }
            Err(_) if !is_unavailable => {
                last_error = "source_revision_unreachable";
            }
            Err(_) => {}
        }
    }
    if is_unavailable {
        Err((503, "source_unavailable"))
    } else {
        Err((400, last_error))
    }
}

pub(super) fn resolve_target_source(
    project: &crate::profile::ProjectProfile,
    target_rule: &crate::runbooks::RunbookTarget,
    raw_ref: &str,
) -> Result<Result<(String, kiln_ci_core::source::SourceResolution), crate::engine::ApiResponse>, String>
{
    if crate::runbooks::is_hex40(raw_ref) {
        if !target_rule.allow_commit_sha {
            return crate::engine::api::error(400, "runbook_target_not_allowed").map(Err);
        }
        return match resolve_sha_target_source(project, target_rule, raw_ref) {
            Ok(source) => Ok(Ok((raw_ref.to_owned(), source))),
            Err((status, code)) => crate::engine::api::error(status, code).map(Err),
        };
    }
    let Some(resolved_ref) = target_allows_reference(target_rule, raw_ref) else {
        return crate::engine::api::error(400, "runbook_target_not_allowed").map(Err);
    };
    match crate::engine::queue::resolve_source(project, &resolved_ref, None) {
        Ok(source) => Ok(Ok((resolved_ref, source))),
        Err(code) => {
            let status = if code == "source_unavailable" {
                503
            } else {
                400
            };
            crate::engine::api::error(status, &code).map(Err)
        }
    }
}

pub(super) fn preview_response(
    runbook: crate::runbooks::RunbookDefinition,
    ctx: PreviewResponseContext,
) -> Result<crate::engine::ApiResponse, String> {
    let nodes = runbook
        .lattice
        .nodes
        .iter()
        .map(|n| crate::runbooks::RunbookPreviewNode {
            id: n.id.clone(),
            kind: n.kind.clone(),
            effect_class: format!("{:?}", n.effect_class).to_ascii_lowercase(),
            adapter_kind: n.adapter_kind.clone(),
            operation_identity: n.operation_identity.clone(),
        })
        .collect();
    let edges = runbook
        .lattice
        .edges
        .iter()
        .map(|e| crate::runbooks::RunbookPreviewEdge {
            source: e.source.clone(),
            target: e.target.clone(),
        })
        .collect();
    let mut non_claims = Vec::with_capacity(3);
    non_claims.push(
        "Dry-run preview performs zero state mutation, reserves no request_id, and dispatches no workflow execution.",
    );
    non_claims.push(
        "Preview grants no execution, approval, merge, or release authority (grants_authority: false).",
    );
    if runbook.approval_gate == crate::runbooks::ApprovalGate::KilnPublication {
        non_claims.push(
            "Mutating steps run without GitHub push or publisher credentials; PR/tag publication requires explicit approval and Kiln's separately credentialed publisher.",
        );
    }
    crate::engine::api::json_response(
        200,
        crate::runbooks::RunbookPreviewResponse {
            schema: crate::runbooks::RUNBOOK_PREVIEW_SCHEMA,
            dry_run: true,
            grants_authority: false,
            runbook_id: runbook.id,
            mode: runbook.mode,
            approval_gate: runbook.approval_gate,
            can_dispatch: ctx.can_dispatch,
            dispatch_refusal: ctx.dispatch_refusal,
            bundle_pin_verified: ctx.is_bundle_pin_verified,
            bundle_id: runbook.lattice.bundle_id,
            bundle_identity: runbook.lattice.bundle_identity,
            workflow_name: runbook.lattice.workflow_name,
            workflow_revision: runbook.lattice.workflow_revision,
            nodes,
            edges,
            params_identity: ctx.resolved_params.identity,
            params: ctx.resolved_params.values,
            env_bindings: ctx.resolved_params.env_bindings,
            targets: ctx.targets,
            budget: ctx.budget,
            non_claims,
        },
    )
}
