use std::sync::atomic::{AtomicU64, Ordering};

const MAX_API_TOKENS_SCAN: usize = 4_096;

/// RAII checkout of one read-only SQLite connection from [`ReadOnlyStorePool`].
#[derive(Debug)]
pub struct PooledReadConnection {
    conn: Option<rusqlite::Connection>,
    pool: std::sync::Arc<std::sync::Mutex<Vec<rusqlite::Connection>>>,
    generation: std::sync::Arc<AtomicU64>,
    checked_out_generation: u64,
    max_size: usize,
}

impl PooledReadConnection {
    /// Returns the checked-out read-only SQLite connection.
    ///
    /// # Errors
    /// Returns a diagnostic if the connection has already been released.
    pub fn connection(&self) -> Result<&rusqlite::Connection, String> {
        self.conn
            .as_ref()
            .ok_or_else(|| "pooled read-only SQLite connection was already released".to_owned())
    }
}

impl Drop for PooledReadConnection {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && self.generation.load(Ordering::Acquire) == self.checked_out_generation
            && let Ok(mut pool) = self.pool.lock()
            && pool.len() < self.max_size
        {
            pool.push(conn);
        }
    }
}

/// Bounded pool of read-only SQLite connections.
#[derive(Clone, Debug)]
pub struct ReadOnlyStorePool {
    database: std::path::PathBuf,
    max_size: usize,
    conns: std::sync::Arc<std::sync::Mutex<Vec<rusqlite::Connection>>>,
    generation: std::sync::Arc<AtomicU64>,
}

impl ReadOnlyStorePool {
    /// Create a bounded read-only pool targeting `database`.
    #[must_use]
    pub fn new(database: std::path::PathBuf, max_size: impl core::convert::TryInto<u64>) -> Self {
        let clamped = max_size
            .try_into()
            .ok()
            .and_then(|value| usize::try_from(value).ok())
            .map_or(1, |value| value.max(1));
        Self {
            database,
            max_size: clamped,
            conns: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            generation: std::sync::Arc::new(AtomicU64::new(0)),
        }
    }

    /// Bump pool generation and drop all cached read-only connections (used
    /// when the underlying SQLite file is atomically replaced by a snapshot).
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.conns.lock() {
            guard.clear();
        }
    }

    /// Checkout a warm read-only connection, or open a new read-only connection.
    ///
    /// # Errors
    /// Returns a diagnostic if the database file does not exist or cannot be opened read-only.
    pub fn checkout(&self) -> Result<PooledReadConnection, String> {
        let checked_out_generation = self.generation.load(Ordering::Acquire);
        if let Some(conn) = self.conns.lock().ok().and_then(|mut guard| guard.pop()) {
            return Ok(PooledReadConnection {
                conn: Some(conn),
                pool: std::sync::Arc::clone(&self.conns),
                generation: std::sync::Arc::clone(&self.generation),
                checked_out_generation,
                max_size: self.max_size,
            });
        }
        if !self.database.exists() {
            return Err(format!(
                "read-only database `{}` does not exist",
                self.database.display()
            ));
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(&self.database, flags)
            .map_err(|error| format!("cannot open read-only sqlite connection: {error}"))?;
        conn.execute_batch(&format!(
            "PRAGMA query_only = ON; PRAGMA busy_timeout = {}; PRAGMA cache_size = {}; PRAGMA mmap_size = 0;",
            super::READ_ONLY_BUSY_TIMEOUT_MS,
            super::READ_ONLY_CACHE_SIZE_KIB,
        ))
        .map_err(|error| format!("cannot configure read-only sqlite pragmas: {error}"))?;
        Ok(PooledReadConnection {
            conn: Some(conn),
            pool: std::sync::Arc::clone(&self.conns),
            generation: std::sync::Arc::clone(&self.generation),
            checked_out_generation,
            max_size: self.max_size,
        })
    }

    /// Number of warm read-only connections currently parked in the pool.
    #[must_use]
    pub fn pooled_count(&self) -> u64 {
        self.conns.lock().map_or(0, |guard| {
            guard.iter().fold(0_u64, |acc, _| acc.saturating_add(1))
        })
    }

    /// Fast read-only query of `fleet_api_tokens` without writer contention.
    ///
    /// # Errors
    /// Returns a diagnostic if the database or table is unavailable or malformed.
    pub fn list_api_tokens(&self) -> Result<Vec<kiln_fleet_core::tokens::ApiTokenRecord>, String> {
        let pooled = self.checkout()?;
        let conn = pooled.connection()?;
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
        let mut records = Vec::with_capacity(16);
        while let Some(row) = rows
            .next()
            .map_err(|error| format!("read-only api token scan failed: {error}"))?
        {
            if records.len() >= MAX_API_TOKENS_SCAN {
                return Err("read-only api token scan exceeded configured bound".to_owned());
            }
            records.push(parse_api_token_row(row)?);
        }
        Ok(records)
    }

    /// Fast read-only query of the current monotonic fleet `head_rv`.
    ///
    /// # Errors
    /// Returns a diagnostic if opening or querying the read-only connection fails.
    pub fn fleet_head_rv(&self) -> Result<Option<u64>, String> {
        let pooled = self.checkout()?;
        let conn = pooled.connection()?;
        let watch_log_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_watch_log'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("read-only sqlite_master query failed: {error}"))?;
        if watch_log_tables > 0 {
            let max_rv: Option<i64> = conn
                .query_row("SELECT MAX(rv) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(|error| format!("read-only fleet_watch_log query failed: {error}"))?;
            if let Some(rv) = max_rv {
                return u64::try_from(rv)
                    .map(Some)
                    .map_err(|_| "negative fleet_watch_log rv".to_owned());
            }
        }
        let meta_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fleet_meta'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("read-only sqlite_master query failed: {error}"))?;
        if meta_tables > 0 {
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

fn parse_api_token_row(
    row: &rusqlite::Row<'_>,
) -> Result<kiln_fleet_core::tokens::ApiTokenRecord, String> {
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
        "admin" => kiln_fleet_core::tokens::TokenRole::Admin,
        "repo_writer" => kiln_fleet_core::tokens::TokenRole::RepoWriter,
        "pr_author" => kiln_fleet_core::tokens::TokenRole::PrAuthor,
        "read_only" => kiln_fleet_core::tokens::TokenRole::ReadOnly,
        other => return Err(format!("unknown token role `{other}`")),
    };
    let allowed_repos: Vec<String> = serde_json::from_str(&allowed_repos_json)
        .map_err(|error| format!("invalid allowed_repos_json: {error}"))?;
    let created_ms =
        u64::try_from(created_ms_raw).map_err(|_| "negative token created_ms".to_owned())?;
    let expires_ms =
        u64::try_from(expires_ms_raw).map_err(|_| "negative token expires_ms".to_owned())?;
    let revoked_at_ms = revoked_at_ms_raw
        .map(|v| u64::try_from(v).map_err(|_| "negative token revoked_at_ms".to_owned()))
        .transpose()?;
    Ok(kiln_fleet_core::tokens::ApiTokenRecord {
        token_id,
        label,
        owner,
        role,
        allowed_repos,
        digest_blake3,
        created_ms,
        expires_ms,
        revoked_at_ms,
    })
}

/// RAII wrapper around an [`kiln_implementer::Implementer`] that returns its
/// initialized SQLite connection to [`super::Store`]'s bounded pool on drop.
#[derive(Debug)]
pub struct PooledImplementer {
    inner: Option<kiln_implementer::Implementer>,
    pool: std::sync::Arc<std::sync::Mutex<Vec<kiln_implementer::PooledConnection>>>,
    generation: std::sync::Arc<AtomicU64>,
    checked_out_generation: u64,
}

impl PooledImplementer {
    pub(super) const fn new(
        inner: kiln_implementer::Implementer,
        pool: std::sync::Arc<std::sync::Mutex<Vec<kiln_implementer::PooledConnection>>>,
        generation: std::sync::Arc<AtomicU64>,
        checked_out_generation: u64,
    ) -> Self {
        Self {
            inner: Some(inner),
            pool,
            generation,
            checked_out_generation,
        }
    }

    /// Returns a shared reference to the checked-out [`kiln_implementer::Implementer`].
    ///
    /// # Errors
    /// Returns a diagnostic if the implementer has already been released.
    pub fn implementer(&self) -> Result<&kiln_implementer::Implementer, String> {
        self.inner
            .as_ref()
            .ok_or_else(|| "pooled implementer connection was already released".to_owned())
    }

    /// Returns a mutable reference to the checked-out [`kiln_implementer::Implementer`].
    ///
    /// # Errors
    /// Returns a diagnostic if the implementer has already been released.
    pub fn implementer_mut(&mut self) -> Result<&mut kiln_implementer::Implementer, String> {
        self.inner
            .as_mut()
            .ok_or_else(|| "pooled implementer connection was already released".to_owned())
    }
}

impl Drop for PooledImplementer {
    fn drop(&mut self) {
        if let Some(implementer) = self.inner.take()
            && self.generation.load(Ordering::Acquire) == self.checked_out_generation
            && let Ok(mut pool) = self.pool.lock()
            && pool.len() < super::MAX_POOLED_CONNECTIONS
        {
            pool.push(implementer.into_pooled());
        }
    }
}
