use base64::Engine as _;

fn run_scan_script(
    dir: &std::path::Path,
    expected_sec_rev: &str,
) -> super::super::TestResult<Vec<u8>> {
    let script_path = super::super::catalog_dir()?.join(
        "packs/kiln-seed-runbooks/workflow-templates/security-audit/assets/run-security-audit.py",
    );
    let target_checkout = dir.join("repos/kiln-security-audit");
    let receipt_out = dir.join("security-audit-receipt.json");
    let cargo_target = dir.join("cargo-target/security-audit");
    let script_output = super::super::hermetic_asset_script_command(
        std::ffi::OsStr::new("python3"),
        &script_path,
        &target_checkout,
        &cargo_target,
    )
    .args([".", "all", "false"])
    .env("KILN_RECEIPT_PATH", &receipt_out)
    .env("LATTICE_SOURCE_REPOSITORY", "onixresearch/kiln")
    .env("LATTICE_SOURCE_REVISION", expected_sec_rev)
    .output()?;
    assert!(
        script_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&script_output.stderr)
    );
    let receipt_bytes = std::fs::read(&receipt_out)?;
    let receipt_json: serde_json::Value = serde_json::from_slice(&receipt_bytes)?;
    assert_eq!(
        super::super::ptr(&receipt_json, "/schema")?,
        &serde_json::json!("kiln.runbook.security-audit-receipt.v1")
    );
    assert_eq!(
        super::super::ptr(&receipt_json, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&receipt_json, "/mode")?,
        &serde_json::json!("read_only")
    );
    assert_eq!(
        super::super::ptr(&receipt_json, "/source_revision")?,
        &serde_json::json!(expected_sec_rev)
    );
    Ok(receipt_bytes)
}

fn dispatch_scan_run(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult<serde_json::Value> {
    let disp = super::super::post(
        engine,
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({
            "request_id": "audit-e2e-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": { "audit_scope": "all", "strict": false }
        }),
        op,
    )?;
    assert_eq!(disp.status, 201);
    let disp_json = super::super::json_body(&disp)?;
    assert_eq!(
        super::super::ptr(&disp_json, "/mode")?,
        &serde_json::json!("read_only")
    );
    assert_eq!(
        super::super::ptr(&disp_json, "/approval_gate")?,
        &serde_json::json!("none")
    );
    assert_eq!(
        super::super::ptr(&disp_json, "/run/phase")?,
        &serde_json::json!("active"),
        "unexpected run phase: {disp_json}"
    );
    assert!(
        !super::super::ptr(&disp_json, "/run/execution")?.is_null(),
        "missing execution: {disp_json}"
    );
    Ok(disp_json)
}

fn upload_provenance_report(
    engine: &mut kiln_web_service::engine::Engine,
    disp_json: &serde_json::Value,
    run_id: &str,
    receipt_bytes: &[u8],
    worker: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let binding_resp = super::super::get_with_work(
        engine,
        &format!("/api/runs/{run_id}/execution-binding"),
        worker,
        &kiln_web_service::rollups::ImplementationWorkIndex::Unconfigured,
    )?;
    assert_eq!(binding_resp.status, 200);
    let binding = super::super::json_body(&binding_resp)?;
    let node_id = super::super::ptr_str(&binding, "/plan/nodes/0/id")?;
    let attempt_id = super::super::ptr_str(disp_json, "/run/attempt_id")?;
    let source_revision = super::super::ptr_str(disp_json, "/run/source_revision")?;
    let execution = super::super::ptr(disp_json, "/run/execution")?.clone();

    let report_resp = super::super::post(
        engine,
        &format!("/api/runs/{run_id}/reports"),
        serde_json::json!({
            "run_id": run_id,
            "source_revision": source_revision,
            "attempt_id": attempt_id,
            "execution": execution,
            "node_id": node_id,
            "kind": "provenance",
            "name": "security-audit-receipt.json",
            "blake3": blake3::hash(receipt_bytes).to_hex().to_string(),
            "body_base64": base64::engine::general_purpose::STANDARD.encode(receipt_bytes),
        }),
        worker,
    )?;
    assert_eq!(
        report_resp.status,
        201,
        "body: {}",
        super::super::json_body(&report_resp)?
    );
    Ok(())
}

fn check_rollup_provenance(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
    viewer: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let rollup_resp = super::super::get_with_work(
        engine,
        &format!("/api/runbooks/dispatches/{run_id}/rollup"),
        viewer,
        &kiln_web_service::rollups::ImplementationWorkIndex::Unconfigured,
    )?;
    assert_eq!(rollup_resp.status, 200);
    let rollup = super::super::json_body(&rollup_resp)?;
    assert_eq!(
        super::super::ptr(&rollup, "/schema")?,
        &serde_json::json!(kiln_web_service::rollups::RUNBOOK_ROLLUP_SCHEMA)
    );
    assert_eq!(
        super::super::ptr(&rollup, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&rollup, "/targets/0/verification_receipt/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(
            &rollup,
            "/targets/0/verification_receipt/run_reports/0/kind"
        )?,
        &serde_json::json!("provenance")
    );
    assert_eq!(
        super::super::ptr(
            &rollup,
            "/targets/0/verification_receipt/run_reports/0/name"
        )?,
        &serde_json::json!("security-audit-receipt.json")
    );
    Ok(())
}

pub fn run_readonly_rollup() -> super::super::TestResult {
    let reg = super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (profile, backend, revisions) = super::super::setup::build_service(dir.path(), &reg)?;
    let mut engine =
        super::super::setup::open_engine_with_ports(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let worker = super::super::principal("worker:w1", kiln_web_service::engine::Role::Worker);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);

    let enroll = super::super::post(
        &mut engine,
        "/api/projects",
        serde_json::json!({"project_id": "kiln-security-audit", "request_id": "enroll-audit"}),
        &op,
    )?;
    assert_eq!(enroll.status, 200);
    engine.configure_runbooks(reg)?;
    engine.configure_runbooks_dir(&super::super::catalog_dir()?)?;

    let disp_json = dispatch_scan_run(&mut engine, &op)?;
    let run_id = super::super::ptr_str(&disp_json, "/run_id")?;
    let expected_sec_rev = revisions
        .get("kiln-security-audit")
        .ok_or("missing revision")?;
    let receipt_bytes = run_scan_script(dir.path(), expected_sec_rev)?;
    upload_provenance_report(&mut engine, &disp_json, &run_id, &receipt_bytes, &worker)?;

    {
        let mut guard = backend.lock();
        guard.is_terminal = true;
        guard.sequence = guard.sequence.saturating_add(1);
    }
    engine.poll().map_err(|e| format!("poll: {e}"))?;
    check_rollup_provenance(&mut engine, &run_id, &viewer)
}
