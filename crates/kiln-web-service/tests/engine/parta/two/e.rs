use std::os::unix::fs::PermissionsExt as _;

#[test]
fn restart_removes_only_owned_unadmitted_log_files_and_recovers_publication_pairs()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "orphan")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    let upload = crate::support::chunks::log_upload(&run, "stdout", 0, b"kept", false)?;
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            upload,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    let retained = crate::support::chunks::stored_log(&profile)?;
    drop(engine);
    let pair = retained.with_extension("tmp");
    std::fs::hard_link(&retained, &pair).map_err(crate::support::err)?;
    let orphan = profile.state_directory.join("logs").join("a".repeat(64));
    std::fs::write(&orphan, b"unadmitted").map_err(crate::support::err)?;
    std::fs::set_permissions(&orphan, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    assert!(!pair.exists());
    assert!(!orphan.exists());
    let captured = crate::support::client::value(&crate::support::chunks::read_capture(
        &mut engine,
        &path,
        "stdout",
        0,
        4,
    )?)?;
    assert_eq!(crate::support::client::field(&captured, "text")?, "kept");
    drop(engine);
    std::os::unix::fs::symlink(&retained, &orphan).map_err(crate::support::err)?;
    assert!(crate::support::env::try_open(profile, backend).is_err());
    Ok(())
}

fn assert_reconcile_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    reconcile_path: &str,
) -> crate::support::TestResult {
    for (path, body, role, status) in [
        (
            reconcile_path.to_owned(),
            serde_json::json!({}),
            kiln_web_service::engine::Role::Viewer,
            403,
        ),
        (
            reconcile_path.to_owned(),
            serde_json::json!({}),
            kiln_web_service::engine::Role::Worker,
            403,
        ),
        (
            "/api/runs/no-such-run/reconcile".to_owned(),
            serde_json::json!({}),
            kiln_web_service::engine::Role::Operator,
            404,
        ),
        (
            "/api/runs/bad%20id/reconcile".to_owned(),
            serde_json::json!({}),
            kiln_web_service::engine::Role::Operator,
            400,
        ),
        (
            reconcile_path.to_owned(),
            serde_json::json!({"unexpected": true}),
            kiln_web_service::engine::Role::Operator,
            400,
        ),
        (
            reconcile_path.to_owned(),
            serde_json::json!({"request_id": "bad id!"}),
            kiln_web_service::engine::Role::Operator,
            400,
        ),
        (
            format!("{reconcile_path}?extra=1"),
            serde_json::json!({}),
            kiln_web_service::engine::Role::Operator,
            400,
        ),
    ] {
        assert_eq!(
            crate::support::client::call(engine, "POST", &path, body, role)?.status,
            status
        );
    }
    Ok(())
}

fn assert_single_run_count(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    let runs = crate::support::client::value(&crate::support::client::get(
        engine,
        "/api/runs",
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&runs, "runs")?
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    Ok(())
}

fn assert_reconcile_unresolved(
    engine: &mut kiln_web_service::engine::Engine,
    reconcile_path: &str,
    run_id: &str,
) -> crate::support::TestResult {
    let unreachable = crate::support::client::call(
        engine,
        "POST",
        reconcile_path,
        serde_json::json!({"request_id": "probe-1"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(unreachable.status, 200);
    let body = crate::support::client::value(&unreachable)?;
    assert_eq!(crate::support::client::field(&body, "still_unknown")?, true);
    assert_eq!(crate::support::client::field(&body, "reconciled")?, false);
    assert_eq!(crate::support::client::field(&body, "outcome")?, "Unknown");
    assert_eq!(crate::support::client::field(&body, "phase")?, "unknown");
    assert_eq!(
        crate::support::client::field(&body, "error_code")?,
        "provider_unavailable"
    );
    assert_eq!(body.pointer("/run/id"), Some(&serde_json::json!(run_id)));
    assert_single_run_count(engine)
}

// r[verify kiln.web.run_supersession_and_reconcile]
// r[verify kiln.web.run_supersession_and_reconcile.scenario.unknown]
#[test]
fn reconcile_endpoint_refreshes_unknown_runs_without_creating_replacement_runs()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        reconcile_fail: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let started = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "reconcile-unknown",
    )?)?;
    let run_id = crate::support::client::str_field(&started, "id")?.to_owned();
    assert_eq!(
        crate::support::client::field(&started, "outcome")?,
        "Unknown"
    );
    let reconcile_path = format!("/api/runs/{run_id}/reconcile");
    assert_reconcile_rejections(&mut engine, &reconcile_path)?;
    assert_reconcile_unresolved(&mut engine, &reconcile_path, &run_id)?;

    {
        let mut state = backend.lock();
        state.reconcile_fail = false;
        state.is_terminal = true;
        state.sequence = 1;
    }
    let resolved = crate::support::client::call(
        &mut engine,
        "POST",
        &reconcile_path,
        serde_json::json!({"request_id": "probe-2"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(resolved.status, 200);
    let body = crate::support::client::value(&resolved)?;
    assert_eq!(
        crate::support::client::field(&body, "still_unknown")?,
        false
    );
    assert_eq!(crate::support::client::field(&body, "reconciled")?, true);
    assert_eq!(crate::support::client::field(&body, "outcome")?, "Success");
    assert_eq!(crate::support::client::field(&body, "phase")?, "terminal");
    assert!(crate::support::client::field(&body, "error_code")?.is_null());
    assert_eq!(body.pointer("/run/id"), Some(&serde_json::json!(run_id)));
    assert_eq!(
        body.pointer("/run/outcome"),
        Some(&serde_json::json!("Success"))
    );
    assert_single_run_count(&mut engine)
}
