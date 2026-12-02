fn has_dispatch_audit(events: &[serde_json::Value], run_id: &str) -> bool {
    events.iter().any(|entry| {
        entry.pointer("/kind") == Some(&serde_json::json!("audit"))
            && entry.pointer("/audit/target")
                == Some(&serde_json::json!("/api/runbooks/security-audit/dispatch"))
            && entry.pointer("/run_id") == Some(&serde_json::json!(run_id))
    })
}

fn check_dispatch_and_replay(
    engine: &mut kiln_web_service::engine::Engine,
    rev: &str,
    op: &kiln_web_service::access::Principal,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult<String> {
    let body = serde_json::json!({
        "request_id": "rb-req-1",
        "target": "onixresearch/kiln@main",
        "params": {"target_dir": "crates/kiln-core"}
    });
    let dispatched = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        body.clone(),
        other_op,
    )?;
    assert_eq!(dispatched.status, 201);
    let d_json = super::super::json_body(&dispatched)?;
    assert_eq!(
        super::super::ptr(&d_json, "/schema")?,
        &serde_json::json!("kiln.runbook-dispatch-result.v1")
    );
    assert_eq!(
        super::super::ptr(&d_json, "/replayed")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&d_json, "/source_revision")?,
        &serde_json::json!(rev)
    );
    assert_eq!(
        super::super::ptr(&d_json, "/env_bindings/job/LATTICE_PARAM_TARGET_DIR")?,
        &serde_json::json!("crates/kiln-core")
    );
    assert_eq!(
        super::super::ptr(&d_json, "/env_bindings/job/LATTICE_PARAM_STRICT")?,
        &serde_json::json!("true")
    );
    assert_eq!(
        super::super::ptr(&d_json, "/source_env/LATTICE_SOURCE_REVISION")?,
        &serde_json::json!(rev)
    );
    let run_id = super::super::ptr_str(&d_json, "/run_id")?;
    check_replay_conflict(engine, &body, &run_id, op, other_op)?;
    Ok(run_id)
}

fn check_replay_conflict(
    engine: &mut kiln_web_service::engine::Engine,
    body: &serde_json::Value,
    run_id: &str,
    op: &kiln_web_service::access::Principal,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let replayed = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        body.clone(),
        other_op,
    )?;
    assert_eq!(replayed.status, 201);
    let r_json = super::super::json_body(&replayed)?;
    assert_eq!(
        super::super::ptr(&r_json, "/replayed")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::ptr(&r_json, "/run_id")?,
        &serde_json::json!(run_id)
    );

    let conflict = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        body.clone(),
        op,
    )?;
    assert_eq!(conflict.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&conflict)?, "/code")?,
        &serde_json::json!("request_id_conflict")
    );
    Ok(())
}

fn check_binding_and_activity(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
    viewer: &kiln_web_service::access::Principal,
    worker: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let eb = super::super::call_as(
        engine,
        "GET",
        &format!("/api/runs/{run_id}/execution-binding"),
        serde_json::Value::Null,
        worker,
    )?;
    assert_eq!(eb.status, 200);
    assert_eq!(
        super::super::ptr(
            &super::super::json_body(&eb)?,
            "/runbook/env_bindings/job/LATTICE_PARAM_TARGET_DIR"
        )?,
        &serde_json::json!("crates/kiln-core")
    );

    let activity = super::super::call_as(
        engine,
        "GET",
        &format!("/api/runs/{run_id}/activity"),
        serde_json::Value::Null,
        viewer,
    )?;
    assert_eq!(activity.status, 200);
    let activity_json = super::super::json_body(&activity)?;
    let events = super::super::ptr(&activity_json, "/items")?
        .as_array()
        .ok_or("items is not an array")?;
    assert!(has_dispatch_audit(events, run_id));

    let logs = super::super::call_as(
        engine,
        "GET",
        &format!("/api/runs/{run_id}/logs?node_id=job&stream=diagnostic&cursor=0&max_bytes=256"),
        serde_json::Value::Null,
        viewer,
    )?;
    assert_eq!(logs.status, 200);
    Ok(())
}

fn check_cancel_rerun_and_ordinary(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
    op: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let run_resp = super::super::call_as(
        engine,
        "GET",
        &format!("/api/runs/{run_id}"),
        serde_json::Value::Null,
        viewer,
    )?;
    let run_view = super::super::json_body(&run_resp)?;
    let cancel = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{run_id}/control"),
        serde_json::json!({
            "request_id": "cancel-1",
            "attempt_id": super::super::ptr(&run_view, "/attempt_id")?,
            "expected_revision": super::super::ptr(&run_view, "/revision")?,
            "expected_sequence": super::super::ptr(&run_view, "/sequence")?,
            "execution": super::super::ptr(&run_view, "/execution")?,
            "action": "cancel"
        }),
        op,
    )?;
    assert_eq!(cancel.status, 200);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&cancel)?, "/outcome")?,
        &serde_json::json!("Cancelled")
    );

    let rerun = super::super::call_as(
        engine,
        "POST",
        &format!("/api/runs/{run_id}/rerun"),
        serde_json::json!({"request_id": "rerun-1", "mode": "exact"}),
        op,
    )?;
    assert_eq!(rerun.status, 201);
    assert_eq!(
        super::super::ptr(
            &super::super::json_body(&rerun)?,
            "/runbook/env_bindings/job/LATTICE_PARAM_TARGET_DIR"
        )?,
        &serde_json::json!("crates/kiln-core")
    );

    let ordinary = super::super::call_as(
        engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "fixture", "request_id": "ordinary-1"}),
        op,
    )?;
    assert!(matches!(ordinary.status, 201 | 202));
    assert!(super::super::json_body(&ordinary)?.get("runbook").is_none());
    Ok(())
}

pub fn run_lifecycle() -> super::super::TestResult {
    let (_root, profile, rev) = super::super::setup::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend::new()));
    let mut engine = super::super::setup::open(profile.clone(), std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let other_op = super::super::principal("local:other", kiln_web_service::engine::Role::Operator);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);
    let worker = super::super::principal("local:worker", kiln_web_service::engine::Role::Worker);

    let unconfigured = super::super::call_as(
        &mut engine,
        "GET",
        "/api/runbooks",
        serde_json::Value::Null,
        &op,
    )?;
    assert_eq!(unconfigured.status, 200);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&unconfigured)?, "/configured")?,
        &serde_json::json!(false)
    );

    engine.configure_runbooks(super::super::registry::build(true))?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-1", &op)?;
    super::alpha::check_rbac_listing(&mut engine, &op, &viewer, &worker)?;
    super::alpha::check_role_and_grant_refusals(&mut engine, &other_op, &viewer, &worker)?;
    super::alpha::check_input_refusals(&mut engine, &op)?;
    let run_id = check_dispatch_and_replay(&mut engine, &rev, &op, &other_op)?;
    check_binding_and_activity(&mut engine, &run_id, &viewer, &worker)?;
    check_cancel_rerun_and_ordinary(&mut engine, &run_id, &op, &viewer)?;

    drop(engine);
    let mut reopened = super::super::setup::open(profile, backend)?;
    let restored = super::super::call_as(
        &mut reopened,
        "GET",
        &format!("/api/runs/{run_id}"),
        serde_json::Value::Null,
        &viewer,
    )?;
    assert_eq!(restored.status, 200);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&restored)?, "/runbook/runbook_id")?,
        &serde_json::json!("security-audit")
    );
    Ok(())
}
