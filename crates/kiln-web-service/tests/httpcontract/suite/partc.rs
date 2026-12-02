fn sample_runbook_registry()
-> crate::harness::TestResult<kiln_web_service::runbooks::RunbookRegistry> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.runbook-registry.v1",
        "runbooks": [{
            "id": "contract-audit",
            "display_name": "Contract Audit",
            "description": "Read-only contract audit",
            "mode": "read_only",
            "lattice": {
                "bundle_id": "contract-audit",
                "bundle_identity": "b".repeat(64),
                "workflow_name": "contract-audit",
                "workflow_revision": "c".repeat(64),
                "nodes": [{
                    "id": "job",
                    "kind": "test",
                    "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "a".repeat(64)
                }],
                "edges": []
            },
            "params": [{
                "name": "strict",
                "type": { "kind": "bool" },
                "required": false,
                "default": true,
                "bindings": [{ "node": "job", "shell_env": "LATTICE_PARAM_STRICT" }]
            }],
            "allowed_targets": [{
                "repository": "onixresearch/kiln",
                "project_id": "fixture",
                "references": ["refs/heads/main"],
                "allow_commit_sha": false
            }],
            "fanout": {
                "enabled": true,
                "default_max_concurrency": 1,
                "max_concurrency_limit": 2,
                "default_budget_cap": 2,
                "max_budget_cap": 4,
                "max_targets": 4,
                "write_scopes": []
            }
        }],
        "grants": []
    }))?)
}

fn dispatch_contract_fanout(
    engine: &mut kiln_web_service::engine::Engine,
    ctx: &super::parta::SchemaContext<'_>,
) -> crate::harness::TestResult<String> {
    let fanout = crate::harness::call(
        engine,
        "POST",
        "/api/runbooks/contract-audit/fanout",
        &serde_json::json!({
            "request_id": "contract-fo-1",
            "targets": ["onixresearch/kiln@refs/heads/main"],
            "params": {"strict": true},
            "max_concurrency": 1,
            "budget_cap": 1
        }),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert!([201_u16, 202].contains(&fanout.status));
    let fanout_val = crate::harness::value(&fanout)?;
    ctx.check(&fanout_val, "FanoutDispatchResponse")?;
    let fanout_id = fanout_val
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("fanout_id absent")?
        .to_owned();
    let _page = super::parta::check_get_schema(
        engine,
        ctx,
        "/api/runbooks/fanouts",
        kiln_web_service::engine::Role::Viewer,
        (200, "FanoutPage"),
    )?;
    let _view = super::parta::check_get_schema(
        engine,
        ctx,
        &format!("/api/runbooks/fanouts/{fanout_id}"),
        kiln_web_service::engine::Role::Viewer,
        (200, "FanoutView"),
    )?;
    Ok(fanout_id)
}

pub fn validate_runbook_and_fanout_endpoints(
    engine: &mut kiln_web_service::engine::Engine,
    ctx: &super::parta::SchemaContext<'_>,
) -> crate::harness::TestResult<String> {
    engine.configure_runbooks(sample_runbook_registry()?)?;
    let _list = super::parta::check_get_schema(
        engine,
        ctx,
        "/api/runbooks",
        kiln_web_service::engine::Role::Operator,
        (200, "RunbookList"),
    )?;
    let preview = crate::harness::call(
        engine,
        "POST",
        "/api/runbooks/contract-audit/preview",
        &serde_json::json!({"target": "onixresearch/kiln@refs/heads/main", "params": {"strict": true}}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(preview.status, 200);
    ctx.check(&crate::harness::value(&preview)?, "RunbookPreviewResponse")?;
    let dispatch = crate::harness::call(
        engine,
        "POST",
        "/api/runbooks/contract-audit/dispatch",
        &serde_json::json!({
            "request_id": "contract-rb-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": {"strict": true}
        }),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert!([201_u16, 202].contains(&dispatch.status));
    ctx.check(
        &crate::harness::value(&dispatch)?,
        "RunbookDispatchResponse",
    )?;
    dispatch_contract_fanout(engine, ctx)
}

pub fn validate_fanout_controls_and_rollups(
    engine: &mut kiln_web_service::engine::Engine,
    ctx: &super::parta::SchemaContext<'_>,
    fanout_id: &str,
) -> crate::harness::TestResult {
    for (action, req_id) in [
        ("pause", "contract-fo-pause"),
        ("continue", "contract-fo-cont"),
        ("cancel", "contract-fo-cancel"),
    ] {
        let resp = crate::harness::call(
            engine,
            "POST",
            &format!("/api/runbooks/fanouts/{fanout_id}/{action}"),
            &serde_json::json!({"request_id": req_id}),
            kiln_web_service::engine::Role::Operator,
        )?;
        assert_eq!(resp.status, 200);
        ctx.check(&crate::harness::value(&resp)?, "FanoutControlResponse")?;
    }
    let dispatches_val = super::parta::check_get_schema(
        engine,
        ctx,
        "/api/runbooks/dispatches?limit=1",
        kiln_web_service::engine::Role::Viewer,
        (200, "RunbookDispatchPage"),
    )?;
    let dispatch_run_id = dispatches_val
        .pointer("/dispatches/0/run_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("dispatch run_id missing")?;
    let _dispatch_rollup = super::parta::check_get_schema(
        engine,
        ctx,
        &format!("/api/runbooks/dispatches/{dispatch_run_id}/rollup"),
        kiln_web_service::engine::Role::Viewer,
        (200, "RunbookRollupPage"),
    )?;
    let _fanout_rollup = super::parta::check_get_schema(
        engine,
        ctx,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup?limit=1"),
        kiln_web_service::engine::Role::Viewer,
        (200, "RunbookRollupPage"),
    )?;
    let _denied = super::parta::check_get_schema(
        engine,
        ctx,
        "/api/runbooks/dispatches",
        kiln_web_service::engine::Role::Worker,
        (403, "Error"),
    )?;
    let _missing = super::parta::check_get_schema(
        engine,
        ctx,
        "/api/runbooks/fanouts/rb-fanout-missing/rollup",
        kiln_web_service::engine::Role::Viewer,
        (404, "Error"),
    )?;
    Ok(())
}
