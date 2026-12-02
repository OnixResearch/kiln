fn write_profile_value(
    path: &std::path::Path,
    value: &serde_json::Value,
) -> crate::support::TestResult {
    let bytes = serde_json::to_vec(value).map_err(crate::support::err)?;
    std::fs::write(path, bytes).map_err(crate::support::err)
}

// r[verify kiln.web.enrollment.scenario.denied]
#[test]
fn profile_load_accepts_reviewed_nested_fields_and_rejects_unknown_native_bounds()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let path = root.path().join("profile.json");
    let admitted = serde_json::to_value(&profile).map_err(crate::support::err)?;
    write_profile_value(&path, &admitted)?;
    assert!(kiln_web_service::profile::ServiceProfile::load(&path).is_ok());
    for provider in ["hosted", "lattice"] {
        let mut altered = admitted.clone();
        let project = altered
            .pointer_mut("/projects/0")
            .ok_or_else(|| "fixture project missing".to_owned())?;
        crate::support::client::set(project, "execution_provider", serde_json::json!(provider))?;
        write_profile_value(&path, &altered)?;
        assert!(
            kiln_web_service::profile::ServiceProfile::load(&path).is_err(),
            "accepted obsolete execution_provider {provider}"
        );
    }
    for (location, pointer) in [
        ("source_limits", "/source_limits"),
        ("workflow-bounds", "/workflow/bounds"),
        ("workflow-controls", "/workflow/controls"),
        ("transport_limits", "/workflow/transport_limits"),
    ] {
        let mut altered = admitted.clone();
        let project = altered
            .pointer_mut("/projects/0")
            .ok_or_else(|| "fixture project missing".to_owned())?;
        let target = project
            .pointer_mut(pointer)
            .ok_or_else(|| "fixture nested contract missing".to_owned())?;
        crate::support::client::set(target, "undeclared_authority", serde_json::json!(true))?;
        write_profile_value(&path, &altered)?;
        assert!(
            kiln_web_service::profile::ServiceProfile::load(&path).is_err(),
            "accepted unknown {location}"
        );
    }
    Ok(())
}

// r[verify kiln.web.lifecycle.scenario.restart] r[verify kiln.web.lifecycle.scenario.replay]
#[test]
fn missing_reply_after_durable_start_returns_original_resource_without_redispatch()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let original =
        crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    drop(engine);
    let database = rusqlite::Connection::open(root.path().join("state/service.sqlite"))
        .map_err(crate::support::err)?;
    let bytes: Vec<u8> = database
        .query_row("SELECT state FROM service_state WHERE id=1", [], |row| {
            row.get(0)
        })
        .map_err(crate::support::err)?;
    let mut state: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(crate::support::err)?;
    let request = state
        .pointer_mut("/requests/start")
        .ok_or_else(|| "fixture start request missing".to_owned())?;
    crate::support::client::set(request, "response", serde_json::Value::Null)?;
    let updated = serde_json::to_vec(&state).map_err(crate::support::err)?;
    database
        .execute(
            "UPDATE service_state SET state=?1 WHERE id=1",
            rusqlite::params![updated],
        )
        .map_err(crate::support::err)?;
    drop(database);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    let replay = crate::support::client::start(&mut engine, "start")?;
    assert_eq!(replay.status, 201);
    assert_eq!(
        crate::support::client::value(&replay)?.get("id"),
        original.get("id")
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn failed_durable_reservation_prevents_provider_effects_and_further_authority()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let database = rusqlite::Connection::open(root.path().join("state/service.sqlite"))
        .map_err(crate::support::err)?;
    database
        .execute_batch(
            "CREATE TRIGGER reject_state BEFORE UPDATE ON service_state \
             BEGIN SELECT RAISE(ABORT, 'isolated disk failure'); END;",
        )
        .map_err(crate::support::err)?;
    let request = serde_json::to_vec(
        &serde_json::json!({"project_id": "fixture", "request_id": "failed-start"}),
    )
    .map_err(crate::support::err)?;
    assert!(
        engine
            .api(
                "POST",
                "/api/runs",
                &request,
                kiln_web_service::engine::Role::Operator,
            )
            .is_err()
    );
    assert_eq!(
        crate::support::client::start(&mut engine, "no-effects-after-failure")?.status,
        503
    );
    assert!(engine.poll().is_err());
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}
