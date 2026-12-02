fn start_clean_and_finish(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<serde_json::Value> {
    let clean = crate::support::client::value(&crate::support::client::start(engine, "clean")?)?;
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(engine)?;
    backend.lock().is_terminal = false;
    Ok(clean)
}

fn upload_dirty_snapshot(
    engine: &mut kiln_web_service::engine::Engine,
    base: &str,
) -> crate::support::TestResult<(serde_json::Value, String)> {
    let manifest = super::dirty_manifest(base, b"dirty submitted bytes\n");
    let upload = crate::support::client::call(
        engine,
        "POST",
        "/api/snapshots",
        manifest,
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(upload.status, 201);
    let record = crate::support::client::value(&upload)?;
    let revision = super::provenance_str(&record, "synthetic_revision")?;
    let download = format!("/api/snapshots/fixture/{revision}");
    assert_eq!(
        crate::support::client::get(engine, &download, kiln_web_service::engine::Role::Worker)?
            .status,
        404
    );
    Ok((record, download))
}

fn assert_dirty_run_fields(
    dirty: &serde_json::Value,
    clean: &serde_json::Value,
    record: &serde_json::Value,
    base: &str,
) -> crate::support::TestResult {
    let revision = super::provenance_str(record, "synthetic_revision")?;
    assert_eq!(
        crate::support::client::field(dirty, "source_revision")?.as_str(),
        Some(revision)
    );
    assert_ne!(
        crate::support::client::field(dirty, "source_revision")?.as_str(),
        Some(base)
    );
    assert_eq!(
        crate::support::client::field(dirty, "repository")?,
        crate::support::client::field(clean, "repository")?
    );
    assert_ne!(
        crate::support::client::field(dirty, "canonical_tree")?,
        crate::support::client::field(clean, "canonical_tree")?
    );
    assert_eq!(
        crate::support::client::field(dirty, "dirty_snapshot")?,
        crate::support::client::field(record, "provenance")?
    );
    Ok(())
}

fn assert_dirty_rerun(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    dirty: &serde_json::Value,
) -> crate::support::TestResult {
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(engine)?;
    let id = crate::support::client::str_field(dirty, "id")?;
    let rejected = crate::support::client::call(
        engine,
        "POST",
        &format!("/api/runs/{id}/rerun"),
        serde_json::json!({"request_id": "dirty-latest", "mode": "latest"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(rejected.status, 409);
    backend.lock().is_terminal = false;
    let retry_response = crate::support::client::call(
        engine,
        "POST",
        &format!("/api/runs/{id}/rerun"),
        serde_json::json!({"request_id": "dirty-retry", "mode": "exact"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(retry_response.status, 201);
    let retry = crate::support::client::value(&retry_response)?;
    assert_ne!(
        crate::support::client::field(&retry, "id")?,
        crate::support::client::field(dirty, "id")?
    );
    assert_eq!(
        crate::support::client::field(&retry, "source_revision")?,
        crate::support::client::field(dirty, "source_revision")?
    );
    assert_eq!(
        crate::support::client::field(&retry, "dirty_snapshot")?,
        crate::support::client::field(dirty, "dirty_snapshot")?
    );
    assert_eq!(
        crate::support::client::field(&retry, "parent_run_id")?,
        crate::support::client::field(dirty, "id")?
    );
    Ok(())
}

fn assert_restart_and_replay(
    restarted: &mut kiln_web_service::engine::Engine,
    download: &str,
    record: &serde_json::Value,
    dirty_and_request: (&serde_json::Value, serde_json::Value),
) -> crate::support::TestResult {
    let (dirty, request) = dirty_and_request;
    assert_eq!(
        &crate::support::client::value(&crate::support::client::get(
            restarted,
            download,
            kiln_web_service::engine::Role::Worker,
        )?)?,
        record
    );
    let replay = crate::support::client::value(&crate::support::client::call(
        restarted,
        "POST",
        "/api/runs",
        request,
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&replay, "id")?,
        crate::support::client::field(dirty, "id")?
    );
    Ok(())
}

#[test]
fn dirty_candidates_download_and_exact_retry_preserve_provenance_and_survive_restart()
-> crate::support::TestResult {
    let (_root, profile, base) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let clean = start_clean_and_finish(&mut engine, &backend)?;
    let (record, download) = upload_dirty_snapshot(&mut engine, &base)?;
    let snapshot_id = super::provenance_str(&record, "manifest_id")?;
    let request = serde_json::json!({
        "project_id": "fixture",
        "request_id": "dirty",
        "reference": "refs/heads/main",
        "source_revision": base,
        "snapshot_id": snapshot_id,
    });
    let started = crate::support::client::call(
        &mut engine,
        "POST",
        "/api/runs",
        request.clone(),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(started.status, 201);
    let dirty = crate::support::client::value(&started)?;
    assert_dirty_run_fields(&dirty, &clean, &record, &base)?;
    assert_eq!(
        crate::support::client::value(&crate::support::client::get(
            &mut engine,
            &download,
            kiln_web_service::engine::Role::Worker,
        )?)?,
        record
    );
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &download,
            kiln_web_service::engine::Role::Viewer
        )?
        .status,
        403
    );
    assert_dirty_rerun(&mut engine, &backend, &dirty)?;
    drop(engine);
    let mut restarted = crate::support::env::open(profile, backend)?;
    assert_restart_and_replay(&mut restarted, &download, &record, (&dirty, request))?;
    Ok(())
}
