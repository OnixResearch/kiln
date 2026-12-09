use base64::Engine as _;

use super::{log_upload_bytes, open_engine_fixture, start_enrolled_run};

#[test]
fn append_log_chunk_writes_to_run_logs_without_rewriting_service_meta_or_runs_and_survives_reload()
-> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "log-relational")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    // Install SQLite triggers forbidding any UPDATE on service_meta or runs.
    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let version_before: i64 = conn
        .query_row("SELECT version FROM service_meta WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TRIGGER forbid_service_meta_update BEFORE UPDATE ON service_meta \
         BEGIN SELECT RAISE(ABORT, 'service_meta must not be rewritten on log append'); END;
         CREATE TRIGGER forbid_runs_update BEFORE UPDATE ON runs \
         BEGIN SELECT RAISE(ABORT, 'runs must not be rewritten on log append'); END;",
    )
    .map_err(|e| e.to_string())?;

    for (stream, cursor, bytes) in [
        ("stdout", 0_u64, b"hello ".as_slice()),
        ("stdout", 6_u64, b"world".as_slice()),
        ("stderr", 0_u64, b"warn".as_slice()),
    ] {
        let body = log_upload_bytes(&run, stream, cursor, bytes)?;
        let resp = engine.upload_log(&run_id, &body)?;
        assert_eq!(resp.status, 201);
    }

    // Below LOG_BATCH_COMMIT_CHUNKS, chunks are buffered until flushed.
    assert_eq!(engine.store.pending_log_chunk_count(), 3);
    assert_eq!(engine.store.log_batch_commits(), 0);
    engine.flush_pending_log_chunks()?;
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    assert_eq!(engine.store.log_batch_commits(), 1);
    assert_eq!(engine.store.log_chunks_batched(), 3);

    let chunk_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
            rusqlite::params![&run_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(chunk_count, 3);
    let version_after: i64 = conn
        .query_row("SELECT version FROM service_meta WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(version_before, version_after);
    drop(conn);
    drop(engine);

    // Rehydrate via read-only snapshot AND full mutable Engine reopen.
    let (_ro_store, ro_state) = super::super::Store::open_read_only(&profile)?;
    let ro_run = ro_state.runs.get(&run_id).ok_or("ro run missing")?;
    assert_eq!(ro_run.logs.len(), 3);

    let (_profile, mut reopened) = open_engine_fixture(root.path(), Some(profile))?;
    let read_resp = reopened.api(
        "GET",
        &format!("/api/runs/{run_id}/logs?node_id=job&stream=stdout&cursor=0&max_bytes=64"),
        b"",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(read_resp.status, 200);
    let read_json: serde_json::Value =
        serde_json::from_slice(&read_resp.body).map_err(|e| e.to_string())?;
    assert_eq!(
        read_json.get("text").and_then(serde_json::Value::as_str),
        Some("hello world")
    );
    let err_resp = reopened.api(
        "GET",
        &format!("/api/runs/{run_id}/logs?node_id=job&stream=stderr&cursor=0&max_bytes=64"),
        b"",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(err_resp.status, 200);
    let err_json: serde_json::Value =
        serde_json::from_slice(&err_resp.body).map_err(|e| e.to_string())?;
    assert_eq!(
        err_json.get("text").and_then(serde_json::Value::as_str),
        Some("warn")
    );
    Ok(())
}

#[test]
fn record_artifact_writes_to_artifacts_without_rewriting_service_meta_or_runs_and_survives_reload()
-> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "art-relational")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TRIGGER forbid_service_meta_update BEFORE UPDATE ON service_meta \
         BEGIN SELECT RAISE(ABORT, 'service_meta must not be rewritten on artifact upload'); END;
         CREATE TRIGGER forbid_runs_update BEFORE UPDATE ON runs \
         BEGIN SELECT RAISE(ABORT, 'runs must not be rewritten on artifact upload'); END;",
    )
    .map_err(|e| e.to_string())?;

    let payload = b"artifact-payload-bytes";
    let upload = serde_json::to_vec(&serde_json::json!({
        "attempt_id": run.get("attempt_id"),
        "execution": run.get("execution"),
        "source_revision": run.get("source_revision"),
        "node_id": "job",
        "name": "output.bin",
        "body_base64": base64::engine::general_purpose::STANDARD.encode(payload),
        "blake3": blake3::hash(payload).to_hex().as_str()
    }))
    .map_err(|e| e.to_string())?;
    let resp = engine.upload(&run_id, &upload)?;
    assert_eq!(resp.status, 201);
    let view: serde_json::Value =
        serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
    let download_path = view
        .get("download_path")
        .and_then(serde_json::Value::as_str)
        .ok_or("download_path missing")?
        .to_owned();

    let art_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts WHERE run_id=?1",
            rusqlite::params![&run_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(art_count, 1);
    drop(conn);
    drop(engine);

    let (_profile, mut reopened) = open_engine_fixture(root.path(), Some(profile))?;
    let dl = reopened.api("GET", &download_path, b"", crate::engine::Role::Operator)?;
    assert_eq!(dl.status, 200);
    assert_eq!(dl.body, payload);
    Ok(())
}

#[test]
fn load_and_verify_state_defers_blake3_hashing_until_read_and_fails_closed() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "lazy-verify")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    let log_body = log_upload_bytes(&run, "stdout", 0, b"actual")?;
    assert_eq!(
        engine
            .api(
                "POST",
                &format!("/api/runs/{run_id}/logs"),
                &log_body,
                crate::engine::Role::Worker
            )?
            .status,
        201
    );
    let art_bytes = b"art-bytes";
    let art_body = serde_json::to_vec(&serde_json::json!({
        "attempt_id": run.get("attempt_id"),
        "execution": run.get("execution"),
        "source_revision": run.get("source_revision"),
        "node_id": "job",
        "name": "report.txt",
        "body_base64": base64::engine::general_purpose::STANDARD.encode(art_bytes),
        "blake3": blake3::hash(art_bytes).to_hex().as_str()
    }))
    .map_err(|e| e.to_string())?;
    let art_resp = engine.api(
        "POST",
        &format!("/api/runs/{run_id}/artifacts"),
        &art_body,
        crate::engine::Role::Worker,
    )?;
    assert_eq!(art_resp.status, 201);
    let art_view: serde_json::Value =
        serde_json::from_slice(&art_resp.body).map_err(|e| e.to_string())?;
    let art_id = art_view
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("artifact id missing")?
        .to_owned();
    let art_dl = art_view
        .get("download_path")
        .and_then(serde_json::Value::as_str)
        .ok_or("download_path missing")?
        .to_owned();
    drop(engine);

    // Corrupt bytes with IDENTICAL file lengths: boot must succeed without hashing every byte.
    let logs_dir = profile.state_directory.join("logs");
    let log_file = std::fs::read_dir(&logs_dir)
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("log file missing")?
        .map_err(|e| e.to_string())?
        .path();
    std::fs::write(&log_file, b"forged").map_err(|e| e.to_string())?;
    let art_file = profile.state_directory.join("artifacts").join(&art_id);
    std::fs::write(&art_file, b"bad-bytes").map_err(|e| e.to_string())?;

    let (_profile, mut reopened) = open_engine_fixture(root.path(), Some(profile.clone()))?;
    // Explicit full verification MUST detect the deferred BLAKE3 corruption.
    assert!(reopened.verify_retained_blobs().is_err());
    // Lazy BLAKE3 verification on read/serve MUST fail closed with 503.
    let bad_log_read = reopened.api(
        "GET",
        &format!("/api/runs/{run_id}/logs?node_id=job&stream=stdout&cursor=0&max_bytes=64"),
        b"",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(bad_log_read.status, 503);
    let bad_art_read = reopened.api("GET", &art_dl, b"", crate::engine::Role::Operator)?;
    assert_eq!(bad_art_read.status, 503);
    drop(reopened);

    // Length mismatch MUST still fail at boot.
    std::fs::write(&log_file, b"short").map_err(|e| e.to_string())?;
    assert!(open_engine_fixture(root.path(), Some(profile)).is_err());
    Ok(())
}
