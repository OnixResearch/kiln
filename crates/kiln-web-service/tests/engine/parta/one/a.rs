#[test]
fn execution_binding_projects_persisted_authority_after_restart_without_provider_effects()
-> crate::support::TestResult {
    let (_root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "binding")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/execution-binding");
    let response =
        crate::support::client::get(&mut engine, &path, kiln_web_service::engine::Role::Worker)?;
    assert_eq!(response.status, 200);
    let projection = crate::support::client::value(&response)?;
    let binding: kiln_web_service::worker::ExecutionBinding =
        serde_json::from_slice(&response.body).map_err(crate::support::err)?;
    assert_eq!(Some(&binding.plan), backend.lock().plan.as_ref());
    assert_eq!(binding.binding.run_id, id);
    assert_eq!(binding.binding.project_id, "fixture");
    assert_eq!(
        binding.binding.source.exact_revision.native_id.as_str(),
        revision
    );
    assert_eq!(binding.binding.untrusted, None);
    for key in ["execution", "phase", "outcome", "log_bounds"] {
        assert_eq!(
            crate::support::client::field(&projection, key)?,
            crate::support::client::field(&run, key)?
        );
    }
    drop(engine);

    let mut engine = crate::support::env::open(profile, backend.clone())?;
    for role in [
        kiln_web_service::engine::Role::Operator,
        kiln_web_service::engine::Role::Worker,
    ] {
        let response = crate::support::client::get(&mut engine, &path, role)?;
        assert_eq!(response.status, 200);
        assert_eq!(crate::support::client::value(&response)?, projection);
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

fn assert_invalid_chunk_uploads(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
    request_limit: usize,
) -> crate::support::TestResult {
    let oversized = crate::support::chunks::log_upload(run, "stdout", 0, &vec![b'x'; 4096], false)?;
    assert!(
        serde_json::to_vec(&oversized)
            .map_err(crate::support::err)?
            .len()
            > request_limit
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            oversized,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        400
    );
    let mut malformed = crate::support::chunks::log_upload(run, "stdout", 0, b"x", false)?;
    crate::support::client::set(&mut malformed, "body_base64", serde_json::json!("!"))?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            malformed,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        400
    );
    let mut stale = crate::support::chunks::log_upload(run, "stdout", 0, b"x", false)?;
    crate::support::client::set(&mut stale, "attempt_id", serde_json::json!("stale"))?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            stale,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        409
    );
    Ok(())
}

fn assert_valid_chunk_round_trip(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
    maximum: usize,
    request_limit: usize,
) -> crate::support::TestResult {
    let bytes = vec![b'x'; maximum + 1];
    let mut cursor = 0usize;
    for chunk in bytes.chunks(maximum) {
        let is_truncated = cursor + chunk.len() == bytes.len();
        let cursor_u64 = u64::try_from(cursor).map_err(crate::support::err)?;
        let upload =
            crate::support::chunks::log_upload(run, "stdout", cursor_u64, chunk, is_truncated)?;
        assert!(
            serde_json::to_vec(&upload)
                .map_err(crate::support::err)?
                .len()
                <= request_limit
        );
        let response = crate::support::client::call(
            engine,
            "POST",
            path,
            upload,
            kiln_web_service::engine::Role::Worker,
        )?;
        assert_eq!(response.status, 201);
        cursor += chunk.len();
        assert_eq!(
            crate::support::client::field(
                &crate::support::client::value(&response)?,
                "next_cursor"
            )?,
            &serde_json::json!(cursor)
        );
    }
    let first = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stdout", 0, maximum,
    )?)?;
    assert_eq!(
        crate::support::client::field(&first, "text")?,
        &serde_json::json!("x".repeat(maximum))
    );
    let max_u64 = u64::try_from(maximum).map_err(crate::support::err)?;
    let last = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stdout", max_u64, 1,
    )?)?;
    assert_eq!(crate::support::client::field(&last, "text")?, "x");
    assert_eq!(crate::support::client::field(&last, "truncated")?, true);
    let extra = crate::support::chunks::log_upload(run, "stderr", 0, b"y", false)?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            extra,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        409
    );
    Ok(())
}

#[test]
fn execution_binding_minimum_http_envelope_chunks_round_trip_and_fail_closed()
-> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    let request_limit = 4097;
    profile.bounds.max_request_bytes = request_limit;
    profile.bounds.max_artifact_bytes = 1;
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .workflow
        .bounds
        .max_log_references = 2;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "upload-boundary",
    )?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let response = crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}/execution-binding"),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(response.status, 200);
    let binding: kiln_web_service::worker::ExecutionBinding =
        serde_json::from_slice(&response.body).map_err(crate::support::err)?;
    let maximum = binding.log_bounds.maximum_chunk_bytes;
    assert!(
        maximum > 1,
        "minimum admitted profile must retain useful chunk capacity"
    );
    let path = crate::support::chunks::log_path(&run)?;
    assert_invalid_chunk_uploads(&mut engine, &run, &path, request_limit)?;
    assert_valid_chunk_round_trip(&mut engine, &run, &path, maximum, request_limit)
}

#[test]
fn execution_binding_preserves_unknown_and_queued_runs_without_recovery_or_dispatch()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let unknown = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "unknown-binding",
    )?)?;
    let queued = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "queued-binding",
    )?)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    for (run, phase, outcome) in [
        (&unknown, "unknown", "Unknown"),
        (&queued, "queued", "Pending"),
    ] {
        let id = crate::support::client::str_field(run, "id")?;
        let response = crate::support::client::get(
            &mut engine,
            &format!("/api/runs/{id}/execution-binding"),
            kiln_web_service::engine::Role::Worker,
        )?;
        assert_eq!(response.status, 200);
        let projection = crate::support::client::value(&response)?;
        assert_eq!(crate::support::client::field(&projection, "phase")?, phase);
        assert_eq!(
            crate::support::client::field(&projection, "outcome")?,
            outcome
        );
        assert!(crate::support::client::field(&projection, "execution")?.is_null());
        let nested = crate::support::client::field(&projection, "binding")?;
        assert_eq!(crate::support::client::field(nested, "run_id")?, id);
        assert_eq!(
            crate::support::client::field(&projection, "log_bounds")?,
            crate::support::client::field(run, "log_bounds")?
        );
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
