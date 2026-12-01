//! The durable implementation store and its error classes.
//!
//! `Implementer` holds a non-`Send` mirror observer slot, so it cannot be
//! shared behind a mutex across threads. Each API connection and the
//! dispatch thread open their own connection to the same SQLite database;
//! every store method runs in one immediate transaction, so SQLite
//! serializes them exactly as a shared mutex would, and no connection is held
//! across a child process.

use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kiln_fleet_core::tokens::{ApiTokenRecord, TokenRole};
use kiln_impl_core::Enrollment;
use kiln_impl_core::authority::{ENTRY_POINTS, FLEET_API, entry_point_roles};
use kiln_impl_core::grant::GrantRole;
use kiln_implementer::authority_config::ImplementationAuthorityConfig;
use kiln_implementer::{Implementer, PooledConnection};
use rusqlite::{Connection, OpenFlags};

use crate::config::read_bounded;

/// Largest enrollment document read.
pub const MAX_ENROLLMENT_BYTES: u64 = 256 * 1_024;
/// Bounded number of already-initialized SQLite connections kept warm per `Store`.
pub const MAX_POOLED_CONNECTIONS: usize = 8;
/// Bounded number of read-only WAL SQLite connections kept warm in [`ReadOnlyStorePool`].
pub const MAX_READ_ONLY_POOLED_CONNECTIONS: usize = 4;
/// Busy timeout applied to pooled read-only SQLite connections (milliseconds).
pub const READ_ONLY_BUSY_TIMEOUT_MS: u64 = 5_000;

/// RAII checkout of one read-only SQLite connection from [`ReadOnlyStorePool`].
#[derive(Debug)]
pub struct PooledReadConnection {
    conn: Option<Connection>,
    pool: Arc<Mutex<Vec<Connection>>>,
    max_size: usize,
}

impl Deref for PooledReadConnection {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn
            .as_ref()
            .unwrap_or_else(|| unreachable!("PooledReadConnection always holds conn until Drop"))
    }
}

impl Drop for PooledReadConnection {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && let Ok(mut pool) = self.pool.lock()
            && pool.len() < self.max_size
        {
            pool.push(conn);
        }
    }
}

/// Bounded pool of read-only SQLite connections (`SQLITE_OPEN_READ_ONLY |
/// SQLITE_OPEN_NO_MUTEX` + `PRAGMA query_only = ON; PRAGMA busy_timeout = 5000;`)
/// so read-only fleet queries (`whoami` token lookup, `head_rv` ETag checks)
/// bypass the serialized writer and schema setup when the WAL database exists.
#[derive(Clone, Debug)]
pub struct ReadOnlyStorePool {
    database: PathBuf,
    max_size: usize,
    conns: Arc<Mutex<Vec<Connection>>>,
}

impl ReadOnlyStorePool {
    /// Create a bounded read-only pool targeting `database`.
    #[must_use]
    pub fn new(database: PathBuf, max_size: usize) -> Self {
        Self {
            database,
            max_size: max_size.max(1),
            conns: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Checkout a warm read-only connection, or open a new read-only connection
    /// configured with `PRAGMA query_only = ON` and `PRAGMA busy_timeout = 5000`.
    ///
    /// # Errors
    /// Returns a diagnostic if the database file does not exist or cannot be
    /// opened read-only.
    pub fn checkout(&self) -> Result<PooledReadConnection, String> {
        if let Some(conn) = self.conns.lock().ok().and_then(|mut guard| guard.pop()) {
            return Ok(PooledReadConnection {
                conn: Some(conn),
                pool: Arc::clone(&self.conns),
                max_size: self.max_size,
            });
        }
        if !self.database.exists() {
            return Err(format!(
                "read-only database `{}` does not exist",
                self.database.display()
            ));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.database, flags)
            .map_err(|error| format!("cannot open read-only sqlite connection: {error}"))?;
        conn.execute_batch(&format!(
            "PRAGMA query_only = ON; PRAGMA busy_timeout = {READ_ONLY_BUSY_TIMEOUT_MS};"
        ))
        .map_err(|error| format!("cannot configure read-only sqlite pragmas: {error}"))?;
        Ok(PooledReadConnection {
            conn: Some(conn),
            pool: Arc::clone(&self.conns),
            max_size: self.max_size,
        })
    }

    /// Number of warm read-only connections currently parked in the pool.
    #[must_use]
    pub fn pooled_count(&self) -> usize {
        self.conns.lock().map_or(0, |guard| guard.len())
    }

    /// Fast read-only query of `fleet_api_tokens` without writer contention.
    ///
    /// # Errors
    /// Returns a diagnostic if the database or table is unavailable or malformed.
    pub fn list_api_tokens(&self) -> Result<Vec<ApiTokenRecord>, String> {
        let conn = self.checkout()?;
        let mut stmt = conn
            .prepare(
                "SELECT token_id, label, owner, role, allowed_repos_json, digest_blake3,
                        created_ms, expires_ms, revoked_at_ms
                 FROM fleet_api_tokens
                 ORDER BY created_ms ASC, token_id ASC",
            )
            .map_err(|error| format!("read-only api token query failed: {error}"))?;
        let mut rows = stmt
            .query([])
            .map_err(|error| format!("read-only api token query failed: {error}"))?;
        let mut records = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| format!("read-only api token scan failed: {error}"))?
        {
            let token_id: String = row.get(0).map_err(|e| e.to_string())?;
            let label: String = row.get(1).map_err(|e| e.to_string())?;
            let owner: String = row.get(2).map_err(|e| e.to_string())?;
            let role_raw: String = row.get(3).map_err(|e| e.to_string())?;
            let allowed_repos_json: String = row.get(4).map_err(|e| e.to_string())?;
            let digest_blake3: String = row.get(5).map_err(|e| e.to_string())?;
            let created_ms_raw: i64 = row.get(6).map_err(|e| e.to_string())?;
            let expires_ms_raw: i64 = row.get(7).map_err(|e| e.to_string())?;
            let revoked_at_ms_raw: Option<i64> = row.get(8).map_err(|e| e.to_string())?;
            let role = match role_raw.as_str() {
                "admin" => TokenRole::Admin,
                "repo_writer" => TokenRole::RepoWriter,
                "pr_author" => TokenRole::PrAuthor,
                "read_only" => TokenRole::ReadOnly,
                other => return Err(format!("unknown token role `{other}`")),
            };
            let allowed_repos: Vec<String> = serde_json::from_str(&allowed_repos_json)
                .map_err(|error| format!("invalid allowed_repos_json: {error}"))?;
            let created_ms = u64::try_from(created_ms_raw)
                .map_err(|_| "negative token created_ms".to_owned())?;
            let expires_ms = u64::try_from(expires_ms_raw)
                .map_err(|_| "negative token expires_ms".to_owned())?;
            let revoked_at_ms = revoked_at_ms_raw
                .map(|v| u64::try_from(v).map_err(|_| "negative token revoked_at_ms".to_owned()))
                .transpose()?;
            records.push(ApiTokenRecord {
                token_id,
                label,
                owner,
                role,
                allowed_repos,
                digest_blake3,
                created_ms,
                expires_ms,
                revoked_at_ms,
            });
        }
        Ok(records)
    }

    /// Fast read-only query of the current monotonic fleet `head_rv`.
    ///
    /// Returns `Ok(None)` when the watch log / meta tables have not yet been populated.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or querying the read-only connection fails.
    pub fn fleet_head_rv(&self) -> Result<Option<u64>, String> {
        let conn = self.checkout()?;
        let has_watch_log: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_watch_log'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("read-only sqlite_master query failed: {error}"))?;
        if has_watch_log > 0 {
            let max_rv: Option<i64> = conn
                .query_row("SELECT MAX(rv) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(|error| format!("read-only fleet_watch_log query failed: {error}"))?;
            if let Some(rv) = max_rv {
                return u64::try_from(rv)
                    .map(Some)
                    .map_err(|_| "negative fleet_watch_log rv".to_owned());
            }
        }
        let has_meta: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_meta'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("read-only sqlite_master query failed: {error}"))?;
        if has_meta > 0 {
            let meta_val: Option<String> = match conn.query_row(
                "SELECT value FROM fleet_meta WHERE key = 'head_rv'",
                [],
                |row| row.get(0),
            ) {
                Ok(v) => Some(v),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(error) => {
                    return Err(format!("read-only fleet_meta query failed: {error}"));
                }
            };
            if let Some(raw) = meta_val {
                let parsed = raw
                    .parse::<u64>()
                    .map_err(|error| format!("invalid fleet_meta head_rv `{raw}`: {error}"))?;
                return Ok(Some(parsed));
            }
        }
        Ok(None)
    }
}

/// RAII wrapper around an [`Implementer`] that returns its initialized SQLite
/// connection to [`Store`]'s bounded pool on drop (eliminating per-request
/// `Connection::open` + schema setup overhead).
#[derive(Debug)]
pub struct PooledImplementer {
    inner: Option<Implementer>,
    pool: Arc<Mutex<Vec<PooledConnection>>>,
}

impl Deref for PooledImplementer {
    type Target = Implementer;

    fn deref(&self) -> &Self::Target {
        self.inner
            .as_ref()
            .unwrap_or_else(|| unreachable!("PooledImplementer always holds inner until Drop"))
    }
}

impl DerefMut for PooledImplementer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.inner
            .as_mut()
            .unwrap_or_else(|| unreachable!("PooledImplementer always holds inner until Drop"))
    }
}

impl Drop for PooledImplementer {
    fn drop(&mut self) {
        if let Some(implementer) = self.inner.take()
            && let Ok(mut pool) = self.pool.lock()
            && pool.len() < MAX_POOLED_CONNECTIONS
        {
            pool.push(implementer.into_pooled());
        }
    }
}

/// How to open the store.
#[derive(Clone, Debug)]
pub struct Store {
    pub database: PathBuf,
    pub enrollment: Enrollment,
    /// Authority profile selected for protected effects.
    pub authority: ImplementationAuthorityConfig,
    wal_mode: bool,
    pool: Arc<Mutex<Vec<PooledConnection>>>,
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
        database: &Path,
        enrollment: &Path,
        authority_operator: Option<&str>,
        authority_config: Option<&Path>,
    ) -> Result<Self, String> {
        let bytes = read_bounded(enrollment, MAX_ENROLLMENT_BYTES)?;
        let enrollment: Enrollment = serde_json::from_slice(&bytes)
            .map_err(|error| format!("enrollment is malformed: {error}"))?;
        let db_path = database.to_path_buf();
        Ok(Self {
            read_pool: ReadOnlyStorePool::new(db_path.clone(), MAX_READ_ONLY_POOLED_CONNECTIONS),
            database: db_path,
            enrollment,
            authority: ImplementationAuthorityConfig::resolve(
                authority_operator,
                authority_config,
            )?,
            wal_mode: false,
            pool: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Configure whether fresh SQLite connections open in WAL mode
    /// ([`Implementer::open_wal`]) or rollback-journal mode ([`Implementer::open`]).
    ///
    /// Changing the mode creates a fresh warm pool so pooled connections always
    /// match the configured journal mode.
    #[must_use]
    pub fn with_wal(mut self, enabled: bool) -> Self {
        if self.wal_mode != enabled {
            self.wal_mode = enabled;
            self.pool = Arc::new(Mutex::new(Vec::new()));
            self.read_pool =
                ReadOnlyStorePool::new(self.database.clone(), MAX_READ_ONLY_POOLED_CONNECTIONS);
        }
        self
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
        if !self.wal_mode {
            return Err("read-only pool requires WAL mode".to_owned());
        }
        self.read_pool.checkout()
    }

    /// Read persisted API tokens via the read-only WAL pool when available.
    #[must_use]
    pub fn list_api_tokens_read_only(&self) -> Option<Vec<ApiTokenRecord>> {
        if !self.wal_mode || !self.database.exists() {
            return None;
        }
        self.read_pool.list_api_tokens().ok()
    }

    /// Read current fleet `head_rv` via the read-only WAL pool when available.
    #[must_use]
    pub fn fleet_head_rv_read_only(&self) -> Option<u64> {
        if !self.wal_mode || !self.database.exists() {
            return None;
        }
        self.read_pool.fleet_head_rv().ok().flatten()
    }

    /// Whether fresh SQLite connections open in WAL mode.
    #[must_use]
    pub const fn wal_mode(&self) -> bool {
        self.wal_mode
    }

    fn open_fresh(&self) -> Result<Implementer, String> {
        if self.wal_mode {
            Implementer::open_wal(&self.database, self.enrollment.clone())
        } else {
            Implementer::open(&self.database, self.enrollment.clone())
        }
    }

    /// Checkout a pooled [`Implementer`] (reusing a warm SQLite connection when
    /// available) and load only the holder seeds of `roles`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    // r[impl kiln.storage.wal_writer]
    pub fn open_pooled(&self, roles: &BTreeSet<GrantRole>) -> Result<PooledImplementer, String> {
        let mut implementer = match self.pool.lock().ok().and_then(|mut guard| guard.pop()) {
            Some(pooled) => {
                Implementer::from_pooled(pooled, &self.database, self.enrollment.clone())
            }
            None => self.open_fresh()?,
        };
        if !roles.is_empty() {
            implementer.select_authority(&self.authority, roles)?;
        }
        Ok(PooledImplementer {
            inner: Some(implementer),
            pool: Arc::clone(&self.pool),
        })
    }

    /// Open one unpooled connection that loads the holder seeds of `roles` and no
    /// other.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    // r[impl kiln.storage.wal_writer]
    pub fn open(&self, roles: &BTreeSet<GrantRole>) -> Result<Implementer, String> {
        let mut implementer = self.open_fresh()?;
        if !roles.is_empty() {
            implementer.select_authority(&self.authority, roles)?;
        }
        Ok(implementer)
    }

    /// Open a consistent point-in-time read-only snapshot of the database
    /// (supporting both WAL-mode and rollback-journal databases without mutating
    /// or creating sidecar files).
    ///
    /// # Errors
    /// Returns the store diagnostic when the database is missing or snapshot
    /// creation fails.
    // r[impl kiln.storage.read_only_snapshot]
    pub fn open_read_only_snapshot(&self) -> Result<Implementer, String> {
        Implementer::open_read_only_snapshot(&self.database, self.enrollment.clone())
    }

    /// Open one pooled connection for the fleet API route `route` (`METHOD /v1/...`),
    /// loading the holder seeds of the operations its reviewed row checks.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn open_route(&self, route: &str) -> Result<PooledImplementer, String> {
        self.open_pooled(&entry_point_roles(ENTRY_POINTS, FLEET_API, route))
    }

    /// Number of warm SQLite connections currently parked in the pool.
    #[must_use]
    pub fn pooled_count(&self) -> usize {
        self.pool.lock().map_or(0, |guard| guard.len())
    }

    /// Open the dispatch thread's connection: the fleet tick claims,
    /// reserves, places and cancels, so it loads the coordinator seed only.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn open_coordinator(&self) -> Result<Implementer, String> {
        self.open(&BTreeSet::from([GrantRole::Coding]))
    }
}

/// How the API reports one store refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    Invalid,
    Forbidden,
    NotFound,
    Conflict,
    Internal,
}

impl ErrorClass {
    #[must_use]
    pub const fn status(self) -> u16 {
        match self {
            Self::Invalid => 400,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict => 409,
            Self::Internal => 500,
        }
    }
}

const NOT_FOUND: &[&str] = &[
    "fleet_claim_unknown",
    "fleet_session_unknown",
    "fleet_decision_unknown",
    "fleet_swarm_unknown",
    "fleet_swarm_member_unknown",
    "implementation_attempt_missing",
    "fleet_attempt_unknown",
    "fleet_placement_unknown",
];
const CONFLICT: &[&str] = &[
    "fleet_claim_stale",
    "fleet_claim_limit",
    "fleet_decision_answered",
    "fleet_decision_closed",
    "fleet_decision_open",
    "fleet_decision_session",
    "fleet_session_transition",
    "fleet_session_bind",
    "fleet_session_limit",
    "fleet_swarm_concurrency",
    "fleet_swarm_budget",
    "fleet_swarm_scope_conflict",
    "fleet_swarm_claim_conflict",
    "fleet_swarm_member_exists",
    "fleet_swarm_member_ended",
    "fleet_swarm_phase",
    "fleet_swarm_failover_state",
    "fleet_swarm_failover_claim_host",
    "fleet_swarm_limit",
    "implementation_fence_stale",
    "implementation_attempt_phase",
    "implementation_frozen_work_stale",
    "implementation_candidate_handoff",
    "fleet_handoff_session",
    "fleet_placement_stale",
    "fleet_placement_source",
    "fleet_placement_dependencies",
    "fleet_placement_overlap",
    "fleet_placement_unavailable",
    "fleet_placement_changed",
    "fleet_drift_generation_stale",
    "fleet_resource_version_conflict",
    "fleet_disruption_budget_exceeded",
    "fleet_machine_degraded",
    "fleet_finalizer_phase",
    "fleet_finalizer_not_pending",
];
const FORBIDDEN: [&str; 8] = [
    "fleet_decision_operator",
    "fleet_operator_required",
    "fleet_swarm_scope_widening",
    "fleet_swarm_verifier_scope",
    "fleet_swarm_verifier_only",
    "fleet_swarm_coordinator_only",
    "fleet_swarm_post_kind",
    "fleet_swarm_host_mismatch",
];

/// The diagnostic code of a `"code: message"` store error, if it has one.
#[must_use]
pub fn error_code(error: &str) -> Option<&str> {
    let (code, _) = error.split_once(": ")?;
    (!code.is_empty()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_'))
    .then_some(code)
}

/// Classify one store error: unknown identities are 404, stale or
/// conflicting state 409, other diagnostics 400, and errors without a
/// diagnostic code (SQLite, I/O) 500.
#[must_use]
pub fn classify(error: &str) -> ErrorClass {
    match error_code(error) {
        Some(code) if NOT_FOUND.contains(&code) => ErrorClass::NotFound,
        Some(code) if CONFLICT.contains(&code) => ErrorClass::Conflict,
        Some(code) if FORBIDDEN.contains(&code) => ErrorClass::Forbidden,
        Some(code) if code.starts_with("fleet_") || code.starts_with("implementation_") => {
            ErrorClass::Invalid
        }
        _ => ErrorClass::Internal,
    }
}

#[cfg(test)]
mod tests {
    use kiln_fleet_core::scheduling::CordonState;

    use super::*;

    #[test]
    // r[verify kiln.fleet.api]
    fn store_errors_map_to_consistent_statuses() {
        for (error, status) in [
            ("fleet_claim_unknown: no such fleet claim", 404),
            ("fleet_claim_stale: stale fence", 409),
            ("fleet_decision_operator: only an operator", 403),
            ("fleet_scope_path: bad path", 400),
            ("implementation_fence_stale: attempt does not own", 409),
            ("implementation_dispatch_bounds: x", 400),
            ("database is locked", 500),
            ("Weird: text", 500),
        ] {
            assert_eq!(classify(error).status(), status, "{error}");
        }
    }

    #[test]
    // r[verify kiln.storage.wal_writer]
    // r[verify kiln.storage.read_only_snapshot]
    // r[verify kiln.storage.read_only_snapshot.refusal]
    fn wal_store_opens_wal_mode_pools_connections_and_snapshot_reads_cleanly() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
        let db = dir.path().join("fleet-wal.sqlite");
        let enrollment_path = dir.path().join("enrollment.json");
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let encoded =
            serde_json::to_vec(&enrollment).unwrap_or_else(|error| unreachable!("{error}"));
        std::fs::write(&enrollment_path, encoded).unwrap_or_else(|error| unreachable!("{error}"));

        let default_store = Store::load(&db, &enrollment_path, None, None)
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert!(!default_store.wal_mode());
        // Missing database is refused cleanly without creating a file.
        assert!(default_store.open_read_only_snapshot().is_err());
        assert!(!db.exists());

        let wal_store = default_store.with_wal(true);
        assert!(wal_store.wal_mode());
        assert_eq!(wal_store.pooled_count(), 0);

        let empty_roles = BTreeSet::new();
        {
            let mut writer = wal_store
                .open_pooled(&empty_roles)
                .unwrap_or_else(|error| unreachable!("{error}"));
            let _ = writer
                .fleet_cordon_machine(
                    "aspen3",
                    "wal pool verification".to_owned(),
                    60_000,
                    None,
                    "operator",
                    true,
                    1_000,
                )
                .unwrap_or_else(|error| unreachable!("{error}"));

            // In-place open_read_only refuses WAL databases to avoid sidecar mutation.
            let refused = Implementer::open_read_only(&db, wal_store.enrollment.clone());
            assert!(
                refused
                    .as_ref()
                    .err()
                    .is_some_and(|message| message.contains("WAL")),
                "expected WAL refusal, got {refused:?}"
            );

            // Snapshot observer reads the committed WAL state while writer stays active.
            let mut snapshot = wal_store
                .open_read_only_snapshot()
                .unwrap_or_else(|error| unreachable!("{error}"));
            let state = snapshot
                .fleet_state()
                .unwrap_or_else(|error| unreachable!("{error}"));
            assert!(matches!(
                state.machine_cordons.get("aspen3"),
                Some(CordonState::Cordoned { .. })
            ));
            let head_rv = snapshot
                .fleet_head_rv()
                .unwrap_or_else(|error| unreachable!("{error}"));
            assert!(head_rv >= 1);
        }

        // Dropping the pooled WAL writer returns its connection to the pool.
        assert_eq!(wal_store.pooled_count(), 1);
        {
            let mut reused = wal_store
                .open_pooled(&empty_roles)
                .unwrap_or_else(|error| unreachable!("{error}"));
            assert_eq!(wal_store.pooled_count(), 0);
            let state = reused
                .fleet_state()
                .unwrap_or_else(|error| unreachable!("{error}"));
            assert!(matches!(
                state.machine_cordons.get("aspen3"),
                Some(CordonState::Cordoned { .. })
            ));
        }
        assert_eq!(wal_store.pooled_count(), 1);

        // Switching journal mode resets the warm connection pool.
        let rollback_store = wal_store.with_wal(false);
        assert!(!rollback_store.wal_mode());
        assert_eq!(rollback_store.pooled_count(), 0);
    }

    #[test]
    fn read_only_store_pool_reuses_connections_reads_wal_and_refuses_writes() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
        let db = dir.path().join("fleet-ro-pool.sqlite");
        let enrollment_path = dir.path().join("enrollment.json");
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let encoded =
            serde_json::to_vec(&enrollment).unwrap_or_else(|error| unreachable!("{error}"));
        std::fs::write(&enrollment_path, encoded).unwrap_or_else(|error| unreachable!("{error}"));

        let wal_store = Store::load(&db, &enrollment_path, None, None)
            .unwrap_or_else(|error| unreachable!("{error}"))
            .with_wal(true);

        // Before DB exists, read-only checkout is cleanly refused without creating a file.
        assert!(wal_store.checkout_read_only().is_err());
        assert!(!db.exists());

        // Initialize WAL DB and commit a fleet mutation so head_rv >= 1.
        {
            let mut writer = wal_store
                .open_pooled(&BTreeSet::new())
                .unwrap_or_else(|error| unreachable!("{error}"));
            let _ = writer
                .fleet_cordon_machine(
                    "aspen3",
                    "ro pool test".to_owned(),
                    60_000,
                    None,
                    "operator",
                    true,
                    1_000,
                )
                .unwrap_or_else(|error| unreachable!("{error}"));
        }

        assert_eq!(wal_store.read_pool().pooled_count(), 0);
        {
            let conn = wal_store
                .checkout_read_only()
                .unwrap_or_else(|error| unreachable!("{error}"));
            // PRAGMA query_only = ON refuses any write attempt.
            let write_attempt = conn.execute("CREATE TABLE should_fail (id INTEGER)", []);
            assert!(
                write_attempt.is_err(),
                "read-only connection must refuse writes"
            );
        }
        // Dropping PooledReadConnection returns it to the pool.
        assert_eq!(wal_store.read_pool().pooled_count(), 1);
        assert!(
            wal_store
                .fleet_head_rv_read_only()
                .is_some_and(|rv| rv >= 1)
        );
        assert_eq!(wal_store.list_api_tokens_read_only(), Some(Vec::new()));
        assert_eq!(wal_store.read_pool().pooled_count(), 1);
    }
}
