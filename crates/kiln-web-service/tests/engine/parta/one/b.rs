fn assert_binding_role_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
) -> crate::support::TestResult {
    for role in [
        kiln_web_service::engine::Role::Worker,
        kiln_web_service::engine::Role::Operator,
    ] {
        assert_eq!(
            crate::support::client::get(engine, "/api/runs/missing/execution-binding", role)?
                .status,
            404
        );
        assert_eq!(
            crate::support::client::get(engine, &format!("{path}?refresh=true"), role)?.status,
            400
        );
        assert_eq!(
            crate::support::client::call(engine, "GET", path, serde_json::json!({}), role)?.status,
            400
        );
        assert_eq!(
            crate::support::client::call(engine, "POST", path, serde_json::json!({}), role)?.status,
            400
        );
    }
    Ok(())
}

#[test]
fn execution_binding_authorization_and_request_shape_fail_closed() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "binding-auth",
    )?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/execution-binding");
    for candidate in [path.as_str(), "/api/runs/missing/execution-binding"] {
        assert_eq!(
            crate::support::client::get(
                &mut engine,
                candidate,
                kiln_web_service::engine::Role::Viewer,
            )?
            .status,
            403
        );
    }
    assert_binding_role_rejections(&mut engine, &path)?;
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &format!("/api/runs/{id}"),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        403
    );
    let state = backend.lock();
    assert_eq!(
        (
            state.dispatches,
            state.recoveries,
            state.observations,
            state.controls
        ),
        (1, 0, 0, 0)
    );
    Ok(())
}

#[test]
fn missing_worker_capture_never_falls_back_to_provider_logs_after_restart()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "capture-only",
    )?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    for stream in ["stdout", "stderr"] {
        let response = crate::support::client::get(
            &mut engine,
            &format!("/api/runs/{id}/logs?node_id=job&stream={stream}&cursor=0&max_bytes=8"),
            kiln_web_service::engine::Role::Viewer,
        )?;
        assert_eq!(response.status, 200);
        let chunk = crate::support::client::value(&response)?;
        assert_eq!(
            crate::support::client::field(&chunk, "source")?,
            "worker-capture"
        );
        assert_eq!(crate::support::client::field(&chunk, "text")?, "");
        assert_eq!(crate::support::client::field(&chunk, "next_cursor")?, 0);
        assert_eq!(crate::support::client::field(&chunk, "retained")?, false);
    }
    let state = backend.lock();
    assert_eq!(
        (
            state.dispatches,
            state.recoveries,
            state.observations,
            state.controls
        ),
        (1, 0, 0, 0)
    );
    Ok(())
}

#[test]
fn native_log_cursor_gap_and_bounds_are_preserved() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/logs");
    let response = crate::support::client::get(
        &mut engine,
        &format!("{path}?node_id=job&stream=diagnostic&cursor=0&max_bytes=3"),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    let chunk = crate::support::client::value(&response)?;
    assert_eq!(crate::support::client::field(&chunk, "cursor")?, 4);
    assert_eq!(crate::support::client::field(&chunk, "next_cursor")?, 7);
    assert_eq!(crate::support::client::field(&chunk, "text")?, "lin");
    assert_eq!(crate::support::client::field(&chunk, "gap")?, true);
    assert_eq!(crate::support::client::field(&chunk, "retained")?, true);
    assert_eq!(
        crate::support::client::field(&chunk, "source")?,
        "native-provider"
    );
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &format!("{path}?node_id=job&stream=diagnostic&cursor=0&max_bytes=4097"),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &format!("{path}?node_id=unknown&stream=diagnostic&cursor=0&max_bytes=3"),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    Ok(())
}
