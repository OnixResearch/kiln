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
            pool: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Checkout a pooled [`Implementer`] (reusing a warm SQLite connection when
    /// available) and load only the holder seeds of `roles`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn open_pooled(&self, roles: &BTreeSet<GrantRole>) -> Result<PooledImplementer, String> {
        let mut implementer = match self.pool.lock().ok().and_then(|mut guard| guard.pop()) {
            Some(pooled) => {
                Implementer::from_pooled(pooled, &self.database, self.enrollment.clone())
            }
            None => Implementer::open(&self.database, self.enrollment.clone())?,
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
    pub fn open(&self, roles: &BTreeSet<GrantRole>) -> Result<Implementer, String> {
        let mut implementer = Implementer::open(&self.database, self.enrollment.clone())?;
        if !roles.is_empty() {
            implementer.select_authority(&self.authority, roles)?;
        }
        Ok(implementer)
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
}
