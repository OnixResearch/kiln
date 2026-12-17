//! The durable implementation store and its error classes.
//!
//! `Implementer` holds a non-`Send` mirror observer slot, so it cannot be
//! shared behind a mutex across threads. Each API connection and the
//! dispatch thread open their own connection to the same SQLite database;
//! every store method runs in one immediate transaction, so SQLite
//! serializes them exactly as a shared mutex would, and no connection is held
//! across a child process.

mod conns;
mod errors;
#[cfg(test)]
mod tests;

/// Largest enrollment document read.
pub const MAX_ENROLLMENT_BYTES: u64 = 256 * 1_024;
/// Bounded number of already-initialized SQLite connections kept warm per `Store`.
pub const MAX_POOLED_CONNECTIONS: usize = 4;
/// Bounded number of read-only WAL SQLite connections kept warm in [`ReadOnlyStorePool`].
pub const MAX_READ_ONLY_POOLED_CONNECTIONS: usize = 4;
/// Busy timeout applied to pooled read-only SQLite connections (milliseconds).
pub const READ_ONLY_BUSY_TIMEOUT_MS: u64 = 5_000;
/// Bounded SQLite page cache per pooled read-only connection (`-1024` = 1 MiB).
pub const READ_ONLY_CACHE_SIZE_KIB: i64 = -1_024;

pub use self::conns::{PooledImplementer, PooledReadConnection, ReadOnlyStorePool};
pub use self::errors::{ErrorClass, classify, error_code};

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

/// SQLite 3 database file header magic bytes.
const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

static SNAPSHOT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// How to open the store.
#[derive(Clone, Debug)]
pub struct Store {
    pub database: std::path::PathBuf,
    pub enrollment: kiln_impl_core::Enrollment,
    /// Authority profile selected for protected effects.
    pub authority: kiln_implementer::authority_config::ImplementationAuthorityConfig,
    is_wal_mode: bool,
    pool: std::sync::Arc<std::sync::Mutex<Vec<kiln_implementer::PooledConnection>>>,
    generation: std::sync::Arc<AtomicU64>,
    read_pool: ReadOnlyStorePool,
}

impl Store {
    /// Load the enrollment file, resolve the authority selection and remember
    /// the database path.
    ///
    /// # Errors
    /// Returns a diagnostic for an unreadable or malformed enrollment, or an
    /// invalid authority selection.
    pub fn load(
        database: &std::path::Path,
        enrollment: &std::path::Path,
        authority_operator: Option<&str>,
        authority_config: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        let bytes = crate::config::read_bounded(enrollment, MAX_ENROLLMENT_BYTES)?;
        let enrollment: kiln_impl_core::Enrollment = serde_json::from_slice(&bytes)
            .map_err(|error| format!("enrollment is malformed: {error}"))?;
        let db_path = database.to_path_buf();
        Ok(Self {
            read_pool: ReadOnlyStorePool::new(db_path.clone(), MAX_READ_ONLY_POOLED_CONNECTIONS),
            database: db_path,
            enrollment,
            authority: kiln_implementer::authority_config::ImplementationAuthorityConfig::resolve(
                authority_operator,
                authority_config,
            )?,
            is_wal_mode: false,
            pool: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            generation: std::sync::Arc::new(AtomicU64::new(0)),
        })
    }

    /// Configure whether fresh SQLite connections open in WAL mode
    /// ([`kiln_implementer::Implementer::open_wal`]) or rollback-journal mode.
    #[must_use]
    pub fn with_wal(mut self, is_enabled: bool) -> Self {
        if self.is_wal_mode != is_enabled {
            self.is_wal_mode = is_enabled;
            self.pool = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            self.generation = std::sync::Arc::new(AtomicU64::new(0));
            self.read_pool =
                ReadOnlyStorePool::new(self.database.clone(), MAX_READ_ONLY_POOLED_CONNECTIONS);
        }
        self
    }

    /// Monotonic generation bumped whenever the underlying SQLite file is
    /// atomically replaced (e.g. by Raft snapshot installation).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Drop all pooled read/write and read-only SQLite connections and bump
    /// [`Self::generation`] so in-flight connections are never returned to the
    /// pool pointing at a superseded inode.
    pub fn invalidate_pools(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.pool.lock() {
            guard.clear();
        }
        self.read_pool.invalidate();
    }

    /// Capture a consistent, compacted SQLite database image via `VACUUM INTO`.
    ///
    /// # Errors
    /// Returns a diagnostic if opening the database, running `VACUUM INTO`,
    /// or reading the bounded snapshot image fails.
    pub fn snapshot_sqlite_bytes(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        if !self.database.exists() {
            let _init = self.open_fresh()?;
        }
        snapshot_sqlite_file(&self.database, max_bytes)
    }

    /// Install a verified SQLite snapshot image into the live database via the
    /// WAL-safe SQLite Online Backup API (`rusqlite::backup::Backup`), then
    /// invalidate connection pools and bump [`Self::generation`].
    ///
    /// # Errors
    /// Returns a diagnostic if the snapshot bytes are oversized, malformed,
    /// fail `PRAGMA quick_check`, have a mismatched `page_size`, or backup fails.
    pub fn install_sqlite_snapshot(&self, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
        if !self.database.exists() {
            let _init = self.open_fresh()?;
        }
        install_sqlite_file_via_backup(&self.database, bytes, max_bytes, self.is_wal_mode)?;
        self.invalidate_pools();
        let _reopened = self.open_fresh()?;
        Ok(())
    }

    /// Read and reconcile the durable `(applied_index, applied_fencing_token)`
    /// cursor stored inside SQLite's `raft_applied_cursor` table.
    ///
    /// If a prior apply crashed after committing to SQLite and before clearing
    /// `pending_index`, comparing the live SQLite state signature against
    /// `pending_state_sig` promotes the committed cursor atomically without
    /// double-applying the entry.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or querying the SQLite database fails.
    pub fn read_raft_applied_cursor(&self) -> Result<(u64, u64), String> {
        if !self.database.exists() {
            return Ok((0, 0));
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(&self.database, flags).map_err(|err| {
            format!(
                "cannot open sqlite {} to read raft cursor: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set raft cursor busy_timeout: {err}"))?;
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'raft_applied_cursor'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("cannot query sqlite_master for raft_applied_cursor: {err}"))?;
        if exists == 0 {
            return Ok((0, 0));
        }
        let has_pending_col: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('raft_applied_cursor') WHERE name = 'pending_index'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("cannot inspect raft_applied_cursor columns: {err}"))?;
        if has_pending_col == 0 {
            return match conn.query_row(
                "SELECT applied_index, applied_fencing_token FROM raft_applied_cursor WHERE id = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            ) {
                Ok((idx, tok)) => Ok((
                    u64::try_from(idx).unwrap_or(0),
                    u64::try_from(tok).unwrap_or(0),
                )),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok((0, 0)),
                Err(err) => Err(format!("cannot read raft_applied_cursor: {err}")),
            };
        }
        struct RaftCursorRow {
            applied_index: i64,
            applied_token: i64,
            pending_index: Option<i64>,
            pending_token: Option<i64>,
            pending_sig: Option<String>,
        }
        let row_data: Option<RaftCursorRow> = match conn.query_row(
            "SELECT applied_index, applied_fencing_token, pending_index, pending_fencing_token, pending_state_sig
             FROM raft_applied_cursor WHERE id = 1",
            [],
            |row| {
                Ok(RaftCursorRow {
                    applied_index: row.get(0)?,
                    applied_token: row.get(1)?,
                    pending_index: row.get(2)?,
                    pending_token: row.get(3)?,
                    pending_sig: row.get(4)?,
                })
            },
        ) {
            Ok(data) => Some(data),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(err) => return Err(format!("cannot read raft_applied_cursor: {err}")),
        };
        let Some(row) = row_data else {
            return Ok((0, 0));
        };
        let applied_idx = u64::try_from(row.applied_index).unwrap_or(0);
        let applied_tok = u64::try_from(row.applied_token).unwrap_or(0);
        if let (Some(p_idx_raw), Some(p_tok_raw), Some(pre_sig)) =
            (row.pending_index, row.pending_token, row.pending_sig)
        {
            let p_idx = u64::try_from(p_idx_raw).unwrap_or(0);
            let p_tok = u64::try_from(p_tok_raw).unwrap_or(0);
            if p_idx > applied_idx {
                let live_sig = compute_sqlite_state_signature(&conn)?;
                drop(conn);
                if live_sig != pre_sig {
                    // The SQLite apply transaction committed before the crash.
                    let promoted_tok = applied_tok.max(p_tok);
                    self.write_raft_applied_cursor(p_idx, promoted_tok)?;
                    return Ok((p_idx, promoted_tok));
                }
            }
        }
        Ok((applied_idx, applied_tok))
    }

    /// Read the committed `(applied_index, applied_fencing_token)` cursor from
    /// `raft_applied_cursor` WITHOUT running startup crash-recovery promotion of
    /// `pending_index`.
    ///
    /// Live `replica_applier` MUST call this pure read-only helper instead of
    /// [`Self::read_raft_applied_cursor`], because `KilnStateMachine::apply`
    /// records `pending_index = log_index` immediately before invoking the
    /// applier; running crash-recovery signature promotion during a live apply
    /// would allow any concurrent non-Raft SQLite write to falsely promote
    /// `pending_index` and silently skip the committed Raft entry.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or querying the SQLite database fails.
    pub fn read_raft_applied_cursor_committed(&self) -> Result<(u64, u64), String> {
        if !self.database.exists() {
            return Ok((0, 0));
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(&self.database, flags).map_err(|err| {
            format!(
                "cannot open sqlite {} to read committed raft cursor: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set raft cursor busy_timeout: {err}"))?;
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'raft_applied_cursor'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("cannot query sqlite_master for raft_applied_cursor: {err}"))?;
        if exists == 0 {
            return Ok((0, 0));
        }
        match conn.query_row(
            "SELECT applied_index, applied_fencing_token FROM raft_applied_cursor WHERE id = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        ) {
            Ok((idx, tok)) => Ok((
                u64::try_from(idx).unwrap_or(0),
                u64::try_from(tok).unwrap_or(0),
            )),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok((0, 0)),
            Err(err) => Err(format!("cannot read committed raft_applied_cursor: {err}")),
        }
    }

    /// Monotonically advance `fleet_meta.next_fence` to at least `min_next_fence`
    /// when a pre-existing lagging standby diverged below the leader's fence floor.
    ///
    /// On in-sync replicas (`local_next_fence >= min_next_fence`) this returns
    /// `Ok(None)` via a read-only probe without acquiring a write lock. When
    /// reconciliation advances `next_fence`, it bumps `fleet_meta.state_version`
    /// and invalidates connection pools so cached open-claim views reload cleanly.
    ///
    /// # Errors
    /// Returns a diagnostic if inspecting or updating SQLite fails.
    pub fn reconcile_claim_next_fence_at_least(
        &self,
        min_next_fence: u64,
    ) -> Result<Option<(u64, u64)>, String> {
        if min_next_fence <= 1 {
            return Ok(None);
        }
        if !self.database.exists() {
            let _init = self.open_fresh()?;
        }
        // Fast read-only probe so in-sync replicas never acquire a write lock.
        let needs_reconcile = {
            let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let conn = rusqlite::Connection::open_with_flags(&self.database, flags).map_err(|err| {
                format!(
                    "cannot open sqlite {} to probe fleet next_fence: {err}",
                    self.database.display()
                )
            })?;
            conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
                .map_err(|err| format!("cannot set next_fence probe busy_timeout: {err}"))?;
            let has_meta: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_meta'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|err| format!("cannot check fleet_meta table: {err}"))?;
            if has_meta == 0 {
                true
            } else {
                let current = match conn.query_row(
                    "SELECT meta_value FROM fleet_meta WHERE meta_key = 'next_fence'",
                    [],
                    |row| row.get::<_, String>(0),
                ) {
                    Ok(raw) => raw.parse::<u64>().unwrap_or(1),
                    Err(rusqlite::Error::QueryReturnedNoRows) => 1,
                    Err(err) => return Err(format!("cannot read fleet_meta.next_fence: {err}")),
                };
                current < min_next_fence
            }
        };
        if !needs_reconcile {
            return Ok(None);
        }
        // Ensure normalized tables exist on a brand-new database before updating fleet_meta.
        let _init = self.open_fresh()?;
        let mut conn = rusqlite::Connection::open(&self.database).map_err(|err| {
            format!(
                "cannot open sqlite {} to reconcile fleet next_fence: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set next_fence reconcile busy_timeout: {err}"))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| format!("cannot begin next_fence reconcile transaction: {err}"))?;
        let has_meta: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_meta'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("cannot check fleet_meta table in tx: {err}"))?;
        if has_meta == 0 {
            return Ok(None);
        }
        let current = match tx.query_row(
            "SELECT meta_value FROM fleet_meta WHERE meta_key = 'next_fence'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(raw) => raw.parse::<u64>().unwrap_or(1),
            Err(rusqlite::Error::QueryReturnedNoRows) => 1,
            Err(err) => return Err(format!("cannot read fleet_meta.next_fence in tx: {err}")),
        };
        if current >= min_next_fence {
            return Ok(None);
        }
        let state_version = match tx.query_row(
            "SELECT meta_value FROM fleet_meta WHERE meta_key = 'state_version'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(raw) => raw.parse::<u64>().unwrap_or(0),
            Err(rusqlite::Error::QueryReturnedNoRows) => 0,
            Err(err) => return Err(format!("cannot read fleet_meta.state_version in tx: {err}")),
        };
        let next_version = state_version.saturating_add(1);
        tx.execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES ('next_fence', ?1)
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            [min_next_fence.to_string()],
        )
        .map_err(|err| format!("cannot update fleet_meta.next_fence: {err}"))?;
        tx.execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES ('state_version', ?1)
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            [next_version.to_string()],
        )
        .map_err(|err| format!("cannot update fleet_meta.state_version: {err}"))?;
        tx.commit()
            .map_err(|err| format!("cannot commit fleet next_fence reconciliation: {err}"))?;
        self.invalidate_pools();
        Ok(Some((current, min_next_fence)))
    }

    fn with_raft_cursor_tx<T>(
        &self,
        action: &str,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        if !self.database.exists() {
            let _init = self.open_fresh()?;
        }
        let mut conn = rusqlite::Connection::open(&self.database).map_err(|err| {
            format!(
                "cannot open sqlite {} to {action} raft cursor: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set raft cursor busy_timeout: {err}"))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| format!("cannot begin raft cursor {action} transaction: {err}"))?;
        ensure_raft_cursor_schema(&tx)?;
        let result = f(&tx)?;
        tx.commit()
            .map_err(|err| format!("cannot commit raft_applied_cursor {action}: {err}"))?;
        Ok(result)
    }

    /// Record a crash-recovery intent row `(pending_index, pending_fencing_token,
    /// pre_state_sig)` in `raft_applied_cursor` immediately BEFORE executing a
    /// replicated SQLite mutation.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or updating SQLite fails.
    fn update_raft_cursor_pair(
        &self,
        op: &str,
        index_label: &str,
        token_label: &str,
        index: u64,
        token: u64,
        body: impl FnOnce(&rusqlite::Transaction<'_>, i64, i64) -> Result<(), String>,
    ) -> Result<(), String> {
        let idx = i64::try_from(index).map_err(|_| format!("raft {index_label} exceeds i64"))?;
        let tok = i64::try_from(token).map_err(|_| format!("raft {token_label} exceeds i64"))?;
        self.with_raft_cursor_tx(op, |tx| body(tx, idx, tok))
    }

    pub fn begin_raft_apply_cursor(
        &self,
        pending_index: u64,
        pending_fencing_token: u64,
    ) -> Result<(), String> {
        self.update_raft_cursor_pair(
            "begin",
            "pending_index",
            "pending_fencing_token",
            pending_index,
            pending_fencing_token,
            |tx, p_idx, p_tok| {
                let pre_sig = compute_sqlite_state_signature(tx)?;
                tx.execute(
                    "INSERT INTO raft_applied_cursor (id, applied_index, applied_fencing_token, pending_index, pending_fencing_token, pending_state_sig)
                     VALUES (1, 0, 0, ?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET
                         pending_index = excluded.pending_index,
                         pending_fencing_token = excluded.pending_fencing_token,
                         pending_state_sig = excluded.pending_state_sig",
                    rusqlite::params![p_idx, p_tok, pre_sig],
                )
                .map_err(|err| format!("cannot upsert raft_applied_cursor intent: {err}"))?;
                Ok(())
            },
        )
    }

    /// Monotonically advance the durable `(applied_index, applied_fencing_token)`
    /// cursor inside SQLite's `raft_applied_cursor` table and clear any pending
    /// crash-recovery intent.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or updating SQLite fails.
    pub fn write_raft_applied_cursor(
        &self,
        applied_index: u64,
        applied_fencing_token: u64,
    ) -> Result<(), String> {
        self.update_raft_cursor_pair(
            "write",
            "applied_index",
            "applied_fencing_token",
            applied_index,
            applied_fencing_token,
            |tx, idx, tok| {
                tx.execute(
                    "INSERT INTO raft_applied_cursor (id, applied_index, applied_fencing_token, pending_index, pending_fencing_token, pending_state_sig)
                     VALUES (1, ?1, ?2, NULL, NULL, NULL)
                     ON CONFLICT(id) DO UPDATE SET
                         applied_index = MAX(applied_index, excluded.applied_index),
                         applied_fencing_token = MAX(applied_fencing_token, excluded.applied_fencing_token),
                         pending_index = NULL,
                         pending_fencing_token = NULL,
                         pending_state_sig = NULL",
                    rusqlite::params![idx, tok],
                )
                .map_err(|err| format!("cannot upsert raft_applied_cursor: {err}"))?;
                Ok(())
            },
        )
    }

    /// Reset `raft_applied_cursor` to `(0, 0)` during explicit `--cluster-bootstrap`
    /// genesis so a re-bootstrapped DB never inherits a stale cursor from an
    /// earlier wiped cluster.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or updating SQLite fails.
    pub fn reset_raft_applied_cursor(&self) -> Result<(), String> {
        if !self.database.exists() {
            return Ok(());
        }
        let mut conn = rusqlite::Connection::open(&self.database).map_err(|err| {
            format!(
                "cannot open sqlite {} to reset raft cursor: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set raft cursor busy_timeout: {err}"))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| format!("cannot begin raft cursor reset transaction: {err}"))?;
        ensure_raft_cursor_schema(&tx)?;
        tx.execute(
            "INSERT INTO raft_applied_cursor (id, applied_index, applied_fencing_token, pending_index, pending_fencing_token, pending_state_sig)
             VALUES (1, 0, 0, NULL, NULL, NULL)
             ON CONFLICT(id) DO UPDATE SET
                 applied_index = 0,
                 applied_fencing_token = 0,
                 pending_index = NULL,
                 pending_fencing_token = NULL,
                 pending_state_sig = NULL",
            [],
        )
        .map_err(|err| format!("cannot reset raft_applied_cursor: {err}"))?;
        tx.commit()
            .map_err(|err| format!("cannot commit raft_applied_cursor reset: {err}"))?;
        Ok(())
    }

    /// Return `true` when the local SQLite database already holds persisted
    /// control-plane rows (claims, work, sessions, swarms, decisions, tokens,
    /// approvals, specs, pauses, taints, finalizers, budgets, or watch events).
    ///
    /// # Errors
    /// Returns a diagnostic if inspecting an existing database file fails.
    pub fn has_existing_state(&self) -> Result<bool, String> {
        const STATE_TABLES: [&str; 16] = [
            "implementation_state",
            "fleet_claims",
            "fleet_claim_waiters",
            "fleet_resource_leases",
            "fleet_machine_specs",
            "fleet_machine_statuses",
            "fleet_pauses",
            "fleet_taints",
            "fleet_finalizers",
            "fleet_sessions",
            "fleet_decisions",
            "fleet_swarms",
            "fleet_api_tokens",
            "fleet_pr_approvals",
            "fleet_disruption_budgets",
            "fleet_watch_log",
        ];
        if !self.database.exists() {
            return Ok(false);
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(&self.database, flags).map_err(|err| {
            format!(
                "cannot open sqlite {} to check existing state: {err}",
                self.database.display()
            )
        })?;
        conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set state check busy_timeout: {err}"))?;
        for table in STATE_TABLES {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .map_err(|err| format!("cannot inspect table {table}: {err}"))?;
            if exists == 0 {
                continue;
            }
            let has_row: i64 = conn
                .query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table} LIMIT 1)"),
                    [],
                    |row| row.get(0),
                )
                .map_err(|err| format!("cannot probe table {table}: {err}"))?;
            if has_row != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Bounded read-only SQLite connection pool (active when WAL DB exists).
    #[must_use]
    pub const fn read_pool(&self) -> &ReadOnlyStorePool {
        &self.read_pool
    }

    /// Checkout a read-only pooled SQLite connection when WAL mode is enabled
    /// and the database exists on disk.
    ///
    /// # Errors
    /// Returns a diagnostic if WAL mode is disabled, the DB does not exist,
    /// or opening the connection fails.
    pub fn checkout_read_only(&self) -> Result<PooledReadConnection, String> {
        if !self.is_wal_mode {
            return Err("read-only pool requires WAL mode".to_owned());
        }
        self.read_pool.checkout()
    }

    /// Read persisted API tokens via the read-only WAL pool when available.
    #[must_use]
    pub fn list_api_tokens_read_only(
        &self,
    ) -> Option<Vec<kiln_fleet_core::tokens::ApiTokenRecord>> {
        if !self.is_wal_mode || !self.database.exists() {
            return None;
        }
        self.read_pool.list_api_tokens().ok()
    }

    /// Read current fleet `head_rv` via the read-only WAL pool when available.
    #[must_use]
    pub fn fleet_head_rv_read_only(&self) -> Option<u64> {
        if !self.is_wal_mode || !self.database.exists() {
            return None;
        }
        self.read_pool.fleet_head_rv().ok().flatten()
    }

    /// Whether fresh SQLite connections open in WAL mode.
    #[must_use]
    pub const fn wal_mode(&self) -> bool {
        self.is_wal_mode
    }

    fn open_fresh(&self) -> Result<kiln_implementer::Implementer, String> {
        if self.is_wal_mode {
            kiln_implementer::Implementer::open_wal(&self.database, self.enrollment.clone())
        } else {
            kiln_implementer::Implementer::open(&self.database, self.enrollment.clone())
        }
    }

    /// Checkout a pooled [`kiln_implementer::Implementer`] and load only the holder seeds of `roles`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    // r[impl kiln.storage.wal_writer]
    pub fn open_pooled(
        &self,
        roles: &std::collections::BTreeSet<kiln_impl_core::grant::GrantRole>,
    ) -> Result<PooledImplementer, String> {
        let checked_out_generation = self.generation.load(Ordering::Acquire);
        let mut implementer = match self.pool.lock().ok().and_then(|mut guard| guard.pop()) {
            Some(pooled) => kiln_implementer::Implementer::from_pooled(
                pooled,
                &self.database,
                self.enrollment.clone(),
            ),
            None => self.open_fresh()?,
        };
        if !roles.is_empty() {
            implementer.select_authority(&self.authority, roles)?;
        }
        Ok(PooledImplementer::new(
            implementer,
            std::sync::Arc::clone(&self.pool),
            std::sync::Arc::clone(&self.generation),
            checked_out_generation,
        ))
    }

    /// Open one unpooled connection that loads the holder seeds of `roles` and no other.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    // r[impl kiln.storage.wal_writer]
    pub fn open(
        &self,
        roles: &std::collections::BTreeSet<kiln_impl_core::grant::GrantRole>,
    ) -> Result<kiln_implementer::Implementer, String> {
        let mut implementer = self.open_fresh()?;
        if !roles.is_empty() {
            implementer.select_authority(&self.authority, roles)?;
        }
        Ok(implementer)
    }

    /// Open a consistent point-in-time read-only snapshot of the database.
    ///
    /// # Errors
    /// Returns the store diagnostic when the database is missing or snapshot creation fails.
    // r[impl kiln.storage.read_only_snapshot]
    pub fn open_read_only_snapshot(&self) -> Result<kiln_implementer::Implementer, String> {
        kiln_implementer::Implementer::open_read_only_snapshot(
            &self.database,
            self.enrollment.clone(),
        )
    }

    /// Open one pooled connection for the fleet API route `route` (`METHOD /v1/...`).
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn open_route(&self, route: &str) -> Result<PooledImplementer, String> {
        self.open_pooled(&kiln_impl_core::authority::entry_point_roles(
            kiln_impl_core::authority::ENTRY_POINTS,
            kiln_impl_core::authority::FLEET_API,
            route,
        ))
    }

    /// Number of warm SQLite connections currently parked in the pool.
    #[must_use]
    pub fn pooled_count(&self) -> u64 {
        self.pool.lock().map_or(0, |guard| {
            guard.iter().fold(0_u64, |acc, _| acc.saturating_add(1))
        })
    }

    /// Open the dispatch thread's connection loading the coordinator seed only.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn open_coordinator(&self) -> Result<kiln_implementer::Implementer, String> {
        self.open(&std::collections::BTreeSet::from([
            kiln_impl_core::grant::GrantRole::Coding,
        ]))
    }
}

/// Produce a consistent, compacted SQLite snapshot image of `db_path` via
/// `VACUUM INTO` to a sibling temp file, bounded to `max_bytes`.
pub(crate) fn snapshot_sqlite_file(
    db_path: &std::path::Path,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let parent = match db_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => std::path::Path::new("."),
    };
    let leaf = db_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fleet.sqlite");
    let seq = SNAPSHOT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{leaf}.vacuum.{}.{seq}.tmp", std::process::id()));
    remove_best_effort(&tmp_path);
    let tmp_str = tmp_path
        .to_str()
        .ok_or_else(|| format!("snapshot temp path {} is not UTF-8", tmp_path.display()))?;
    let conn = rusqlite::Connection::open(db_path).map_err(|err| {
        format!(
            "cannot open sqlite {} for snapshot: {err}",
            db_path.display()
        )
    })?;
    conn.busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
        .map_err(|err| format!("cannot set snapshot busy_timeout: {err}"))?;
    let vacuum_res = conn.execute("VACUUM INTO ?1", [tmp_str]);
    drop(conn);
    if let Err(err) = vacuum_res {
        remove_best_effort(&tmp_path);
        return Err(format!("sqlite VACUUM INTO failed: {err}"));
    }
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let read_res = crate::config::read_bounded(&tmp_path, max_u64);
    remove_best_effort(&tmp_path);
    read_res
}

/// Write `bytes` to a sibling temp file, `sync_all()`, and verify it with
/// `PRAGMA quick_check` before the caller atomically renames it over `db_path`.
pub(crate) fn stage_verified_sqlite_snapshot(
    db_path: &std::path::Path,
    bytes: &[u8],
    max_bytes: usize,
) -> Result<std::path::PathBuf, String> {
    if bytes.len() > max_bytes {
        return Err(format!(
            "sqlite snapshot {} bytes exceeds {max_bytes}-byte bound",
            bytes.len()
        ));
    }
    if bytes.get(..SQLITE_HEADER_MAGIC.len()) != Some(SQLITE_HEADER_MAGIC.as_slice()) {
        return Err("sqlite snapshot payload is missing the SQLite 3 header".to_owned());
    }
    let parent = match db_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => std::path::Path::new("."),
    };
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create database dir {}: {err}", parent.display()))?;
    let leaf = db_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fleet.sqlite");
    let seq = SNAPSHOT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{leaf}.install.{}.{seq}.tmp", std::process::id()));
    remove_best_effort(&tmp_path);
    let write_res = (|| -> Result<(), String> {
        let mut file = std::fs::File::create(&tmp_path)
            .map_err(|err| format!("create {}: {err}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|err| format!("write {}: {err}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|err| format!("sync {}: {err}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        remove_best_effort(&tmp_path);
        return Err(err);
    }
    let check_res = (|| -> Result<(), String> {
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(&tmp_path, flags)
            .map_err(|err| format!("open staged snapshot sqlite: {err}"))?;
        let verdict: String = conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(|err| format!("staged snapshot quick_check failed: {err}"))?;
        if verdict != "ok" {
            return Err(format!("staged snapshot failed quick_check: {verdict}"));
        }
        Ok(())
    })();
    if let Err(err) = check_res {
        remove_best_effort(&tmp_path);
        return Err(err);
    }
    Ok(tmp_path)
}

/// Copy a verified staged SQLite snapshot file into a live destination
/// connection using SQLite's WAL-safe Online Backup API, asserting matching
/// `PRAGMA page_size` first.
pub(crate) fn backup_staged_sqlite_into_conn(
    staged_path: &std::path::Path,
    dst_conn: &mut rusqlite::Connection,
) -> Result<(), String> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let src_conn = rusqlite::Connection::open_with_flags(staged_path, flags)
        .map_err(|err| format!("open staged snapshot sqlite for backup: {err}"))?;
    let src_page_size: i64 = src_conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .map_err(|err| format!("read staged snapshot page_size: {err}"))?;
    let dst_page_size: i64 = dst_conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .map_err(|err| format!("read destination sqlite page_size: {err}"))?;
    if src_page_size != dst_page_size {
        return Err(format!(
            "sqlite snapshot page_size mismatch: source={src_page_size}, destination={dst_page_size}"
        ));
    }
    let backup = rusqlite::backup::Backup::new(&src_conn, dst_conn)
        .map_err(|err| format!("initialize sqlite online backup: {err}"))?;
    backup
        .run_to_completion(100, std::time::Duration::from_millis(5), None)
        .map_err(|err| format!("sqlite online backup failed: {err}"))?;
    drop(backup);
    drop(src_conn);
    Ok(())
}

/// Stage, verify, and install a SQLite snapshot into `db_path` via the
/// WAL-safe SQLite Online Backup API without unlinking live files or sidecars.
pub(crate) fn install_sqlite_file_via_backup(
    db_path: &std::path::Path,
    bytes: &[u8],
    max_bytes: usize,
    is_wal_mode: bool,
) -> Result<(), String> {
    let tmp_path = stage_verified_sqlite_snapshot(db_path, bytes, max_bytes)?;
    let install_res = (|| -> Result<(), String> {
        let mut dst_conn = rusqlite::Connection::open(db_path).map_err(|err| {
            format!(
                "cannot open sqlite {} for online backup install: {err}",
                db_path.display()
            )
        })?;
        dst_conn
            .busy_timeout(std::time::Duration::from_millis(READ_ONLY_BUSY_TIMEOUT_MS))
            .map_err(|err| format!("cannot set backup destination busy_timeout: {err}"))?;
        if is_wal_mode {
            dst_conn
                .execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
                .map_err(|err| format!("cannot configure destination WAL mode: {err}"))?;
        }
        backup_staged_sqlite_into_conn(&tmp_path, &mut dst_conn)?;
        if is_wal_mode
            && dst_conn
                .execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
                .is_err()
        {
            // Best-effort passive WAL checkpoint after backup.
        }
        Ok(())
    })();
    remove_best_effort(&tmp_path);
    install_res
}

fn ensure_raft_cursor_schema(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS raft_applied_cursor (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            applied_index INTEGER NOT NULL,
            applied_fencing_token INTEGER NOT NULL,
            pending_index INTEGER,
            pending_fencing_token INTEGER,
            pending_state_sig TEXT
        );",
    )
    .map_err(|err| format!("cannot ensure raft_applied_cursor table: {err}"))?;
    let has_pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('raft_applied_cursor') WHERE name = 'pending_index'",
            [],
            |row| row.get(0),
        )
        .map_err(|err| format!("cannot inspect raft_applied_cursor schema: {err}"))?;
    if has_pending == 0 {
        conn.execute_batch(
            "ALTER TABLE raft_applied_cursor ADD COLUMN pending_index INTEGER;
             ALTER TABLE raft_applied_cursor ADD COLUMN pending_fencing_token INTEGER;
             ALTER TABLE raft_applied_cursor ADD COLUMN pending_state_sig TEXT;",
        )
        .map_err(|err| format!("cannot migrate raft_applied_cursor schema: {err}"))?;
    }
    Ok(())
}

/// Deterministic lightweight signature over all SQLite application tables
/// mutated by replicated Raft entries, used to detect whether a crashed apply
/// already committed before `raft_applied_cursor` finalized.
fn compute_sqlite_state_signature(conn: &rusqlite::Connection) -> Result<String, String> {
    let table_exists = |name: &str| -> Result<bool, String> {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |row| row.get(0),
            )
            .map_err(|err| format!("sqlite_master check {name}: {err}"))?;
        Ok(count > 0)
    };
    let mut parts = Vec::with_capacity(6);
    if table_exists("fleet_meta")? {
        let mut stmt = conn
            .prepare("SELECT meta_key, meta_value FROM fleet_meta ORDER BY meta_key ASC")
            .map_err(|err| format!("prepare fleet_meta sig: {err}"))?;
        let mut rows = stmt
            .query([])
            .map_err(|err| format!("query fleet_meta sig: {err}"))?;
        let mut meta_acc = String::new();
        while let Some(row) = rows
            .next()
            .map_err(|err| format!("row fleet_meta sig: {err}"))?
        {
            let k: String = row.get(0).map_err(|err| err.to_string())?;
            let v: String = row.get(1).map_err(|err| err.to_string())?;
            meta_acc.push_str(&k);
            meta_acc.push('=');
            meta_acc.push_str(&v);
            meta_acc.push(';');
        }
        parts.push(meta_acc);
    }
    if table_exists("implementation_state")? {
        let (cnt, sum_ver, sum_len): (i64, i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(version), 0), COALESCE(SUM(LENGTH(bytes)), 0) FROM implementation_state",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|err| format!("query implementation_state sig: {err}"))?;
        parts.push(format!("impl:{cnt}:{sum_ver}:{sum_len}"));
    }
    if table_exists("fleet_api_tokens")? {
        let (cnt, sum_rev): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(COALESCE(revoked_at_ms, 0)), 0) FROM fleet_api_tokens",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| format!("query fleet_api_tokens sig: {err}"))?;
        parts.push(format!("tok:{cnt}:{sum_rev}"));
    }
    if table_exists("fleet_pr_approvals")? {
        let (cnt, sum_dec): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(COALESCE(decided_ms, 0)), 0) FROM fleet_pr_approvals",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| format!("query fleet_pr_approvals sig: {err}"))?;
        parts.push(format!("apr:{cnt}:{sum_dec}"));
    }
    if table_exists("fleet_remediation_attempts")? {
        let (cnt, sum_active): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(active), 0) FROM fleet_remediation_attempts",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| format!("query fleet_remediation_attempts sig: {err}"))?;
        parts.push(format!("rem:{cnt}:{sum_active}"));
    }
    Ok(blake3::hash(parts.join("|").as_bytes())
        .to_hex()
        .to_string())
}

fn remove_best_effort(path: &std::path::Path) {
    if std::fs::remove_file(path).is_err() {
        // Best-effort cleanup of temp or SQLite sidecar files.
    }
}
