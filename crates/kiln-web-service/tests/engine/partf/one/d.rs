fn strip_legacy_timestamps(
    profile: &kiln_web_service::profile::ServiceProfile,
    completed_id: &str,
) -> crate::support::TestResult {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let changed = connection
        .execute(
            "UPDATE runs SET created_at_ms=NULL, started_at_ms=NULL, completed_at_ms=NULL, \
             event_recorded_at_ms_json='[]', node_timing_json='{}' WHERE run_id=?1",
            [completed_id],
        )
        .map_err(crate::support::err)?;
    assert_eq!(changed, 1);
    Ok(())
}

// r[verify kiln.dashboard.workers.inventory.scenario.grouping]
#[test]
fn successful_reads_neither_persist_nor_refresh_provider_observations() -> crate::support::TestResult
{
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let active =
        crate::support::client::value(&crate::support::client::start(&mut engine, "active")?)?;
    let before = super::helpers::inventory(&mut engine)?;
    let durable = super::helpers::stored_state(&profile)?;
    super::helpers::install_reject_trigger(&profile, "reads must not persist")?;
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence = 9;
    }
    assert_eq!(super::helpers::inventory(&mut engine)?, before);
    let operator = crate::support::client::get(
        &mut engine,
        "/api/workers",
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(operator.status, 200);
    assert_eq!(crate::support::client::value(&operator)?, before);
    assert_eq!(super::helpers::stored_state(&profile)?, durable);
    assert_eq!(
        super::helpers::only_worker(&before)?.pointer("/latest_run/id"),
        Some(&serde_json::json!(super::helpers::run_id(&active)?))
    );
    assert_eq!(
        super::helpers::only_worker(&before)?.pointer("/latest_run/outcome"),
        Some(&serde_json::json!("Pending"))
    );
    assert_eq!(backend.lock().dispatches, 1);
    assert_eq!(backend.lock().recoveries, 0);
    assert_eq!(backend.lock().controls, 0);
    Ok(())
}

// r[verify kiln.dashboard.workers.capacity.scenario.unknown]
#[test]
fn failed_storage_denies_inventory_without_reporting_usable_capacity() -> crate::support::TestResult
{
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    super::helpers::install_reject_trigger(&profile, "isolated disk failure")?;
    assert!(
        engine
            .api(
                "POST",
                "/api/runs",
                br#"{"project_id":"fixture","request_id":"fail"}"#,
                kiln_web_service::engine::Role::Operator,
            )
            .is_err()
    );
    for role in [
        kiln_web_service::engine::Role::Viewer,
        kiln_web_service::engine::Role::Operator,
        kiln_web_service::engine::Role::Worker,
    ] {
        let response = crate::support::client::get(&mut engine, "/api/workers", role)?;
        assert_eq!(response.status, 503);
        let failure = crate::support::client::value(&response)?;
        assert_eq!(
            crate::support::client::field(&failure, "code")?,
            "durable_state_unavailable"
        );
        assert!(failure.get("workers").is_none());
        assert!(failure.get("summary").is_none());
    }
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}

// r[verify kiln.dashboard.workers.capacity.scenario.unknown]
#[test]
fn legacy_missing_timestamps_remain_null_in_latest_execution() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        is_terminal: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let completed =
        crate::support::client::value(&crate::support::client::start(&mut engine, "legacy")?)?;
    drop(engine);
    strip_legacy_timestamps(&profile, super::helpers::run_id(&completed)?)?;
    let mut engine = crate::support::env::open(profile, backend)?;
    let snapshot = super::helpers::inventory(&mut engine)?;
    super::helpers::assert_capacity(
        &snapshot,
        super::helpers::SlotCounts {
            enrolled: 1,
            active: 0,
            free: 1,
            queued: 0,
        },
    )?;
    let latest =
        crate::support::client::field(super::helpers::only_worker(&snapshot)?, "latest_run")?;
    assert_eq!(
        crate::support::client::field(latest, "id")?,
        super::helpers::run_id(&completed)?
    );
    assert_eq!(crate::support::client::field(latest, "outcome")?, "Success");
    assert_eq!(crate::support::client::field(latest, "sequence")?, 0);
    assert_eq!(
        crate::support::client::field(latest, "error_code")?,
        &serde_json::Value::Null
    );
    for name in ["created_at_ms", "started_at_ms", "completed_at_ms"] {
        assert_eq!(latest.get(name), Some(&serde_json::Value::Null));
    }
    Ok(())
}
