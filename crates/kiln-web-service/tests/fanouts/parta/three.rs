fn assert_rbac_refusals(
    engine: &mut kiln_web_service::engine::Engine,
    viewer: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let ungranted = crate::kit::three::operator("op:other");
    let worker = kiln_web_service::access::Principal {
        id: "worker:1".into(),
        label: "Worker".into(),
        role: kiln_web_service::engine::Role::Worker,
        agent: None,
    };
    for (req_id, principal) in [("v1", viewer), ("w1", &worker)] {
        let resp = crate::kit::three::post(
            engine,
            "/api/runbooks/mut-update/fanout",
            serde_json::json!({ "request_id": req_id, "targets": ["p0"] }),
            principal,
        )?;
        assert_eq!(resp.status, 403);
    }
    let u_resp = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({ "request_id": "u1", "targets": ["p0"] }),
        &ungranted,
    )?;
    assert_eq!(u_resp.status, 403);
    assert_eq!(
        crate::kit::three::json_body(&u_resp)?.get("code"),
        Some(&serde_json::json!("runbook_grant_required"))
    );
    Ok(())
}

fn assert_dispatch_idempotency(
    engine: &mut kiln_web_service::engine::Engine,
    granted: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult<String> {
    let payload = serde_json::json!({
        "request_id": "mut-req-1",
        "target_globs": ["onixresearch/*@refs/heads/main"],
        "max_concurrency": 1,
        "budget_cap": 3
    });
    let dispatch = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        payload.clone(),
        granted,
    )?;
    assert_eq!(dispatch.status, 202);
    let fanout_id = crate::kit::three::json_body(&dispatch)?
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();

    let replay =
        crate::kit::three::post(engine, "/api/runbooks/mut-update/fanout", payload, granted)?;
    assert_eq!(replay.status, 202);
    assert_eq!(
        crate::kit::three::json_body(&replay)?.get("replayed"),
        Some(&serde_json::json!(true))
    );
    let conflict = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "mut-req-1",
            "target_globs": ["onixresearch/*@refs/heads/main"],
            "max_concurrency": 2,
            "budget_cap": 3
        }),
        granted,
    )?;
    assert_eq!(conflict.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&conflict)?.get("code"),
        Some(&serde_json::json!("request_id_conflict"))
    );
    Ok(fanout_id)
}

struct DriftContext<'a> {
    backends: &'a crate::kit::two::BackendMap,
    runbooks_path: &'a std::path::Path,
    fanout_id: &'a str,
    granted: &'a kiln_web_service::access::Principal,
    viewer: &'a kiln_web_service::access::Principal,
}

fn assert_pause_and_drift(
    engine: &mut kiln_web_service::engine::Engine,
    reg: &mut kiln_web_service::runbooks::RunbookRegistry,
    ctx: &DriftContext<'_>,
) -> crate::kit::one::TestResult {
    let paused = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{}/pause", ctx.fanout_id),
        serde_json::json!({ "request_id": "pause-1" }),
        ctx.granted,
    )?;
    assert_eq!(paused.status, 200);
    let paused_body = crate::kit::three::json_body(&paused)?;
    assert_eq!(
        paused_body.pointer("/fanout/admission"),
        Some(&serde_json::json!("paused"))
    );
    assert_eq!(
        paused_body.pointer("/fanout/phase"),
        Some(&serde_json::json!("paused"))
    );

    if let Some(b) = ctx.backends.get("p0") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;
    let while_paused = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runbooks/fanouts/{}", ctx.fanout_id),
        ctx.viewer,
    )?)?;
    assert_eq!(
        while_paused.pointer("/counts/success"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        while_paused.pointer("/counts/pending"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(ctx.backends.get("p1").map(|b| b.lock().dispatches), Some(0));

    if let Some(mut_rb) = reg.runbooks.get_mut(1) {
        mut_rb.mode = kiln_web_service::runbooks::RunbookMode::ReadOnly;
        if let Some(fo) = mut_rb.fanout.as_mut() {
            fo.write_scopes.clear();
        }
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)?;
    let drift_resp = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{}/continue", ctx.fanout_id),
        serde_json::json!({ "request_id": "cont-drift" }),
        ctx.granted,
    )?;
    assert_eq!(drift_resp.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&drift_resp)?.get("code"),
        Some(&serde_json::json!("runbook_mode_changed"))
    );
    Ok(())
}

fn assert_resume_and_cancel(
    engine: &mut kiln_web_service::engine::Engine,
    reg: &mut kiln_web_service::runbooks::RunbookRegistry,
    ctx: &DriftContext<'_>,
) -> crate::kit::one::TestResult {
    if let Some(mut_rb) = reg.runbooks.get_mut(1) {
        mut_rb.mode = kiln_web_service::runbooks::RunbookMode::Mutating;
        if let Some(fo) = mut_rb.fanout.as_mut() {
            fo.write_scopes = vec![".".into()];
        }
    }
    crate::kit::three::write_registry_file(ctx.runbooks_path, reg)?;

    let resumed = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{}/continue", ctx.fanout_id),
        serde_json::json!({ "request_id": "cont-1" }),
        ctx.granted,
    )?;
    assert_eq!(resumed.status, 200);
    let resumed_body = crate::kit::three::json_body(&resumed)?;
    assert_eq!(
        resumed_body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        resumed_body.pointer("/fanout/counts/pending"),
        Some(&serde_json::json!(1))
    );

    let cancelled = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{}/cancel", ctx.fanout_id),
        serde_json::json!({ "request_id": "cancel-1" }),
        ctx.granted,
    )?;
    assert_eq!(cancelled.status, 200);
    let cancelled_body = crate::kit::three::json_body(&cancelled)?;
    assert_eq!(
        cancelled_body.pointer("/fanout/admission"),
        Some(&serde_json::json!("cancelled"))
    );
    assert_eq!(
        cancelled_body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        cancelled_body.pointer("/fanout/counts/skipped"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(ctx.backends.get("p1").map(|b| b.lock().controls), Some(0));

    let post_cancel = crate::kit::three::post(
        engine,
        &format!("/api/runbooks/fanouts/{}/continue", ctx.fanout_id),
        serde_json::json!({ "request_id": "cont-after-cancel" }),
        ctx.granted,
    )?;
    assert_eq!(post_cancel.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&post_cancel)?.get("code"),
        Some(&serde_json::json!("fanout_cancelled"))
    );
    Ok(())
}

#[test]
fn pause_continue_cancel_rbac_idempotency_and_definition_drift() -> crate::kit::one::TestResult {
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
    let (root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let runbooks_path = root.path().join("runbooks.json");
    let mut reg = crate::kit::three::build_registry(&specs);
    crate::kit::three::write_registry_file(&runbooks_path, &reg)?;

    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks_path(&runbooks_path)
        .map_err(|err| format!("configure path: {err}"))?;
    let granted = crate::kit::three::operator("op:granted");
    let viewer = kiln_web_service::access::Principal {
        id: "viewer:1".into(),
        label: "Viewer".into(),
        role: kiln_web_service::engine::Role::Viewer,
        agent: None,
    };
    crate::kit::three::enroll(&mut engine, &["p0", "p1", "p2"], &granted)?;

    assert_rbac_refusals(&mut engine, &viewer)?;
    let fanout_id = assert_dispatch_idempotency(&mut engine, &granted)?;
    let ctx = DriftContext {
        backends: &backends,
        runbooks_path: &runbooks_path,
        fanout_id: &fanout_id,
        granted: &granted,
        viewer: &viewer,
    };
    assert_pause_and_drift(&mut engine, &mut reg, &ctx)?;
    assert_resume_and_cancel(&mut engine, &mut reg, &ctx)
}
