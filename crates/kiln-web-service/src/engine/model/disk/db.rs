const BUSY_TIMEOUT_MS: u64 = 500;
pub(crate) const LOG_BATCH_COMMIT_CHUNKS: usize = 16;
pub(crate) const LOG_BATCH_FLUSH_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(250);

const INSERT_LOG_CHUNK_SQL: &str = "INSERT OR IGNORE INTO run_log_chunks \
    (run_id, seq, chunk_id, attempt_id, execution_json, source_revision, node_id, stream, cursor, bytes, blake3, truncated) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

const SCHEMA_V2_MEDIA_DDL: &str = "
CREATE TABLE IF NOT EXISTS run_log_chunks (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    chunk_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    execution_json TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    node_id TEXT NOT NULL,
    stream TEXT NOT NULL,
    cursor INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    blake3 TEXT NOT NULL,
    truncated INTEGER NOT NULL,
    PRIMARY KEY (run_id, chunk_id)
);
CREATE INDEX IF NOT EXISTS idx_run_log_chunks_run_seq ON run_log_chunks (run_id, seq);
CREATE TABLE IF NOT EXISTS run_artifacts (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    artifact_id TEXT NOT NULL,
    name TEXT NOT NULL,
    node_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    blake3 TEXT NOT NULL,
    download_path TEXT NOT NULL,
    PRIMARY KEY (run_id, artifact_id)
);
CREATE INDEX IF NOT EXISTS idx_run_artifacts_run_seq ON run_artifacts (run_id, seq);
";

struct PendingLogChunk {
    run_id: String,
    chunk: crate::engine::model::LogChunk,
}

pub struct Store {
    connection: rusqlite::Connection,
    sync_mode_full: bool,
    synced_log_counts: std::collections::BTreeMap<String, usize>,
    synced_artifact_counts: std::collections::BTreeMap<String, usize>,
    pending_log_chunks: Vec<PendingLogChunk>,
    pending_log_since: Option<std::time::Instant>,
    log_batch_commits: u64,
    log_chunks_batched: u64,
}

impl Store {
    pub fn open(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        Self::open_bound(profile, true)
    }

    pub(crate) fn open_existing(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        Self::open_bound(profile, false)
    }

    pub(crate) fn open_read_only(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<(Self, crate::engine::model::DurableState), String> {
        let (path, max_state_bytes) = super::readonly::check_read_only_files(profile)?;
        let connection = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| "service database cannot be opened read-only")?;
        connection
            .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(|_| "database timeout admission failed")?;
        connection
            .execute_batch("BEGIN DEFERRED")
            .map_err(|_| "canonical CI read snapshot unavailable")?;
        let state = super::readonly::read_state_snapshot(&connection, profile, max_state_bytes)?;
        connection
            .execute_batch("COMMIT")
            .map_err(|_| "canonical CI read snapshot could not finish")?;
        let (synced_log_counts, synced_artifact_counts) = media_counts(&state);
        Ok((
            Self {
                connection,
                sync_mode_full: true,
                synced_log_counts,
                synced_artifact_counts,
                pending_log_chunks: Vec::new(),
                pending_log_since: None,
                log_batch_commits: 0,
                log_chunks_batched: 0,
            },
            state,
        ))
    }

    // r[impl kiln.web.lifecycle]
    fn open_bound(
        profile: &crate::profile::ServiceProfile,
        is_initialize: bool,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        if !is_initialize
            && std::fs::symlink_metadata(profile.state_directory.join("service.sqlite")).is_err()
        {
            return Err("project extension requires an existing service database".into());
        }
        let (lock, path) = prepare_writable_paths(profile)?;
        let mut connection = configure_wal_connection(&path)?;
        let profile_id = crate::engine::identity(profile)?;
        initialize_or_check_schema(
            &mut connection,
            profile_id.as_str(),
            profile.bounds.max_state_bytes,
            is_initialize,
        )?;
        let state = load_and_verify_state(&connection, profile, profile_id.as_str())?;
        let (synced_log_counts, synced_artifact_counts) = media_counts(&state);
        Ok((
            Self {
                connection,
                sync_mode_full: true,
                synced_log_counts,
                synced_artifact_counts,
                pending_log_chunks: Vec::new(),
                pending_log_since: None,
                log_batch_commits: 0,
                log_chunks_batched: 0,
            },
            state,
            lock,
        ))
    }

    fn ensure_synchronous_full(&mut self) -> Result<(), String> {
        if !self.sync_mode_full {
            self.connection
                .pragma_update(None, "synchronous", "FULL")
                .map_err(|_| "database FULL durability admission failed")?;
            self.sync_mode_full = true;
        }
        Ok(())
    }

    fn ensure_synchronous_normal(&mut self) -> Result<(), String> {
        if self.sync_mode_full {
            self.connection
                .pragma_update(None, "synchronous", "NORMAL")
                .map_err(|_| "database NORMAL durability admission failed")?;
            self.sync_mode_full = false;
        }
        Ok(())
    }

    pub(crate) fn extend_binding(&mut self, previous: &str, next: &str) -> Result<(), String> {
        self.flush_pending_log_chunks()?;
        self.ensure_synchronous_full()?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "project extension transaction unavailable")?;
        let changed = tx
            .execute(
                "UPDATE service_state SET profile=?1 WHERE id=1 AND profile=?2",
                rusqlite::params![next, previous],
            )
            .map_err(|_| "project extension binding write failed")?;
        if changed != 1 {
            return Err("project extension previous binding changed".into());
        }
        tx.commit()
            .map_err(|_| "project extension commit failed".to_owned())
    }

    // r[impl kiln.storage.web_batched_log_ingest]
    /// Queue one validated log chunk for bounded group-commit batch insertion
    /// into `run_log_chunks` under WAL `PRAGMA synchronous = NORMAL` without
    /// serializing or rewriting `service_state`.
    pub(crate) fn append_log_chunk(
        &mut self,
        run_id: &str,
        chunk: &crate::engine::model::LogChunk,
    ) -> Result<(), String> {
        if self.pending_log_since.is_none() {
            self.pending_log_since = Some(std::time::Instant::now());
        }
        self.pending_log_chunks.push(PendingLogChunk {
            run_id: run_id.to_owned(),
            chunk: chunk.clone(),
        });
        let deadline_elapsed = self
            .pending_log_since
            .is_some_and(|since| since.elapsed() >= LOG_BATCH_FLUSH_INTERVAL);
        if self.pending_log_chunks.len() >= LOG_BATCH_COMMIT_CHUNKS || deadline_elapsed {
            self.flush_pending_log_chunks()?;
        }
        Ok(())
    }

    // r[impl kiln.storage.web_batched_log_ingest]
    /// Commit all queued log chunks to `run_log_chunks` in a single `IMMEDIATE`
    /// WAL transaction under `PRAGMA synchronous = NORMAL`.
    pub(crate) fn flush_pending_log_chunks(&mut self) -> Result<(), String> {
        if self.pending_log_chunks.is_empty() {
            return Ok(());
        }
        self.ensure_synchronous_normal()?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "log chunk batch transaction unavailable")?;
        let mut next_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        {
            let mut stmt = tx
                .prepare(INSERT_LOG_CHUNK_SQL)
                .map_err(|_| "log chunk batch statement unavailable")?;
            for pending in &self.pending_log_chunks {
                let seq = match next_counts.get(&pending.run_id) {
                    Some(&current) => current,
                    None => self
                        .synced_log_counts
                        .get(&pending.run_id)
                        .copied()
                        .unwrap_or(0),
                };
                insert_log_chunk_with_stmt(&mut stmt, &pending.run_id, seq, &pending.chunk)?;
                let next = seq.checked_add(1).ok_or("log sequence overflow")?;
                next_counts.insert(pending.run_id.clone(), next);
            }
        }
        tx.commit()
            .map_err(|_| "log chunk batch commit failed".to_owned())?;
        let flushed = self.pending_log_chunks.len();
        for (run_id, count) in next_counts {
            self.synced_log_counts.insert(run_id, count);
        }
        self.pending_log_chunks.clear();
        self.pending_log_since = None;
        self.log_batch_commits = self.log_batch_commits.saturating_add(1);
        self.log_chunks_batched = self
            .log_chunks_batched
            .saturating_add(u64::try_from(flushed).unwrap_or(u64::MAX));
        Ok(())
    }

    /// Flush queued log chunks if the bounded group-commit interval has elapsed.
    pub(crate) fn flush_expired_log_chunks(&mut self) -> Result<(), String> {
        if !self.pending_log_chunks.is_empty()
            && self
                .pending_log_since
                .is_some_and(|since| since.elapsed() >= LOG_BATCH_FLUSH_INTERVAL)
        {
            self.flush_pending_log_chunks()?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) const fn log_batch_commits(&self) -> u64 {
        self.log_batch_commits
    }

    #[cfg(test)]
    pub(crate) const fn log_chunks_batched(&self) -> u64 {
        self.log_chunks_batched
    }

    #[cfg(test)]
    pub(crate) fn pending_log_chunk_count(&self) -> usize {
        self.pending_log_chunks.len()
    }

    #[cfg(test)]
    pub(crate) const fn is_synchronous_full(&self) -> bool {
        self.sync_mode_full
    }

    /// Record one validated artifact directly into `run_artifacts` in O(1)
    /// without serializing or rewriting `service_state`.
    pub(crate) fn record_artifact(
        &mut self,
        run_id: &str,
        artifact: &crate::engine::model::ArtifactView,
    ) -> Result<(), String> {
        self.flush_pending_log_chunks()?;
        self.ensure_synchronous_full()?;
        let seq = self
            .synced_artifact_counts
            .get(run_id)
            .copied()
            .unwrap_or(0);
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "artifact transaction unavailable")?;
        insert_artifact_row(&tx, run_id, seq, artifact)?;
        tx.commit()
            .map_err(|_| "artifact commit failed".to_owned())?;
        let next = seq.checked_add(1).ok_or("artifact sequence overflow")?;
        self.synced_artifact_counts.insert(run_id.to_owned(), next);
        Ok(())
    }

    pub fn save(
        &mut self,
        state: &crate::engine::model::DurableState,
        bounds: &crate::profile::ServiceBounds,
    ) -> Result<(), String> {
        super::audit::bounds::validate(state, bounds)?;
        let bytes = serde_json::to_vec(state).map_err(|_| "durable state encoding failed")?;
        if bytes.len() > bounds.max_state_bytes {
            return Err("durable state retention exhausted".into());
        }
        self.flush_pending_log_chunks()?;
        self.ensure_synchronous_full()?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "state transaction unavailable")?;
        tx.execute(
            "UPDATE service_state SET state=?1 WHERE id=1",
            rusqlite::params![bytes],
        )
        .map_err(|_| "durable state write failed")?;
        sync_unsynced_media_rows(
            &tx,
            state,
            &self.synced_log_counts,
            &self.synced_artifact_counts,
        )?;
        tx.commit()
            .map_err(|_| "durable state commit failed".to_owned())?;
        let (next_logs, next_artifacts) = media_counts(state);
        self.synced_log_counts = next_logs;
        self.synced_artifact_counts = next_artifacts;
        Ok(())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.flush_pending_log_chunks();
    }
}

impl crate::engine::Engine {
    /// Flush any queued group-committed log chunks to SQLite immediately.
    ///
    /// # Errors
    /// Returns a diagnostic if storage has already failed or the batch commit fails.
    pub fn flush_pending_log_chunks(&mut self) -> Result<(), String> {
        if self.storage_failed {
            return Err("durable state is unavailable; restart requires recovery".into());
        }
        if let Err(error) = self.store.flush_pending_log_chunks() {
            self.storage_failed = true;
            return Err(error);
        }
        Ok(())
    }

    /// Explicitly verify full BLAKE3 content integrity of all retained artifacts,
    /// log chunks, and report attachments on disk (deferred from boot).
    ///
    /// # Errors
    /// Returns a diagnostic if any retained file fails ownership, size, or BLAKE3 verification.
    pub fn verify_retained_blobs(&self) -> Result<(), String> {
        let artifacts_dir = self.profile.state_directory.join("artifacts");
        let logs_dir = self.profile.state_directory.join("logs");
        for run in self.state.runs.values() {
            for artifact in &run.artifacts {
                super::fs::read_retained(
                    &artifacts_dir,
                    &artifact.id,
                    artifact.bytes,
                    &artifact.blake3,
                )?;
            }
            for chunk in &run.logs {
                super::fs::read_retained(
                    &logs_dir,
                    &chunk.id,
                    chunk.bytes,
                    &chunk.blake3,
                )?;
            }
            crate::engine::api::rep::verify_retained(run, &artifacts_dir)?;
        }
        Ok(())
    }
}

fn media_counts(
    state: &crate::engine::model::DurableState,
) -> (
    std::collections::BTreeMap<String, usize>,
    std::collections::BTreeMap<String, usize>,
) {
    let logs = state
        .runs
        .iter()
        .map(|(id, run)| (id.clone(), run.logs.len()))
        .collect();
    let artifacts = state
        .runs
        .iter()
        .map(|(id, run)| (id.clone(), run.artifacts.len()))
        .collect();
    (logs, artifacts)
}

fn insert_log_chunk_with_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    run_id: &str,
    seq: usize,
    chunk: &crate::engine::model::LogChunk,
) -> Result<(), String> {
    let seq_i64 = i64::try_from(seq).map_err(|_| "log sequence overflow")?;
    let cursor_i64 = i64::try_from(chunk.cursor).map_err(|_| "log cursor overflow")?;
    let bytes_i64 = i64::try_from(chunk.bytes).map_err(|_| "log byte count overflow")?;
    let execution_json =
        serde_json::to_string(&chunk.execution).map_err(|_| "log execution encoding failed")?;
    let truncated_i64: i64 = i64::from(chunk.truncated);
    stmt.execute(rusqlite::params![
        run_id,
        seq_i64,
        chunk.id,
        chunk.attempt_id.as_str(),
        execution_json,
        chunk.source_revision,
        chunk.node_id,
        chunk.stream,
        cursor_i64,
        bytes_i64,
        chunk.blake3,
        truncated_i64,
    ])
    .map_err(|_| "log chunk relational write failed")?;
    Ok(())
}

fn insert_artifact_row(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    seq: usize,
    artifact: &crate::engine::model::ArtifactView,
) -> Result<(), String> {
    let seq_i64 = i64::try_from(seq).map_err(|_| "artifact sequence overflow")?;
    let bytes_i64 = i64::try_from(artifact.bytes).map_err(|_| "artifact byte count overflow")?;
    tx.execute(
        "INSERT OR IGNORE INTO run_artifacts \
         (run_id, seq, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            run_id,
            seq_i64,
            artifact.id,
            artifact.name,
            artifact.node_id,
            artifact.attempt_id.as_str(),
            bytes_i64,
            artifact.blake3,
            artifact.download_path,
        ],
    )
    .map_err(|_| "artifact relational write failed")?;
    Ok(())
}

fn sync_unsynced_media_rows(
    tx: &rusqlite::Transaction<'_>,
    state: &crate::engine::model::DurableState,
    synced_logs: &std::collections::BTreeMap<String, usize>,
    synced_artifacts: &std::collections::BTreeMap<String, usize>,
) -> Result<(), String> {
    let mut log_stmt = tx
        .prepare(INSERT_LOG_CHUNK_SQL)
        .map_err(|_| "log chunk relational statement unavailable")?;
    for (run_id, run) in &state.runs {
        let log_start = synced_logs.get(run_id).copied().unwrap_or(0);
        if let Some(tail) = run.logs.get(log_start..) {
            for (offset, chunk) in tail.iter().enumerate() {
                let seq = log_start
                    .checked_add(offset)
                    .ok_or("log sequence overflow")?;
                insert_log_chunk_with_stmt(&mut log_stmt, run_id, seq, chunk)?;
            }
        }
        let art_start = synced_artifacts.get(run_id).copied().unwrap_or(0);
        if let Some(tail) = run.artifacts.get(art_start..) {
            for (offset, artifact) in tail.iter().enumerate() {
                let seq = art_start
                    .checked_add(offset)
                    .ok_or("artifact sequence overflow")?;
                insert_artifact_row(tx, run_id, seq, artifact)?;
            }
        }
    }
    Ok(())
}

fn prepare_writable_paths(
    profile: &crate::profile::ServiceProfile,
) -> Result<(super::fs::StateLock, std::path::PathBuf), String> {
    super::fs::private_directory(&profile.state_directory)?;
    let lock = super::fs::StateLock::acquire(&profile.state_directory.join("service.lock"))?;
    super::fs::private_directory(&profile.state_directory.join("artifacts"))?;
    super::fs::private_directory(&profile.state_directory.join("logs"))?;
    let path = profile.state_directory.join("service.sqlite");
    let _file = super::fs::owned_file(&path)?;
    for suffix in ["service.sqlite-wal", "service.sqlite-shm"] {
        let sidecar = profile.state_directory.join(suffix);
        if std::fs::symlink_metadata(&sidecar).is_ok() {
            let _sidecar_file = super::fs::owned_file(&sidecar)?;
        }
    }
    Ok((lock, path))
}

fn configure_wal_connection(path: &std::path::Path) -> Result<rusqlite::Connection, String> {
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

fn initialize_or_check_schema(
    connection: &mut rusqlite::Connection,
    profile_id: &str,
    max_state_bytes: usize,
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
        let initial = serde_json::to_vec(&crate::engine::model::empty_durable_state())
            .map_err(|_| "state encoding failed")?;
        let tx = connection
            .transaction()
            .map_err(|_| "database transaction unavailable")?;
        tx.execute_batch(
            "CREATE TABLE service_state (id INTEGER PRIMARY KEY CHECK(id=1),profile TEXT NOT NULL,state BLOB NOT NULL);",
        )
        .map_err(|_| "database schema initialization failed")?;
        tx.execute_batch(SCHEMA_V2_MEDIA_DDL)
            .map_err(|_| "database media schema initialization failed")?;
        tx.execute_batch("PRAGMA user_version=2;")
            .map_err(|_| "database version update failed")?;
        tx.execute(
            "INSERT INTO service_state VALUES(1,?1,?2)",
            rusqlite::params![profile_id, initial],
        )
        .map_err(|_| "database profile binding failed")?;
        tx.commit()
            .map_err(|_| "database initialization commit failed")?;
    } else if version == 1 {
        migrate_v1_to_v2(connection, profile_id, max_state_bytes)?;
    } else if version != 2 {
        return Err("database schema version unsupported".into());
    }
    Ok(())
}

fn migrate_v1_to_v2(
    connection: &mut rusqlite::Connection,
    profile_id: &str,
    max_state_bytes: usize,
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
    if binding != profile_id || bytes.len() > max_state_bytes {
        return Err("durable profile binding or size conflict".into());
    }
    let state: crate::engine::model::DurableState =
        serde_json::from_slice(&bytes).map_err(|_| "durable state is malformed")?;
    tx.execute_batch(SCHEMA_V2_MEDIA_DDL)
        .map_err(|_| "database media schema migration failed")?;
    let empty = std::collections::BTreeMap::new();
    sync_unsynced_media_rows(&tx, &state, &empty, &empty)?;
    tx.execute_batch("PRAGMA user_version=2;")
        .map_err(|_| "database schema version bump failed")?;
    tx.commit()
        .map_err(|_| "schema migration commit failed".to_owned())
}

fn table_exists(connection: &rusqlite::Connection, table: &str) -> Result<bool, String> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            rusqlite::params![table],
            |row| row.get(0),
        )
        .map_err(|_| "database schema inspection failed")?;
    Ok(count > 0)
}

pub(super) fn rehydrate_relational_media(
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
            let run_id: String = row.get(0).map_err(|_| "retained log run_id invalid")?;
            let id: String = row.get(1).map_err(|_| "retained log chunk_id invalid")?;
            let attempt_raw: String = row.get(2).map_err(|_| "retained log attempt invalid")?;
            let exec_json: String = row.get(3).map_err(|_| "retained log execution invalid")?;
            let source_revision: String =
                row.get(4).map_err(|_| "retained log revision invalid")?;
            let node_id: String = row.get(5).map_err(|_| "retained log node invalid")?;
            let stream: String = row.get(6).map_err(|_| "retained log stream invalid")?;
            let cursor_i64: i64 = row.get(7).map_err(|_| "retained log cursor invalid")?;
            let bytes_i64: i64 = row.get(8).map_err(|_| "retained log bytes invalid")?;
            let blake3: String = row.get(9).map_err(|_| "retained log blake3 invalid")?;
            let truncated_i64: i64 = row.get(10).map_err(|_| "retained log truncated invalid")?;

            let attempt_id = kiln_core::types::AttemptId::new(attempt_raw)
                .map_err(|_| "retained log attempt identity invalid")?;
            let execution: kiln_core::types::ExternalRef =
                serde_json::from_str(&exec_json).map_err(|_| "retained log execution malformed")?;
            let cursor = u64::try_from(cursor_i64).map_err(|_| "retained log cursor negative")?;
            let bytes = usize::try_from(bytes_i64).map_err(|_| "retained log size invalid")?;
            let chunk = crate::engine::model::LogChunk {
                id,
                attempt_id,
                execution,
                source_revision,
                node_id,
                stream,
                cursor,
                bytes,
                blake3,
                truncated: truncated_i64 != 0,
            };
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
            let run_id: String = row.get(0).map_err(|_| "retained artifact run_id invalid")?;
            let id: String = row.get(1).map_err(|_| "retained artifact id invalid")?;
            let name: String = row.get(2).map_err(|_| "retained artifact name invalid")?;
            let node_id: String = row.get(3).map_err(|_| "retained artifact node invalid")?;
            let attempt_raw: String = row.get(4).map_err(|_| "retained artifact attempt invalid")?;
            let bytes_i64: i64 = row.get(5).map_err(|_| "retained artifact bytes invalid")?;
            let blake3: String = row.get(6).map_err(|_| "retained artifact blake3 invalid")?;
            let download_path: String = row.get(7).map_err(|_| "retained artifact path invalid")?;

            let attempt_id = kiln_core::types::AttemptId::new(attempt_raw)
                .map_err(|_| "retained artifact attempt identity invalid")?;
            let bytes = usize::try_from(bytes_i64).map_err(|_| "retained artifact size invalid")?;
            let view = crate::engine::model::ArtifactView {
                id,
                name,
                node_id,
                attempt_id,
                bytes,
                blake3,
                download_path,
            };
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

fn load_and_verify_state(
    connection: &rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
) -> Result<crate::engine::model::DurableState, String> {
    let (binding, bytes): (String, Vec<u8>) = connection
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
    let rehydrated = rehydrate_relational_media(connection, &mut state)?;
    state.version = state.version.saturating_add(rehydrated);
    super::audit::bounds::validate(&state, &profile.bounds)?;
    if state
        .enrolled
        .iter()
        .any(|id| !profile.projects.iter().any(|project| &project.id == id))
    {
        return Err("stored enrollment is not allowlisted".into());
    }
    super::audit::runs::validate_restored(profile, &mut state)?;
    super::audit::reconcile::sync_retained(profile, &state, "artifacts")?;
    super::audit::reconcile::sync_retained(profile, &state, "logs")?;
    let artifacts_dir = profile.state_directory.join("artifacts");
    let logs_dir = profile.state_directory.join("logs");
    super::fs::private_directory(&artifacts_dir)?;
    super::fs::private_directory(&logs_dir)?;
    for run in state.runs.values() {
        for artifact in &run.artifacts {
            super::fs::verify_retained_metadata(
                &artifacts_dir,
                &artifact.id,
                artifact.bytes,
                &artifact.blake3,
            )?;
        }
        for chunk in &run.logs {
            super::fs::verify_retained_metadata(
                &logs_dir,
                &chunk.id,
                chunk.bytes,
                &chunk.blake3,
            )?;
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    struct ActivePort {
        profile: kiln_core::provider::CapabilityProfile,
        sequence: std::sync::Arc<std::sync::atomic::AtomicU64>,
        last_plan: std::sync::Mutex<Option<kiln_core::workflow::WorkflowEffectPlan>>,
    }

    impl ActivePort {
        fn build_obs(
            &self,
            plan: &kiln_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            let seq = self.sequence.load(std::sync::atomic::Ordering::Acquire);
            let workflow = kiln_core::types::ExternalRef::new("lattice", "workflow", "test")
                .map_err(|e| {
                    kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "ref".into(),
                            message: format!("{e:?}"),
                        },
                    )
                })?;
            let execution =
                kiln_core::types::ExternalRef::new("lattice", "execution", "exec-1").map_err(
                    |e| {
                        kiln_provider_api::PortFailure::Infrastructure(
                            kiln_provider_api::InfrastructureFailure {
                                code: "ref".into(),
                                message: format!("{e:?}"),
                            },
                        )
                    },
                )?;
            let adapter =
                kiln_core::types::ExternalRef::new("lattice", "adapter", "local").map_err(|e| {
                    kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "ref".into(),
                            message: format!("{e:?}"),
                        },
                    )
                })?;
            let nodes = plan
                .nodes
                .iter()
                .map(|node| kiln_core::workflow::WorkflowNodeObservation {
                    node_id: node.id.clone(),
                    state: kiln_core::workflow::WorkflowNodeState::Running,
                    terminal: false,
                    successful: false,
                    adapter: adapter.clone(),
                    receipt: None,
                })
                .collect();
            Ok(kiln_core::workflow::WorkflowObservation {
                effect_id: plan.effect_id.clone(),
                attempt_id: plan.attempt_id.clone(),
                candidate_id: plan.candidate_id.clone(),
                pipeline_revision_id: plan.pipeline_revision_id.clone(),
                workflow_policy_id: plan.workflow_policy_id.clone(),
                provider_profile: plan.provider_profile.clone(),
                idempotency_key: plan.idempotency_key.clone(),
                workflow,
                execution,
                sequence: seq,
                state: kiln_core::workflow::WorkflowState::Running,
                terminal: false,
                successful: false,
                outcome: kiln_core::domain::Outcome::Pending,
                nodes,
                logs: Vec::new(),
                receipt: None,
            })
        }
    }

    impl kiln_provider_api::WorkflowPort for ActivePort {
        fn profile(&self) -> &kiln_core::provider::CapabilityProfile {
            &self.profile
        }

        fn dispatch(
            &mut self,
            plan: &kiln_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            if let Ok(mut guard) = self.last_plan.lock() {
                *guard = Some(plan.clone());
            }
            self.build_obs(plan)
        }

        fn recover_dispatch(
            &mut self,
            plan: &kiln_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            if let Ok(mut guard) = self.last_plan.lock() {
                *guard = Some(plan.clone());
            }
            self.build_obs(plan)
        }

        fn observe(
            &mut self,
            _id: &kiln_core::types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            let plan = self
                .last_plan
                .lock()
                .ok()
                .and_then(|guard| guard.clone())
                .ok_or_else(|| {
                    kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "unused".into(),
                            message: "missing plan".into(),
                        },
                    )
                })?;
            self.build_obs(&plan)
        }

        fn control(
            &mut self,
            _request: &kiln_core::workflow::WorkflowControlRequest,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }

        fn read_log(
            &mut self,
            _request: &kiln_core::workflow::WorkflowLogReadRequest,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowLogChunk> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }

        fn reconcile(
            &mut self,
            _id: &kiln_core::types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_core::workflow::WorkflowObservation> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }
    }

    fn init_git_repo(path: &std::path::Path) -> Result<(), String> {
        let repo = git2::Repository::init(path).map_err(|e| e.to_string())?;
        let blob = repo.blob(b"source\n").map_err(|e| e.to_string())?;
        let mut builder = repo.treebuilder(None).map_err(|e| e.to_string())?;
        builder
            .insert("source.txt", blob, 0o100644)
            .map_err(|e| e.to_string())?;
        let tree_id = builder.write().map_err(|e| e.to_string())?;
        let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
        let sig = git2::Signature::new("test", "test@example.invalid", &git2::Time::new(0, 0))
            .map_err(|e| e.to_string())?;
        repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn open_engine_fixture(
        root: &std::path::Path,
        existing_profile: Option<crate::profile::ServiceProfile>,
    ) -> Result<(crate::profile::ServiceProfile, crate::engine::Engine), String> {
        let profile = match existing_profile {
            Some(p) => p,
            None => {
                use std::os::unix::fs::PermissionsExt as _;
                let repo_path = root.join("repo");
                init_git_repo(&repo_path)?;
                let op_path = root.join("operator.token");
                let wk_path = root.join("worker.token");
                for (path, ch) in [(&op_path, "a"), (&wk_path, "b")] {
                    std::fs::write(path, ch.repeat(64)).map_err(|e| e.to_string())?;
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))
                        .map_err(|e| e.to_string())?;
                }
                let operation = "a".repeat(64);
                serde_json::from_value(serde_json::json!({
                    "schema": "kiln.web-service.v1",
                    "service_id": "disk-db-tests",
                    "listen_address": "127.0.0.1:9443",
                    "origin": "https://localhost:9443",
                    "tls": {
                        "certificate_path": root.join("cert.pem"),
                        "private_key_path": root.join("key.pem"),
                        "min_version": "TLS1.3"
                    },
                    "operator_token_file": op_path,
                    "worker_token_file": wk_path,
                    "state_directory": root.join("state"),
                    "projects": [{
                        "id": "fixture",
                        "label": "Fixture",
                        "repository_path": repo_path,
                        "reference": "refs/heads/main",
                        "source_limits": {
                            "max_entries": 32,
                            "max_path_bytes": 1024,
                            "max_file_bytes": 4096,
                            "max_total_bytes": 16384
                        },
                        "workflow": {
                            "socket_path": root.join("lattice.sock"),
                            "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                            "transport_limits": {
                                "maximum_frame_bytes": 1_048_576,
                                "maximum_log_bytes": 65_536,
                                "maximum_connections": 4,
                                "read_deadline_milliseconds": 1000,
                                "write_deadline_milliseconds": 1000
                            },
                            "adapter_limits": {
                                "maximum_request_bytes": 1_048_576,
                                "maximum_response_bytes": 1_048_576
                            },
                            "policy_id": "reviewed-policy",
                            "provider_profile_id": "reviewed-lattice",
                            "platform": "linux-x86_64",
                            "nodes": [{
                                "id": "job",
                                "kind": "test",
                                "effect_class": "test",
                                "adapter_kind": "local",
                                "operation_identity": operation
                            }],
                            "edges": [],
                            "controls": { "cancel": true, "pause": false, "resume": false },
                            "bounds": {
                                "max_nodes": 8,
                                "max_edges": 16,
                                "max_log_references": 32,
                                "max_log_read_bytes": 4096,
                                "max_total_log_bytes": 65_536
                            }
                        }
                    }],
                    "bounds": {
                        "max_request_bytes": 16_384,
                        "max_response_bytes": 1_048_576,
                        "max_header_bytes": 4096,
                        "max_connections": 4,
                        "timeout_seconds": 2,
                        "poll_interval_ms": 10,
                        "max_projects": 2,
                        "max_runs": 4,
                        "max_artifact_bytes": 1024,
                        "max_artifacts": 4,
                        "max_run_artifact_bytes": 2048,
                        "max_total_artifact_bytes": 4096,
                        "max_log_read_bytes": 4096,
                        "max_requests": 32,
                        "max_events_per_run": 8,
                        "max_state_bytes": 1_048_576
                    }
                }))
                .map_err(|e| e.to_string())?
            }
        };
        let mut ports: std::collections::BTreeMap<
            String,
            Box<dyn kiln_provider_api::WorkflowPort + Send>,
        > = std::collections::BTreeMap::new();
        for project in &profile.projects {
            let cap = project.execution_capabilities(profile.bounds.max_runs)?;
            ports.insert(
                project.id.clone(),
                Box::new(ActivePort {
                    profile: cap,
                    sequence: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
                    last_plan: std::sync::Mutex::new(None),
                }),
            );
        }
        let engine = crate::engine::Engine::open_with_ports(profile.clone(), ports)?;
        Ok((profile, engine))
    }

    fn start_enrolled_run(
        engine: &mut crate::engine::Engine,
        request_id: &str,
    ) -> Result<serde_json::Value, String> {
        let enroll_body = serde_json::to_vec(&serde_json::json!({
            "project_id": "fixture",
            "request_id": format!("enroll-{request_id}")
        }))
        .map_err(|e| e.to_string())?;
        let enroll_resp = engine.api(
            "POST",
            "/api/projects",
            &enroll_body,
            crate::engine::Role::Operator,
        )?;
        assert!(matches!(enroll_resp.status, 200 | 201));
        let start_body = serde_json::to_vec(&serde_json::json!({
            "project_id": "fixture",
            "request_id": request_id
        }))
        .map_err(|e| e.to_string())?;
        let start_resp = engine.api(
            "POST",
            "/api/runs",
            &start_body,
            crate::engine::Role::Operator,
        )?;
        assert_eq!(start_resp.status, 201);
        serde_json::from_slice(&start_resp.body).map_err(|e| e.to_string())
    }

    fn log_upload_bytes(
        run: &serde_json::Value,
        stream: &str,
        cursor: u64,
        bytes: &[u8],
    ) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&serde_json::json!({
            "attempt_id": run.get("attempt_id"),
            "execution": run.get("execution"),
            "source_revision": run.get("source_revision"),
            "node_id": "job",
            "stream": stream,
            "cursor": cursor,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "blake3": blake3::hash(bytes).to_hex().as_str(),
            "truncated": false
        }))
        .map_err(|e| e.to_string())
    }

    #[test]
    fn append_log_chunk_writes_to_run_log_chunks_without_rewriting_service_state_and_survives_reload()
    -> Result<(), String> {
        let root = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
        let run = start_enrolled_run(&mut engine, "log-relational")?;
        let run_id = run
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("run id missing")?
            .to_owned();

        // Install a SQLite trigger forbidding any UPDATE on service_state.
        let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
            .map_err(|e| e.to_string())?;
        let blob_before: Vec<u8> = conn
            .query_row("SELECT state FROM service_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TRIGGER forbid_service_state_update BEFORE UPDATE ON service_state \
             BEGIN SELECT RAISE(ABORT, 'service_state blob must not be rewritten on log append'); END;",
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
                "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                rusqlite::params![&run_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(chunk_count, 3);
        let blob_after: Vec<u8> = conn
            .query_row("SELECT state FROM service_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(blob_before, blob_after);
        drop(conn);
        drop(engine);

        // Rehydrate via read-only snapshot AND full mutable Engine reopen.
        let (_ro_store, ro_state) = super::Store::open_read_only(&profile)?;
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
    fn record_artifact_writes_to_run_artifacts_without_rewriting_service_state_and_survives_reload()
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
            "CREATE TRIGGER forbid_service_state_update BEFORE UPDATE ON service_state \
             BEGIN SELECT RAISE(ABORT, 'service_state blob must not be rewritten on artifact upload'); END;",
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
                "SELECT COUNT(*) FROM run_artifacts WHERE run_id=?1",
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
    fn load_and_verify_state_defers_blake3_hashing_until_read_and_fails_closed()
    -> Result<(), String> {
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

    #[test]
    fn migrates_v1_database_with_inline_logs_and_artifacts_to_v2() -> Result<(), String> {
        let root = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (profile, mut engine) = open_engine_fixture(root.path(), None)?;
        let run = start_enrolled_run(&mut engine, "v1-migrate")?;
        let run_id = run
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("run id missing")?
            .to_owned();
        let log_body = log_upload_bytes(&run, "stdout", 0, b"legacy")?;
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
        // Persist once so the v1 blob snapshot contains the inline log chunk, then downgrade DB to v1.
        engine.persist()?;
        drop(engine);

        let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "DROP TABLE run_log_chunks; DROP TABLE run_artifacts; PRAGMA user_version=1;",
        )
        .map_err(|e| e.to_string())?;
        drop(conn);

        let (store, state, _lock) = super::Store::open(&profile)?;
        let version: i64 = store
            .connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(version, 2);
        let migrated_count: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                rusqlite::params![&run_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(migrated_count, 1);
        assert_eq!(
            state.runs.get(&run_id).map(|r| r.logs.len()),
            Some(1)
        );
        Ok(())
    }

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
            super::super::fs::publish_retained(&logs_dir, &chunk.id, bytes)?;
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
    fn batched_log_ingest_streams_64_chunks_with_prior_logs_group_commit_and_validation()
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
        let blob_before: Vec<u8> = conn
            .query_row("SELECT state FROM service_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        // Forbid ANY UPDATE to service_state while streaming all 64+ chunks.
        conn.execute_batch(
            "CREATE TRIGGER forbid_service_state_update BEFORE UPDATE ON service_state \
             BEGIN SELECT RAISE(ABORT, 'service_state must not be rewritten during batched log ingest'); END;",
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

        // WHEN a worker streams 64 consecutive upload_log chunks.
        let mut expected_stdout = String::new();
        let mut expected_stderr = String::new();
        for index in 0_usize..64 {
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
                        "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                        rusqlite::params![&run_id],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                assert_eq!(db_rows, 1_000);
            } else if count_so_far == 15 {
                assert_eq!(engine.store.pending_log_chunk_count(), 15);
                assert_eq!(engine.store.log_batch_commits(), 0);
            } else if count_so_far == 16 {
                assert_eq!(engine.store.pending_log_chunk_count(), 0);
                assert_eq!(engine.store.log_batch_commits(), 1);
                assert_eq!(engine.store.log_chunks_batched(), 16);
                assert!(!engine.store.is_synchronous_full());
                let sync_mode: i64 = engine
                    .store
                    .connection
                    .pragma_query_value(None, "synchronous", |r| r.get(0))
                    .map_err(|e| e.to_string())?;
                assert_eq!(sync_mode, 1, "batched log commits must run under NORMAL");
                let db_rows: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                        rusqlite::params![&run_id],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                assert_eq!(db_rows, 1_016);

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

        // THEN 64 chunks produced exactly 4 group-commit batches (< 64), under NORMAL, zero service_state rewrites.
        assert_eq!(engine.store.log_batch_commits(), 4);
        assert_eq!(engine.store.log_chunks_batched(), 64);
        assert_eq!(engine.store.pending_log_chunk_count(), 0);
        let sync_mode_after_64: i64 = engine
            .store
            .connection
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(sync_mode_after_64, 1);
        let db_rows_after_64: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                rusqlite::params![&run_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(db_rows_after_64, 1_064);
        let blob_after: Vec<u8> = conn
            .query_row("SELECT state FROM service_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(blob_before, blob_after);

        // Stream 3 partial-batch tail chunks and drop Engine WITHOUT explicit flush/persist:
        // Store::drop must flush all 3 chunks cleanly into run_log_chunks.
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
        let (_ro_store, ro_state) = super::Store::open_read_only(&profile)?;
        let ro_run = ro_state.runs.get(&run_id).ok_or("ro run missing")?;
        assert_eq!(ro_run.logs.len(), 1_067);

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
                "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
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
            .checked_sub(super::LOG_BATCH_FLUSH_INTERVAL + std::time::Duration::from_millis(50));
        let _ = engine.poll()?;
        assert_eq!(engine.store.pending_log_chunk_count(), 0);
        assert_eq!(engine.store.log_batch_commits(), 1);
        assert_eq!(engine.store.log_chunks_batched(), 2);

        let conn = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
            .map_err(|e| e.to_string())?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_log_chunks WHERE run_id=?1",
                rusqlite::params![&run_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(count, 2);
        Ok(())
    }
}
