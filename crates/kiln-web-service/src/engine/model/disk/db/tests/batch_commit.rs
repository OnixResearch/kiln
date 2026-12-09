use base64::Engine as _;

use super::{count_rows, log_upload_bytes, open_engine_fixture, start_enrolled_run};

fn seed_existing_log_chunks(
    engine: &mut crate::engine::Engine,
    run_id: &str,
    count: usize,
) -> Result<(u64, u64), String> {
    let logs_dir = engine.profile.state_directory.join("logs");
    let (attempt_id, execution, source_revision) = {
        let record = engine.state.runs.get(run_id).ok_or("run missing")?;
        let execution = record
            .observation
            .as_ref()
            .ok_or("observation missing")?
            .execution
            .clone();
        (
            record.plan.attempt_id.clone(),
            execution,
            record.source.exact_revision.native_id.as_str().to_owned(),
        )
    };
    let mut stdout_cursor = 0_u64;
    let mut stderr_cursor = 0_u64;
    let mut seeded = Vec::with_capacity(count);
    for index in 0..count {
        let (stream, cursor_ref) = if index % 2 == 0 {
            ("stdout", &mut stdout_cursor)
        } else {
            ("stderr", &mut stderr_cursor)
        };
        let payload = format!("pre-{index:04}\n");
        let bytes = payload.as_bytes();
        let digest = blake3::hash(bytes).to_hex().to_string();
        let mut chunk = crate::engine::model::LogChunk {
            id: String::new(),
            attempt_id: attempt_id.clone(),
            execution: execution.clone(),
            source_revision: source_revision.clone(),
            node_id: "job".into(),
            stream: stream.into(),
            cursor: *cursor_ref,
            bytes: bytes.len(),
            blake3: digest,
            truncated: false,
        };
        chunk.id = chunk.identity(run_id)?.as_str().to_owned();
        super::super::super::fs::publish_retained(&logs_dir, &chunk.id, bytes)?;
        let byte_len = u64::try_from(bytes.len()).map_err(|_| "chunk len overflow")?;
        *cursor_ref = cursor_ref
            .checked_add(byte_len)
            .ok_or("seed cursor overflow")?;
        seeded.push(chunk);
    }
    engine
        .state
        .runs
        .get_mut(run_id)
        .ok_or("run missing")?
        .logs
        .extend(seeded);
    engine.persist()?;
    Ok((stdout_cursor, stderr_cursor))
}

// r[verify kiln.storage.web_batched_log_ingest]
// r[verify kiln.storage.web_batched_log_ingest.scenario]
#[test]
fn batched_log_ingest_streams_four_batches_with_prior_logs_group_commit_and_validation()
-> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (mut base_profile, initial_engine) = open_engine_fixture(root.path(), None)?;
    drop(initial_engine);
    if let Some(project) = base_profile.projects.first_mut() {
        project.workflow.bounds.max_log_references = 2048;
        project.workflow.bounds.max_total_log_bytes = 1_048_576;
    }
    base_profile.bounds.max_state_bytes = 4 * 1024 * 1024;
    // Recreate fresh state directory with expanded profile bounds.
    std::fs::remove_dir_all(&base_profile.state_directory).map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), Some(base_profile))?;

    let run = start_enrolled_run(&mut engine, "batched-64-stream")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    // GIVEN an active run with 1,000 existing log chunks across stdout/stderr.
    let prior_chunks: usize = 1_000;
    let (mut stdout_cursor, mut stderr_cursor) =
        seed_existing_log_chunks(&mut engine, &run_id, prior_chunks)?;
    let stream_start_stdout = stdout_cursor;
    let stream_start_stderr = stderr_cursor;

    // Verify store starts in FULL durability after persist() and zero batched commits yet.
    assert!(engine.store.is_synchronous_full());
    assert_eq!(engine.store.log_batch_commits(), 0);
    assert_eq!(engine.store.log_chunks_batched(), 0);
    assert_eq!(engine.store.pending_log_chunk_count(), 0);

    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let version_before: i64 = conn
        .query_row("SELECT version FROM service_meta WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    // Forbid ANY UPDATE to service_meta or runs while streaming all 64+ chunks.
    conn.execute_batch(
        "CREATE TRIGGER forbid_service_meta_update BEFORE UPDATE ON service_meta \
         BEGIN SELECT RAISE(ABORT, 'service_meta must not be rewritten during batched log ingest'); END;
         CREATE TRIGGER forbid_runs_update BEFORE UPDATE ON runs \
         BEGIN SELECT RAISE(ABORT, 'runs must not be rewritten during batched log ingest'); END;",
    )
    .map_err(|e| e.to_string())?;

    // Negative validation before streaming: bad cursor -> 409, bad BLAKE3 -> 400.
    let bad_cursor_body =
        log_upload_bytes(&run, "stdout", stdout_cursor.saturating_add(5), b"bad-cur")?;
    let bad_cursor_resp = engine.upload_log(&run_id, &bad_cursor_body)?;
    assert_eq!(bad_cursor_resp.status, 409);
    let bad_hash_body = serde_json::to_vec(&serde_json::json!({
        "attempt_id": run.get("attempt_id"),
        "execution": run.get("execution"),
        "source_revision": run.get("source_revision"),
        "node_id": "job",
        "stream": "stdout",
        "cursor": stdout_cursor,
        "body_base64": base64::engine::general_purpose::STANDARD.encode(b"tampered"),
        "blake3": "0".repeat(64),
        "truncated": false
    }))
    .map_err(|e| e.to_string())?;
    let bad_hash_resp = engine.upload_log(&run_id, &bad_hash_body)?;
    assert_eq!(bad_hash_resp.status, 400);
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    assert_eq!(engine.store.log_batch_commits(), 0);

    // WHEN a worker streams four full batches of consecutive upload_log chunks.
    let mut expected_stdout = String::new();
    let mut expected_stderr = String::new();
    for index in 0_usize..4 * super::super::LOG_BATCH_COMMIT_CHUNKS {
        let (stream, cursor_ref, expected_buf) = if index % 2 == 0 {
            ("stdout", &mut stdout_cursor, &mut expected_stdout)
        } else {
            ("stderr", &mut stderr_cursor, &mut expected_stderr)
        };
        let line = format!("chunk-{index:02}\n");
        let body = log_upload_bytes(&run, stream, *cursor_ref, line.as_bytes())?;
        let resp = engine.upload_log(&run_id, &body)?;
        assert_eq!(resp.status, 201);
        let byte_len = u64::try_from(line.len()).map_err(|_| "line len overflow")?;
        *cursor_ref = cursor_ref
            .checked_add(byte_len)
            .ok_or("stream cursor overflow")?;
        expected_buf.push_str(&line);

        let count_so_far = index.saturating_add(1);
        if count_so_far == 1 {
            assert_eq!(engine.store.pending_log_chunk_count(), 1);
            assert_eq!(engine.store.log_batch_commits(), 0);
            let db_rows: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
                    rusqlite::params![&run_id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            assert_eq!(db_rows, 1_000);
        } else if count_so_far == super::super::LOG_BATCH_COMMIT_CHUNKS - 1 {
            assert_eq!(
                engine.store.pending_log_chunk_count(),
                super::super::LOG_BATCH_COMMIT_CHUNKS - 1
            );
            assert_eq!(engine.store.log_batch_commits(), 0);
        } else if count_so_far == super::super::LOG_BATCH_COMMIT_CHUNKS {
            assert_eq!(engine.store.pending_log_chunk_count(), 0);
            assert_eq!(engine.store.log_batch_commits(), 1);
            assert_eq!(
                engine.store.log_chunks_batched(),
                u64::try_from(super::super::LOG_BATCH_COMMIT_CHUNKS)
                    .map_err(|e| e.to_string())?
            );
            assert!(!engine.store.is_synchronous_full());
            let sync_mode: i64 = engine
                .store
                .connection
                .pragma_query_value(None, "synchronous", |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(sync_mode, 1, "batched log commits must run under NORMAL");
            let db_rows: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
                    rusqlite::params![&run_id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            assert_eq!(
                db_rows,
                i64::try_from(1_000 + super::super::LOG_BATCH_COMMIT_CHUNKS)
                    .map_err(|e| e.to_string())?
            );

            // Mid-stream negative check: bad cursor must reject without changing batch counters.
            let mid_bad = log_upload_bytes(
                &run,
                "stdout",
                stdout_cursor.saturating_add(1),
                b"mid-bad",
            )?;
            assert_eq!(engine.upload_log(&run_id, &mid_bad)?.status, 409);
            assert_eq!(engine.store.log_batch_commits(), 1);
            assert_eq!(engine.store.pending_log_chunk_count(), 0);
        }
    }

    // THEN four full batches produced exactly 4 group-commit batches, under NORMAL, zero service_meta/runs rewrites.
    assert_eq!(engine.store.log_batch_commits(), 4);
    assert_eq!(
        engine.store.log_chunks_batched(),
        u64::try_from(4 * super::super::LOG_BATCH_COMMIT_CHUNKS).map_err(|e| e.to_string())?
    );
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    let sync_mode_after_64: i64 = engine
        .store
        .connection
        .pragma_query_value(None, "synchronous", |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(sync_mode_after_64, 1);
    let db_rows_after_64: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
            rusqlite::params![&run_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        db_rows_after_64,
        i64::try_from(1_000 + 4 * super::super::LOG_BATCH_COMMIT_CHUNKS)
            .map_err(|e| e.to_string())?
    );
    let version_after: i64 = conn
        .query_row("SELECT version FROM service_meta WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(version_before, version_after);

    // Stream 3 partial-batch tail chunks and drop Engine WITHOUT explicit flush/persist:
    // Store::drop must flush all 3 chunks cleanly into run_logs.
    for tail_idx in 0_usize..3 {
        let line = format!("tail-{tail_idx}\n");
        let body = log_upload_bytes(&run, "stdout", stdout_cursor, line.as_bytes())?;
        assert_eq!(engine.upload_log(&run_id, &body)?.status, 201);
        let byte_len = u64::try_from(line.len()).map_err(|_| "tail len overflow")?;
        stdout_cursor = stdout_cursor
            .checked_add(byte_len)
            .ok_or("tail cursor overflow")?;
        expected_stdout.push_str(&line);
    }
    assert_eq!(engine.store.pending_log_chunk_count(), 3);
    assert_eq!(engine.store.log_batch_commits(), 4);
    drop(conn);
    drop(engine);

    // Verify full persistence across read-only reopen AND mutable Engine reopen with BLAKE3 verification.
    let (_ro_store, ro_state) = super::super::Store::open_read_only(&profile)?;
    let ro_run = ro_state.runs.get(&run_id).ok_or("ro run missing")?;
    assert_eq!(
        ro_run.logs.len(),
        1_003 + 4 * super::super::LOG_BATCH_COMMIT_CHUNKS
    );

    let (_reopened_profile, mut reopened) = open_engine_fixture(root.path(), Some(profile))?;
    reopened.verify_retained_blobs()?;

    let stdout_resp = reopened.api(
        "GET",
        &format!(
            "/api/runs/{run_id}/logs?node_id=job&stream=stdout&cursor={stream_start_stdout}&max_bytes=4096"
        ),
        b"",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(stdout_resp.status, 200);
    let stdout_json: serde_json::Value =
        serde_json::from_slice(&stdout_resp.body).map_err(|e| e.to_string())?;
    assert_eq!(
        stdout_json.get("text").and_then(serde_json::Value::as_str),
        Some(expected_stdout.as_str())
    );

    let stderr_resp = reopened.api(
        "GET",
        &format!(
            "/api/runs/{run_id}/logs?node_id=job&stream=stderr&cursor={stream_start_stderr}&max_bytes=4096"
        ),
        b"",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(stderr_resp.status, 200);
    let stderr_json: serde_json::Value =
        serde_json::from_slice(&stderr_resp.body).map_err(|e| e.to_string())?;
    assert_eq!(
        stderr_json.get("text").and_then(serde_json::Value::as_str),
        Some(expected_stderr.as_str())
    );
    Ok(())
}

#[test]
fn save_flushes_pending_log_chunks_and_restores_synchronous_full() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "save-flushes-logs")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    let mut cursor = 0_u64;
    for chunk_text in ["aaa", "bbb", "ccc"] {
        let body = log_upload_bytes(&run, "stdout", cursor, chunk_text.as_bytes())?;
        assert_eq!(engine.upload_log(&run_id, &body)?.status, 201);
        cursor = cursor.saturating_add(3);
    }
    assert_eq!(engine.store.pending_log_chunk_count(), 3);
    assert_eq!(engine.store.log_batch_commits(), 0);

    engine.persist()?;
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    assert_eq!(engine.store.log_batch_commits(), 1);
    assert_eq!(engine.store.log_chunks_batched(), 3);
    assert!(engine.store.is_synchronous_full());
    let sync_mode: i64 = engine
        .store
        .connection
        .pragma_query_value(None, "synchronous", |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(sync_mode, 2, "Store::save must restore synchronous=FULL");

    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
            rusqlite::params![&run_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(count, 3);
    Ok(())
}

#[test]
fn poll_flushes_expired_log_batch_after_interval() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "poll-expired-logs")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    let body1 = log_upload_bytes(&run, "stdout", 0, b"first-")?;
    assert_eq!(engine.upload_log(&run_id, &body1)?.status, 201);
    let body2 = log_upload_bytes(&run, "stdout", 6, b"second")?;
    assert_eq!(engine.upload_log(&run_id, &body2)?.status, 201);
    assert_eq!(engine.store.pending_log_chunk_count(), 2);
    assert_eq!(engine.store.log_batch_commits(), 0);

    // Immediate poll before deadline must NOT prematurely break batching.
    let _ = engine.poll()?;
    assert_eq!(engine.store.pending_log_chunk_count(), 2);
    assert_eq!(engine.store.log_batch_commits(), 0);

    // Simulate deadline expiry deterministically without wall-clock sleep.
    engine.store.pending_log_since = std::time::Instant::now()
        .checked_sub(super::super::LOG_BATCH_FLUSH_INTERVAL + std::time::Duration::from_millis(50));
    let _ = engine.poll()?;
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    assert_eq!(engine.store.log_batch_commits(), 1);
    assert_eq!(engine.store.log_chunks_batched(), 2);

    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM run_logs WHERE run_id=?1",
            rusqlite::params![&run_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(count, 2);
    Ok(())
}

// r[verify kiln.storage.web_batched_log_ingest]
#[test]
fn worker_log_uploads_group_commit_audit_with_chunks_and_survive_reload() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "group-commit-audit")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();
    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let log_audits = "SELECT COUNT(*) FROM audit_events WHERE target LIKE '%/logs'";
    assert_eq!(count_rows(&conn, log_audits)?, 0);
    assert!(!engine.store.has_deferred_state());

    let target = format!("/api/runs/{run_id}/logs");
    let mut cursor = 0_u64;
    for index in 0_usize..5 {
        let line = format!("line-{index}\n");
        let body = log_upload_bytes(&run, "stdout", cursor, line.as_bytes())?;
        let resp = engine.api("POST", &target, &body, crate::engine::Role::Worker)?;
        assert_eq!(resp.status, 201);
        cursor = cursor.saturating_add(u64::try_from(line.len()).map_err(|e| e.to_string())?);
    }
    // Both audit records of every upload and the chunks are queued, not yet committed.
    assert!(engine.store.has_deferred_state());
    assert_eq!(engine.store.pending_log_chunk_count(), 5);
    assert_eq!(count_rows(&conn, log_audits)?, 0);
    assert_eq!(count_rows(&conn, "SELECT COUNT(*) FROM run_logs")?, 0);

    engine.flush_pending_log_chunks()?;
    assert!(!engine.store.has_deferred_state());
    assert_eq!(engine.store.pending_log_chunk_count(), 0);
    assert_eq!(count_rows(&conn, log_audits)?, 10);
    assert_eq!(count_rows(&conn, "SELECT COUNT(*) FROM run_logs")?, 5);

    // Further uploads stay queued and are settled when the engine is released.
    let body = log_upload_bytes(&run, "stdout", cursor, b"tail\n")?;
    assert_eq!(
        engine
            .api("POST", &target, &body, crate::engine::Role::Worker)?
            .status,
        201
    );
    assert!(engine.store.has_deferred_state());
    drop(engine);
    assert_eq!(count_rows(&conn, log_audits)?, 12);
    assert_eq!(count_rows(&conn, "SELECT COUNT(*) FROM run_logs")?, 6);

    let (_profile, reopened) = open_engine_fixture(root.path(), Some(profile))?;
    reopened.verify_retained_blobs()?;
    Ok(())
}

#[test]
fn read_snapshots_are_version_keyed_shared_and_invalidated_by_commit() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (_profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "read-snapshots")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();
    let viewer = crate::engine::Role::Viewer;
    let live_version = |engine: &mut crate::engine::Engine| -> Result<u64, String> {
        let resp = engine.api("GET", "/api/live?after=0", b"", viewer)?;
        assert_eq!(resp.status, 200);
        let text = String::from_utf8(resp.body).map_err(|e| e.to_string())?;
        let data = text
            .strip_prefix("event: snapshot\ndata: ")
            .and_then(|rest| rest.strip_suffix("\n\n"))
            .ok_or("live frame malformed")?;
        let value: serde_json::Value = serde_json::from_str(data).map_err(|e| e.to_string())?;
        value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "live version missing".to_owned())
    };

    let first = engine.api("GET", "/api/runs", b"", viewer)?;
    let version_a = live_version(&mut engine)?;
    let baseline = engine.read_cache_stats();
    let second = engine.api("GET", "/api/runs", b"", viewer)?;
    assert_eq!(live_version(&mut engine)?, version_a);
    let warm = engine.read_cache_stats();
    assert_eq!(first.body, second.body);
    assert_eq!(
        warm.misses, baseline.misses,
        "unchanged version must not rebuild"
    );
    assert_eq!(warm.hits, baseline.hits + 2);

    // A committed write advances the version and invalidates both snapshots exactly once.
    let body = log_upload_bytes(&run, "stdout", 0, b"fresh\n")?;
    let target = format!("/api/runs/{run_id}/logs");
    assert_eq!(
        engine
            .api("POST", &target, &body, crate::engine::Role::Worker)?
            .status,
        201
    );
    let version_b = live_version(&mut engine)?;
    assert!(version_b > version_a);
    engine.api("GET", "/api/runs", b"", viewer)?;
    let cold = engine.read_cache_stats();
    assert_eq!(cold.misses, warm.misses + 2);
    let heartbeat = engine.api("GET", &format!("/api/live?after={version_b}"), b"", viewer)?;
    assert_eq!(heartbeat.body, b": heartbeat\n\n");
    Ok(())
}

// r[verify kiln.storage.web_batched_log_ingest]
#[test]
fn hard_crash_never_reuses_a_group_committed_version_exposed_to_clients() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
    let run = start_enrolled_run(&mut engine, "crash-version")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();
    let viewer = crate::engine::Role::Viewer;
    let live_version = |engine: &mut crate::engine::Engine| -> Result<u64, String> {
        let resp = engine.api("GET", "/api/live?after=0", b"", viewer)?;
        assert_eq!(resp.status, 200);
        let text = String::from_utf8(resp.body).map_err(|e| e.to_string())?;
        let data = text
            .strip_prefix("event: snapshot\ndata: ")
            .and_then(|rest| rest.strip_suffix("\n\n"))
            .ok_or("live frame malformed")?;
        let value: serde_json::Value = serde_json::from_str(data).map_err(|e| e.to_string())?;
        value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "live version missing".to_owned())
    };

    let target = format!("/api/runs/{run_id}/logs");
    let mut cursor = 0_u64;
    for index in 0_usize..3 {
        let line = format!("line-{index}\n");
        let body = log_upload_bytes(&run, "stdout", cursor, line.as_bytes())?;
        let resp = engine.api("POST", &target, &body, crate::engine::Role::Worker)?;
        assert_eq!(resp.status, 201);
        cursor = cursor.saturating_add(u64::try_from(line.len()).map_err(|e| e.to_string())?);
    }
    // The exposed version is ahead of anything committed: the delta is only queued.
    assert!(engine.store.has_deferred_state());
    let exposed = live_version(&mut engine)?;
    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    let saved: i64 = count_rows(&conn, "SELECT version FROM service_meta WHERE id=1")?;
    assert!(
        u64::try_from(saved).map_err(|e| e.to_string())? < exposed,
        "saved version must lag the exposed one for this test to exercise a crash window"
    );

    // SIGKILL / OOM / power loss: no Drop, so the queued group is never flushed.
    engine._lock.release_as_if_process_died()?;
    std::mem::forget(engine);

    let (_profile, mut reopened) = open_engine_fixture(root.path(), Some(profile))?;
    let resumed = live_version(&mut reopened)?;
    assert!(
        resumed >= exposed,
        "reopened version {resumed} fell behind exposed {exposed}"
    );
    // Clients holding `after=exposed` must see the next mutation as newer.
    let body = log_upload_bytes(&run, "stdout", 0, b"after-crash\n")?;
    assert_eq!(
        reopened
            .api("POST", &target, &body, crate::engine::Role::Worker)?
            .status,
        201
    );
    let next = live_version(&mut reopened)?;
    assert!(next > exposed, "next version {next} reuses exposed {exposed}");
    Ok(())
}
