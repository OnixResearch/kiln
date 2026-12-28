use base64::Engine as _;

use super::{log_upload_bytes, open_engine_fixture, start_enrolled_run};

fn build_rich_v1_state(
    root: &std::path::Path,
) -> Result<
    (
        crate::profile::ServiceProfile,
        crate::engine::model::DurableState,
        String,
    ),
    String,
> {
    let (profile, mut engine) = open_engine_fixture(root, None)?;
    let run = start_enrolled_run(&mut engine, "v1-full-migrate")?;
    let run_id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id missing")?
        .to_owned();

    // Add log chunk & artifact through real engine paths so retained disk blobs exist.
    let log_body = log_upload_bytes(&run, "stdout", 0, b"legacy-log-line\n")?;
    assert_eq!(engine.upload_log(&run_id, &log_body)?.status, 201);
    let art_payload = b"legacy-art-bytes";
    let art_body = serde_json::to_vec(&serde_json::json!({
        "attempt_id": run.get("attempt_id"),
        "execution": run.get("execution"),
        "source_revision": run.get("source_revision"),
        "node_id": "job",
        "name": "legacy.bin",
        "body_base64": base64::engine::general_purpose::STANDARD.encode(art_payload),
        "blake3": blake3::hash(art_payload).to_hex().as_str()
    }))
    .map_err(|e| e.to_string())?;
    assert_eq!(engine.upload(&run_id, &art_body)?.status, 201);
    engine.flush_pending_log_chunks()?;

    // Add snapshot via API so its provenance & manifest are valid.
    let base_rev = run
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .ok_or("source_revision missing")?
        .to_owned();
    let snap_manifest = serde_json::to_vec(&serde_json::json!({
        "schema": "kiln.dirty-snapshot.v1",
        "project_id": "fixture",
        "reference": "refs/heads/main",
        "base_revision": base_rev,
        "files": [{
            "path": "source.txt",
            "executable": false,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(b"dirty-v1\n")
        }]
    }))
    .map_err(|e| e.to_string())?;
    let snap_resp = engine.api(
        "POST",
        "/api/snapshots",
        &snap_manifest,
        crate::engine::Role::Operator,
    )?;
    assert_eq!(snap_resp.status, 201);

    // Add an audit event with declared agent via api_as.
    let principal = crate::access::Principal {
        id: "alice".into(),
        label: "Alice".into(),
        role: crate::engine::Role::Operator,
        agent: Some(crate::access::AgentDeclaration {
            harness: "codex".into(),
            model: Some("gpt-5".into()),
        }),
    };
    let _ = engine.api_as("GET", "/api/projects", b"", &principal)?;

    let mut state = engine.state.clone();
    drop(engine);

    state.access_policy_identity = Some("a".repeat(64));
    state.automation.policy_identity = Some("b".repeat(64));
    state.automation.next_registration = 3;
    state.automation.settings.insert(
        "trigger:gh".into(),
        crate::automation::RegistrationState {
            enabled: true,
            push: true,
            pull_request: false,
            interval_ms: Some(60_000),
            next_due_ms: Some(1_700_000_000_000),
            on_success: true,
            on_failure: true,
            notification_after_ordinal: 1,
            last_status: Some("accepted".into()),
            last_fired_ms: Some(1_699_999_000_000),
        },
    );
    state.automation.sources.insert(
        "src-1".into(),
        crate::automation::SourceRecord {
            id: "src-1".into(),
            kind: "push".into(),
            registration_id: "gh".into(),
            received_at_ms: 1_700_000_000_123,
            status: "dispatched".into(),
            run_id: Some(run_id.clone()),
            error_code: None,
            project_id: "fixture".into(),
            reference: "refs/heads/main".into(),
            pull_request: None,
            source_revision: Some(base_rev.clone()),
            candidate_identity: None,
            affected: None,
            changed: None,
            untrusted: None,
            filter: None,
        },
    );
    state
        .automation
        .requests
        .insert("deliv-req-1".into(), "src-1".into());
    state
        .automation
        .heads
        .insert("repo::refs/heads/main".into(), base_rev.clone());

    let auto_deliv_id = "c".repeat(64);
    state.automation.deliveries.insert(
        auto_deliv_id.clone(),
        crate::automation::DeliveryRecord {
            id: auto_deliv_id,
            registration_id: "webhook-1".into(),
            run_id: run_id.clone(),
            reserved_at_ms: 1_700_000_100_000,
            completed_at_ms: Some(1_700_000_100_250),
            status: "delivered".into(),
            http_status: Some(200),
            error_code: None,
        },
    );

    let rb_notif_id = "d".repeat(64);
    state.runbook_notifications.insert(
        rb_notif_id.clone(),
        crate::engine::model::SummaryDeliveryRecord {
            id: rb_notif_id,
            registration_id: "zulip-ops".into(),
            subject_kind: "dispatch".into(),
            subject_id: run_id.clone(),
            runbook_id: "deploy-check".into(),
            reserved_at_ms: 1_700_000_200_000,
            completed_at_ms: None,
            status: "reserved".into(),
            http_status: None,
            error_code: Some("timeout".into()),
        },
    );

    state.feeds.subscriptions.insert(
        "feed-mutated".into(),
        crate::feeds::FeedSubscription {
            id: "feed-mutated".into(),
            url: "https://example.invalid/atom.xml".into(),
            label: "Example".into(),
            title: Some("Example Feed".into()),
            fetched_at_ms: Some(1_700_000_300_000),
            last_success_ms: Some(1_700_000_299_000),
            error: None,
            etag: Some("\"v1\"".into()),
            last_modified: Some("Mon, 01 Jan 2026 00:00:00 GMT".into()),
            failures: 1,
            enabled: false,
            entries: vec![crate::feeds::FeedEntry {
                id: "entry-1".into(),
                title: "Release 1".into(),
                link: Some("https://example.invalid/1".into()),
                published: Some("2026-01-01T00:00:00Z".into()),
                summary: Some("notes".into()),
            }],
        },
    );
    state.feeds.subscriptions.insert(
        "feed-untouched".into(),
        crate::feeds::FeedSubscription {
            id: "feed-untouched".into(),
            url: "https://other.invalid/atom.xml".into(),
            label: "Other".into(),
            title: None,
            fetched_at_ms: None,
            last_success_ms: None,
            error: None,
            etag: None,
            last_modified: None,
            failures: 0,
            enabled: true,
            entries: Vec::new(),
        },
    );

    let run_source = state.runs.get(&run_id).ok_or("run missing")?.source.clone();
    let fanout_id = "fanout-v1-1".to_owned();
    let fanout = kiln_impl_core::FanOutRun {
        schema: kiln_impl_core::FANOUT_RUN_SCHEMA.into(),
        id: fanout_id.clone(),
        ordinal: 1,
        runbook_id: "deploy-check".into(),
        mode: kiln_impl_core::FanoutMode::ReadOnly,
        principal_id: "alice".into(),
        request_id: "fanout-req-1".into(),
        target_selectors: vec!["fixture".into()],
        max_concurrency: 1,
        budget: kiln_impl_core::FanoutBudget {
            ceiling_units: 4,
            unit_cost: 1,
            drawn_units: 0,
            admitted_runs: 0,
        },
        claim_policy: kiln_impl_core::FanoutClaimPolicy::Refuse,
        admission: kiln_impl_core::FanoutAdmissionState::Open,
        phase: kiln_impl_core::FanoutPhase::Active,
        stop_reason: None,
        lattice_bundle_id: None,
        lattice_bundle_identity: "e".repeat(64),
        lattice_workflow_name: "check".into(),
        lattice_workflow_revision: "1".into(),
        params_identity: "f".repeat(64),
        params: std::collections::BTreeMap::new(),
        env_bindings: std::collections::BTreeMap::new(),
        children: vec![kiln_impl_core::FanoutChild {
            index: 0,
            target: "fixture".into(),
            repository: run_source.repository.native_id.as_str().to_owned(),
            project_id: "fixture".into(),
            resolved_reference: "refs/heads/main".into(),
            source_revision: base_rev,
            source: run_source,
            write_scope: None,
            status: kiln_impl_core::FanoutChildStatus::Pending,
            run_id: None,
            outcome_detail: None,
            reason: None,
            admitted_at_ms: None,
            completed_at_ms: None,
        }],
        created_at_ms: 1_700_000_400_000,
        updated_at_ms: 1_700_000_400_000,
        completed_at_ms: None,
    };
    state.fanouts.insert(fanout_id, fanout);

    Ok((profile, state, run_id))
}

fn write_legacy_v1_db(
    profile: &crate::profile::ServiceProfile,
    state: &crate::engine::model::DurableState,
) -> Result<(), String> {
    let db_path = profile.state_directory.join("service.sqlite");
    for suffix in ["", "-wal", "-shm"] {
        let p = profile
            .state_directory
            .join(format!("service.sqlite{suffix}"));
        if std::fs::symlink_metadata(&p).is_ok() {
            std::fs::remove_file(&p).map_err(|e| e.to_string())?;
        }
    }
    let profile_id = crate::engine::identity(profile)?;
    let encoded = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE service_state (id INTEGER PRIMARY KEY CHECK(id=1), profile TEXT NOT NULL, state BLOB NOT NULL);
         PRAGMA user_version = 1;",
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO service_state (id, profile, state) VALUES (1, ?1, ?2)",
        rusqlite::params![profile_id.as_str(), encoded],
    )
    .map_err(|e| e.to_string())?;
    drop(conn);
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    Ok(())
}

// r[verify kiln.storage.web_relational_tables]
// r[verify kiln.storage.web_relational_tables.scenario]
#[test]
fn migrates_v1_database_with_all_entities_losslessly_to_schema_v2_tables() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, expected_state, run_id) = build_rich_v1_state(root.path())?;
    write_legacy_v1_db(&profile, &expected_state)?;
    let expected_json = serde_json::to_value(&expected_state).map_err(|e| e.to_string())?;

    // Read-only open on unmigrated user_version=1 DB must preserve legacy fallback without mutating DB.
    let (ro_v1_store, ro_v1_state) = super::super::Store::open_read_only(&profile)?;
    assert_eq!(
        serde_json::to_value(&ro_v1_state).map_err(|e| e.to_string())?,
        expected_json
    );
    let ro_v1_version: i64 = ro_v1_store
        .connection
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(ro_v1_version, 1);
    drop(ro_v1_store);

    // WHEN Store::open opens the user_version=1 database under schema-v2 migration.
    let (mut store, mut migrated_state, _lock) = super::super::Store::open(&profile)?;

    // THEN PRAGMA user_version advances to 2 and legacy tables are dropped.
    let version: i64 = store
        .connection
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(version, 2);
    for legacy in ["service_state", "run_log_chunks", "run_artifacts"] {
        assert!(
            !super::super::table_exists(&store.connection, legacy)?,
            "legacy table {legacy} should be dropped"
        );
    }
    // All 10 normalized relational tables and required indexes exist.
    for table in [
        "service_meta",
        "enrolled_projects",
        "runs",
        "run_logs",
        "artifacts",
        "notifications",
        "feeds",
        "requests",
        "fanouts",
        "audit_events",
    ] {
        assert!(
            super::super::table_exists(&store.connection, table)?,
            "schema v2 table {table} missing"
        );
    }
    for index in [
        "idx_run_logs_run_seq",
        "idx_run_logs_run_stream_cursor",
        "idx_artifacts_run_seq",
    ] {
        let exists: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                rusqlite::params![index],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(exists, 1, "index {index} missing");
    }

    // Exact row counts in all 10 tables.
    let expected_audit_rows =
        i64::try_from(expected_state.audit.len()).map_err(|e| e.to_string())?;
    assert!(expected_audit_rows >= 1);
    for (table, expected_rows) in [
        ("service_meta", 1_i64),
        ("enrolled_projects", 1),
        ("runs", 1),
        ("run_logs", 1),
        ("artifacts", 1),
        ("notifications", 2),
        ("feeds", 2),
        ("requests", 2),
        ("fanouts", 1),
        ("audit_events", expected_audit_rows),
    ] {
        let count: i64 = store
            .connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(count, expected_rows, "unexpected row count in {table}");
    }

    // Exact field parity for full DurableState & restored RunRecord::state.
    assert_eq!(
        serde_json::to_value(&migrated_state).map_err(|e| e.to_string())?,
        expected_json
    );
    let restored_run = migrated_state.runs.get(&run_id).ok_or("run missing")?;
    assert_eq!(restored_run.state.runs.len(), 1);
    assert_eq!(restored_run.state.attempts.len(), 1);

    // Read-only open on migrated schema-v2 DB returns exact parity.
    let (_ro_v2_store, ro_v2_state) = super::super::Store::open_read_only(&profile)?;
    assert_eq!(
        serde_json::to_value(&ro_v2_state).map_err(|e| e.to_string())?,
        expected_json
    );

    // Subsequent mutations update ONLY affected rows: forbid writes on all untouched tables
    // and on the untouched feed row.
    store
        .connection
        .execute_batch(
            "CREATE TRIGGER forbid_enrolled_ins BEFORE INSERT ON enrolled_projects BEGIN SELECT RAISE(ABORT, 'untouched enrolled'); END;
             CREATE TRIGGER forbid_enrolled_del BEFORE DELETE ON enrolled_projects BEGIN SELECT RAISE(ABORT, 'untouched enrolled'); END;
             CREATE TRIGGER forbid_runs_upd BEFORE UPDATE ON runs BEGIN SELECT RAISE(ABORT, 'untouched runs'); END;
             CREATE TRIGGER forbid_run_logs_ins BEFORE INSERT ON run_logs BEGIN SELECT RAISE(ABORT, 'untouched run_logs'); END;
             CREATE TRIGGER forbid_artifacts_ins BEFORE INSERT ON artifacts BEGIN SELECT RAISE(ABORT, 'untouched artifacts'); END;
             CREATE TRIGGER forbid_notif_upd BEFORE UPDATE ON notifications BEGIN SELECT RAISE(ABORT, 'untouched notifications'); END;
             CREATE TRIGGER forbid_req_upd BEFORE UPDATE ON requests BEGIN SELECT RAISE(ABORT, 'untouched requests'); END;
             CREATE TRIGGER forbid_fanout_upd BEFORE UPDATE ON fanouts BEGIN SELECT RAISE(ABORT, 'untouched fanouts'); END;
             CREATE TRIGGER forbid_audit_upd BEFORE UPDATE ON audit_events BEGIN SELECT RAISE(ABORT, 'untouched audit_events'); END;
             CREATE TRIGGER forbid_untouched_feed BEFORE UPDATE ON feeds WHEN OLD.feed_id='feed-untouched' BEGIN SELECT RAISE(ABORT, 'untouched feed row'); END;
             CREATE TRIGGER forbid_meta_upd BEFORE UPDATE ON service_meta BEGIN SELECT RAISE(ABORT, 'untouched service_meta'); END;",
        )
        .map_err(|e| e.to_string())?;

    // Mutate ONLY feed-mutated (leaving service_meta.version and all other rows unchanged).
    let feed = migrated_state
        .feeds
        .subscriptions
        .get_mut("feed-mutated")
        .ok_or("feed-mutated missing")?;
    feed.title = Some("Updated Title".into());
    feed.failures = 2;
    store.save(&migrated_state, &profile.bounds)?;

    let updated_title: Option<String> = store
        .connection
        .query_row(
            "SELECT title FROM feeds WHERE feed_id='feed-mutated'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(updated_title.as_deref(), Some("Updated Title"));

    // Targeted delete: remove one feed and one audit event without touching other tables.
    migrated_state.feeds.subscriptions.remove("feed-untouched");
    migrated_state.audit.clear();
    store.save(&migrated_state, &profile.bounds)?;
    let feed_count: i64 = store
        .connection
        .query_row("SELECT COUNT(*) FROM feeds", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let audit_count: i64 = store
        .connection
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(feed_count, 1);
    assert_eq!(audit_count, 0);
    Ok(())
}

// r[verify kiln.storage.web_relational_tables]
#[test]
fn migrates_partial_v2_database_with_service_state_and_legacy_media_to_schema_v2()
-> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, mut full_state, run_id) = build_rich_v1_state(root.path())?;
    let extra_chunk = full_state
        .runs
        .get_mut(&run_id)
        .ok_or("run missing")?
        .logs
        .pop()
        .ok_or("log chunk missing")?;
    let extra_artifact = full_state
        .runs
        .get_mut(&run_id)
        .ok_or("run missing")?
        .artifacts
        .pop()
        .ok_or("artifact missing")?;
    let base_version = full_state.version;

    // Write partial-v2 layout: user_version=2, service_state (missing the chunk & artifact),
    // plus run_log_chunks and run_artifacts holding them, and NO service_meta.
    write_legacy_v1_db(&profile, &full_state)?;
    let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE run_log_chunks (
             run_id TEXT NOT NULL, seq INTEGER NOT NULL, chunk_id TEXT NOT NULL,
             attempt_id TEXT NOT NULL, execution_json TEXT NOT NULL, source_revision TEXT NOT NULL,
             node_id TEXT NOT NULL, stream TEXT NOT NULL, cursor INTEGER NOT NULL,
             bytes INTEGER NOT NULL, blake3 TEXT NOT NULL, truncated INTEGER NOT NULL,
             PRIMARY KEY (run_id, chunk_id)
         );
         CREATE TABLE run_artifacts (
             run_id TEXT NOT NULL, seq INTEGER NOT NULL, artifact_id TEXT NOT NULL,
             name TEXT NOT NULL, node_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
             bytes INTEGER NOT NULL, blake3 TEXT NOT NULL, download_path TEXT NOT NULL,
             PRIMARY KEY (run_id, artifact_id)
         );
         PRAGMA user_version = 2;",
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO run_log_chunks VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        rusqlite::params![
            &run_id,
            &extra_chunk.id,
            extra_chunk.attempt_id.as_str(),
            serde_json::to_string(&extra_chunk.execution).map_err(|e| e.to_string())?,
            &extra_chunk.source_revision,
            &extra_chunk.node_id,
            &extra_chunk.stream,
            i64::try_from(extra_chunk.cursor).map_err(|e| e.to_string())?,
            i64::try_from(extra_chunk.bytes).map_err(|e| e.to_string())?,
            extra_chunk.blake3.as_str(),
            i64::from(extra_chunk.truncated),
        ],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO run_artifacts VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            &run_id,
            &extra_artifact.id,
            &extra_artifact.name,
            &extra_artifact.node_id,
            extra_artifact.attempt_id.as_str(),
            i64::try_from(extra_artifact.bytes).map_err(|e| e.to_string())?,
            extra_artifact.blake3.as_str(),
            &extra_artifact.download_path,
        ],
    )
    .map_err(|e| e.to_string())?;
    drop(conn);

    let (store, migrated, _lock) = super::super::Store::open(&profile)?;
    assert!(super::super::table_exists(
        &store.connection,
        "service_meta"
    )?);
    assert!(!super::super::table_exists(
        &store.connection,
        "service_state"
    )?);
    assert!(!super::super::table_exists(
        &store.connection,
        "run_log_chunks"
    )?);
    assert!(!super::super::table_exists(
        &store.connection,
        "run_artifacts"
    )?);
    assert_eq!(migrated.version, base_version.saturating_add(2));
    let run = migrated.runs.get(&run_id).ok_or("run missing")?;
    assert_eq!(run.logs.len(), 1);
    assert_eq!(run.artifacts.len(), 1);
    Ok(())
}

// r[verify kiln.storage.web_relational_tables]
#[test]
fn rejects_invalid_v1_migration_and_corrupted_v2_rows_fail_closed() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (profile, state, _run_id) = build_rich_v1_state(root.path())?;
    write_legacy_v1_db(&profile, &state)?;

    // Negative 1: wrong profile binding in v1 DB fails closed without mutating user_version.
    let db_path = profile.state_directory.join("service.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE service_state SET profile='wrong-profile' WHERE id=1",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    assert!(super::super::Store::open(&profile).is_err());
    {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        let ver: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(ver, 1);
        assert!(super::super::table_exists(&conn, "service_state")?);
        assert!(!super::super::table_exists(&conn, "service_meta")?);
    }

    // Negative 2: malformed JSON in v1 DB fails closed without mutating user_version.
    let profile_id = crate::engine::identity(&profile)?;
    {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE service_state SET profile=?1, state=?2 WHERE id=1",
            rusqlite::params![profile_id.as_str(), b"{not-json".as_slice()],
        )
        .map_err(|e| e.to_string())?;
    }
    assert!(super::super::Store::open(&profile).is_err());

    // Restore valid v1 DB, migrate to v2, then test v2 fail-closed checks.
    write_legacy_v1_db(&profile, &state)?;
    let (store, _migrated, _lock) = super::super::Store::open(&profile)?;
    drop(store);
    drop(_lock);

    // Negative 3: invalid notification kind in v2 fails closed on both open and open_read_only.
    {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO notifications VALUES ('bogus', 'id-1', 'reg', 'run', 'r1', NULL, 1, NULL, 'reserved', NULL, NULL)",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    assert!(super::super::Store::open_read_only(&profile).is_err());
    assert!(super::super::Store::open(&profile).is_err());

    // Negative 4: unsupported user_version=3 fails closed.
    {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch("DELETE FROM notifications WHERE kind='bogus'; PRAGMA user_version=3;")
            .map_err(|e| e.to_string())?;
    }
    assert!(super::super::Store::open_read_only(&profile).is_err());
    assert!(super::super::Store::open(&profile).is_err());
    Ok(())
}
