fn assert_continue_conflict(
    engine: &mut kiln_web_service::engine::Engine,
    fanout_id: &str,
    request_id: &str,
    expected_code: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let resp = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/continue"),
        serde_json::json!({ "request_id": request_id }),
        op,
    )?;
    assert_eq!(resp.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&resp)?.get("code"),
        Some(&serde_json::json!(expected_code))
    );
    Ok(())
}

struct ContinueContext<'a> {
    backends: &'a crate::kit::two::BackendMap,
    runbooks_path: &'a std::path::Path,
    fanout_id: &'a str,
    op: &'a kiln_web_service::access::Principal,
}

fn check_disabled_and_removed_target(
    engine: &mut kiln_web_service::engine::Engine,
    reg: &mut kiln_web_service::runbooks::RunbookRegistry,
    ctx: &ContinueContext<'_>,
) -> crate::kit::one::TestResult {
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(fo) = mut_rb.fanout.as_mut()
    {
        fo.enabled = false;
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)?;
    assert_continue_conflict(
        engine,
        ctx.fanout_id,
        "cont-disabled",
        "fanout_disabled",
        ctx.op,
    )?;
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(fo) = mut_rb.fanout.as_mut()
    {
        fo.enabled = true;
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)?;

    let saved_targets = reg
        .runbooks
        .get(1)
        .map_or_else(Vec::new, |rb| rb.allowed_targets.clone());
    if let Some(mut_rb) = reg.runbooks.get_mut(1) {
        mut_rb.allowed_targets.retain(|t| t.project_id != "p1");
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)?;
    assert_continue_conflict(
        engine,
        ctx.fanout_id,
        "cont-rm-target",
        "runbook_target_not_allowed",
        ctx.op,
    )?;
    assert_eq!(ctx.backends.get("p1").map(|b| b.lock().dispatches), Some(0));
    if let Some(mut_rb) = reg.runbooks.get_mut(1) {
        mut_rb.allowed_targets = saved_targets;
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)
}

fn check_sha_and_scope_drift(
    engine: &mut kiln_web_service::engine::Engine,
    reg: &mut kiln_web_service::runbooks::RunbookRegistry,
    runbooks_path: &std::path::Path,
    fanout_id: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(p2_rule) = mut_rb
            .allowed_targets
            .iter_mut()
            .find(|t| t.project_id == "p2")
    {
        p2_rule.allow_commit_sha = false;
    }
    crate::kit::three::write_registry_file(runbooks_path, reg)?;
    assert_continue_conflict(
        engine,
        fanout_id,
        "cont-no-sha",
        "runbook_target_not_allowed",
        op,
    )?;
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(p2_rule) = mut_rb
            .allowed_targets
            .iter_mut()
            .find(|t| t.project_id == "p2")
    {
        p2_rule.allow_commit_sha = true;
    }
    crate::kit::three::write_registry_file(runbooks_path, reg)?;

    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(fo) = mut_rb.fanout.as_mut()
    {
        fo.write_scopes = vec!["docs".into()];
    }
    crate::kit::three::write_registry_file(runbooks_path, reg)?;
    assert_continue_conflict(
        engine,
        fanout_id,
        "cont-narrow-scope",
        "runbook_definition_changed",
        op,
    )?;
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(fo) = mut_rb.fanout.as_mut()
    {
        fo.write_scopes = vec![".".into()];
    }
    crate::kit::three::write_registry_file(runbooks_path, reg)
}

fn setup_paused_fanout(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &crate::kit::two::BackendMap,
    rev_p2: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult<String> {
    let dispatch = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "cont-drift-dispatch",
            "targets": [
                "onixresearch/p0@refs/heads/main",
                "onixresearch/p1@refs/heads/main",
                format!("onixresearch/p2@{rev_p2}")
            ],
            "max_concurrency": 1,
            "budget_cap": 3
        }),
        op,
    )?;
    assert_eq!(dispatch.status, 202);
    let fanout_id = crate::kit::three::json_body(&dispatch)?
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();
    let paused = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/pause"),
        serde_json::json!({ "request_id": "cont-drift-pause" }),
        op,
    )?;
    assert_eq!(paused.status, 200);
    if let Some(b) = backends.get("p0") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;
    Ok(fanout_id)
}

#[test]
fn continue_rejects_disabled_fanout_and_removed_pending_targets() -> crate::kit::one::TestResult {
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "p0",
            repo_slug: "onixresearch/p0",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "p1",
            repo_slug: "onixresearch/p1",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "p2",
            repo_slug: "onixresearch/p2",
            scope_root: None,
        },
    ];
    let (root, profile, _paths, revs) = crate::kit::two::multi_fixture(&specs)?;
    let runbooks_path = root.path().join("runbooks.json");
    let mut reg = crate::kit::three::build_registry(&specs);
    crate::kit::three::write_registry_file(&runbooks_path, &reg)?;

    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks_path(&runbooks_path)
        .map_err(|err| format!("configure path: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["p0", "p1", "p2"], &op)?;

    let rev_p2 = revs
        .get("p2")
        .ok_or_else(|| String::from("missing p2 rev"))?
        .clone();
    let fanout_id = setup_paused_fanout(&mut engine, &backends, &rev_p2, &op)?;
    let ctx = ContinueContext {
        backends: &backends,
        runbooks_path: &runbooks_path,
        fanout_id: &fanout_id,
        op: &op,
    };
    check_disabled_and_removed_target(&mut engine, &mut reg, &ctx)?;
    check_sha_and_scope_drift(&mut engine, &mut reg, &runbooks_path, &fanout_id, &op)?;

    let ok_resp = crate::kit::three::post(
        &mut engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/continue"),
        serde_json::json!({ "request_id": "cont-restored" }),
        &op,
    )?;
    assert_eq!(ok_resp.status, 200);
    assert_eq!(backends.get("p1").map(|b| b.lock().dispatches), Some(1));
    Ok(())
}
