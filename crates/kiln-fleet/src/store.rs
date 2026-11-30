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

use kiln_core::implementation::Enrollment;
use kiln_core::implementation::authority::{ENTRY_POINTS, FLEET_API, entry_point_roles};
use kiln_core::implementation::grant::GrantRole;
use kiln_implementer::authority_config::ImplementationAuthorityConfig;
use kiln_implementer::{Implementer, PooledConnection};

use crate::config::read_bounded;

/// Largest enrollment document read.
pub const MAX_ENROLLMENT_BYTES: u64 = 256 * 1_024;
/// Bounded number of already-initialized SQLite connections kept warm per `Store`.
pub const MAX_POOLED_CONNECTIONS: usize = 8;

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
        Ok(Self {
            database: database.to_path_buf(),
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
        }
        self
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
    use kiln_core::fleet::scheduling::CordonState;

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
}
