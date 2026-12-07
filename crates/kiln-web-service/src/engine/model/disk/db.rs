const BUSY_TIMEOUT_MS: u64 = 500;
pub(crate) const LOG_BATCH_COMMIT_CHUNKS: usize = 64;
/// Group-queued state deltas per commit. Each worker log upload queues two audit
/// records, so a full chunk batch and its audit records commit together.
pub(crate) const GROUP_COMMIT_STATE_OPS: usize = LOG_BATCH_COMMIT_CHUNKS * 2;
pub(crate) const LOG_BATCH_FLUSH_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(250);
/// Versions reserved per durable high-water advance. A group-committed mutation
/// announces its version before its delta reaches disk, so the high-water mark
/// is persisted under `synchronous = FULL` ahead of every announced version. One
/// lease covers this many mutations, keeping the fsync off the ingest fast path.
pub(crate) const VERSION_LEASE: u64 = 65_536;

const VERSION_LEASE_DDL: &str = "
CREATE TABLE IF NOT EXISTS version_lease (
    id INTEGER PRIMARY KEY CHECK(id=1),
    high_water INTEGER NOT NULL
);
";

const INSERT_LOG_CHUNK_SQL: &str = "INSERT OR IGNORE INTO run_logs \
    (run_id, seq, chunk_id, attempt_id, execution_json, source_revision, node_id, stream, cursor, bytes, blake3, truncated) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

const INSERT_ARTIFACT_SQL: &str = "INSERT OR IGNORE INTO artifacts \
    (run_id, seq, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";

const INSERT_SERVICE_META_SQL: &str = "INSERT INTO service_meta \
    (id, profile, version, access_policy_identity, automation_policy_identity, \
     automation_next_registration, automation_settings_json, automation_sources_json, \
     automation_requests_json, automation_heads_json, snapshots_json) \
    VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

const UPDATE_SERVICE_META_SQL: &str = "UPDATE service_meta SET \
    version=?1, access_policy_identity=?2, automation_policy_identity=?3, \
    automation_next_registration=?4, automation_settings_json=?5, \
    automation_sources_json=?6, automation_requests_json=?7, \
    automation_heads_json=?8, snapshots_json=?9 WHERE id=1";

const INSERT_RUN_SQL: &str = "INSERT INTO runs \
    (run_id, ordinal, project_id, pipeline_identity, source_json, requested_reference, \
     requested_pull_request, requested_trigger, plan_json, events_json, \
     event_recorded_at_ms_json, phase, observation_json, error_code, superseded_by, \
     superseded_revision, created_at_ms, started_at_ms, completed_at_ms, parent_run_id, \
     auto_retry, selected_nodes_json, node_timing_json, reports_json, step_telemetry_json, \
     dirty_snapshot_json, affected_json, scope_json, untrusted_json, \
     implementation_verification_json, preview_build_json, runbook_json, fanout_run_id) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
            ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33)";

const UPDATE_RUN_SQL: &str = "UPDATE runs SET \
    ordinal=?1, project_id=?2, pipeline_identity=?3, source_json=?4, requested_reference=?5, \
    requested_pull_request=?6, requested_trigger=?7, plan_json=?8, events_json=?9, \
    event_recorded_at_ms_json=?10, phase=?11, observation_json=?12, error_code=?13, \
    superseded_by=?14, superseded_revision=?15, created_at_ms=?16, started_at_ms=?17, \
    completed_at_ms=?18, parent_run_id=?19, auto_retry=?20, selected_nodes_json=?21, \
    node_timing_json=?22, reports_json=?23, step_telemetry_json=?24, dirty_snapshot_json=?25, \
    affected_json=?26, scope_json=?27, untrusted_json=?28, \
    implementation_verification_json=?29, preview_build_json=?30, runbook_json=?31, \
    fanout_run_id=?32 WHERE run_id=?33";

// r[impl kiln.storage.web_relational_tables]
const SCHEMA_V2_DDL: &str = "
CREATE TABLE IF NOT EXISTS service_meta (
    id INTEGER PRIMARY KEY CHECK(id=1),
    profile TEXT NOT NULL,
    version INTEGER NOT NULL,
    access_policy_identity TEXT,
    automation_policy_identity TEXT,
    automation_next_registration INTEGER NOT NULL,
    automation_settings_json TEXT NOT NULL,
    automation_sources_json TEXT NOT NULL,
    automation_requests_json TEXT NOT NULL,
    automation_heads_json TEXT NOT NULL,
    snapshots_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS enrolled_projects (
    project_id TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS runs (
    run_id TEXT PRIMARY KEY,
    ordinal INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    pipeline_identity TEXT NOT NULL,
    source_json TEXT NOT NULL,
    requested_reference TEXT,
    requested_pull_request INTEGER,
    requested_trigger TEXT,
    plan_json TEXT NOT NULL,
    events_json TEXT NOT NULL,
    event_recorded_at_ms_json TEXT NOT NULL,
    phase TEXT NOT NULL,
    observation_json TEXT,
    error_code TEXT,
    superseded_by TEXT,
    superseded_revision TEXT,
    created_at_ms INTEGER,
    started_at_ms INTEGER,
    completed_at_ms INTEGER,
    parent_run_id TEXT,
    auto_retry INTEGER,
    selected_nodes_json TEXT NOT NULL,
    node_timing_json TEXT NOT NULL,
    reports_json TEXT NOT NULL,
    step_telemetry_json TEXT NOT NULL,
    dirty_snapshot_json TEXT,
    affected_json TEXT,
    scope_json TEXT,
    untrusted_json TEXT,
    implementation_verification_json TEXT,
    preview_build_json TEXT,
    runbook_json TEXT,
    fanout_run_id TEXT
);
CREATE TABLE IF NOT EXISTS run_logs (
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
CREATE INDEX IF NOT EXISTS idx_run_logs_run_seq ON run_logs (run_id, seq);
CREATE INDEX IF NOT EXISTS idx_run_logs_run_stream_cursor ON run_logs (run_id, node_id, stream, cursor);
CREATE TABLE IF NOT EXISTS artifacts (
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
CREATE INDEX IF NOT EXISTS idx_artifacts_run_seq ON artifacts (run_id, seq);
CREATE TABLE IF NOT EXISTS notifications (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    registration_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    runbook_id TEXT,
    reserved_at_ms INTEGER NOT NULL,
    completed_at_ms INTEGER,
    status TEXT NOT NULL,
    http_status INTEGER,
    error_code TEXT,
    PRIMARY KEY (kind, id)
);
CREATE TABLE IF NOT EXISTS feeds (
    feed_id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    label TEXT NOT NULL,
    title TEXT,
    fetched_at_ms INTEGER,
    last_success_ms INTEGER,
    error TEXT,
    etag TEXT,
    last_modified TEXT,
    failures INTEGER NOT NULL,
    enabled INTEGER NOT NULL,
    entries_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS requests (
    request_id TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    resource TEXT NOT NULL,
    kind TEXT NOT NULL,
    status INTEGER NOT NULL,
    response_json TEXT
);
CREATE TABLE IF NOT EXISTS fanouts (
    fanout_id TEXT PRIMARY KEY,
    payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_events (
    ordinal INTEGER PRIMARY KEY,
    recorded_at_ms INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    actor_label TEXT NOT NULL,
    role TEXT NOT NULL,
    method TEXT NOT NULL,
    target TEXT NOT NULL,
    decision TEXT NOT NULL,
    status INTEGER NOT NULL,
    run_id TEXT,
    agent_json TEXT
);
";

const DROP_LEGACY_TABLES_SQL: &str = "
DROP TABLE IF EXISTS service_state;
DROP TABLE IF EXISTS run_log_chunks;
DROP TABLE IF EXISTS run_artifacts;
";

struct PendingLogChunk {
    run_id: String,
    chunk: crate::engine::model::LogChunk,
}

#[derive(Default)]
struct SyncedState {
    meta_hash: Option<[u8; 32]>,
    enrolled: std::collections::BTreeSet<String>,
    runs: std::collections::BTreeMap<String, [u8; 32]>,
    log_counts: std::collections::BTreeMap<String, usize>,
    artifact_counts: std::collections::BTreeMap<String, usize>,
    notifications: std::collections::BTreeMap<(String, String), [u8; 32]>,
    feeds: std::collections::BTreeMap<String, [u8; 32]>,
    requests: std::collections::BTreeMap<String, [u8; 32]>,
    fanouts: std::collections::BTreeMap<String, [u8; 32]>,
    audit_events: std::collections::BTreeMap<u64, [u8; 32]>,
}

pub struct Store {
    connection: rusqlite::Connection,
    sync_mode_full: bool,
    synced: SyncedState,
    pending_log_chunks: Vec<PendingLogChunk>,
    pending_log_since: Option<std::time::Instant>,
    /// Retained-blob directories holding published but not yet synced log blobs.
    pending_blob_dirs: Vec<std::path::PathBuf>,
    /// State deltas (audit records of worker log uploads) queued for group commit.
    deferred_state_ops: usize,
    deferred_state_since: Option<std::time::Instant>,
    log_batch_commits: u64,
    log_chunks_batched: u64,
    /// Highest version already durably reserved; no version above it has been exposed.
    version_high_water: u64,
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
        let synced = encode_state(&state)?.to_synced(&state);
        Ok((
            Self {
                connection,
                sync_mode_full: true,
                synced,
                pending_log_chunks: Vec::new(),
                pending_log_since: None,
                pending_blob_dirs: Vec::new(),
                deferred_state_ops: 0,
                deferred_state_since: None,
                log_batch_commits: 0,
                log_chunks_batched: 0,
                version_high_water: 0,
            },
            state,
        ))
    }

    // r[impl kiln.web.lifecycle]
    // r[impl kiln.storage.web_relational_tables]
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
            profile,
            profile_id.as_str(),
            is_initialize,
        )?;
        connection
            .execute_batch(VERSION_LEASE_DDL)
            .map_err(|_| "version lease schema unavailable")?;
        let mut state = load_and_verify_state(&connection, profile, profile_id.as_str())?;
        let synced = encode_state(&state)?.to_synced(&state);
        // Any version announced before a hard crash is at most the durable
        // high-water mark, so resuming from it never reuses an exposed version.
        let version_high_water = rusqlite::OptionalExtension::optional(connection.query_row(
            "SELECT high_water FROM version_lease WHERE id=1",
            [],
            |row| row.get::<_, i64>(0),
        ))
        .map_err(|_| "version lease unavailable")?
        .map(|value| i64_to_u64(value, "version high water"))
        .transpose()?
        .unwrap_or(0);
        state.version = state.version.max(version_high_water);
        Ok((
            Self {
                connection,
                sync_mode_full: true,
                synced,
                pending_log_chunks: Vec::new(),
                pending_log_since: None,
                pending_blob_dirs: Vec::new(),
                deferred_state_ops: 0,
                deferred_state_since: None,
                log_batch_commits: 0,
                log_chunks_batched: 0,
                version_high_water,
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

    /// Make `version` safe to announce: persist a version lease under
    /// `synchronous = FULL` unless the durable high-water mark already covers
    /// it. After a hard crash the store resumes from at least this mark, so no
    /// exposed version is ever reused. Amortised over [`VERSION_LEASE`] versions.
    pub(crate) fn reserve_version(&mut self, version: u64) -> Result<(), String> {
        if version <= self.version_high_water {
            return Ok(());
        }
        self.write_version_high_water(version.saturating_add(VERSION_LEASE))
    }

    /// Clean shutdown: every state delta is committed, so the unused part of
    /// the lease is returned and a restart resumes at exactly `version`.
    pub(crate) fn settle_version_high_water(&mut self, version: u64) -> Result<(), String> {
        if version >= self.version_high_water {
            return Ok(());
        }
        self.write_version_high_water(version)
    }

    fn write_version_high_water(&mut self, high_water: u64) -> Result<(), String> {
        let encoded = u64_to_i64(high_water, "version high water")?;
        let restore_normal = !self.sync_mode_full;
        self.ensure_synchronous_full()?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "version lease transaction unavailable")?;
        tx.execute(
            "INSERT INTO version_lease (id, high_water) VALUES (1, ?1) \
             ON CONFLICT(id) DO UPDATE SET high_water=excluded.high_water",
            rusqlite::params![encoded],
        )
        .map_err(|_| "version lease write failed")?;
        tx.commit()
            .map_err(|_| "version lease commit failed".to_owned())?;
        self.version_high_water = high_water;
        if restore_normal {
            self.ensure_synchronous_normal()?;
        }
        Ok(())
    }

    // r[impl kiln.storage.web_relational_tables]
    pub(crate) fn extend_binding(&mut self, previous: &str, next: &str) -> Result<(), String> {
        self.flush_pending_log_chunks()?;
        self.ensure_synchronous_full()?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "project extension transaction unavailable")?;
        let changed = tx
            .execute(
                "UPDATE service_meta SET profile=?1 WHERE id=1 AND profile=?2",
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
    /// into `run_logs` under WAL `PRAGMA synchronous = NORMAL` without
    /// rewriting `service_meta` or `runs`.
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
    /// Commit all queued log chunks to `run_logs` in a single `IMMEDIATE`
    /// WAL transaction under `PRAGMA synchronous = NORMAL`.
    pub(crate) fn flush_pending_log_chunks(&mut self) -> Result<(), String> {
        if self.pending_log_chunks.is_empty() {
            return Ok(());
        }
        self.sync_pending_blobs()?;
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
                        .synced
                        .log_counts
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
            self.synced.log_counts.insert(run_id, count);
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

    /// Record a directory that now holds published-but-unsynced log blobs.
    pub(crate) fn note_unsynced_blob_dir(&mut self, directory: &std::path::Path) {
        if !self
            .pending_blob_dirs
            .iter()
            .any(|pending| pending == directory)
        {
            self.pending_blob_dirs.push(directory.to_path_buf());
        }
    }

    /// Queue one state delta (an audit record) into the group commit window.
    pub(crate) fn note_deferred_state(&mut self) {
        if self.deferred_state_since.is_none() {
            self.deferred_state_since = Some(std::time::Instant::now());
        }
        self.deferred_state_ops = self.deferred_state_ops.saturating_add(1);
    }

    pub(crate) const fn has_deferred_state(&self) -> bool {
        self.deferred_state_ops != 0
    }

    pub(crate) fn deferred_state_due(&self) -> bool {
        self.deferred_state_ops >= GROUP_COMMIT_STATE_OPS || self.deferred_state_expired()
    }

    pub(crate) fn deferred_state_expired(&self) -> bool {
        self.deferred_state_since
            .is_some_and(|since| since.elapsed() >= LOG_BATCH_FLUSH_INTERVAL)
    }

    /// Commit queued log chunks and queued state deltas together under WAL
    /// `synchronous = NORMAL`: blob durability first, then `run_logs`, then the
    /// state delta, so no committed row ever references an unsynced blob.
    pub(crate) fn save_group_commit(
        &mut self,
        state: &crate::engine::model::DurableState,
        bounds: &crate::profile::ServiceBounds,
    ) -> Result<(), String> {
        self.save_with(state, bounds, false)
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

    /// Record one validated artifact directly into `artifacts` in O(1)
    /// without rewriting `service_meta` or `runs`.
    pub(crate) fn record_artifact(
        &mut self,
        run_id: &str,
        artifact: &crate::engine::model::ArtifactView,
    ) -> Result<(), String> {
        self.flush_pending_log_chunks()?;
        self.ensure_synchronous_full()?;
        let seq = self
            .synced
            .artifact_counts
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
        self.synced.artifact_counts.insert(run_id.to_owned(), next);
        Ok(())
    }

    // r[impl kiln.storage.web_relational_tables]
    pub fn save(
        &mut self,
        state: &crate::engine::model::DurableState,
        bounds: &crate::profile::ServiceBounds,
    ) -> Result<(), String> {
        self.save_with(state, bounds, true)
    }

    /// Make every blob published since the last sync durable before any row
    /// that references it is committed.
    fn sync_pending_blobs(&mut self) -> Result<(), String> {
        for directory in &self.pending_blob_dirs {
            super::fs::sync_retained_directory(directory)?;
        }
        self.pending_blob_dirs.clear();
        Ok(())
    }

    fn save_with(
        &mut self,
        state: &crate::engine::model::DurableState,
        bounds: &crate::profile::ServiceBounds,
        full_sync: bool,
    ) -> Result<(), String> {
        super::audit::bounds::validate(state, bounds)?;
        let encoded = encode_state(state)?;
        if encoded.total_bytes > bounds.max_state_bytes {
            return Err("durable state retention exhausted".into());
        }
        self.flush_pending_log_chunks()?;
        if full_sync {
            self.ensure_synchronous_full()?;
        } else {
            self.ensure_synchronous_normal()?;
        }
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "state transaction unavailable")?;
        apply_state_deltas(&tx, state, &encoded, &self.synced)?;
        tx.commit()
            .map_err(|_| "durable state commit failed".to_owned())?;
        self.synced = encoded.to_synced(state);
        self.deferred_state_ops = 0;
        self.deferred_state_since = None;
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
        self.commit_group()?;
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

struct RowHasher(blake3::Hasher);

impl RowHasher {
    fn new() -> Self {
        Self(blake3::Hasher::new())
    }

    fn str(&mut self, value: &str) {
        let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&len.to_le_bytes());
        self.0.update(value.as_bytes());
    }

    fn opt_str(&mut self, value: Option<&str>) {
        match value {
            Some(inner) => {
                self.0.update(&[1]);
                self.str(inner);
            }
            None => {
                self.0.update(&[0]);
            }
        }
    }

    fn i64(&mut self, value: i64) {
        self.0.update(&value.to_le_bytes());
    }

    fn opt_i64(&mut self, value: Option<i64>) {
        match value {
            Some(inner) => {
                self.0.update(&[1]);
                self.i64(inner);
            }
            None => {
                self.0.update(&[0]);
            }
        }
    }

    fn finish(self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }
}

fn u64_to_i64(value: u64, label: &str) -> Result<i64, String> {
    i64::try_from(value).map_err(|_| format!("{label} overflow"))
}

fn opt_u64_to_i64(value: Option<u64>, label: &str) -> Result<Option<i64>, String> {
    value.map(|inner| u64_to_i64(inner, label)).transpose()
}

fn i64_to_u64(value: i64, label: &str) -> Result<u64, String> {
    u64::try_from(value).map_err(|_| format!("{label} negative"))
}

fn opt_i64_to_u64(value: Option<i64>, label: &str) -> Result<Option<u64>, String> {
    value.map(|inner| i64_to_u64(inner, label)).transpose()
}

fn encode_json<T: serde::Serialize>(value: &T, label: &str) -> Result<String, String> {
    serde_json::to_string(value).map_err(|_| format!("{label} encoding failed"))
}

fn encode_opt_json<T: serde::Serialize>(
    value: Option<&T>,
    label: &str,
) -> Result<Option<String>, String> {
    value.map(|inner| encode_json(inner, label)).transpose()
}

fn decode_json<T: serde::de::DeserializeOwned>(raw: &str, label: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|_| format!("{label} is malformed"))
}

fn decode_opt_json<T: serde::de::DeserializeOwned>(
    raw: Option<String>,
    label: &str,
) -> Result<Option<T>, String> {
    raw.as_deref()
        .map(|text| decode_json(text, label))
        .transpose()
}

fn encode_request_kind(kind: crate::engine::model::RequestKind) -> &'static str {
    match kind {
        crate::engine::model::RequestKind::Enroll => "enroll",
        crate::engine::model::RequestKind::Start => "start",
        crate::engine::model::RequestKind::Control => "control",
        crate::engine::model::RequestKind::RunbookDispatch => "runbook_dispatch",
        crate::engine::model::RequestKind::FanoutDispatch => "fanout_dispatch",
        crate::engine::model::RequestKind::FanoutControl => "fanout_control",
    }
}

fn decode_request_kind(raw: &str) -> Result<crate::engine::model::RequestKind, String> {
    match raw {
        "enroll" => Ok(crate::engine::model::RequestKind::Enroll),
        "start" => Ok(crate::engine::model::RequestKind::Start),
        "control" => Ok(crate::engine::model::RequestKind::Control),
        "runbook_dispatch" => Ok(crate::engine::model::RequestKind::RunbookDispatch),
        "fanout_dispatch" => Ok(crate::engine::model::RequestKind::FanoutDispatch),
        "fanout_control" => Ok(crate::engine::model::RequestKind::FanoutControl),
        _ => Err("stored request kind rejected".into()),
    }
}

fn opt_str_len(value: Option<&String>) -> usize {
    value.map_or(0, String::len)
}

struct EncodedMeta {
    version: i64,
    access_policy_identity: Option<String>,
    automation_policy_identity: Option<String>,
    automation_next_registration: i64,
    automation_settings_json: String,
    automation_sources_json: String,
    automation_requests_json: String,
    automation_heads_json: String,
    snapshots_json: String,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedRun {
    run_id: String,
    ordinal: i64,
    project_id: String,
    pipeline_identity: String,
    source_json: String,
    requested_reference: Option<String>,
    requested_pull_request: Option<i64>,
    requested_trigger: Option<String>,
    plan_json: String,
    events_json: String,
    event_recorded_at_ms_json: String,
    phase: String,
    observation_json: Option<String>,
    error_code: Option<String>,
    superseded_by: Option<String>,
    superseded_revision: Option<String>,
    created_at_ms: Option<i64>,
    started_at_ms: Option<i64>,
    completed_at_ms: Option<i64>,
    parent_run_id: Option<String>,
    auto_retry: Option<i64>,
    selected_nodes_json: String,
    node_timing_json: String,
    reports_json: String,
    step_telemetry_json: String,
    dirty_snapshot_json: Option<String>,
    affected_json: Option<String>,
    scope_json: Option<String>,
    untrusted_json: Option<String>,
    implementation_verification_json: Option<String>,
    preview_build_json: Option<String>,
    runbook_json: Option<String>,
    fanout_run_id: Option<String>,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedNotification {
    kind: &'static str,
    id: String,
    registration_id: String,
    subject_kind: String,
    subject_id: String,
    runbook_id: Option<String>,
    reserved_at_ms: i64,
    completed_at_ms: Option<i64>,
    status: String,
    http_status: Option<i64>,
    error_code: Option<String>,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedFeed {
    feed_id: String,
    url: String,
    label: String,
    title: Option<String>,
    fetched_at_ms: Option<i64>,
    last_success_ms: Option<i64>,
    error: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    failures: i64,
    enabled: i64,
    entries_json: String,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedRequest {
    request_id: String,
    fingerprint: String,
    resource: String,
    kind: &'static str,
    status: i64,
    response_json: Option<String>,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedFanout {
    fanout_id: String,
    payload_json: String,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedAudit {
    ordinal: u64,
    ordinal_i64: i64,
    recorded_at_ms: i64,
    actor_id: String,
    actor_label: String,
    role: String,
    method: String,
    target: String,
    decision: String,
    status: i64,
    run_id: Option<String>,
    agent_json: Option<String>,
    hash: [u8; 32],
    byte_len: usize,
}

struct EncodedState {
    meta: EncodedMeta,
    runs: std::collections::BTreeMap<String, EncodedRun>,
    notifications: std::collections::BTreeMap<(String, String), EncodedNotification>,
    feeds: std::collections::BTreeMap<String, EncodedFeed>,
    requests: std::collections::BTreeMap<String, EncodedRequest>,
    fanouts: std::collections::BTreeMap<String, EncodedFanout>,
    audit_events: std::collections::BTreeMap<u64, EncodedAudit>,
    total_bytes: usize,
}

impl EncodedState {
    fn to_synced(&self, state: &crate::engine::model::DurableState) -> SyncedState {
        let (log_counts, artifact_counts) = media_counts(state);
        SyncedState {
            meta_hash: Some(self.meta.hash),
            enrolled: state.enrolled.clone(),
            runs: self
                .runs
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            log_counts,
            artifact_counts,
            notifications: self
                .notifications
                .iter()
                .map(|(key, row)| (key.clone(), row.hash))
                .collect(),
            feeds: self
                .feeds
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            requests: self
                .requests
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            fanouts: self
                .fanouts
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            audit_events: self
                .audit_events
                .iter()
                .map(|(ord, row)| (*ord, row.hash))
                .collect(),
        }
    }
}

fn encode_meta(state: &crate::engine::model::DurableState) -> Result<EncodedMeta, String> {
    let version = u64_to_i64(state.version, "state version")?;
    let automation_next_registration = i64::try_from(state.automation.next_registration)
        .map_err(|_| "automation next_registration overflow")?;
    let automation_settings_json =
        encode_json(&state.automation.settings, "automation settings")?;
    let automation_sources_json = encode_json(&state.automation.sources, "automation sources")?;
    let automation_requests_json =
        encode_json(&state.automation.requests, "automation requests")?;
    let automation_heads_json = encode_json(&state.automation.heads, "automation heads")?;
    let snapshots_json = encode_json(&state.snapshots, "snapshots")?;

    let mut hasher = RowHasher::new();
    hasher.i64(version);
    hasher.opt_str(state.access_policy_identity.as_deref());
    hasher.opt_str(state.automation.policy_identity.as_deref());
    hasher.i64(automation_next_registration);
    hasher.str(&automation_settings_json);
    hasher.str(&automation_sources_json);
    hasher.str(&automation_requests_json);
    hasher.str(&automation_heads_json);
    hasher.str(&snapshots_json);

    let byte_len = opt_str_len(state.access_policy_identity.as_ref())
        .saturating_add(opt_str_len(state.automation.policy_identity.as_ref()))
        .saturating_add(automation_settings_json.len())
        .saturating_add(automation_sources_json.len())
        .saturating_add(automation_requests_json.len())
        .saturating_add(automation_heads_json.len())
        .saturating_add(snapshots_json.len());

    Ok(EncodedMeta {
        version,
        access_policy_identity: state.access_policy_identity.clone(),
        automation_policy_identity: state.automation.policy_identity.clone(),
        automation_next_registration,
        automation_settings_json,
        automation_sources_json,
        automation_requests_json,
        automation_heads_json,
        snapshots_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_run(
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<EncodedRun, String> {
    let ordinal = u64_to_i64(run.ordinal, "run ordinal")?;
    let pipeline_identity = run.pipeline_identity.as_str().to_owned();
    let source_json = encode_json(&run.source, "run source")?;
    let requested_pull_request = opt_u64_to_i64(run.requested_pull_request, "run pull_request")?;
    let plan_json = encode_json(&run.plan, "run plan")?;
    let events_json = encode_json(&run.events, "run events")?;
    let event_recorded_at_ms_json =
        encode_json(&run.event_recorded_at_ms, "run event_recorded_at_ms")?;
    let observation_json = encode_opt_json(run.observation.as_ref(), "run observation")?;
    let created_at_ms = opt_u64_to_i64(run.created_at_ms, "run created_at_ms")?;
    let started_at_ms = opt_u64_to_i64(run.started_at_ms, "run started_at_ms")?;
    let completed_at_ms = opt_u64_to_i64(run.completed_at_ms, "run completed_at_ms")?;
    let auto_retry = run.auto_retry.map(i64::from);
    let selected_nodes_json = encode_json(&run.selected_nodes, "run selected_nodes")?;
    let node_timing_json = encode_json(&run.node_timing, "run node_timing")?;
    let reports_json = encode_json(&run.reports, "run reports")?;
    let step_telemetry_json = encode_json(&run.step_telemetry, "run step_telemetry")?;
    let dirty_snapshot_json = encode_opt_json(run.dirty_snapshot.as_ref(), "run dirty_snapshot")?;
    let affected_json = encode_opt_json(run.affected.as_ref(), "run affected")?;
    let scope_json = encode_opt_json(run.scope.as_ref(), "run scope")?;
    let untrusted_json = encode_opt_json(run.untrusted.as_ref(), "run untrusted")?;
    let implementation_verification_json = encode_opt_json(
        run.implementation_verification.as_ref(),
        "run implementation_verification",
    )?;
    let preview_build_json = encode_opt_json(run.preview_build.as_ref(), "run preview_build")?;
    let runbook_json = encode_opt_json(run.runbook.as_ref(), "run runbook")?;

    let mut hasher = RowHasher::new();
    hasher.str(run_id);
    hasher.i64(ordinal);
    hasher.str(&run.project_id);
    hasher.str(&pipeline_identity);
    hasher.str(&source_json);
    hasher.opt_str(run.requested_reference.as_deref());
    hasher.opt_i64(requested_pull_request);
    hasher.opt_str(run.requested_trigger.as_deref());
    hasher.str(&plan_json);
    hasher.str(&events_json);
    hasher.str(&event_recorded_at_ms_json);
    hasher.str(&run.phase);
    hasher.opt_str(observation_json.as_deref());
    hasher.opt_str(run.error_code.as_deref());
    hasher.opt_str(run.superseded_by.as_deref());
    hasher.opt_str(run.superseded_revision.as_deref());
    hasher.opt_i64(created_at_ms);
    hasher.opt_i64(started_at_ms);
    hasher.opt_i64(completed_at_ms);
    hasher.opt_str(run.parent_run_id.as_deref());
    hasher.opt_i64(auto_retry);
    hasher.str(&selected_nodes_json);
    hasher.str(&node_timing_json);
    hasher.str(&reports_json);
    hasher.str(&step_telemetry_json);
    hasher.opt_str(dirty_snapshot_json.as_deref());
    hasher.opt_str(affected_json.as_deref());
    hasher.opt_str(scope_json.as_deref());
    hasher.opt_str(untrusted_json.as_deref());
    hasher.opt_str(implementation_verification_json.as_deref());
    hasher.opt_str(preview_build_json.as_deref());
    hasher.opt_str(runbook_json.as_deref());
    hasher.opt_str(run.fanout_run_id.as_deref());

    let byte_len = run_id
        .len()
        .saturating_add(run.project_id.len())
        .saturating_add(pipeline_identity.len())
        .saturating_add(source_json.len())
        .saturating_add(opt_str_len(run.requested_reference.as_ref()))
        .saturating_add(opt_str_len(run.requested_trigger.as_ref()))
        .saturating_add(plan_json.len())
        .saturating_add(events_json.len())
        .saturating_add(event_recorded_at_ms_json.len())
        .saturating_add(run.phase.len())
        .saturating_add(opt_str_len(observation_json.as_ref()))
        .saturating_add(opt_str_len(run.error_code.as_ref()))
        .saturating_add(opt_str_len(run.superseded_by.as_ref()))
        .saturating_add(opt_str_len(run.superseded_revision.as_ref()))
        .saturating_add(opt_str_len(run.parent_run_id.as_ref()))
        .saturating_add(selected_nodes_json.len())
        .saturating_add(node_timing_json.len())
        .saturating_add(reports_json.len())
        .saturating_add(step_telemetry_json.len())
        .saturating_add(opt_str_len(dirty_snapshot_json.as_ref()))
        .saturating_add(opt_str_len(affected_json.as_ref()))
        .saturating_add(opt_str_len(scope_json.as_ref()))
        .saturating_add(opt_str_len(untrusted_json.as_ref()))
        .saturating_add(opt_str_len(implementation_verification_json.as_ref()))
        .saturating_add(opt_str_len(preview_build_json.as_ref()))
        .saturating_add(opt_str_len(runbook_json.as_ref()))
        .saturating_add(opt_str_len(run.fanout_run_id.as_ref()));

    Ok(EncodedRun {
        run_id: run_id.to_owned(),
        ordinal,
        project_id: run.project_id.clone(),
        pipeline_identity,
        source_json,
        requested_reference: run.requested_reference.clone(),
        requested_pull_request,
        requested_trigger: run.requested_trigger.clone(),
        plan_json,
        events_json,
        event_recorded_at_ms_json,
        phase: run.phase.clone(),
        observation_json,
        error_code: run.error_code.clone(),
        superseded_by: run.superseded_by.clone(),
        superseded_revision: run.superseded_revision.clone(),
        created_at_ms,
        started_at_ms,
        completed_at_ms,
        parent_run_id: run.parent_run_id.clone(),
        auto_retry,
        selected_nodes_json,
        node_timing_json,
        reports_json,
        step_telemetry_json,
        dirty_snapshot_json,
        affected_json,
        scope_json,
        untrusted_json,
        implementation_verification_json,
        preview_build_json,
        runbook_json,
        fanout_run_id: run.fanout_run_id.clone(),
        hash: hasher.finish(),
        byte_len,
    })
}

struct NotificationInput<'a> {
    kind: &'static str,
    id: &'a str,
    registration_id: &'a str,
    subject_kind: &'a str,
    subject_id: &'a str,
    runbook_id: Option<&'a str>,
    reserved_at_ms: u64,
    completed_at_ms: Option<u64>,
    status: &'a str,
    http_status: Option<u16>,
    error_code: Option<&'a str>,
}

fn encode_notification_row(input: NotificationInput<'_>) -> Result<EncodedNotification, String> {
    let reserved = u64_to_i64(input.reserved_at_ms, "notification reserved_at_ms")?;
    let completed = opt_u64_to_i64(input.completed_at_ms, "notification completed_at_ms")?;
    let http = input.http_status.map(i64::from);

    let mut hasher = RowHasher::new();
    hasher.str(input.kind);
    hasher.str(input.id);
    hasher.str(input.registration_id);
    hasher.str(input.subject_kind);
    hasher.str(input.subject_id);
    hasher.opt_str(input.runbook_id);
    hasher.i64(reserved);
    hasher.opt_i64(completed);
    hasher.str(input.status);
    hasher.opt_i64(http);
    hasher.opt_str(input.error_code);

    let byte_len = input
        .kind
        .len()
        .saturating_add(input.id.len())
        .saturating_add(input.registration_id.len())
        .saturating_add(input.subject_kind.len())
        .saturating_add(input.subject_id.len())
        .saturating_add(input.runbook_id.map_or(0, str::len))
        .saturating_add(input.status.len())
        .saturating_add(input.error_code.map_or(0, str::len));

    Ok(EncodedNotification {
        kind: input.kind,
        id: input.id.to_owned(),
        registration_id: input.registration_id.to_owned(),
        subject_kind: input.subject_kind.to_owned(),
        subject_id: input.subject_id.to_owned(),
        runbook_id: input.runbook_id.map(str::to_owned),
        reserved_at_ms: reserved,
        completed_at_ms: completed,
        status: input.status.to_owned(),
        http_status: http,
        error_code: input.error_code.map(str::to_owned),
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_feed(
    feed_id: &str,
    sub: &crate::feeds::FeedSubscription,
) -> Result<EncodedFeed, String> {
    let fetched_at_ms = opt_u64_to_i64(sub.fetched_at_ms, "feed fetched_at_ms")?;
    let last_success_ms = opt_u64_to_i64(sub.last_success_ms, "feed last_success_ms")?;
    let failures = i64::from(sub.failures);
    let enabled = i64::from(sub.enabled);
    let entries_json = encode_json(&sub.entries, "feed entries")?;

    let mut hasher = RowHasher::new();
    hasher.str(feed_id);
    hasher.str(&sub.url);
    hasher.str(&sub.label);
    hasher.opt_str(sub.title.as_deref());
    hasher.opt_i64(fetched_at_ms);
    hasher.opt_i64(last_success_ms);
    hasher.opt_str(sub.error.as_deref());
    hasher.opt_str(sub.etag.as_deref());
    hasher.opt_str(sub.last_modified.as_deref());
    hasher.i64(failures);
    hasher.i64(enabled);
    hasher.str(&entries_json);

    let byte_len = feed_id
        .len()
        .saturating_add(sub.url.len())
        .saturating_add(sub.label.len())
        .saturating_add(opt_str_len(sub.title.as_ref()))
        .saturating_add(opt_str_len(sub.error.as_ref()))
        .saturating_add(opt_str_len(sub.etag.as_ref()))
        .saturating_add(opt_str_len(sub.last_modified.as_ref()))
        .saturating_add(entries_json.len());

    Ok(EncodedFeed {
        feed_id: feed_id.to_owned(),
        url: sub.url.clone(),
        label: sub.label.clone(),
        title: sub.title.clone(),
        fetched_at_ms,
        last_success_ms,
        error: sub.error.clone(),
        etag: sub.etag.clone(),
        last_modified: sub.last_modified.clone(),
        failures,
        enabled,
        entries_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_request(
    request_id: &str,
    rec: &crate::engine::model::RequestRecord,
) -> Result<EncodedRequest, String> {
    let fingerprint = rec.fingerprint.as_str().to_owned();
    let kind = encode_request_kind(rec.kind);
    let status = i64::from(rec.status);
    let response_json = encode_opt_json(rec.response.as_ref(), "request response")?;

    let mut hasher = RowHasher::new();
    hasher.str(request_id);
    hasher.str(&fingerprint);
    hasher.str(&rec.resource);
    hasher.str(kind);
    hasher.i64(status);
    hasher.opt_str(response_json.as_deref());

    let byte_len = request_id
        .len()
        .saturating_add(fingerprint.len())
        .saturating_add(rec.resource.len())
        .saturating_add(kind.len())
        .saturating_add(opt_str_len(response_json.as_ref()));

    Ok(EncodedRequest {
        request_id: request_id.to_owned(),
        fingerprint,
        resource: rec.resource.clone(),
        kind,
        status,
        response_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_fanout(
    fanout_id: &str,
    fanout: &kiln_impl_core::FanOutRun,
) -> Result<EncodedFanout, String> {
    let payload_json = encode_json(fanout, "fanout")?;
    let mut hasher = RowHasher::new();
    hasher.str(fanout_id);
    hasher.str(&payload_json);
    let byte_len = fanout_id.len().saturating_add(payload_json.len());
    Ok(EncodedFanout {
        fanout_id: fanout_id.to_owned(),
        payload_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_audit(rec: &crate::engine::model::AuditRecord) -> Result<EncodedAudit, String> {
    let ordinal_i64 = u64_to_i64(rec.ordinal, "audit ordinal")?;
    let recorded_at_ms = u64_to_i64(rec.recorded_at_ms, "audit recorded_at_ms")?;
    let status = i64::from(rec.status);
    let agent_json = encode_opt_json(rec.agent.as_ref(), "audit agent")?;

    let mut hasher = RowHasher::new();
    hasher.i64(ordinal_i64);
    hasher.i64(recorded_at_ms);
    hasher.str(&rec.actor_id);
    hasher.str(&rec.actor_label);
    hasher.str(&rec.role);
    hasher.str(&rec.method);
    hasher.str(&rec.target);
    hasher.str(&rec.decision);
    hasher.i64(status);
    hasher.opt_str(rec.run_id.as_deref());
    hasher.opt_str(agent_json.as_deref());

    let byte_len = rec
        .actor_id
        .len()
        .saturating_add(rec.actor_label.len())
        .saturating_add(rec.role.len())
        .saturating_add(rec.method.len())
        .saturating_add(rec.target.len())
        .saturating_add(rec.decision.len())
        .saturating_add(opt_str_len(rec.run_id.as_ref()))
        .saturating_add(opt_str_len(agent_json.as_ref()));

    Ok(EncodedAudit {
        ordinal: rec.ordinal,
        ordinal_i64,
        recorded_at_ms,
        actor_id: rec.actor_id.clone(),
        actor_label: rec.actor_label.clone(),
        role: rec.role.clone(),
        method: rec.method.clone(),
        target: rec.target.clone(),
        decision: rec.decision.clone(),
        status,
        run_id: rec.run_id.clone(),
        agent_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn estimate_media_bytes(state: &crate::engine::model::DurableState) -> usize {
    let mut total: usize = 0;
    for run in state.runs.values() {
        for chunk in &run.logs {
            total = total
                .saturating_add(chunk.id.len())
                .saturating_add(chunk.attempt_id.as_str().len())
                .saturating_add(chunk.source_revision.len())
                .saturating_add(chunk.node_id.len())
                .saturating_add(chunk.stream.len())
                .saturating_add(chunk.blake3.len())
                .saturating_add(64);
        }
        for artifact in &run.artifacts {
            total = total
                .saturating_add(artifact.id.len())
                .saturating_add(artifact.name.len())
                .saturating_add(artifact.node_id.len())
                .saturating_add(artifact.attempt_id.as_str().len())
                .saturating_add(artifact.blake3.len())
                .saturating_add(artifact.download_path.len())
                .saturating_add(32);
        }
    }
    total
}

fn encode_state(state: &crate::engine::model::DurableState) -> Result<EncodedState, String> {
    let meta = encode_meta(state)?;
    let mut total_bytes = meta.byte_len;
    for project_id in &state.enrolled {
        total_bytes = total_bytes.saturating_add(project_id.len());
    }
    let mut runs = std::collections::BTreeMap::new();
    for (run_id, run) in &state.runs {
        let encoded = encode_run(run_id, run)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        runs.insert(run_id.clone(), encoded);
    }
    let mut notifications = std::collections::BTreeMap::new();
    for (id, rec) in &state.runbook_notifications {
        let encoded = encode_notification_row(NotificationInput {
            kind: "runbook_summary",
            id,
            registration_id: &rec.registration_id,
            subject_kind: &rec.subject_kind,
            subject_id: &rec.subject_id,
            runbook_id: Some(rec.runbook_id.as_str()),
            reserved_at_ms: rec.reserved_at_ms,
            completed_at_ms: rec.completed_at_ms,
            status: &rec.status,
            http_status: rec.http_status,
            error_code: rec.error_code.as_deref(),
        })?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        notifications.insert(("runbook_summary".into(), id.clone()), encoded);
    }
    for (id, rec) in &state.automation.deliveries {
        let encoded = encode_notification_row(NotificationInput {
            kind: "automation",
            id,
            registration_id: &rec.registration_id,
            subject_kind: "run",
            subject_id: &rec.run_id,
            runbook_id: None,
            reserved_at_ms: rec.reserved_at_ms,
            completed_at_ms: rec.completed_at_ms,
            status: &rec.status,
            http_status: rec.http_status,
            error_code: rec.error_code.as_deref(),
        })?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        notifications.insert(("automation".into(), id.clone()), encoded);
    }
    let mut feeds = std::collections::BTreeMap::new();
    for (feed_id, sub) in &state.feeds.subscriptions {
        let encoded = encode_feed(feed_id, sub)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        feeds.insert(feed_id.clone(), encoded);
    }
    let mut requests = std::collections::BTreeMap::new();
    for (request_id, rec) in &state.requests {
        let encoded = encode_request(request_id, rec)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        requests.insert(request_id.clone(), encoded);
    }
    let mut fanouts = std::collections::BTreeMap::new();
    for (fanout_id, fanout) in &state.fanouts {
        let encoded = encode_fanout(fanout_id, fanout)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        fanouts.insert(fanout_id.clone(), encoded);
    }
    let mut audit_events = std::collections::BTreeMap::new();
    for rec in &state.audit {
        let encoded = encode_audit(rec)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        audit_events.insert(encoded.ordinal, encoded);
    }
    total_bytes = total_bytes.saturating_add(estimate_media_bytes(state));
    Ok(EncodedState {
        meta,
        runs,
        notifications,
        feeds,
        requests,
        fanouts,
        audit_events,
        total_bytes,
    })
}

fn insert_service_meta(
    tx: &rusqlite::Transaction<'_>,
    profile_id: &str,
    meta: &EncodedMeta,
) -> Result<(), String> {
    tx.execute(
        INSERT_SERVICE_META_SQL,
        rusqlite::params![
            profile_id,
            meta.version,
            meta.access_policy_identity,
            meta.automation_policy_identity,
            meta.automation_next_registration,
            meta.automation_settings_json,
            meta.automation_sources_json,
            meta.automation_requests_json,
            meta.automation_heads_json,
            meta.snapshots_json,
        ],
    )
    .map_err(|_| "service_meta insert failed")?;
    Ok(())
}

fn update_service_meta(
    tx: &rusqlite::Transaction<'_>,
    meta: &EncodedMeta,
) -> Result<(), String> {
    tx.execute(
        UPDATE_SERVICE_META_SQL,
        rusqlite::params![
            meta.version,
            meta.access_policy_identity,
            meta.automation_policy_identity,
            meta.automation_next_registration,
            meta.automation_settings_json,
            meta.automation_sources_json,
            meta.automation_requests_json,
            meta.automation_heads_json,
            meta.snapshots_json,
        ],
    )
    .map_err(|_| "durable state write failed")?;
    Ok(())
}

fn execute_insert_run(
    stmt: &mut rusqlite::Statement<'_>,
    row: &EncodedRun,
) -> Result<(), String> {
    let params: [&dyn rusqlite::ToSql; 33] = [
        &row.run_id,
        &row.ordinal,
        &row.project_id,
        &row.pipeline_identity,
        &row.source_json,
        &row.requested_reference,
        &row.requested_pull_request,
        &row.requested_trigger,
        &row.plan_json,
        &row.events_json,
        &row.event_recorded_at_ms_json,
        &row.phase,
        &row.observation_json,
        &row.error_code,
        &row.superseded_by,
        &row.superseded_revision,
        &row.created_at_ms,
        &row.started_at_ms,
        &row.completed_at_ms,
        &row.parent_run_id,
        &row.auto_retry,
        &row.selected_nodes_json,
        &row.node_timing_json,
        &row.reports_json,
        &row.step_telemetry_json,
        &row.dirty_snapshot_json,
        &row.affected_json,
        &row.scope_json,
        &row.untrusted_json,
        &row.implementation_verification_json,
        &row.preview_build_json,
        &row.runbook_json,
        &row.fanout_run_id,
    ];
    stmt.execute(params.as_slice())
        .map_err(|_| "run relational insert failed")?;
    Ok(())
}

fn execute_update_run(
    stmt: &mut rusqlite::Statement<'_>,
    row: &EncodedRun,
) -> Result<(), String> {
    let params: [&dyn rusqlite::ToSql; 33] = [
        &row.ordinal,
        &row.project_id,
        &row.pipeline_identity,
        &row.source_json,
        &row.requested_reference,
        &row.requested_pull_request,
        &row.requested_trigger,
        &row.plan_json,
        &row.events_json,
        &row.event_recorded_at_ms_json,
        &row.phase,
        &row.observation_json,
        &row.error_code,
        &row.superseded_by,
        &row.superseded_revision,
        &row.created_at_ms,
        &row.started_at_ms,
        &row.completed_at_ms,
        &row.parent_run_id,
        &row.auto_retry,
        &row.selected_nodes_json,
        &row.node_timing_json,
        &row.reports_json,
        &row.step_telemetry_json,
        &row.dirty_snapshot_json,
        &row.affected_json,
        &row.scope_json,
        &row.untrusted_json,
        &row.implementation_verification_json,
        &row.preview_build_json,
        &row.runbook_json,
        &row.fanout_run_id,
        &row.run_id,
    ];
    stmt.execute(params.as_slice())
        .map_err(|_| "run relational update failed")?;
    Ok(())
}

fn sync_enrolled_deltas(
    tx: &rusqlite::Transaction<'_>,
    enrolled: &std::collections::BTreeSet<String>,
    synced: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    for removed in synced.difference(enrolled) {
        tx.execute(
            "DELETE FROM enrolled_projects WHERE project_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "enrolled project delete failed")?;
    }
    for added in enrolled.difference(synced) {
        tx.execute(
            "INSERT INTO enrolled_projects (project_id) VALUES (?1)",
            rusqlite::params![added],
        )
        .map_err(|_| "enrolled project insert failed")?;
    }
    Ok(())
}

fn sync_runs_deltas(
    tx: &rusqlite::Transaction<'_>,
    runs: &std::collections::BTreeMap<String, EncodedRun>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !runs.contains_key(*id)) {
        tx.execute("DELETE FROM runs WHERE run_id=?1", rusqlite::params![removed])
            .map_err(|_| "run relational delete failed")?;
        tx.execute(
            "DELETE FROM run_logs WHERE run_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "run_logs relational delete failed")?;
        tx.execute(
            "DELETE FROM artifacts WHERE run_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "artifacts relational delete failed")?;
    }
    let mut insert_stmt: Option<rusqlite::Statement<'_>> = None;
    let mut update_stmt: Option<rusqlite::Statement<'_>> = None;
    for (run_id, row) in runs {
        match synced.get(run_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                if update_stmt.is_none() {
                    update_stmt = Some(
                        tx.prepare(UPDATE_RUN_SQL)
                            .map_err(|_| "run relational update statement unavailable")?,
                    );
                }
                if let Some(stmt) = update_stmt.as_mut() {
                    execute_update_run(stmt, row)?;
                }
            }
            None => {
                if insert_stmt.is_none() {
                    insert_stmt = Some(
                        tx.prepare(INSERT_RUN_SQL)
                            .map_err(|_| "run relational insert statement unavailable")?,
                    );
                }
                if let Some(stmt) = insert_stmt.as_mut() {
                    execute_insert_run(stmt, row)?;
                }
            }
        }
    }
    Ok(())
}

fn sync_notifications_deltas(
    tx: &rusqlite::Transaction<'_>,
    notifications: &std::collections::BTreeMap<(String, String), EncodedNotification>,
    synced: &std::collections::BTreeMap<(String, String), [u8; 32]>,
) -> Result<(), String> {
    for (kind, id) in synced
        .keys()
        .filter(|key| !notifications.contains_key(*key))
    {
        tx.execute(
            "DELETE FROM notifications WHERE kind=?1 AND id=?2",
            rusqlite::params![kind, id],
        )
        .map_err(|_| "notification relational delete failed")?;
    }
    for (key, row) in notifications {
        match synced.get(key) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE notifications SET registration_id=?1, subject_kind=?2, subject_id=?3, \
                     runbook_id=?4, reserved_at_ms=?5, completed_at_ms=?6, status=?7, \
                     http_status=?8, error_code=?9 WHERE kind=?10 AND id=?11",
                    rusqlite::params![
                        row.registration_id,
                        row.subject_kind,
                        row.subject_id,
                        row.runbook_id,
                        row.reserved_at_ms,
                        row.completed_at_ms,
                        row.status,
                        row.http_status,
                        row.error_code,
                        row.kind,
                        row.id,
                    ],
                )
                .map_err(|_| "notification relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO notifications \
                     (kind, id, registration_id, subject_kind, subject_id, runbook_id, \
                      reserved_at_ms, completed_at_ms, status, http_status, error_code) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    rusqlite::params![
                        row.kind,
                        row.id,
                        row.registration_id,
                        row.subject_kind,
                        row.subject_id,
                        row.runbook_id,
                        row.reserved_at_ms,
                        row.completed_at_ms,
                        row.status,
                        row.http_status,
                        row.error_code,
                    ],
                )
                .map_err(|_| "notification relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_feeds_deltas(
    tx: &rusqlite::Transaction<'_>,
    feeds: &std::collections::BTreeMap<String, EncodedFeed>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !feeds.contains_key(*id)) {
        tx.execute(
            "DELETE FROM feeds WHERE feed_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "feed relational delete failed")?;
    }
    for (feed_id, row) in feeds {
        match synced.get(feed_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE feeds SET url=?1, label=?2, title=?3, fetched_at_ms=?4, \
                     last_success_ms=?5, error=?6, etag=?7, last_modified=?8, failures=?9, \
                     enabled=?10, entries_json=?11 WHERE feed_id=?12",
                    rusqlite::params![
                        row.url,
                        row.label,
                        row.title,
                        row.fetched_at_ms,
                        row.last_success_ms,
                        row.error,
                        row.etag,
                        row.last_modified,
                        row.failures,
                        row.enabled,
                        row.entries_json,
                        row.feed_id,
                    ],
                )
                .map_err(|_| "feed relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO feeds \
                     (feed_id, url, label, title, fetched_at_ms, last_success_ms, error, \
                      etag, last_modified, failures, enabled, entries_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    rusqlite::params![
                        row.feed_id,
                        row.url,
                        row.label,
                        row.title,
                        row.fetched_at_ms,
                        row.last_success_ms,
                        row.error,
                        row.etag,
                        row.last_modified,
                        row.failures,
                        row.enabled,
                        row.entries_json,
                    ],
                )
                .map_err(|_| "feed relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_requests_deltas(
    tx: &rusqlite::Transaction<'_>,
    requests: &std::collections::BTreeMap<String, EncodedRequest>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !requests.contains_key(*id)) {
        tx.execute(
            "DELETE FROM requests WHERE request_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "request relational delete failed")?;
    }
    for (request_id, row) in requests {
        match synced.get(request_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE requests SET fingerprint=?1, resource=?2, kind=?3, status=?4, \
                     response_json=?5 WHERE request_id=?6",
                    rusqlite::params![
                        row.fingerprint,
                        row.resource,
                        row.kind,
                        row.status,
                        row.response_json,
                        row.request_id,
                    ],
                )
                .map_err(|_| "request relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO requests (request_id, fingerprint, resource, kind, status, response_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![
                        row.request_id,
                        row.fingerprint,
                        row.resource,
                        row.kind,
                        row.status,
                        row.response_json,
                    ],
                )
                .map_err(|_| "request relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_fanouts_deltas(
    tx: &rusqlite::Transaction<'_>,
    fanouts: &std::collections::BTreeMap<String, EncodedFanout>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !fanouts.contains_key(*id)) {
        tx.execute(
            "DELETE FROM fanouts WHERE fanout_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "fanout relational delete failed")?;
    }
    for (fanout_id, row) in fanouts {
        match synced.get(fanout_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE fanouts SET payload_json=?1 WHERE fanout_id=?2",
                    rusqlite::params![row.payload_json, row.fanout_id],
                )
                .map_err(|_| "fanout relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO fanouts (fanout_id, payload_json) VALUES (?1, ?2)",
                    rusqlite::params![row.fanout_id, row.payload_json],
                )
                .map_err(|_| "fanout relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_audit_deltas(
    tx: &rusqlite::Transaction<'_>,
    audits: &std::collections::BTreeMap<u64, EncodedAudit>,
    synced: &std::collections::BTreeMap<u64, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|ord| !audits.contains_key(*ord)) {
        let ord_i64 = u64_to_i64(*removed, "audit ordinal")?;
        tx.execute(
            "DELETE FROM audit_events WHERE ordinal=?1",
            rusqlite::params![ord_i64],
        )
        .map_err(|_| "audit relational delete failed")?;
    }
    for (ordinal, row) in audits {
        match synced.get(ordinal) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE audit_events SET recorded_at_ms=?1, actor_id=?2, actor_label=?3, \
                     role=?4, method=?5, target=?6, decision=?7, status=?8, run_id=?9, \
                     agent_json=?10 WHERE ordinal=?11",
                    rusqlite::params![
                        row.recorded_at_ms,
                        row.actor_id,
                        row.actor_label,
                        row.role,
                        row.method,
                        row.target,
                        row.decision,
                        row.status,
                        row.run_id,
                        row.agent_json,
                        row.ordinal_i64,
                    ],
                )
                .map_err(|_| "audit relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO audit_events \
                     (ordinal, recorded_at_ms, actor_id, actor_label, role, method, target, \
                      decision, status, run_id, agent_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    rusqlite::params![
                        row.ordinal_i64,
                        row.recorded_at_ms,
                        row.actor_id,
                        row.actor_label,
                        row.role,
                        row.method,
                        row.target,
                        row.decision,
                        row.status,
                        row.run_id,
                        row.agent_json,
                    ],
                )
                .map_err(|_| "audit relational insert failed")?;
            }
        }
    }
    Ok(())
}

// r[impl kiln.storage.web_relational_tables]
fn apply_state_deltas(
    tx: &rusqlite::Transaction<'_>,
    state: &crate::engine::model::DurableState,
    encoded: &EncodedState,
    synced: &SyncedState,
) -> Result<(), String> {
    if synced.meta_hash != Some(encoded.meta.hash) {
        update_service_meta(tx, &encoded.meta)?;
    }
    sync_enrolled_deltas(tx, &state.enrolled, &synced.enrolled)?;
    sync_runs_deltas(tx, &encoded.runs, &synced.runs)?;
    sync_unsynced_media_rows(tx, state, &synced.log_counts, &synced.artifact_counts)?;
    sync_notifications_deltas(tx, &encoded.notifications, &synced.notifications)?;
    sync_feeds_deltas(tx, &encoded.feeds, &synced.feeds)?;
    sync_requests_deltas(tx, &encoded.requests, &synced.requests)?;
    sync_fanouts_deltas(tx, &encoded.fanouts, &synced.fanouts)?;
    sync_audit_deltas(tx, &encoded.audit_events, &synced.audit_events)?;
    Ok(())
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
        INSERT_ARTIFACT_SQL,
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
    let mut log_stmt: Option<rusqlite::Statement<'_>> = None;
    for (run_id, run) in &state.runs {
        let log_start = synced_logs.get(run_id).copied().unwrap_or(0);
        let logs_to_write: &[crate::engine::model::LogChunk] = if run.logs.len() < log_start {
            tx.execute(
                "DELETE FROM run_logs WHERE run_id=?1",
                rusqlite::params![run_id],
            )
            .map_err(|_| "log chunk relational reset failed")?;
            run.logs.as_slice()
        } else {
            run.logs.get(log_start..).unwrap_or(&[])
        };
        let log_base = if run.logs.len() < log_start {
            0
        } else {
            log_start
        };
        if !logs_to_write.is_empty() {
            if log_stmt.is_none() {
                log_stmt = Some(
                    tx.prepare(INSERT_LOG_CHUNK_SQL)
                        .map_err(|_| "log chunk relational statement unavailable")?,
                );
            }
            if let Some(stmt) = log_stmt.as_mut() {
                for (offset, chunk) in logs_to_write.iter().enumerate() {
                    let seq = log_base
                        .checked_add(offset)
                        .ok_or("log sequence overflow")?;
                    insert_log_chunk_with_stmt(stmt, run_id, seq, chunk)?;
                }
            }
        }
        let art_start = synced_artifacts.get(run_id).copied().unwrap_or(0);
        let arts_to_write: &[crate::engine::model::ArtifactView] =
            if run.artifacts.len() < art_start {
                tx.execute(
                    "DELETE FROM artifacts WHERE run_id=?1",
                    rusqlite::params![run_id],
                )
                .map_err(|_| "artifact relational reset failed")?;
                run.artifacts.as_slice()
            } else {
                run.artifacts.get(art_start..).unwrap_or(&[])
            };
        let art_base = if run.artifacts.len() < art_start {
            0
        } else {
            art_start
        };
        for (offset, artifact) in arts_to_write.iter().enumerate() {
            let seq = art_base
                .checked_add(offset)
                .ok_or("artifact sequence overflow")?;
            insert_artifact_row(tx, run_id, seq, artifact)?;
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

// r[impl kiln.storage.web_relational_tables]
fn initialize_or_check_schema(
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
    super::audit::bounds::validate(&state, &profile.bounds)?;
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

pub(super) fn table_exists(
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

fn parse_log_chunk_row(row: &rusqlite::Row<'_>) -> Result<(String, crate::engine::model::LogChunk, usize), String> {
    let run_id: String = row.get(0).map_err(|_| "retained log run_id invalid")?;
    let id: String = row.get(1).map_err(|_| "retained log chunk_id invalid")?;
    let attempt_raw: String = row.get(2).map_err(|_| "retained log attempt invalid")?;
    let exec_json: String = row.get(3).map_err(|_| "retained log execution invalid")?;
    let source_revision: String = row.get(4).map_err(|_| "retained log revision invalid")?;
    let node_id: String = row.get(5).map_err(|_| "retained log node invalid")?;
    let stream: String = row.get(6).map_err(|_| "retained log stream invalid")?;
    let cursor_i64: i64 = row.get(7).map_err(|_| "retained log cursor invalid")?;
    let bytes_i64: i64 = row.get(8).map_err(|_| "retained log bytes invalid")?;
    let blake3: String = row.get(9).map_err(|_| "retained log blake3 invalid")?;
    let truncated_i64: i64 = row.get(10).map_err(|_| "retained log truncated invalid")?;

    let row_bytes = run_id
        .len()
        .saturating_add(id.len())
        .saturating_add(attempt_raw.len())
        .saturating_add(exec_json.len())
        .saturating_add(source_revision.len())
        .saturating_add(node_id.len())
        .saturating_add(stream.len())
        .saturating_add(blake3.len());

    let attempt_id = kiln_types::AttemptId::new(attempt_raw)
        .map_err(|_| "retained log attempt identity invalid")?;
    let execution: kiln_types::ExternalRef =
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
    Ok((run_id, chunk, row_bytes))
}

fn parse_artifact_row(
    row: &rusqlite::Row<'_>,
) -> Result<(String, crate::engine::model::ArtifactView, usize), String> {
    let run_id: String = row.get(0).map_err(|_| "retained artifact run_id invalid")?;
    let id: String = row.get(1).map_err(|_| "retained artifact id invalid")?;
    let name: String = row.get(2).map_err(|_| "retained artifact name invalid")?;
    let node_id: String = row.get(3).map_err(|_| "retained artifact node invalid")?;
    let attempt_raw: String = row.get(4).map_err(|_| "retained artifact attempt invalid")?;
    let bytes_i64: i64 = row.get(5).map_err(|_| "retained artifact bytes invalid")?;
    let blake3: String = row.get(6).map_err(|_| "retained artifact blake3 invalid")?;
    let download_path: String = row.get(7).map_err(|_| "retained artifact path invalid")?;

    let row_bytes = run_id
        .len()
        .saturating_add(id.len())
        .saturating_add(name.len())
        .saturating_add(node_id.len())
        .saturating_add(attempt_raw.len())
        .saturating_add(blake3.len())
        .saturating_add(download_path.len());

    let attempt_id = kiln_types::AttemptId::new(attempt_raw)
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
    Ok((run_id, view, row_bytes))
}

pub(super) fn rehydrate_legacy_media(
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

fn load_service_meta(
    connection: &rusqlite::Connection,
    profile_id: &str,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let row = connection
        .query_row(
            "SELECT profile, version, access_policy_identity, automation_policy_identity, \
             automation_next_registration, automation_settings_json, automation_sources_json, \
             automation_requests_json, automation_heads_json, snapshots_json \
             FROM service_meta WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            },
        )
        .map_err(|_| "durable state unavailable")?;
    let (
        binding,
        version_i64,
        access_policy_identity,
        automation_policy_identity,
        next_reg_i64,
        settings_json,
        sources_json,
        requests_json,
        heads_json,
        snapshots_json,
    ) = row;
    if binding != profile_id {
        return Err("durable profile binding or size conflict".into());
    }
    let bytes = opt_str_len(access_policy_identity.as_ref())
        .saturating_add(opt_str_len(automation_policy_identity.as_ref()))
        .saturating_add(settings_json.len())
        .saturating_add(sources_json.len())
        .saturating_add(requests_json.len())
        .saturating_add(heads_json.len())
        .saturating_add(snapshots_json.len());

    state.version = i64_to_u64(version_i64, "state version")?;
    state.access_policy_identity = access_policy_identity;
    state.automation.policy_identity = automation_policy_identity;
    state.automation.next_registration =
        usize::try_from(next_reg_i64).map_err(|_| "automation next_registration invalid")?;
    state.automation.settings = decode_json(&settings_json, "automation settings")?;
    state.automation.sources = decode_json(&sources_json, "automation sources")?;
    state.automation.requests = decode_json(&requests_json, "automation requests")?;
    state.automation.heads = decode_json(&heads_json, "automation heads")?;
    state.snapshots = decode_json(&snapshots_json, "snapshots")?;
    Ok(bytes)
}

fn load_enrolled_projects(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare("SELECT project_id FROM enrolled_projects ORDER BY project_id ASC")
        .map_err(|_| "enrolled projects query failed")?;
    let mut rows = stmt
        .query([])
        .map_err(|_| "enrolled projects cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "enrolled project row failed")? {
        let project_id: String = row.get(0).map_err(|_| "enrolled project_id invalid")?;
        bytes = bytes.saturating_add(project_id.len());
        state.enrolled.insert(project_id);
    }
    Ok(bytes)
}

fn parse_run_row(row: &rusqlite::Row<'_>) -> Result<(crate::engine::model::RunRecord, usize), String> {
    let id: String = row.get(0).map_err(|_| "stored run_id invalid")?;
    let ordinal_i64: i64 = row.get(1).map_err(|_| "stored run ordinal invalid")?;
    let project_id: String = row.get(2).map_err(|_| "stored run project_id invalid")?;
    let pipeline_raw: String = row.get(3).map_err(|_| "stored run pipeline invalid")?;
    let source_json: String = row.get(4).map_err(|_| "stored run source invalid")?;
    let requested_reference: Option<String> = row.get(5).map_err(|_| "stored run ref invalid")?;
    let requested_pr_i64: Option<i64> = row.get(6).map_err(|_| "stored run pr invalid")?;
    let requested_trigger: Option<String> = row.get(7).map_err(|_| "stored run trigger invalid")?;
    let plan_json: String = row.get(8).map_err(|_| "stored run plan invalid")?;
    let events_json: String = row.get(9).map_err(|_| "stored run events invalid")?;
    let event_times_json: String = row.get(10).map_err(|_| "stored run event_times invalid")?;
    let phase: String = row.get(11).map_err(|_| "stored run phase invalid")?;
    let observation_json: Option<String> = row.get(12).map_err(|_| "stored run obs invalid")?;
    let error_code: Option<String> = row.get(13).map_err(|_| "stored run error invalid")?;
    let superseded_by: Option<String> = row.get(14).map_err(|_| "stored run supersede invalid")?;
    let superseded_revision: Option<String> =
        row.get(15).map_err(|_| "stored run supersede rev invalid")?;
    let created_i64: Option<i64> = row.get(16).map_err(|_| "stored run created invalid")?;
    let started_i64: Option<i64> = row.get(17).map_err(|_| "stored run started invalid")?;
    let completed_i64: Option<i64> = row.get(18).map_err(|_| "stored run completed invalid")?;
    let parent_run_id: Option<String> = row.get(19).map_err(|_| "stored run parent invalid")?;
    let auto_retry_i64: Option<i64> = row.get(20).map_err(|_| "stored run auto_retry invalid")?;
    let selected_nodes_json: String = row.get(21).map_err(|_| "stored run selected invalid")?;
    let node_timing_json: String = row.get(22).map_err(|_| "stored run node_timing invalid")?;
    let reports_json: String = row.get(23).map_err(|_| "stored run reports invalid")?;
    let step_telemetry_json: String = row.get(24).map_err(|_| "stored run telemetry invalid")?;
    let dirty_snapshot_json: Option<String> =
        row.get(25).map_err(|_| "stored run dirty_snapshot invalid")?;
    let affected_json: Option<String> = row.get(26).map_err(|_| "stored run affected invalid")?;
    let scope_json: Option<String> = row.get(27).map_err(|_| "stored run scope invalid")?;
    let untrusted_json: Option<String> = row.get(28).map_err(|_| "stored run untrusted invalid")?;
    let impl_ver_json: Option<String> = row.get(29).map_err(|_| "stored run impl_ver invalid")?;
    let preview_build_json: Option<String> =
        row.get(30).map_err(|_| "stored run preview_build invalid")?;
    let runbook_json: Option<String> = row.get(31).map_err(|_| "stored run runbook invalid")?;
    let fanout_run_id: Option<String> = row.get(32).map_err(|_| "stored run fanout invalid")?;

    let row_bytes = id
        .len()
        .saturating_add(project_id.len())
        .saturating_add(pipeline_raw.len())
        .saturating_add(source_json.len())
        .saturating_add(opt_str_len(requested_reference.as_ref()))
        .saturating_add(opt_str_len(requested_trigger.as_ref()))
        .saturating_add(plan_json.len())
        .saturating_add(events_json.len())
        .saturating_add(event_times_json.len())
        .saturating_add(phase.len())
        .saturating_add(opt_str_len(observation_json.as_ref()))
        .saturating_add(opt_str_len(error_code.as_ref()))
        .saturating_add(opt_str_len(superseded_by.as_ref()))
        .saturating_add(opt_str_len(superseded_revision.as_ref()))
        .saturating_add(opt_str_len(parent_run_id.as_ref()))
        .saturating_add(selected_nodes_json.len())
        .saturating_add(node_timing_json.len())
        .saturating_add(reports_json.len())
        .saturating_add(step_telemetry_json.len())
        .saturating_add(opt_str_len(dirty_snapshot_json.as_ref()))
        .saturating_add(opt_str_len(affected_json.as_ref()))
        .saturating_add(opt_str_len(scope_json.as_ref()))
        .saturating_add(opt_str_len(untrusted_json.as_ref()))
        .saturating_add(opt_str_len(impl_ver_json.as_ref()))
        .saturating_add(opt_str_len(preview_build_json.as_ref()))
        .saturating_add(opt_str_len(runbook_json.as_ref()))
        .saturating_add(opt_str_len(fanout_run_id.as_ref()));

    let pipeline_identity = kiln_types::ContentId::from_blake3_hex(pipeline_raw)
        .map_err(|_| "stored run pipeline identity rejected")?;
    let auto_retry = auto_retry_i64
        .map(|val| u32::try_from(val).map_err(|_| "stored run auto_retry invalid"))
        .transpose()?;

    let record = crate::engine::model::RunRecord {
        id,
        ordinal: i64_to_u64(ordinal_i64, "run ordinal")?,
        project_id,
        pipeline_identity,
        source: decode_json(&source_json, "run source")?,
        requested_reference,
        requested_pull_request: opt_i64_to_u64(requested_pr_i64, "run pull_request")?,
        requested_trigger,
        plan: decode_json(&plan_json, "run plan")?,
        events: decode_json(&events_json, "run events")?,
        event_recorded_at_ms: decode_json(&event_times_json, "run event_recorded_at_ms")?,
        phase,
        observation: decode_opt_json(observation_json, "run observation")?,
        error_code,
        superseded_by,
        superseded_revision,
        artifacts: Vec::new(),
        logs: Vec::new(),
        created_at_ms: opt_i64_to_u64(created_i64, "run created_at_ms")?,
        started_at_ms: opt_i64_to_u64(started_i64, "run started_at_ms")?,
        completed_at_ms: opt_i64_to_u64(completed_i64, "run completed_at_ms")?,
        parent_run_id,
        auto_retry,
        selected_nodes: decode_json(&selected_nodes_json, "run selected_nodes")?,
        node_timing: decode_json(&node_timing_json, "run node_timing")?,
        reports: decode_json(&reports_json, "run reports")?,
        step_telemetry: decode_json(&step_telemetry_json, "run step_telemetry")?,
        dirty_snapshot: decode_opt_json(dirty_snapshot_json, "run dirty_snapshot")?,
        affected: decode_opt_json(affected_json, "run affected")?,
        scope: decode_opt_json(scope_json, "run scope")?,
        untrusted: decode_opt_json(untrusted_json, "run untrusted")?,
        implementation_verification: decode_opt_json(
            impl_ver_json,
            "run implementation_verification",
        )?,
        preview_build: decode_opt_json(preview_build_json, "run preview_build")?,
        runbook: decode_opt_json(runbook_json, "run runbook")?,
        fanout_run_id,
        state: crate::engine::model::def::alpha::empty_state(),
    };
    Ok((record, row_bytes))
}

fn load_runs_and_media(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, ordinal, project_id, pipeline_identity, source_json, \
                 requested_reference, requested_pull_request, requested_trigger, plan_json, \
                 events_json, event_recorded_at_ms_json, phase, observation_json, error_code, \
                 superseded_by, superseded_revision, created_at_ms, started_at_ms, \
                 completed_at_ms, parent_run_id, auto_retry, selected_nodes_json, \
                 node_timing_json, reports_json, step_telemetry_json, dirty_snapshot_json, \
                 affected_json, scope_json, untrusted_json, implementation_verification_json, \
                 preview_build_json, runbook_json, fanout_run_id \
                 FROM runs ORDER BY run_id ASC",
            )
            .map_err(|_| "runs query failed")?;
        let mut rows = stmt.query([]).map_err(|_| "runs cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "run row failed")? {
            let (record, row_bytes) = parse_run_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            state.runs.insert(record.id.clone(), record);
        }
    }
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, chunk_id, attempt_id, execution_json, source_revision, \
                 node_id, stream, cursor, bytes, blake3, truncated \
                 FROM run_logs ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained log query failed")?;
        let mut rows = stmt.query([]).map_err(|_| "retained log cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained log row failed")? {
            let (run_id, chunk, row_bytes) = parse_log_chunk_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained log run missing")?;
            run.logs.push(chunk);
        }
    }
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path \
                 FROM artifacts ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained artifact query failed")?;
        let mut rows = stmt
            .query([])
            .map_err(|_| "retained artifact cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained artifact row failed")? {
            let (run_id, view, row_bytes) = parse_artifact_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained artifact run missing")?;
            run.artifacts.push(view);
        }
    }
    Ok(bytes)
}

fn load_notifications(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT kind, id, registration_id, subject_kind, subject_id, runbook_id, \
             reserved_at_ms, completed_at_ms, status, http_status, error_code \
             FROM notifications ORDER BY kind ASC, id ASC",
        )
        .map_err(|_| "notifications query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "notifications cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "notification row failed")? {
        let kind: String = row.get(0).map_err(|_| "notification kind invalid")?;
        let id: String = row.get(1).map_err(|_| "notification id invalid")?;
        let registration_id: String =
            row.get(2).map_err(|_| "notification registration invalid")?;
        let subject_kind: String =
            row.get(3).map_err(|_| "notification subject_kind invalid")?;
        let subject_id: String = row.get(4).map_err(|_| "notification subject_id invalid")?;
        let runbook_id: Option<String> =
            row.get(5).map_err(|_| "notification runbook_id invalid")?;
        let reserved_i64: i64 = row.get(6).map_err(|_| "notification reserved invalid")?;
        let completed_i64: Option<i64> =
            row.get(7).map_err(|_| "notification completed invalid")?;
        let status: String = row.get(8).map_err(|_| "notification status invalid")?;
        let http_i64: Option<i64> = row.get(9).map_err(|_| "notification http_status invalid")?;
        let error_code: Option<String> =
            row.get(10).map_err(|_| "notification error_code invalid")?;

        bytes = bytes
            .saturating_add(kind.len())
            .saturating_add(id.len())
            .saturating_add(registration_id.len())
            .saturating_add(subject_kind.len())
            .saturating_add(subject_id.len())
            .saturating_add(opt_str_len(runbook_id.as_ref()))
            .saturating_add(status.len())
            .saturating_add(opt_str_len(error_code.as_ref()));

        let reserved_at_ms = i64_to_u64(reserved_i64, "notification reserved_at_ms")?;
        let completed_at_ms = opt_i64_to_u64(completed_i64, "notification completed_at_ms")?;
        let http_status = http_i64
            .map(|v| u16::try_from(v).map_err(|_| "notification http_status invalid"))
            .transpose()?;

        match kind.as_str() {
            "runbook_summary" => {
                let runbook = runbook_id.ok_or("runbook notification runbook_id missing")?;
                let record = crate::engine::model::SummaryDeliveryRecord {
                    id: id.clone(),
                    registration_id,
                    subject_kind,
                    subject_id,
                    runbook_id: runbook,
                    reserved_at_ms,
                    completed_at_ms,
                    status,
                    http_status,
                    error_code,
                };
                state.runbook_notifications.insert(id, record);
            }
            "automation" => {
                let record = crate::automation::DeliveryRecord {
                    id: id.clone(),
                    registration_id,
                    run_id: subject_id,
                    reserved_at_ms,
                    completed_at_ms,
                    status,
                    http_status,
                    error_code,
                };
                state.automation.deliveries.insert(id, record);
            }
            _ => return Err("stored notification kind rejected".into()),
        }
    }
    Ok(bytes)
}

fn load_feeds(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT feed_id, url, label, title, fetched_at_ms, last_success_ms, error, \
             etag, last_modified, failures, enabled, entries_json \
             FROM feeds ORDER BY feed_id ASC",
        )
        .map_err(|_| "feeds query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "feeds cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "feed row failed")? {
        let feed_id: String = row.get(0).map_err(|_| "feed id invalid")?;
        let url: String = row.get(1).map_err(|_| "feed url invalid")?;
        let label: String = row.get(2).map_err(|_| "feed label invalid")?;
        let title: Option<String> = row.get(3).map_err(|_| "feed title invalid")?;
        let fetched_i64: Option<i64> = row.get(4).map_err(|_| "feed fetched_at_ms invalid")?;
        let last_ok_i64: Option<i64> = row.get(5).map_err(|_| "feed last_success_ms invalid")?;
        let error: Option<String> = row.get(6).map_err(|_| "feed error invalid")?;
        let etag: Option<String> = row.get(7).map_err(|_| "feed etag invalid")?;
        let last_modified: Option<String> =
            row.get(8).map_err(|_| "feed last_modified invalid")?;
        let failures_i64: i64 = row.get(9).map_err(|_| "feed failures invalid")?;
        let enabled_i64: i64 = row.get(10).map_err(|_| "feed enabled invalid")?;
        let entries_json: String = row.get(11).map_err(|_| "feed entries invalid")?;

        bytes = bytes
            .saturating_add(feed_id.len())
            .saturating_add(url.len())
            .saturating_add(label.len())
            .saturating_add(opt_str_len(title.as_ref()))
            .saturating_add(opt_str_len(error.as_ref()))
            .saturating_add(opt_str_len(etag.as_ref()))
            .saturating_add(opt_str_len(last_modified.as_ref()))
            .saturating_add(entries_json.len());

        let failures = u32::try_from(failures_i64).map_err(|_| "feed failures invalid")?;
        let sub = crate::feeds::FeedSubscription {
            id: feed_id.clone(),
            url,
            label,
            title,
            fetched_at_ms: opt_i64_to_u64(fetched_i64, "feed fetched_at_ms")?,
            last_success_ms: opt_i64_to_u64(last_ok_i64, "feed last_success_ms")?,
            error,
            etag,
            last_modified,
            failures,
            enabled: enabled_i64 != 0,
            entries: decode_json(&entries_json, "feed entries")?,
        };
        state.feeds.subscriptions.insert(feed_id, sub);
    }
    Ok(bytes)
}

fn load_requests(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT request_id, fingerprint, resource, kind, status, response_json \
             FROM requests ORDER BY request_id ASC",
        )
        .map_err(|_| "requests query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "requests cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "request row failed")? {
        let request_id: String = row.get(0).map_err(|_| "request id invalid")?;
        let fingerprint_raw: String = row.get(1).map_err(|_| "request fingerprint invalid")?;
        let resource: String = row.get(2).map_err(|_| "request resource invalid")?;
        let kind_raw: String = row.get(3).map_err(|_| "request kind invalid")?;
        let status_i64: i64 = row.get(4).map_err(|_| "request status invalid")?;
        let response_json: Option<String> = row.get(5).map_err(|_| "request response invalid")?;

        bytes = bytes
            .saturating_add(request_id.len())
            .saturating_add(fingerprint_raw.len())
            .saturating_add(resource.len())
            .saturating_add(kind_raw.len())
            .saturating_add(opt_str_len(response_json.as_ref()));

        let fingerprint = kiln_types::ContentId::from_blake3_hex(fingerprint_raw)
            .map_err(|_| "stored request fingerprint rejected")?;
        let kind = decode_request_kind(&kind_raw)?;
        let status = u16::try_from(status_i64).map_err(|_| "stored request status invalid")?;
        let response = decode_opt_json(response_json, "request response")?;
        state.requests.insert(
            request_id,
            crate::engine::model::RequestRecord {
                fingerprint,
                resource,
                kind,
                response,
                status,
            },
        );
    }
    Ok(bytes)
}

fn load_fanouts(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare("SELECT fanout_id, payload_json FROM fanouts ORDER BY fanout_id ASC")
        .map_err(|_| "fanouts query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "fanouts cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "fanout row failed")? {
        let fanout_id: String = row.get(0).map_err(|_| "fanout id invalid")?;
        let payload_json: String = row.get(1).map_err(|_| "fanout payload invalid")?;
        bytes = bytes
            .saturating_add(fanout_id.len())
            .saturating_add(payload_json.len());
        let fanout: kiln_impl_core::FanOutRun = decode_json(&payload_json, "fanout")?;
        state.fanouts.insert(fanout_id, fanout);
    }
    Ok(bytes)
}

fn load_audit_events(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT ordinal, recorded_at_ms, actor_id, actor_label, role, method, target, \
             decision, status, run_id, agent_json \
             FROM audit_events ORDER BY ordinal ASC",
        )
        .map_err(|_| "audit events query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "audit events cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "audit event row failed")? {
        let ordinal_i64: i64 = row.get(0).map_err(|_| "audit ordinal invalid")?;
        let recorded_i64: i64 = row.get(1).map_err(|_| "audit recorded_at_ms invalid")?;
        let actor_id: String = row.get(2).map_err(|_| "audit actor_id invalid")?;
        let actor_label: String = row.get(3).map_err(|_| "audit actor_label invalid")?;
        let role: String = row.get(4).map_err(|_| "audit role invalid")?;
        let method: String = row.get(5).map_err(|_| "audit method invalid")?;
        let target: String = row.get(6).map_err(|_| "audit target invalid")?;
        let decision: String = row.get(7).map_err(|_| "audit decision invalid")?;
        let status_i64: i64 = row.get(8).map_err(|_| "audit status invalid")?;
        let run_id: Option<String> = row.get(9).map_err(|_| "audit run_id invalid")?;
        let agent_json: Option<String> = row.get(10).map_err(|_| "audit agent invalid")?;

        bytes = bytes
            .saturating_add(actor_id.len())
            .saturating_add(actor_label.len())
            .saturating_add(role.len())
            .saturating_add(method.len())
            .saturating_add(target.len())
            .saturating_add(decision.len())
            .saturating_add(opt_str_len(run_id.as_ref()))
            .saturating_add(opt_str_len(agent_json.as_ref()));

        state.audit.push(crate::engine::model::AuditRecord {
            ordinal: i64_to_u64(ordinal_i64, "audit ordinal")?,
            recorded_at_ms: i64_to_u64(recorded_i64, "audit recorded_at_ms")?,
            actor_id,
            actor_label,
            role,
            method,
            target,
            decision,
            status: u16::try_from(status_i64).map_err(|_| "audit status invalid")?,
            run_id,
            agent: decode_opt_json(agent_json, "audit agent")?,
        });
    }
    Ok(bytes)
}

// r[impl kiln.storage.web_relational_tables]
pub(super) fn load_relational_state(
    connection: &rusqlite::Connection,
    profile_id: &str,
    max_state_bytes: usize,
) -> Result<crate::engine::model::DurableState, String> {
    let mut state = crate::engine::model::empty_durable_state();
    let mut total_bytes = load_service_meta(connection, profile_id, &mut state)?;
    total_bytes = total_bytes.saturating_add(load_enrolled_projects(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_runs_and_media(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_notifications(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_feeds(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_requests(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_fanouts(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_audit_events(connection, &mut state)?);
    if total_bytes > max_state_bytes {
        return Err("durable profile binding or size conflict".into());
    }
    Ok(state)
}

// r[impl kiln.storage.web_relational_tables]
// r[impl kiln.storage.web_lazy_blob_verify]
fn load_and_verify_state(
    connection: &rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
) -> Result<crate::engine::model::DurableState, String> {
    let mut state = load_relational_state(connection, profile_id, profile.bounds.max_state_bytes)?;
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
        profile: kiln_ci_core::provider::CapabilityProfile,
        sequence: std::sync::Arc<std::sync::atomic::AtomicU64>,
        last_plan: std::sync::Mutex<Option<kiln_ci_core::workflow::WorkflowEffectPlan>>,
    }

    impl ActivePort {
        fn build_obs(
            &self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            let seq = self.sequence.load(std::sync::atomic::Ordering::Acquire);
            let workflow = kiln_types::ExternalRef::new("lattice", "workflow", "test")
                .map_err(|e| {
                    kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "ref".into(),
                            message: format!("{e:?}"),
                        },
                    )
                })?;
            let execution =
                kiln_types::ExternalRef::new("lattice", "execution", "exec-1").map_err(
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
                kiln_types::ExternalRef::new("lattice", "adapter", "local").map_err(|e| {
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
                .map(|node| kiln_ci_core::workflow::WorkflowNodeObservation {
                    node_id: node.id.clone(),
                    state: kiln_ci_core::workflow::WorkflowNodeState::Running,
                    terminal: false,
                    successful: false,
                    adapter: adapter.clone(),
                    receipt: None,
                })
                .collect();
            Ok(kiln_ci_core::workflow::WorkflowObservation {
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
                state: kiln_ci_core::workflow::WorkflowState::Running,
                terminal: false,
                successful: false,
                outcome: kiln_ci_core::domain::Outcome::Pending,
                nodes,
                logs: Vec::new(),
                receipt: None,
            })
        }
    }

    impl kiln_provider_api::WorkflowPort for ActivePort {
        fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
            &self.profile
        }

        fn dispatch(
            &mut self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            if let Ok(mut guard) = self.last_plan.lock() {
                *guard = Some(plan.clone());
            }
            self.build_obs(plan)
        }

        fn recover_dispatch(
            &mut self,
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            if let Ok(mut guard) = self.last_plan.lock() {
                *guard = Some(plan.clone());
            }
            self.build_obs(plan)
        }

        fn observe(
            &mut self,
            _id: &kiln_types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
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
            _request: &kiln_ci_core::workflow::WorkflowControlRequest,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }

        fn read_log(
            &mut self,
            _request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
            Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "unused".into(),
                    message: "not expected".into(),
                },
            ))
        }

        fn reconcile(
            &mut self,
            _id: &kiln_types::EffectId,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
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

    fn build_rich_v1_state(
        root: &std::path::Path,
    ) -> Result<(crate::profile::ServiceProfile, crate::engine::model::DurableState, String), String>
    {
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

        let run_source = state
            .runs
            .get(&run_id)
            .ok_or("run missing")?
            .source
            .clone();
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
    fn migrates_v1_database_with_all_entities_losslessly_to_schema_v2_tables() -> Result<(), String>
    {
        let root = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (profile, expected_state, run_id) = build_rich_v1_state(root.path())?;
        write_legacy_v1_db(&profile, &expected_state)?;
        let expected_json = serde_json::to_value(&expected_state).map_err(|e| e.to_string())?;

        // Read-only open on unmigrated user_version=1 DB must preserve legacy fallback without mutating DB.
        let (ro_v1_store, ro_v1_state) = super::Store::open_read_only(&profile)?;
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
        let (mut store, mut migrated_state, _lock) = super::Store::open(&profile)?;

        // THEN PRAGMA user_version advances to 2 and legacy tables are dropped.
        let version: i64 = store
            .connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(version, 2);
        for legacy in ["service_state", "run_log_chunks", "run_artifacts"] {
            assert!(
                !super::table_exists(&store.connection, legacy)?,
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
                super::table_exists(&store.connection, table)?,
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
        let (_ro_v2_store, ro_v2_state) = super::Store::open_read_only(&profile)?;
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
                &extra_chunk.blake3,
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
                &extra_artifact.blake3,
                &extra_artifact.download_path,
            ],
        )
        .map_err(|e| e.to_string())?;
        drop(conn);

        let (store, migrated, _lock) = super::Store::open(&profile)?;
        assert!(super::table_exists(&store.connection, "service_meta")?);
        assert!(!super::table_exists(&store.connection, "service_state")?);
        assert!(!super::table_exists(&store.connection, "run_log_chunks")?);
        assert!(!super::table_exists(&store.connection, "run_artifacts")?);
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
        assert!(super::Store::open(&profile).is_err());
        {
            let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
            let ver: i64 = conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(ver, 1);
            assert!(super::table_exists(&conn, "service_state")?);
            assert!(!super::table_exists(&conn, "service_meta")?);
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
        assert!(super::Store::open(&profile).is_err());

        // Restore valid v1 DB, migrate to v2, then test v2 fail-closed checks.
        write_legacy_v1_db(&profile, &state)?;
        let (store, _migrated, _lock) = super::Store::open(&profile)?;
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
        assert!(super::Store::open_read_only(&profile).is_err());
        assert!(super::Store::open(&profile).is_err());

        // Negative 4: unsupported user_version=3 fails closed.
        {
            let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
            conn.execute_batch("DELETE FROM notifications WHERE kind='bogus'; PRAGMA user_version=3;")
                .map_err(|e| e.to_string())?;
        }
        assert!(super::Store::open_read_only(&profile).is_err());
        assert!(super::Store::open(&profile).is_err());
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
        for index in 0_usize..4 * super::LOG_BATCH_COMMIT_CHUNKS {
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
            } else if count_so_far == super::LOG_BATCH_COMMIT_CHUNKS - 1 {
                assert_eq!(
                    engine.store.pending_log_chunk_count(),
                    super::LOG_BATCH_COMMIT_CHUNKS - 1
                );
                assert_eq!(engine.store.log_batch_commits(), 0);
            } else if count_so_far == super::LOG_BATCH_COMMIT_CHUNKS {
                assert_eq!(engine.store.pending_log_chunk_count(), 0);
                assert_eq!(engine.store.log_batch_commits(), 1);
                assert_eq!(
                    engine.store.log_chunks_batched(),
                    u64::try_from(super::LOG_BATCH_COMMIT_CHUNKS).map_err(|e| e.to_string())?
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
                    i64::try_from(1_000 + super::LOG_BATCH_COMMIT_CHUNKS).map_err(|e| e.to_string())?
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
            u64::try_from(4 * super::LOG_BATCH_COMMIT_CHUNKS).map_err(|e| e.to_string())?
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
            i64::try_from(1_000 + 4 * super::LOG_BATCH_COMMIT_CHUNKS).map_err(|e| e.to_string())?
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
        let (_ro_store, ro_state) = super::Store::open_read_only(&profile)?;
        let ro_run = ro_state.runs.get(&run_id).ok_or("ro run missing")?;
        assert_eq!(ro_run.logs.len(), 1_003 + 4 * super::LOG_BATCH_COMMIT_CHUNKS);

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
            .checked_sub(super::LOG_BATCH_FLUSH_INTERVAL + std::time::Duration::from_millis(50));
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

    fn count_rows(conn: &rusqlite::Connection, sql: &str) -> Result<i64, String> {
        conn.query_row(sql, [], |r| r.get(0))
            .map_err(|e| e.to_string())
    }

    // r[verify kiln.storage.web_batched_log_ingest]
    #[test]
    fn worker_log_uploads_group_commit_audit_with_chunks_and_survive_reload() -> Result<(), String>
    {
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
            let value: serde_json::Value =
                serde_json::from_str(data).map_err(|e| e.to_string())?;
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
        assert_eq!(warm.misses, baseline.misses, "unchanged version must not rebuild");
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
    fn hard_crash_never_reuses_a_group_committed_version_exposed_to_clients() -> Result<(), String>
    {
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
            let value: serde_json::Value =
                serde_json::from_str(data).map_err(|e| e.to_string())?;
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
}
