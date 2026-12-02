fn assert_enrollment_gates(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::start(engine, "not-enrolled")?.status,
        409
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "other", "request_id": "other"}),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        404
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "fixture", "request_id": "worker-enroll"}),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        403
    );
    crate::support::client::enroll(engine)
}

fn assert_plan_source(
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    run: &serde_json::Value,
    revision: &str,
) -> crate::support::TestResult {
    let plan = backend
        .lock()
        .plan
        .clone()
        .ok_or_else(|| "fixture plan missing".to_owned())?;
    let source = plan
        .source
        .ok_or_else(|| "fixture source missing".to_owned())?;
    assert_eq!(source.provider.as_str(), "git");
    assert_eq!(source.revision.native_id.as_str(), revision);
    assert_eq!(source.revision.native_kind.as_str(), "revision");
    assert_eq!(
        &serde_json::to_value(source.repository).map_err(crate::support::err)?,
        crate::support::client::field(run, "repository")?
    );
    Ok(())
}

fn assert_conflicting_reference_rejected(
    mut conflict: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult {
    conflict
        .projects
        .first_mut()
        .ok_or_else(|| "fixture first element missing".to_owned())?
        .reference = "refs/heads/changed".into();
    let expected = conflict
        .projects
        .first()
        .ok_or_else(|| "fixture first element missing".to_owned())?
        .lattice(conflict.bounds.max_runs)
        .map_err(crate::support::err)?
        .provider;
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    ports.insert(
        "fixture".into(),
        Box::new(crate::support::stub::Port {
            profile: expected,
            backend,
        }),
    );
    assert!(kiln_web_service::engine::Engine::open_with_ports(conflict, ports).is_err());
    Ok(())
}

// r[verify kiln.web.enrollment.scenario.source] r[verify kiln.web.enrollment.scenario.denied]
// r[verify kiln.web.lifecycle.scenario.replay] r[verify kiln.web.lifecycle.scenario.restart]
#[test]
fn allowlist_exact_source_and_request_replay_survive_restart() -> crate::support::TestResult {
    let (_root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    assert_enrollment_gates(&mut engine)?;
    let response = crate::support::client::start(&mut engine, "start")?;
    assert_eq!(response.status, 201);
    let run = crate::support::client::value(&response)?;
    assert_eq!(
        crate::support::client::field(&run, "source_revision")?.as_str(),
        Some(revision.as_str())
    );
    assert_eq!(crate::support::client::field(&run, "outcome")?, "Pending");
    assert_plan_source(&backend, &run, &revision)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "start")?.body,
        response.body
    );
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "fixture", "request_id": "start"}),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        409
    );
    assert_eq!(
        crate::support::client::start(&mut engine, "second-active")?.status,
        202
    );
    let id = crate::support::client::str_field(&run, "id")?.to_owned();
    drop(engine);
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    assert_eq!(
        crate::support::client::start(&mut engine, "start")?.body,
        response.body
    );
    crate::support::env::poll(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(backend.lock().recoveries, 1);
    let reloaded = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&reloaded, "execution")?,
        crate::support::client::field(&run, "execution")?
    );
    drop(engine);
    assert_conflicting_reference_rejected(profile, backend)
}

// r[verify kiln.web.lifecycle.scenario.restart]
#[test]
fn accepted_disconnect_blocks_new_dispatch_and_recovers_original_execution()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let response = crate::support::client::start(&mut engine, "ambiguous")?;
    let run = crate::support::client::value(&response)?;
    assert_eq!(crate::support::client::field(&run, "outcome")?, "Unknown");
    assert_eq!(
        crate::support::client::start(&mut engine, "not-retry")?.status,
        202
    );
    drop(engine);
    {
        let mut state = backend.lock();
        state.disconnect = false;
        state.sequence = 3;
        state.is_terminal = true;
    }
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::env::poll(&mut engine)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let resolved = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&resolved, "outcome")?,
        "Success"
    );
    assert_eq!(
        crate::support::client::field(&resolved, "phase")?,
        "terminal"
    );
    let execution = crate::support::client::field(&resolved, "execution")?;
    assert_eq!(
        crate::support::client::field(execution, "native_id")?,
        "original-execution"
    );
    assert_eq!(backend.lock().dispatches, 2);
    assert_eq!(backend.lock().recoveries, 1);
    Ok(())
}
