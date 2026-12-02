fn assert_enrolled_and_active(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<(String, serde_json::Value)> {
    crate::support::client::enroll(engine)?;
    let enrolled = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &enrolled,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 0,
            free: 1,
            queued: 0,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&enrolled)?, "status")?,
        "slots_available"
    );
    let active = crate::support::client::value(&crate::support::client::start(engine, "active")?)?;
    let active_id = super::helpers::run_id(&active)?.to_owned();
    let running = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &running,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 1,
            free: 0,
            queued: 0,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&running)?, "status")?,
        "busy"
    );
    assert_eq!(
        super::helpers::only_worker(&running)?.pointer("/projects/0/active_run_ids"),
        Some(&serde_json::json!([active_id]))
    );
    let latest =
        crate::support::client::field(super::helpers::only_worker(&running)?, "latest_run")?
            .clone();
    assert_eq!(
        latest,
        serde_json::json!({
            "id": active_id,
            "project_id": "fixture",
            "phase": crate::support::client::field(&active, "phase")?,
            "outcome": "Pending",
            "sequence": crate::support::client::field(&active, "sequence")?,
            "error_code": null,
            "created_at_ms": crate::support::client::field(&active, "created_at_ms")?,
            "started_at_ms": crate::support::client::field(&active, "started_at_ms")?,
            "completed_at_ms": null,
        })
    );
    Ok((active_id, latest))
}

fn assert_queue_and_cancel(
    engine: &mut kiln_web_service::engine::Engine,
    latest: &serde_json::Value,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult {
    let queued_response = crate::support::client::start(engine, "queued")?;
    assert_eq!(queued_response.status, 202);
    let queued = crate::support::client::value(&queued_response)?;
    let waiting = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &waiting,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 1,
            free: 0,
            queued: 1,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&waiting)?, "latest_run")?,
        latest
    );
    assert_eq!(
        super::helpers::only_worker(&waiting)?.pointer("/projects/0/queued"),
        Some(&serde_json::json!(1))
    );
    let cancelled = crate::support::client::call(
        engine,
        "POST",
        &format!("/api/runs/{}/control", super::helpers::run_id(&queued)?),
        serde_json::json!({"request_id": "cancel-queue", "action": "cancel"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(cancelled.status, 200);
    let after_cancel = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &after_cancel,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 1,
            free: 0,
            queued: 0,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&after_cancel)?, "latest_run")?,
        latest
    );
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(backend.lock().controls, 0);
    Ok(())
}

fn assert_completion_after_poll(
    engine: &mut kiln_web_service::engine::Engine,
    active_id: &str,
    target_id: &serde_json::Value,
) -> crate::support::TestResult<serde_json::Value> {
    crate::support::env::poll(engine)?;
    let complete = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &complete,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 0,
            free: 1,
            queued: 0,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&complete)?, "status")?,
        "slots_available"
    );
    assert_eq!(
        super::helpers::only_worker(&complete)?.pointer("/projects/0/active_run_ids"),
        Some(&serde_json::json!([]))
    );
    let terminal =
        crate::support::client::field(super::helpers::only_worker(&complete)?, "latest_run")?;
    assert_eq!(crate::support::client::field(terminal, "id")?, active_id);
    assert_eq!(
        crate::support::client::field(terminal, "outcome")?,
        "Success"
    );
    assert_eq!(
        crate::support::client::field(terminal, "phase")?,
        "terminal"
    );
    assert_eq!(crate::support::client::field(terminal, "sequence")?, 4);
    assert!(
        crate::support::client::field(terminal, "completed_at_ms")?
            .as_u64()
            .is_some()
    );
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&complete)?, "id")?,
        target_id
    );
    Ok(complete)
}

fn assert_newer_execution(
    engine: &mut kiln_web_service::engine::Engine,
    active_id: &str,
    target_id: &serde_json::Value,
) -> crate::support::TestResult {
    let newer =
        crate::support::client::value(&crate::support::client::start(engine, "newer-execution")?)?;
    let latest_snapshot = super::helpers::inventory(engine)?;
    super::helpers::assert_capacity(
        &latest_snapshot,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 0,
            free: 1,
            queued: 0,
        },
    )?;
    assert_eq!(
        super::helpers::only_worker(&latest_snapshot)?.pointer("/latest_run/id"),
        Some(&serde_json::json!(super::helpers::run_id(&newer)?))
    );
    assert_ne!(super::helpers::run_id(&newer)?, active_id);
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&latest_snapshot)?, "id")?,
        target_id
    );
    Ok(())
}

// r[verify kiln.dashboard.workers.capacity]
// r[verify kiln.dashboard.workers.capacity.scenario.transitions]
#[test]
fn enrollment_execution_queue_cancellation_and_completion_preserve_capacity_and_latest()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    let initial = super::helpers::inventory(&mut engine)?;
    let target_id =
        crate::support::client::field(super::helpers::only_worker(&initial)?, "id")?.clone();
    super::helpers::assert_capacity(
        &initial,
        super::helpers::SlotCounts {
            enrolled: 0,
            active: 0,
            free: 0,
            queued: 0,
        },
    )?;
    assert_eq!(
        crate::support::client::field(super::helpers::only_worker(&initial)?, "latest_run")?,
        &serde_json::Value::Null
    );
    let (active_id, latest) = assert_enrolled_and_active(&mut engine)?;
    assert_queue_and_cancel(&mut engine, &latest, &backend)?;
    {
        let mut state = backend.lock();
        state.sequence = 4;
        state.is_terminal = true;
    }
    let complete = assert_completion_after_poll(&mut engine, &active_id, &target_id)?;
    assert!(
        crate::support::client::field(&complete, "version")?.as_u64()
            > crate::support::client::field(&initial, "version")?.as_u64()
    );
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    assert_eq!(super::helpers::inventory(&mut engine)?, complete);
    assert_eq!(backend.lock().dispatches, 1);
    assert_newer_execution(&mut engine, &active_id, &target_id)?;
    assert_eq!(backend.lock().dispatches, 2);
    Ok(())
}
