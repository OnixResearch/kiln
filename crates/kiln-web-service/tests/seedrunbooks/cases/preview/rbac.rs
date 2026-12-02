fn check_ungranted_mutating(
    engine: &mut kiln_web_service::engine::Engine,
    op_ungranted: &kiln_web_service::access::Principal,
) -> super::super::super::TestResult {
    let ungranted_resp = super::super::super::post(
        engine,
        "/api/runbooks/flake-update/preview",
        serde_json::json!({
            "target": "onixresearch/kiln@refs/heads/main",
            "params": { "update_scope": "nixpkgs", "run_check": true }
        }),
        op_ungranted,
    )?;
    assert_eq!(ungranted_resp.status, 200);
    let uj = super::super::super::json_body(&ungranted_resp)?;
    assert_eq!(
        super::super::super::ptr(&uj, "/schema")?,
        &serde_json::json!(kiln_web_service::runbooks::RUNBOOK_PREVIEW_SCHEMA)
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/dry_run")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/can_dispatch")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/dispatch_refusal")?,
        &serde_json::json!("runbook_grant_required")
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/approval_gate")?,
        &serde_json::json!("kiln_publication")
    );
    assert_eq!(
        super::super::super::ptr(&uj, "/bundle_pin_verified")?,
        &serde_json::json!(true)
    );
    Ok(())
}

pub fn check_viewer_worker_and_ungranted(
    engine: &mut kiln_web_service::engine::Engine,
    op_ungranted: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
    worker: &kiln_web_service::access::Principal,
) -> super::super::super::TestResult {
    let target = serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main" });
    let v_resp = super::super::super::post(
        engine,
        "/api/runbooks/security-audit/preview",
        target.clone(),
        viewer,
    )?;
    assert_eq!(v_resp.status, 403);
    assert_eq!(
        super::super::super::ptr(&super::super::super::json_body(&v_resp)?, "/code")?,
        &serde_json::json!("operator_required")
    );

    let w_resp = super::super::super::post(
        engine,
        "/api/runbooks/security-audit/preview",
        target,
        worker,
    )?;
    assert_eq!(w_resp.status, 403);
    assert_eq!(
        super::super::super::ptr(&super::super::super::json_body(&w_resp)?, "/code")?,
        &serde_json::json!("worker_scope")
    );
    check_ungranted_mutating(engine, op_ungranted)
}

pub fn check_granted_single(
    engine: &mut kiln_web_service::engine::Engine,
    op_granted: &kiln_web_service::access::Principal,
    op_ungranted: &kiln_web_service::access::Principal,
) -> super::super::super::TestResult {
    let ungranted_ro = super::super::super::post(
        engine,
        "/api/runbooks/security-audit/preview",
        serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main" }),
        op_ungranted,
    )?;
    assert_eq!(ungranted_ro.status, 200);
    let uro = super::super::super::json_body(&ungranted_ro)?;
    assert_eq!(
        super::super::super::ptr(&uro, "/dry_run")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(&uro, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::super::ptr(&uro, "/can_dispatch")?,
        &serde_json::json!(true)
    );
    assert!(super::super::super::ptr(&uro, "/dispatch_refusal")?.is_null());

    let granted_single = super::super::super::post(
        engine,
        "/api/runbooks/flake-update/preview",
        serde_json::json!({
            "target": "onixresearch/kiln@refs/heads/main",
            "params": { "update_scope": "nixpkgs", "run_check": true }
        }),
        op_granted,
    )?;
    assert_eq!(granted_single.status, 200);
    let gsj = super::super::super::json_body(&granted_single)?;
    assert_eq!(
        super::super::super::ptr(&gsj, "/dry_run")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(&gsj, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::super::ptr(&gsj, "/can_dispatch")?,
        &serde_json::json!(true)
    );
    assert!(super::super::super::ptr(&gsj, "/dispatch_refusal")?.is_null());
    assert_eq!(
        super::super::super::ptr(&gsj, "/bundle_pin_verified")?,
        &serde_json::json!(true)
    );
    Ok(())
}
