fn upload_chunked_stdout(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
) -> crate::support::TestResult {
    let worker = kiln_web_service::engine::Role::Worker;
    let first = crate::support::chunks::log_upload(run, "stdout", 0, b"first needle", false)?;
    assert_eq!(
        crate::support::client::call(engine, "POST", path, first, worker)?.status,
        201
    );
    let second = crate::support::chunks::log_upload(run, "stdout", 12, b"-cross\nlast", true)?;
    assert_eq!(
        crate::support::client::call(engine, "POST", path, second, worker)?.status,
        201
    );
    Ok(())
}

fn assert_log_downloads(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
) -> crate::support::TestResult<Vec<u8>> {
    let viewer = kiln_web_service::engine::Role::Viewer;
    let metadata = crate::support::client::value(&crate::support::client::get(
        engine,
        &format!("{path}/download?node_id=job&stream=stdout&metadata=true"),
        viewer,
    )?)?;
    assert_eq!(super::helpers::ptr(&metadata, "/truncated")?, true);
    assert_eq!(super::helpers::ptr(&metadata, "/retained")?, true);
    assert_eq!(super::helpers::ptr(&metadata, "/bytes")?, 23);
    let download = crate::support::client::get(
        engine,
        &format!("{path}/download?node_id=job&stream=stdout"),
        viewer,
    )?;
    assert_eq!(download.body, b"first needle-cross\nlast");
    assert_eq!(
        crate::support::client::get(
            engine,
            &format!("{path}/download?node_id=unknown&stream=stdout"),
            viewer,
        )?
        .status,
        400
    );
    assert_eq!(
        crate::support::client::get(
            engine,
            &format!("{path}/download?node_id=job&stream=diagnostic"),
            viewer,
        )?
        .status,
        400
    );
    Ok(download.body)
}

#[test]
fn logs_search_across_chunk_boundary_and_download_exact_bytes_with_metadata()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(&mut engine, "logs")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    upload_chunked_stdout(&mut engine, &run, &path)?;
    let viewer = kiln_web_service::engine::Role::Viewer;
    let search = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("{path}?node_id=job&stream=stdout&cursor=0&max_bytes=64&q=needle-cross"),
        viewer,
    )?)?;
    assert_eq!(super::helpers::ptr(&search, "/cursor")?, 6);
    assert_eq!(
        super::helpers::ptr(&search, "/matches")?,
        &serde_json::json!([{"cursor": 6, "bytes": 12}])
    );
    let downloaded = assert_log_downloads(&mut engine, &path)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend)?;
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &format!("{path}/download?node_id=job&stream=stdout"),
            viewer,
        )?
        .body,
        downloaded
    );
    Ok(())
}

fn strip_historical_fields(
    profile: &kiln_web_service::profile::ServiceProfile,
    run: &serde_json::Value,
) -> crate::support::TestResult {
    let (connection, mut state) = super::helpers::open_state_json(profile)?;
    let record = state
        .pointer_mut(&format!("/runs/{}", super::helpers::run_id(run)?))
        .ok_or_else(|| "run record missing".to_owned())?
        .as_object_mut()
        .ok_or_else(|| "run record is not an object".to_owned())?;
    for field in [
        "created_at_ms",
        "started_at_ms",
        "completed_at_ms",
        "parent_run_id",
        "selected_nodes",
        "node_timing",
        "reports",
        "event_recorded_at_ms",
    ] {
        record.remove(field);
    }
    let state_object = state
        .as_object_mut()
        .ok_or_else(|| "service state is not an object".to_owned())?;
    for field in ["audit", "automation", "access_policy_identity"] {
        state_object.remove(field);
    }
    super::helpers::write_state_json(&connection, &state)
}

#[test]
fn historical_runs_restore_without_invented_timing_and_profile_serialization_is_unchanged()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let serialized = serde_json::to_value(&profile).map_err(crate::support::err)?;
    assert!(
        super::helpers::ptr(&serialized, "/projects/0")?
            .get("admitted_references")
            .is_none()
    );
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "historical")?)?;
    drop(engine);
    strip_historical_fields(&profile, &run)?;
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    super::helpers::finish(&mut engine, &backend)?;
    let viewer = kiln_web_service::engine::Role::Viewer;
    let restored = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{}", super::helpers::run_id(&run)?),
        viewer,
    )?)?;
    for field in [
        "created_at_ms",
        "started_at_ms",
        "completed_at_ms",
        "duration_ms",
    ] {
        assert!(restored.get(field).is_none_or(serde_json::Value::is_null));
    }
    let overview = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/overview",
        viewer,
    )?)?;
    assert_eq!(super::helpers::ptr(&overview, "/totals/succeeded")?, 1);
    assert_eq!(
        super::helpers::ptr(&overview, "/timing")?,
        &serde_json::json!({"recorded": 0, "total": 1})
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}
