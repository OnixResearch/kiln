fn add_confined_project(
    dir: &std::path::Path,
    profile: &mut kiln_web_service::profile::ServiceProfile,
    reg: &mut kiln_web_service::runbooks::RunbookRegistry,
) -> super::super::TestResult {
    let mut scoped_project = profile.projects.first().ok_or("missing project")?.clone();
    let scoped_repo = dir.join("repos/kiln-scoped");
    let _rev = super::super::setup::init_git_repo(
        &scoped_repo,
        &[(
            "crates/kiln-core/Cargo.toml",
            b"[package]\nname = \"scoped\"\nversion = \"0.1.0\"\n",
        )],
    )?;
    scoped_project.id = "kiln-scoped".into();
    scoped_project.label = "kiln-scoped".into();
    scoped_project.repository_path = scoped_repo;
    scoped_project.workflow.socket_path = dir.join("kiln-scoped.sock");
    scoped_project.scope = Some(serde_json::from_value(serde_json::json!({
        "root": "crates/kiln-core"
    }))?);
    profile.projects.push(scoped_project);

    let mut scoped_rb = reg
        .find("flake-update")
        .ok_or("missing flake-update")?
        .clone();
    scoped_rb.id = "scoped-rb".into();
    scoped_rb.allowed_targets = vec![kiln_web_service::runbooks::RunbookTarget {
        repository: "onixresearch/kiln".into(),
        project_id: "kiln-scoped".into(),
        references: vec!["refs/heads/main".into()],
        allow_commit_sha: true,
    }];
    if let Some(fanout) = scoped_rb.fanout.as_mut() {
        fanout.write_scopes = vec!["crates/kiln-core".into()];
    }
    reg.runbooks.push(scoped_rb);
    Ok(())
}

fn assert_path_preview_cases(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    for bad_scope in ["docs", "."] {
        let resp = super::super::post(
            engine,
            "/api/runbooks/scoped-rb/preview",
            serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main", "scope_path": bad_scope }),
            op,
        )?;
        assert_eq!(resp.status, 400);
        assert_eq!(
            super::super::ptr(&super::super::json_body(&resp)?, "/code")?,
            &serde_json::json!("fanout_scope_widening")
        );
    }

    let resp_unscoped = super::super::post(
        engine,
        "/api/runbooks/flake-update/preview",
        serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main", "scope_path": "Cargo.toml" }),
        op,
    )?;
    assert_eq!(resp_unscoped.status, 400);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&resp_unscoped)?, "/code")?,
        &serde_json::json!("fanout_scope_widening")
    );

    let resp_ro = super::super::post(
        engine,
        "/api/runbooks/security-audit/preview",
        serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main", "scope_path": "docs" }),
        op,
    )?;
    assert_eq!(resp_ro.status, 400);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&resp_ro)?, "/code")?,
        &serde_json::json!("fanout_scope_invalid")
    );

    let resp_ok = super::super::post(
        engine,
        "/api/runbooks/scoped-rb/preview",
        serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main", "scope_path": "crates/kiln-core/src" }),
        op,
    )?;
    assert_eq!(resp_ok.status, 200);
    assert_eq!(
        super::super::ptr(
            &super::super::json_body(&resp_ok)?,
            "/targets/0/write_scopes"
        )?,
        &serde_json::json!(["onixresearch/kiln crates/kiln-core/src"])
    );
    Ok(())
}

pub fn run_path_containment() -> super::super::TestResult {
    let mut reg = super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (mut profile, backend, _revisions) = super::super::setup::build_service(dir.path(), &reg)?;
    add_confined_project(dir.path(), &mut profile, &mut reg)?;

    let mut engine =
        super::super::setup::open_engine_with_ports(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    for id in ["kiln-flake-update", "kiln-security-audit", "kiln-scoped"] {
        assert_eq!(
            super::super::post(
                &mut engine,
                "/api/projects",
                serde_json::json!({ "project_id": id, "request_id": format!("enroll-{id}") }),
                &op
            )?
            .status,
            200
        );
    }
    engine.configure_runbooks(reg)?;
    assert_path_preview_cases(&mut engine, &op)
}

fn check_rerun_drift_transitions(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &parking_lot::Mutex<super::super::port::Backend>,
    rb_copy: &std::path::Path,
    run_id: &str,
    op: &kiln_web_service::access::Principal,
) -> super::super::TestResult {
    let bundle_dir = rb_copy.join("packs/kiln-seed-runbooks/workflow-templates/security-audit");
    let script = bundle_dir.join("assets/run-security-audit.py");
    let mut bytes = std::fs::read(&script)?;
    bytes.extend_from_slice(b"\n# tampered\n");
    std::fs::write(&script, &bytes)?;

    let drift_resp = super::super::post(
        engine,
        &format!("/api/runs/{run_id}/rerun"),
        serde_json::json!({ "request_id": "rr-drift", "mode": "exact" }),
        op,
    )?;
    assert_eq!(drift_resp.status, 409);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&drift_resp)?, "/code")?,
        &serde_json::json!("runbook_bundle_drift")
    );
    assert_eq!(backend.lock().dispatches, 1);

    std::fs::remove_dir_all(&bundle_dir)?;
    let missing_resp = super::super::post(
        engine,
        &format!("/api/runs/{run_id}/rerun"),
        serde_json::json!({ "request_id": "rr-missing", "mode": "exact" }),
        op,
    )?;
    assert_eq!(missing_resp.status, 404);
    assert_eq!(
        super::super::ptr(&super::super::json_body(&missing_resp)?, "/code")?,
        &serde_json::json!("runbook_bundle_missing")
    );
    assert_eq!(backend.lock().dispatches, 1);

    super::super::setup::copy_dir_all(
        &super::super::catalog_dir()?
            .join("packs/kiln-seed-runbooks/workflow-templates/security-audit"),
        &bundle_dir,
    )?;
    let ok_resp = super::super::post(
        engine,
        &format!("/api/runs/{run_id}/rerun"),
        serde_json::json!({ "request_id": "rr-ok", "mode": "exact" }),
        op,
    )?;
    assert_eq!(ok_resp.status, 201);
    assert_eq!(backend.lock().dispatches, 2);
    Ok(())
}

pub fn run_rerun_bundle_drift() -> super::super::TestResult {
    let reg = super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (profile, backend, _revisions) = super::super::setup::build_service(dir.path(), &reg)?;
    let mut engine =
        super::super::setup::open_engine_with_ports(profile, std::sync::Arc::clone(&backend))?;
    let op = super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    assert_eq!(
        super::super::post(
            &mut engine,
            "/api/projects",
            serde_json::json!({ "project_id": "kiln-security-audit", "request_id": "enroll-rr-audit" }),
            &op
        )?
        .status,
        200
    );

    let rb_copy = dir.path().join("runbooks");
    super::super::setup::copy_dir_all(&super::super::catalog_dir()?, &rb_copy)?;
    engine.configure_runbooks(reg)?;
    engine.configure_runbooks_dir(&rb_copy)?;

    let disp = super::super::post(
        &mut engine,
        "/api/runbooks/security-audit/dispatch",
        serde_json::json!({
            "request_id": "rr-seed-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": { "audit_scope": "all", "strict": false }
        }),
        &op,
    )?;
    assert_eq!(disp.status, 201);
    let run_id = super::super::ptr_str(&super::super::json_body(&disp)?, "/run_id")?;
    assert_eq!(backend.lock().dispatches, 1);

    {
        let mut guard = backend.lock();
        guard.is_terminal = true;
        guard.sequence = guard.sequence.saturating_add(1);
    }
    engine.poll().map_err(|e| format!("poll: {e}"))?;
    check_rerun_drift_transitions(&mut engine, &backend, &rb_copy, &run_id, &op)
}
