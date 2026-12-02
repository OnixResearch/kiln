fn has_rerun_403_audit(
    items: &[serde_json::Value],
    actor_id: &str,
    target: &str,
    run_id: &str,
) -> bool {
    items.iter().any(|entry| {
        entry.pointer("/kind") == Some(&serde_json::json!("audit"))
            && entry.pointer("/audit/actor_id") == Some(&serde_json::json!(actor_id))
            && entry.pointer("/audit/target") == Some(&serde_json::json!(target))
            && entry.pointer("/audit/status") == Some(&serde_json::json!(403))
            && entry.pointer("/run_id") == Some(&serde_json::json!(run_id))
    })
}

fn check_ungranted_rerun_refused(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &parking_lot::Mutex<super::super::port::Backend>,
    failed_run_id: &str,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    for (req_id, mode) in [("ungranted-exact", "exact"), ("ungranted-failed", "failed")] {
        let denied = super::super::call_as(
            engine,
            "POST",
            &format!("/api/runs/{failed_run_id}/rerun"),
            serde_json::json!({"request_id": req_id, "mode": mode}),
            other_op,
        )?;
        assert_eq!(denied.status, 403);
        assert_eq!(
            super::super::ptr(&super::super::json_body(&denied)?, "/code")?,
            &serde_json::json!("runbook_grant_required")
        );
    }
    let malformed = engine.api_as(
        "POST",
        &format!("/api/runs/{failed_run_id}/rerun"),
        b"{invalid",
        other_op,
    )?;
    assert_eq!(malformed.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&malformed)?, "/code")?,
        &serde_json::json!("runbook_grant_required")
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn check_replay_and_cross_principal(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &parking_lot::Mutex<super::super::port::Backend>,
    failed_run_id: &str,
    op: &kiln_web_service::access::Principal,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let op_rerun = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{failed_run_id}/rerun"),
        serde_json::json!({"request_id": "rr-shared", "mode": "exact"}),
        op,
    )?;
    assert_eq!(op_rerun.status, 201);
    let op_rerun_id = super::super::ptr_str(&super::super::json_body(&op_rerun)?, "/id")?;
    assert_eq!(backend.lock().dispatches, 2);

    let op_replay = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{failed_run_id}/rerun"),
        serde_json::json!({"request_id": "rr-shared", "mode": "exact"}),
        op,
    )?;
    assert_eq!(op_replay.status, 201);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&op_replay)?, "/id")?,
        &serde_json::json!(op_rerun_id)
    );
    assert_eq!(backend.lock().dispatches, 2);

    let cross = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{failed_run_id}/rerun"),
        serde_json::json!({"request_id": "rr-shared", "mode": "exact"}),
        other_op,
    )?;
    assert_eq!(cross.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&cross)?, "/code")?,
        &serde_json::json!("runbook_grant_required")
    );
    assert_eq!(backend.lock().dispatches, 2);
    Ok(())
}

fn check_readonly_conflict(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &parking_lot::Mutex<super::super::port::Backend>,
    op: &kiln_web_service::access::Principal,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let ro_dispatch = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({
            "request_id": "ro-disp-1",
            "target": "onixresearch/kiln@main",
            "params": {"target_dir": "src"}
        }),
        op,
    )?;
    assert_eq!(ro_dispatch.status, 201);
    let ro_run_id = super::super::ptr_str(&super::super::json_body(&ro_dispatch)?, "/run_id")?;
    assert_eq!(backend.lock().dispatches, 3);

    let ro_rerun = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "ro-shared-rerun", "mode": "exact"}),
        op,
    )?;
    assert_eq!(ro_rerun.status, 201);
    assert_eq!(backend.lock().dispatches, 4);

    let ro_cross = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "ro-shared-rerun", "mode": "exact"}),
        other_op,
    )?;
    assert_eq!(ro_cross.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&ro_cross)?, "/code")?,
        &serde_json::json!("request_id_conflict")
    );
    assert_eq!(backend.lock().dispatches, 4);
    Ok(())
}

struct RevokeCtx<'a> {
    engine: &'a mut kiln_web_service::engine::Engine,
    backend: &'a parking_lot::Mutex<super::super::port::Backend>,
    runbooks_file: &'a std::path::Path,
}

fn check_revocation_and_audit(
    ctx: &mut RevokeCtx<'_>,
    failed_run_id: &str,
    op: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let mut revoked = super::super::registry::build(true);
    revoked.grants.clear();
    super::super::write_registry(ctx.runbooks_file, &revoked)?;

    for (req_id, mode) in [
        ("rr-revoked-exact", "exact"),
        ("rr-revoked-failed", "failed"),
        ("rr-shared", "exact"),
    ] {
        let denied = super::super::call_as(
            ctx.engine,
            "POST",
            &format!("/api/runs/{failed_run_id}/rerun"),
            serde_json::json!({"request_id": req_id, "mode": mode}),
            op,
        )?;
        assert_eq!(denied.status, 403, "expected 403 for {req_id}/{mode}");
        assert_eq!(
            super::super::ptr(&super::super::json_body(&denied)?, "/code")?,
            &serde_json::json!("runbook_grant_required")
        );
    }
    assert_eq!(ctx.backend.lock().dispatches, 4);

    let activity = super::super::call_as(
        ctx.engine,
        "GET",
        &format!("/api/runs/{failed_run_id}/activity?limit=100"),
        serde_json::Value::Null,
        viewer,
    )?;
    assert_eq!(activity.status, 200);
    let activity_json = super::super::json_body(&activity)?;
    let items = super::super::ptr(&activity_json, "/items")?
        .as_array()
        .ok_or("items is not an array")?;
    let expected_target = format!("/api/runs/{failed_run_id}/rerun");
    assert!(has_rerun_403_audit(
        items,
        "local:other",
        &expected_target,
        failed_run_id
    ));
    assert!(has_rerun_403_audit(
        items,
        "local:operator",
        &expected_target,
        failed_run_id
    ));
    Ok(())
}

pub fn run_rerun_rbac() -> super::super::TestResult {
    let (root, profile, _rev) = super::super::setup::fixture()?;
    let runbooks_file = root.path().join("runbooks.json");
    super::super::write_registry(&runbooks_file, &super::super::registry::build(true))?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend {
        is_failed: true,
        ..super::super::port::Backend::new()
    }));
    let mut engine = super::super::setup::open(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let other_op = super::super::principal("local:other", kiln_web_service::engine::Role::Operator);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);
    engine.configure_runbooks_path(&runbooks_file)?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-rbac", &op)?;

    let dispatched = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "mut-fail-1", "target": "onixresearch/kiln@main"}),
        &op,
    )?;
    assert_eq!(dispatched.status, 201);
    let failed_run_id = super::super::ptr_str(&super::super::json_body(&dispatched)?, "/run_id")?;
    assert_eq!(backend.lock().dispatches, 1);
    {
        let mut guard = backend.lock();
        guard.is_failed = false;
        guard.is_terminal = true;
    }

    check_ungranted_rerun_refused(&mut engine, &backend, &failed_run_id, &other_op)?;
    check_replay_and_cross_principal(&mut engine, &backend, &failed_run_id, &op, &other_op)?;
    check_readonly_conflict(&mut engine, &backend, &op, &other_op)?;
    let mut ctx = RevokeCtx {
        engine: &mut engine,
        backend: &backend,
        runbooks_file: &runbooks_file,
    };
    check_revocation_and_audit(&mut ctx, &failed_run_id, &op, &viewer)
}
