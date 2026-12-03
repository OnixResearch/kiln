fn run_worker_asset_scripts(dir: &std::path::Path) -> super::super::TestResult {
    let rb_dir = super::super::catalog_dir()?;
    let scaffold_repo = dir.join("repos/kiln-license-ci-scaffold");
    let scaffold_target = dir.join("cargo-target/scaffold");
    let scaffold_script = rb_dir.join(
        "packs/kiln-seed-runbooks/workflow-templates/license-ci-scaffold/assets/run-license-ci-scaffold.py",
    );
    let scaffold_out = super::super::hermetic_asset_script_command(
        std::ffi::OsStr::new("python3"),
        &scaffold_script,
        &scaffold_repo,
        &scaffold_target,
    )
    .args(["mit-or-apache-2.0", "rust-and-nix", "false"])
    .output()?;
    assert!(
        scaffold_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&scaffold_out.stderr)
    );
    assert!(scaffold_repo.join("LICENSE").is_file());
    assert!(scaffold_repo.join(".github/workflows/ci.yml").is_file());
    assert!(
        scaffold_target.is_dir(),
        "expected scaffold cargo check to use isolated CARGO_TARGET_DIR {}",
        scaffold_target.display()
    );

    let release_repo = dir.join("repos/kiln-release-cut");
    let release_target = dir.join("cargo-target/release");
    let release_script = rb_dir
        .join("packs/kiln-seed-runbooks/workflow-templates/release-cut/assets/run-release-cut.py");
    let release_out = super::super::hermetic_asset_script_command(
        std::ffi::OsStr::new("python3"),
        &release_script,
        &release_repo,
        &release_target,
    )
    .args(["Cargo.toml", "rc", "patch", "true"])
    .output()?;
    assert!(
        release_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&release_out.stderr)
    );
    assert!(
        release_target.is_dir(),
        "expected release-cut cargo test to use isolated CARGO_TARGET_DIR {}",
        release_target.display()
    );
    let release_bytes = std::fs::read(release_repo.join("release-cut-receipt.json"))?;
    let release_receipt: serde_json::Value = serde_json::from_slice(&release_bytes)?;
    assert_eq!(
        super::super::ptr(&release_receipt, "/approval_gate")?,
        &serde_json::json!("kiln_publication")
    );
    assert_eq!(
        super::super::ptr(&release_receipt, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&release_receipt, "/candidate_tag")?,
        &serde_json::json!("v0.1.1-rc.1")
    );
    Ok(())
}

fn check_write_rollup(
    engine: &mut kiln_web_service::engine::Engine,
    impl_db: &std::path::Path,
    run_id: &str,
    viewer: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let impl_work = kiln_web_service::rollups::load_implementation_work_index(impl_db);
    let rollup_resp = super::super::get_with_work(
        engine,
        &format!("/api/runbooks/dispatches/{run_id}/rollup"),
        viewer,
        &impl_work,
    )?;
    assert_eq!(rollup_resp.status, 200);
    let rollup = super::super::json_body(&rollup_resp)?;
    assert_eq!(
        super::super::ptr(&rollup, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::ptr(&rollup, "/targets/0/pull_requests/0/url")?,
        &serde_json::json!("https://github.com/onixresearch/kiln/pull/999")
    );
    assert_eq!(
        super::super::ptr(
            &rollup,
            "/targets/0/verification_receipt/implementation_observation_status"
        )?,
        &serde_json::json!("available")
    );
    assert_eq!(
        super::super::ptr(
            &rollup,
            "/targets/0/verification_receipt/implementation_verification/verification_outcome"
        )?,
        &serde_json::json!("Verified")
    );
    assert_eq!(
        super::super::ptr(
            &rollup,
            "/targets/0/verification_receipt/implementation_verification/run_id"
        )?,
        &serde_json::json!(run_id)
    );
    Ok(())
}

fn enroll_and_check_ungranted(
    engine: &mut kiln_web_service::engine::Engine,
    reg: kiln_web_service::runbooks::RunbookRegistry,
    op_granted: &kiln_web_service::access::Principal,
    op_ungranted: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    for id in [
        "kiln-flake-update",
        "kiln-license-ci-scaffold",
        "kiln-release-cut",
    ] {
        let resp = super::super::post(
            engine,
            "/api/projects",
            serde_json::json!({ "project_id": id, "request_id": format!("enroll-{id}") }),
            op_granted,
        )?;
        assert_eq!(resp.status, 200);
    }
    engine.configure_runbooks(reg)?;
    engine.configure_runbooks_dir(&super::super::catalog_dir()?)?;
    for id in ["flake-update", "license-ci-scaffold", "release-cut"] {
        let denied = super::super::post(
            engine,
            &format!("/api/runbooks/{id}/dispatch"),
            serde_json::json!({
                "request_id": format!("denied-{id}"),
                "target": "onixresearch/kiln@refs/heads/main"
            }),
            op_ungranted,
        )?;
        assert_eq!(denied.status, 403);
        assert_eq!(
            super::super::ptr(&super::super::json_body(&denied)?, "/code")?,
            &serde_json::json!("runbook_grant_required")
        );
    }
    Ok(())
}

pub fn run_write_approval_and_rollup() -> super::super::TestResult {
    let reg = super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (profile, backend, revisions) = super::super::setup::build_service(dir.path(), &reg)?;
    let mut engine =
        super::super::setup::open_engine_with_ports(profile, std::sync::Arc::clone(&backend))?;
    let op_granted =
        super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    let op_ungranted =
        super::super::principal("local:other", kiln_web_service::engine::Role::Operator);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);

    enroll_and_check_ungranted(&mut engine, reg, &op_granted, &op_ungranted)?;
    run_worker_asset_scripts(dir.path())?;

    let disp = super::super::post(
        &mut engine,
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({
            "request_id": "flake-e2e-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": { "update_scope": "nixpkgs", "run_check": true }
        }),
        &op_granted,
    )?;
    assert_eq!(disp.status, 201);
    let disp_json = super::super::json_body(&disp)?;
    let run_id = super::super::ptr_str(&disp_json, "/run_id")?;
    assert_eq!(
        super::super::ptr(&disp_json, "/approval_gate")?,
        &serde_json::json!("kiln_publication")
    );

    let impl_db = dir.path().join("impl-work.sqlite");
    let sha = revisions
        .get("kiln-flake-update")
        .ok_or("missing kiln-flake-update revision")?;
    super::ledger::seed_verified_publication(&impl_db, sha, &run_id)?;
    check_write_rollup(&mut engine, &impl_db, &run_id, &viewer)
}
