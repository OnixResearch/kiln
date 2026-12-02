fn check_exact_and_failed_reruns(
    engine: &mut kiln_web_service::engine::Engine,
    failed_run_id: &str,
    rev1: &str,
    op: &kiln_web_service::access::Principal,
    worker: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    for (req_id, mode) in [("rerun-exact-ok", "exact"), ("rerun-failed-ok", "failed")] {
        let rerun = super::super::call_as(
            engine,
            "POST",
            &format!("/api/runs/{failed_run_id}/rerun"),
            serde_json::json!({"request_id": req_id, "mode": mode}),
            op,
        )?;
        assert_eq!(rerun.status, 201, "mode {mode} failed: {rerun:?}");
        let rerun_json = super::super::json_body(&rerun)?;
        assert_eq!(
            super::super::ptr(&rerun_json, "/source_revision")?,
            &serde_json::json!(rev1)
        );
        assert_eq!(
            super::super::ptr(&rerun_json, "/runbook/source_env/LATTICE_SOURCE_REVISION")?,
            &serde_json::json!(rev1)
        );
        let rerun_id = super::super::ptr_str(&rerun_json, "/id")?;
        let eb = super::super::call_as(
            engine,
            "GET",
            &format!("/api/runs/{rerun_id}/execution-binding"),
            serde_json::Value::Null,
            worker,
        )?;
        assert_eq!(eb.status, 200);
        let eb_json = super::super::json_body(&eb)?;
        assert_eq!(
            super::super::ptr(&eb_json, "/binding/source/exact_revision/native_id")?,
            &serde_json::json!(rev1)
        );
        assert_eq!(
            super::super::ptr(&eb_json, "/runbook/source_env/LATTICE_SOURCE_REVISION")?,
            &serde_json::json!(rev1)
        );
    }
    Ok(())
}

pub fn run_rerun_exact_and_failed() -> super::super::TestResult {
    let (_root, profile, rev1) = super::super::setup::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend {
        is_failed: true,
        ..super::super::port::Backend::new()
    }));
    let mut engine = super::super::setup::open(profile.clone(), std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let worker = super::super::principal("local:worker", kiln_web_service::engine::Role::Worker);
    engine.configure_runbooks(super::super::registry::build(true))?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-rerun", &op)?;

    let failed_dispatch = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "rb-fail-1", "target": "onixresearch/kiln@main"}),
        &op,
    )?;
    assert_eq!(failed_dispatch.status, 201);
    let failed_json = super::super::json_body(&failed_dispatch)?;
    assert_eq!(
        super::super::ptr(&failed_json, "/source_revision")?,
        &serde_json::json!(rev1)
    );
    assert_eq!(
        super::super::ptr(&failed_json, "/run/outcome")?,
        &serde_json::json!("DomainFailure")
    );
    let failed_run_id = super::super::ptr_str(&failed_json, "/run_id")?;

    let repo_path = profile
        .projects
        .first()
        .ok_or("project missing")?
        .repository_path
        .clone();
    let rev2 = super::super::setup::commit_branch_update(&repo_path)?;
    assert_ne!(rev1, rev2);
    {
        let mut guard = backend.lock();
        guard.is_failed = false;
        guard.is_terminal = true;
    }

    let latest_refused = super::super::call_as(
        &mut engine,
        "POST",
        &format!("/api/runs/{failed_run_id}/rerun"),
        serde_json::json!({"request_id": "rerun-latest-refused", "mode": "latest"}),
        &op,
    )?;
    assert_eq!(latest_refused.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&latest_refused)?, "/code")?,
        &serde_json::json!("runbook_retry_requires_exact_source")
    );
    check_exact_and_failed_reruns(&mut engine, &failed_run_id, &rev1, &op, &worker)
}

fn dispatch_failed_pair(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let mut_fail = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({"request_id": "auto-mut-fail", "target": "onixresearch/kiln@main"}),
        op,
    )?;
    assert_eq!(mut_fail.status, 201);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&mut_fail)?, "/run/outcome")?,
        &serde_json::json!("DomainFailure")
    );
    let ro_fail = super::super::call_as(
        engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({
            "request_id": "auto-ro-fail",
            "target": "onixresearch/kiln@main",
            "params": {"target_dir": "src"}
        }),
        op,
    )?;
    assert_eq!(ro_fail.status, 201);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&ro_fail)?, "/run/outcome")?,
        &serde_json::json!("DomainFailure")
    );
    Ok(())
}

pub fn run_auto_retry_skips() -> super::super::TestResult {
    let (_root, mut profile, _rev) = super::super::setup::fixture()?;
    profile
        .projects
        .first_mut()
        .ok_or("project missing")?
        .retry_failed = 2;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend {
        is_failed: true,
        ..super::super::port::Backend::new()
    }));
    let mut engine = super::super::setup::open(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);
    engine.configure_runbooks(super::super::registry::build(true))?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-auto-retry", &op)?;

    dispatch_failed_pair(&mut engine, &op)?;
    assert_eq!(backend.lock().dispatches, 2);

    {
        let mut guard = backend.lock();
        guard.is_failed = false;
        guard.is_terminal = true;
    }
    engine.poll().map_err(|e| format!("poll 1: {e}"))?;
    engine.poll().map_err(|e| format!("poll 2: {e}"))?;
    assert_eq!(backend.lock().dispatches, 2);

    let runs = super::super::call_as(
        &mut engine,
        "GET",
        "/api/runs",
        serde_json::Value::Null,
        &viewer,
    )?;
    assert_eq!(runs.status, 200);
    let runs_json = super::super::json_body(&runs)?;
    let items = super::super::ptr(&runs_json, "/runs")?
        .as_array()
        .ok_or("runs is not an array")?;
    assert_eq!(items.len(), 2);
    Ok(())
}
