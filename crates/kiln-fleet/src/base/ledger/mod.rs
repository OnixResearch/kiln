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
pub const MAX_POOLED_CONNECTIONS: usize = 8;
/// Bounded number of read-only WAL SQLite connections kept warm in [`ReadOnlyStorePool`].
pub const MAX_READ_ONLY_POOLED_CONNECTIONS: usize = 4;
/// Busy timeout applied to pooled read-only SQLite connections (milliseconds).
pub const READ_ONLY_BUSY_TIMEOUT_MS: u64 = 5_000;

pub use self::conns::{PooledImplementer, PooledReadConnection, ReadOnlyStorePool};
pub use self::errors::{ErrorClass, classify, error_code};

/// How to open the store.
#[derive(Clone, Debug)]
pub struct Store {
    pub database: std::path::PathBuf,
    pub enrollment: kiln_impl_core::Enrollment,
    /// Authority profile selected for protected effects.
    pub authority: kiln_implementer::authority_config::ImplementationAuthorityConfig,
    is_wal_mode: bool,
    pool: std::sync::Arc<std::sync::Mutex<Vec<kiln_implementer::PooledConnection>>>,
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
        })
    }

    /// Configure whether fresh SQLite connections open in WAL mode
    /// ([`kiln_implementer::Implementer::open_wal`]) or rollback-journal mode.
    #[must_use]
    pub fn with_wal(mut self, is_enabled: bool) -> Self {
        if self.is_wal_mode != is_enabled {
            self.is_wal_mode = is_enabled;
            self.pool = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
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
