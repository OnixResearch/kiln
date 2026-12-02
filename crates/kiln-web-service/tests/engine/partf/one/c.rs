fn assert_unknown_worker_snapshot(
    snapshot: &serde_json::Value,
    unknown_id: &str,
) -> crate::support::TestResult {
    super::helpers::assert_capacity(
        snapshot,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 1,
            free: 0,
            queued: 1,
        },
    )?;
    let worker = super::helpers::only_worker(snapshot)?;
    assert_eq!(crate::support::client::field(worker, "status")?, "unknown");
    assert_eq!(
        crate::support::client::field(worker, "liveness")?,
        "unknown"
    );
    let latest = crate::support::client::field(worker, "latest_run")?;
    assert_eq!(crate::support::client::field(latest, "id")?, unknown_id);
    assert_eq!(crate::support::client::field(latest, "outcome")?, "Unknown");
    assert_eq!(
        crate::support::client::field(latest, "sequence")?,
        &serde_json::Value::Null
    );
    assert_eq!(
        crate::support::client::field(latest, "error_code")?,
        "provider_unknown"
    );
    assert_eq!(
        crate::support::client::field(latest, "started_at_ms")?,
        &serde_json::Value::Null
    );
    assert_eq!(
        crate::support::client::field(latest, "completed_at_ms")?,
        &serde_json::Value::Null
    );
    assert_eq!(
        worker.pointer("/projects/0/active_run_ids"),
        Some(&serde_json::json!([unknown_id]))
    );
    Ok(())
}

// r[verify kiln.dashboard.workers.capacity.scenario.unknown]
#[test]
fn ambiguous_attempts_hold_slots_without_fabricating_observations() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let unknown =
        crate::support::client::value(&crate::support::client::start(&mut engine, "unknown")?)?;
    let queued = crate::support::client::start(&mut engine, "waiting")?;
    assert_eq!(queued.status, 202);
    let snapshot = super::helpers::inventory(&mut engine)?;
    assert_unknown_worker_snapshot(&snapshot, super::helpers::run_id(&unknown)?)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    assert_eq!(super::helpers::inventory(&mut engine)?, snapshot);
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(backend.lock().recoveries, 0);
    Ok(())
}

fn append_sibling_project(
    profile: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult {
    let mut sibling = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .clone();
    sibling.id = "sibling".into();
    sibling.label = "Sibling".into();
    profile.projects.push(sibling);
    Ok(())
}

// r[verify kiln.dashboard.workers.capacity.scenario.unknown]
#[test]
fn shared_target_free_enrolled_slot_precedes_ambiguous_status() -> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    append_sibling_project(&mut profile)?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = super::helpers::open_projects(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let unknown =
        crate::support::client::value(&crate::support::client::start(&mut engine, "unknown")?)?;
    let before = super::helpers::inventory(&mut engine)?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&before)?, "status")?,
        "unknown"
    );
    assert_eq!(
        super::helpers::only_worker(&before)?.pointer("/capacity/free_slots"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "sibling", "request_id": "enroll-sibling"}),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        200
    );
    let snapshot = super::helpers::inventory(&mut engine)?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&snapshot)?, "status")?,
        "slots_available"
    );
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&snapshot)?, "capacity")?,
        &serde_json::json!({
            "configured_slots": 2,
            "enrolled_slots": 2,
            "active": 1,
            "free_slots": 1,
            "queued": 0,
        })
    );
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&snapshot)?, "liveness")?,
        "unknown"
    );
    assert_eq!(
        super::helpers::only_worker(&snapshot)?.pointer("/latest_run/id"),
        Some(&serde_json::json!(super::helpers::run_id(&unknown)?))
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn assert_rejected_worker_requests(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::get(
            engine,
            "/api/workers",
            kiln_web_service::engine::Role::Worker
        )?
        .status,
        403
    );
    for query in [
        "?q=fixture",
        "?worker=fixture",
        "?status=busy",
        "?q=a&q=b",
        "?unknown",
    ] {
        let path = format!("/api/workers{query}");
        assert_eq!(
            crate::support::client::get(engine, &path, kiln_web_service::engine::Role::Viewer)?
                .status,
            400
        );
    }
    for body in [b"{}".as_slice(), b"null".as_slice(), b" ".as_slice()] {
        let response = engine
            .api(
                "GET",
                "/api/workers",
                body,
                kiln_web_service::engine::Role::Viewer,
            )
            .map_err(crate::support::err)?;
        assert_eq!(response.status, 400);
    }
    for method in ["POST", "PUT", "PATCH", "DELETE", "HEAD"] {
        let response = engine
            .api(
                method,
                "/api/workers",
                &[],
                kiln_web_service::engine::Role::Operator,
            )
            .map_err(crate::support::err)?;
        assert_eq!(response.status, 404);
    }
    let viewer_post = engine
        .api(
            "POST",
            "/api/workers",
            &[],
            kiln_web_service::engine::Role::Viewer,
        )
        .map_err(crate::support::err)?;
    assert_eq!(viewer_post.status, 403);
    Ok(())
}

// r[verify kiln.dashboard.workers.inventory.scenario.denied]
#[test]
fn worker_role_queries_bodies_and_nonread_methods_fail_closed() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    let before = super::helpers::inventory(&mut engine)?;
    assert_rejected_worker_requests(&mut engine)?;
    let after = super::helpers::inventory(&mut engine)?;
    // Denial auditing may change snapshot version, never inventory facts.
    assert_eq!(
        crate::support::client::field(&after, "workers")?,
        crate::support::client::field(&before, "workers")?
    );
    assert_eq!(
        crate::support::client::field(&after, "summary")?,
        crate::support::client::field(&before, "summary")?
    );
    assert_eq!(backend.lock().dispatches, 0);
    assert_eq!(backend.lock().recoveries, 0);
    assert_eq!(backend.lock().controls, 0);
    Ok(())
}
