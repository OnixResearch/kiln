pub fn check_rbac_listing(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
    worker: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let op_list =
        super::super::call_as(engine, "GET", "/api/runbooks", serde_json::Value::Null, op)?;
    assert_eq!(op_list.status, 200);
    let op_json = super::super::json_body(&op_list)?;
    assert_eq!(
        super::super::ptr(&op_json, "/configured")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::ptr(&op_json, "/runbooks/0/can_dispatch")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::ptr(&op_json, "/runbooks/1/can_dispatch")?,
        &serde_json::json!(true)
    );

    let viewer_list = super::super::call_as(
        engine,
        "GET",
        "/api/runbooks",
        serde_json::Value::Null,
        viewer,
    )?;
    assert_eq!(viewer_list.status, 200);
    let viewer_json = super::super::json_body(&viewer_list)?;
    assert_eq!(
        super::super::ptr(&viewer_json, "/runbooks/0/can_dispatch")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&viewer_json, "/runbooks/1/can_dispatch")?,
        &serde_json::json!(false)
    );

    let worker_list = super::super::call_as(
        engine,
        "GET",
        "/api/runbooks",
        serde_json::Value::Null,
        worker,
    )?;
    assert_eq!(worker_list.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&worker_list)?, "/code")?,
        &serde_json::json!("worker_scope")
    );
    Ok(())
}

pub fn check_role_and_grant_refusals(
    engine: &mut kiln_web_service::engine::Engine,
    other_op: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
    worker: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let w_body = serde_json::json!({"request_id": "w1", "target": "onixresearch/kiln@main", "params": {"target_dir": "src"}});
    let w_resp = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        w_body,
        worker,
    )?;
    assert_eq!(w_resp.status, 403);

    let v_body = serde_json::json!({"request_id": "v1", "target": "onixresearch/kiln@main", "params": {"target_dir": "src"}});
    let v_resp = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        v_body,
        viewer,
    )?;
    assert_eq!(v_resp.status, 403);

    let ungranted = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"invalid": true}),
        other_op,
    )?;
    assert_eq!(ungranted.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&ungranted)?, "/code")?,
        &serde_json::json!("runbook_grant_required")
    );
    Ok(())
}

pub fn check_input_refusals(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let missing = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/does-not-exist/dispatch",
        serde_json::json!({"request_id": "r-missing", "target": "onixresearch/kiln@main"}),
        op,
    )?;
    assert_eq!(missing.status, 404);

    let bad_target = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({"request_id": "r-target", "target": "other/repo@main", "params": {"target_dir": "src"}}),
        op,
    )?;
    assert_eq!(bad_target.status, 400);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&bad_target)?, "/code")?,
        &serde_json::json!("runbook_target_not_allowed")
    );

    let secret = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({"request_id": "r-sec", "target": "onixresearch/kiln@main", "params": {"target_dir": "ghp_1234567890abcdef1234567890abcdef12"}}),
        op,
    )?;
    assert_eq!(secret.status, 400);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&secret)?, "/code")?,
        &serde_json::json!("runbook_param_secret_like")
    );
    assert!(!String::from_utf8_lossy(&secret.body).contains("ghp_"));
    Ok(())
}

pub fn run_reload() -> super::super::TestResult {
    let (root, profile, rev) = super::super::setup::fixture()?;
    let runbooks_file = root.path().join("runbooks.json");
    super::super::write_registry(&runbooks_file, &super::super::registry::build(false))?;

    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend::new()));
    let mut engine = super::super::setup::open(profile, backend)?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    engine.configure_runbooks_path(&runbooks_file)?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-1", &op)?;

    let sha_refused = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "sha-1", "target": format!("fixture@{rev}")}),
        &op,
    )?;
    assert_eq!(sha_refused.status, 400);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&sha_refused)?, "/code")?,
        &serde_json::json!("runbook_target_not_allowed")
    );

    let ok = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "mut-1", "target": "fixture@refs/heads/main"}),
        &op,
    )?;
    assert_eq!(ok.status, 201);

    let mut revoked = super::super::registry::build(false);
    revoked.grants.clear();
    super::super::write_registry(&runbooks_file, &revoked)?;

    let denied = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "mut-2", "target": "fixture@refs/heads/main"}),
        &op,
    )?;
    assert_eq!(denied.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&denied)?, "/code")?,
        &serde_json::json!("runbook_grant_required")
    );
    Ok(())
}
