#[test]
fn malformed_and_unbounded_telemetry_never_become_measurements() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "invalid-telemetry",
    )?)?;
    let target = super::telemetry_path(&run)?;
    let mut invalid = super::telemetry_payload(&run, 1, 0)?;
    crate::support::client::set(
        &mut invalid,
        "extra_identity",
        serde_json::json!("not admitted"),
    )?;
    assert_eq!(
        super::post_worker(&mut engine, &target, invalid)?.status,
        400
    );
    let mut invalid = super::telemetry_payload(&run, 1, 0)?;
    super::set_pointer(
        &mut invalid,
        "/step/duration_ms",
        serde_json::json!(kiln_web_service::telemetry::MAX_STEP_DURATION_MS + 1),
    )?;
    assert_eq!(
        super::post_worker(&mut engine, &target, invalid)?.status,
        409
    );
    let retained = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &target,
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        crate::support::client::field(&retained, "steps")?,
        &serde_json::json!([])
    );
    let run_id = crate::support::client::str_field(&run, "id")?;
    let run = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{run_id}"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        crate::support::client::field(&run, "step_telemetry")?,
        &serde_json::json!([])
    );
    Ok(())
}

fn verify_tampered_telemetry_pointer(pointer: &str) -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "replay-tamper",
    )?)?;
    assert_eq!(
        super::post_worker(
            &mut engine,
            &super::telemetry_path(&run)?,
            super::telemetry_payload(&run, 1, 0)?,
        )?
        .status,
        201
    );
    drop(engine);
    let database = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let run_id = crate::support::client::str_field(&run, "id")?;
    let raw: String = database
        .query_row(
            "SELECT step_telemetry_json FROM runs WHERE run_id=?1",
            [run_id],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let mut telemetry: serde_json::Value =
        serde_json::from_str(&raw).map_err(crate::support::err)?;
    let record = telemetry
        .pointer_mut("/0")
        .ok_or_else(|| "stored record missing".to_owned())?;
    let slot = record
        .pointer_mut(pointer)
        .ok_or_else(|| format!("telemetry field {pointer} missing"))?;
    *slot = if slot.is_number() {
        serde_json::json!(42)
    } else {
        serde_json::json!("foreign")
    };
    let encoded = serde_json::to_string(&telemetry).map_err(crate::support::err)?;
    let _ = database
        .execute(
            "UPDATE runs SET step_telemetry_json=?1 WHERE run_id=?2",
            rusqlite::params![encoded, run_id],
        )
        .map_err(crate::support::err)?;
    drop(database);
    assert!(
        crate::support::env::try_open(profile, backend).is_err(),
        "admitted tampered {pointer}"
    );
    Ok(())
}

#[test]
fn durable_replay_rejects_changed_measurements_and_stale_exact_bindings()
-> crate::support::TestResult {
    for pointer in [
        "/observation/binding/source_revision",
        "/observation/binding/attempt_id",
        "/observation/binding/execution/native_id",
        "/observation/binding/node_id",
        "/observation/sequence",
        "/observation/step/duration_ms",
        "/id",
    ] {
        verify_tampered_telemetry_pointer(pointer)?;
    }
    Ok(())
}
