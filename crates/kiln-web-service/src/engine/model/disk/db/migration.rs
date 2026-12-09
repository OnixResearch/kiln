use super::SyncedState;
use super::encode::{encode_meta, encode_state};
use super::load::{parse_artifact_row, parse_log_chunk_row};
use super::schema::{BUSY_TIMEOUT_MS, DROP_LEGACY_TABLES_SQL, SCHEMA_V2_DDL};
use super::sync::{apply_state_deltas, insert_service_meta};

pub(super) fn prepare_writable_paths(
    profile: &crate::profile::ServiceProfile,
) -> Result<(super::super::fs::StateLock, std::path::PathBuf), String> {
    super::super::fs::private_directory(&profile.state_directory)?;
    let lock =
        super::super::fs::StateLock::acquire(&profile.state_directory.join("service.lock"))?;
    super::super::fs::private_directory(&profile.state_directory.join("artifacts"))?;
    super::super::fs::private_directory(&profile.state_directory.join("logs"))?;
    let path = profile.state_directory.join("service.sqlite");
    let _file = super::super::fs::owned_file(&path)?;
    for suffix in ["service.sqlite-wal", "service.sqlite-shm"] {
        let sidecar = profile.state_directory.join(suffix);
        if std::fs::symlink_metadata(&sidecar).is_ok() {
            let _sidecar_file = super::super::fs::owned_file(&sidecar)?;
        }
    }
    Ok((lock, path))
}

pub(super) fn configure_wal_connection(
    path: &std::path::Path,
) -> Result<rusqlite::Connection, String> {
    let connection =
        rusqlite::Connection::open(path).map_err(|_| "state database cannot be opened")?;
    connection
        .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(|_| "database timeout admission failed")?;
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .map_err(|_| "database WAL admission failed")?;
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(|_| "database FULL durability admission failed")?;
    let journal: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(|_| "database journal mode unavailable")?;
    let synchronous: i64 = connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .map_err(|_| "database synchronization mode unavailable")?;
    if journal != "wal" || synchronous != 2 {
        return Err("database did not admit WAL/FULL durability".into());
    }
    Ok(connection)
}

// r[impl kiln.storage.web_relational_tables]
pub(super) fn initialize_or_check_schema(
    connection: &mut rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
    is_initialize: bool,
) -> Result<(), String> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|_| "database version unavailable")?;
    if version == 0 {
        if !is_initialize {
            return Err("project extension requires versioned service state".into());
        }
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| "database schema unavailable")?;
        if count != 0 {
            return Err("unversioned database cannot be adopted".into());
        }
        let initial = crate::engine::model::empty_durable_state();
        let meta = encode_meta(&initial)?;
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "database transaction unavailable")?;
        tx.execute_batch(SCHEMA_V2_DDL)
            .map_err(|_| "database schema initialization failed")?;
        insert_service_meta(&tx, profile_id, &meta)?;
        tx.execute_batch("PRAGMA user_version=2;")
            .map_err(|_| "database version update failed")?;
        tx.commit()
            .map_err(|_| "database initialization commit failed")?;
    } else if version == 1 || (version == 2 && !table_exists(connection, "service_meta")?) {
        migrate_legacy_to_v2(connection, profile, profile_id)?;
    } else if version != 2 {
        return Err("database schema version unsupported".into());
    }
    Ok(())
}

// r[impl kiln.storage.web_relational_tables]
fn migrate_legacy_to_v2(
    connection: &mut rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
) -> Result<(), String> {
    let tx = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "schema migration transaction unavailable")?;
    let (binding, bytes): (String, Vec<u8>) = tx
        .query_row(
            "SELECT profile,state FROM service_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "durable state unavailable")?;
    if binding != profile_id || bytes.len() > profile.bounds.max_state_bytes {
        return Err("durable profile binding or size conflict".into());
    }
    let mut state: crate::engine::model::DurableState =
        serde_json::from_slice(&bytes).map_err(|_| "durable state is malformed")?;
    let rehydrated = rehydrate_legacy_media(&tx, &mut state)?;
    state.version = state.version.saturating_add(rehydrated);
    super::super::audit::bounds::validate(&state, &profile.bounds)?;
    let encoded = encode_state(&state)?;
    tx.execute_batch(SCHEMA_V2_DDL)
        .map_err(|_| "database relational schema migration failed")?;
    insert_service_meta(&tx, profile_id, &encoded.meta)?;
    let synced_after_meta = SyncedState {
        meta_hash: Some(encoded.meta.hash),
        ..SyncedState::default()
    };
    apply_state_deltas(&tx, &state, &encoded, &synced_after_meta)?;
    tx.execute_batch(DROP_LEGACY_TABLES_SQL)
        .map_err(|_| "legacy table cleanup failed")?;
    tx.execute_batch("PRAGMA user_version=2;")
        .map_err(|_| "database schema version bump failed")?;
    tx.commit()
        .map_err(|_| "schema migration commit failed".to_owned())
}

pub(in crate::engine::model::disk) fn table_exists(
    connection: &rusqlite::Connection,
    table: &str,
) -> Result<bool, String> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            rusqlite::params![table],
            |row| row.get(0),
        )
        .map_err(|_| "database schema inspection failed")?;
    Ok(count > 0)
}

pub(in crate::engine::model::disk) fn rehydrate_legacy_media(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<u64, String> {
    let mut rehydrated: u64 = 0;
    if table_exists(connection, "run_log_chunks")? {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, chunk_id, attempt_id, execution_json, source_revision, \
                 node_id, stream, cursor, bytes, blake3, truncated \
                 FROM run_log_chunks ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained log query failed")?;
        let mut rows = stmt.query([]).map_err(|_| "retained log cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained log row failed")? {
            let (run_id, chunk, _) = parse_log_chunk_row(row)?;
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained log run missing")?;
            if let Some(existing) = run.logs.iter().find(|existing| existing.id == chunk.id) {
                if existing != &chunk {
                    return Err("retained log metadata conflict".into());
                }
            } else {
                run.logs.push(chunk);
                rehydrated = rehydrated.saturating_add(1);
            }
        }
    }
    if table_exists(connection, "run_artifacts")? {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path \
                 FROM run_artifacts ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained artifact query failed")?;
        let mut rows = stmt
            .query([])
            .map_err(|_| "retained artifact cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained artifact row failed")? {
            let (run_id, view, _) = parse_artifact_row(row)?;
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained artifact run missing")?;
            if let Some(existing) = run.artifacts.iter().find(|existing| existing.id == view.id) {
                if existing.name != view.name
                    || existing.node_id != view.node_id
                    || existing.attempt_id != view.attempt_id
                    || existing.bytes != view.bytes
                    || existing.blake3 != view.blake3
                    || existing.download_path != view.download_path
                {
                    return Err("retained artifact metadata conflict".into());
                }
            } else {
                run.artifacts.push(view);
                rehydrated = rehydrated.saturating_add(1);
            }
        }
    }
    Ok(rehydrated)
}
