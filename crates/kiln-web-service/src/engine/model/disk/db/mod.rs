mod encode;
mod load;
mod migration;
mod schema;
mod sync;
#[cfg(test)]
mod tests;

pub(crate) use schema::{
    GROUP_COMMIT_STATE_OPS, LOG_BATCH_COMMIT_CHUNKS, LOG_BATCH_FLUSH_INTERVAL, VERSION_LEASE,
};
pub(super) use load::load_relational_state;
pub(super) use migration::{rehydrate_legacy_media, table_exists};

use encode::{encode_state, i64_to_u64, u64_to_i64};
use load::load_and_verify_state;
use migration::{configure_wal_connection, initialize_or_check_schema, prepare_writable_paths};
use schema::{BUSY_TIMEOUT_MS, INSERT_LOG_CHUNK_SQL, VERSION_LEASE_DDL};
use sync::{apply_state_deltas, insert_artifact_row, insert_log_chunk_with_stmt};

struct PendingLogChunk {
    run_id: String,
    chunk: crate::engine::model::LogChunk,
}

#[derive(Default)]
pub(super) struct SyncedState {
    pub(super) meta_hash: Option<[u8; 32]>,
    pub(super) enrolled: std::collections::BTreeSet<String>,
    pub(super) runs: std::collections::BTreeMap<String, [u8; 32]>,
    pub(super) log_counts: std::collections::BTreeMap<String, usize>,
    pub(super) artifact_counts: std::collections::BTreeMap<String, usize>,
    pub(super) notifications: std::collections::BTreeMap<(String, String), [u8; 32]>,
    pub(super) feeds: std::collections::BTreeMap<String, [u8; 32]>,
    pub(super) requests: std::collections::BTreeMap<String, [u8; 32]>,
    pub(super) fanouts: std::collections::BTreeMap<String, [u8; 32]>,
    pub(super) audit_events: std::collections::BTreeMap<u64, [u8; 32]>,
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
