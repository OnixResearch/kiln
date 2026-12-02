fn cancel_request(
    run: &serde_json::Value,
    request_id: &str,
) -> crate::support::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "request_id": request_id,
        "attempt_id": crate::support::client::field(run, "attempt_id")?,
        "expected_revision": crate::support::client::field(run, "revision")?,
        "expected_sequence": crate::support::client::field(run, "sequence")?,
        "execution": crate::support::client::field(run, "execution")?,
        "action": "cancel",
    }))
}

// r[verify kiln.domain.attempts] r[verify kiln.web.controls.scenario.cancel]
#[test]
fn authoritative_running_recovery_restores_pending_and_allows_exact_cancellation()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let uncertain = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "uncertain-running",
    )?)?;
    assert_eq!(
        crate::support::client::field(&uncertain, "outcome")?,
        "Unknown"
    );
    let id = crate::support::client::str_field(&uncertain, "id")?;
    drop(engine);
    {
        let mut state = backend.lock();
        state.disconnect = false;
        state.sequence = 3;
    }
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::env::poll(&mut engine)?;
    let running = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&running, "outcome")?,
        "Pending"
    );
    assert_eq!(crate::support::client::field(&running, "phase")?, "active");
    let request = cancel_request(&running, "cancel-recovered")?;
    let cancelled = crate::support::client::call(
        &mut engine,
        "POST",
        &format!("/api/runs/{id}/control"),
        request,
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(cancelled.status, 200);
    assert_eq!(
        crate::support::client::field(&crate::support::client::value(&cancelled)?, "outcome")?,
        "Cancelled"
    );
    let projection = crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}/execution-binding"),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(projection.status, 200);
    assert_eq!(
        crate::support::client::field(
            &crate::support::client::value(&projection)?,
            "cancel_requested",
        )?,
        true
    );
    let state = backend.lock();
    assert_eq!(
        (state.dispatches, state.recoveries, state.controls),
        (1, 1, 1)
    );
    Ok(())
}

fn assert_invalid_controls(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    request: &serde_json::Value,
) -> crate::support::TestResult {
    let mut stale = request.clone();
    crate::support::client::set(&mut stale, "expected_revision", serde_json::json!(99))?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            stale,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        409
    );
    let mut unsupported = request.clone();
    crate::support::client::set(&mut unsupported, "action", serde_json::json!("pause"))?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            unsupported,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        409
    );
    Ok(())
}

// r[verify kiln.web.controls.scenario.cancel] r[verify kiln.web.controls.scenario.denied]
// r[verify kiln.web.authentication.scenario.denied]
#[test]
fn controls_reject_stale_and_unsupported_before_mutation_and_replay_exact_result()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/control");
    let request = cancel_request(&run, "cancel")?;
    assert_invalid_controls(&mut engine, &path, &request)?;
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            request.clone(),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        403
    );
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        &path,
        request.clone(),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    assert_eq!(
        crate::support::client::field(&crate::support::client::value(&response)?, "outcome")?,
        "Cancelled"
    );
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            request,
            kiln_web_service::engine::Role::Operator,
        )?
        .body,
        response.body
    );
    assert_eq!(backend.lock().controls, 1);
    Ok(())
}

#[test]
fn queued_cancel_reason_is_bounded_and_recorded() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "active")?.status,
        201
    );
    let queued_response = crate::support::client::start(&mut engine, "queued")?;
    assert_eq!(queued_response.status, 202);
    let queued = crate::support::client::value(&queued_response)?;
    let id = crate::support::client::str_field(&queued, "id")?;
    let path = format!("/api/runs/{id}/control");
    let bad = serde_json::json!({
        "request_id": "queue-cancel-bad",
        "action": "cancel",
        "reason": "other",
    });
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            bad,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    assert_eq!(crate::support::client::field(&queued, "phase")?, "queued");
    let good = serde_json::json!({
        "request_id": "queue-cancel",
        "action": "cancel",
        "reason": "superseded",
        "superseded_by": "newer-run",
        "superseded_revision": "newer-revision",
    });
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        &path,
        good,
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    let body = crate::support::client::value(&response)?;
    assert_eq!(
        crate::support::client::field(&body, "error_code")?,
        "superseded"
    );
    assert_eq!(
        crate::support::client::field(&body, "outcome")?,
        "Cancelled"
    );
    assert_eq!(
        crate::support::client::field(&body, "superseded_by")?,
        "newer-run"
    );
    assert_eq!(
        crate::support::client::field(&body, "superseded_revision")?,
        "newer-revision"
    );
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(backend.lock().controls, 0);
    Ok(())
}
