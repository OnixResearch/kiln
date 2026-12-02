struct DriftCtx<'a> {
    engine: &'a mut kiln_web_service::engine::Engine,
    backend: &'a parking_lot::Mutex<super::super::port::Backend>,
    runbooks_file: &'a std::path::Path,
}

fn check_mode_drift(
    ctx: &mut DriftCtx<'_>,
    ro_run_id: &str,
    op: &kiln_web_service::access::Principal,
    other_op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let mut mode_drifted = super::super::registry::build(true);
    mode_drifted
        .runbooks
        .first_mut()
        .ok_or("runbook missing")?
        .mode = kiln_web_service::runbooks::RunbookMode::Mutating;
    mode_drifted
        .grants
        .first_mut()
        .ok_or("grant missing")?
        .runbooks
        .push("security-audit".into());
    super::super::write_registry(ctx.runbooks_file, &mode_drifted)?;

    let denied = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-mode-ungranted", "mode": "exact"}),
        other_op,
    )?;
    assert_eq!(denied.status, 403);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&denied)?, "/code")?,
        &serde_json::json!("runbook_grant_required")
    );

    let conflict = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-mode-granted", "mode": "exact"}),
        op,
    )?;
    assert_eq!(conflict.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&conflict)?, "/code")?,
        &serde_json::json!("runbook_mode_changed")
    );
    assert_eq!(ctx.backend.lock().dispatches, 2);
    Ok(())
}

fn check_target_and_def_drift(
    ctx: &mut DriftCtx<'_>,
    ro_run_id: &str,
    sha_run_id: &str,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    super::super::write_registry(ctx.runbooks_file, &super::super::registry::build(false))?;
    let sha_conflict = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{sha_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-sha-disabled", "mode": "exact"}),
        op,
    )?;
    assert_eq!(sha_conflict.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&sha_conflict)?, "/code")?,
        &serde_json::json!("runbook_target_not_allowed")
    );

    let mut ref_removed = super::super::registry::build(true);
    ref_removed
        .runbooks
        .first_mut()
        .ok_or("runbook missing")?
        .allowed_targets
        .first_mut()
        .ok_or("target missing")?
        .references = vec!["refs/heads/release".into()];
    super::super::write_registry(ctx.runbooks_file, &ref_removed)?;
    let ref_conflict = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-ref-removed", "mode": "exact"}),
        op,
    )?;
    assert_eq!(ref_conflict.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&ref_conflict)?, "/code")?,
        &serde_json::json!("runbook_target_not_allowed")
    );

    check_definition_and_delete_drift(ctx, ro_run_id, op)
}

fn check_definition_and_delete_drift(
    ctx: &mut DriftCtx<'_>,
    ro_run_id: &str,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let mut rev_changed = super::super::registry::build(true);
    rev_changed
        .runbooks
        .first_mut()
        .ok_or("runbook missing")?
        .lattice
        .workflow_revision = "f".repeat(64);
    super::super::write_registry(ctx.runbooks_file, &rev_changed)?;
    let rev_conflict = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-wf-rev", "mode": "exact"}),
        op,
    )?;
    assert_eq!(rev_conflict.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&rev_conflict)?, "/code")?,
        &serde_json::json!("runbook_definition_changed")
    );

    let mut deleted = super::super::registry::build(true);
    deleted.runbooks.retain(|r| r.id != "security-audit");
    super::super::write_registry(ctx.runbooks_file, &deleted)?;
    let not_found = super::super::call_as(
        ctx.engine,
        "POST",
        &format!("/api/runs/{ro_run_id}/rerun"),
        serde_json::json!({"request_id": "drift-deleted", "mode": "exact"}),
        op,
    )?;
    assert_eq!(not_found.status, 404);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&not_found)?, "/code")?,
        &serde_json::json!("runbook_not_found")
    );
    assert_eq!(ctx.backend.lock().dispatches, 2);
    Ok(())
}

pub fn run_rerun_drift() -> super::super::TestResult {
    let (root, mut profile, rev) = super::super::setup::fixture()?;
    profile
        .projects
        .first_mut()
        .ok_or("project missing")?
        .admitted_references
        .push("refs/heads/release".into());
    let runbooks_file = root.path().join("runbooks.json");
    super::super::write_registry(&runbooks_file, &super::super::registry::build(true))?;

    let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::super::port::Backend {
        is_terminal: true,
        ..super::super::port::Backend::new()
    }));
    let mut engine = super::super::setup::open(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let other_op = super::super::principal("local:other", kiln_web_service::engine::Role::Operator);
    engine.configure_runbooks_path(&runbooks_file)?;
    super::super::setup::enroll_fixture(&mut engine, "enroll-drift", &op)?;

    let ro_dispatch = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({
            "request_id": "drift-ro-1",
            "target": "onixresearch/kiln@main",
            "params": {"target_dir": "src"}
        }),
        &other_op,
    )?;
    assert_eq!(ro_dispatch.status, 201);
    let ro_run_id = super::super::ptr_str(&super::super::json_body(&ro_dispatch)?, "/run_id")?;

    let sha_dispatch = super::super::call_as(
        &mut engine,
        "POST",
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({
            "request_id": "drift-sha-1",
            "target": format!("onixresearch/kiln@{rev}")
        }),
        &op,
    )?;
    assert_eq!(sha_dispatch.status, 201);
    let sha_run_id = super::super::ptr_str(&super::super::json_body(&sha_dispatch)?, "/run_id")?;
    assert_eq!(backend.lock().dispatches, 2);

    let mut ctx = DriftCtx {
        engine: &mut engine,
        backend: &backend,
        runbooks_file: &runbooks_file,
    };
    check_mode_drift(&mut ctx, &ro_run_id, &op, &other_op)?;
    check_target_and_def_drift(&mut ctx, &ro_run_id, &sha_run_id, &op)
}
