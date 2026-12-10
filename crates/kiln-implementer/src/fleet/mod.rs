//! Durable fleet state: claims, interactive sessions and decisions.
//!
//! The state is one versioned JSON row, [`FleetState`], under kind
//! [`FLEET_STATE_KIND`] in `implementation_state`. Every mutating method loads
//! it, decides with the pure rules in `kiln_fleet_core` and saves it in one
//! immediate SQLite transaction, like the work and attempt ledgers. Methods
//! that need attempt facts read the work and attempt ledgers in that same
//! transaction; this module never writes them. Read-only methods use a
//! deferred transaction and save nothing.

mod claim_index;
#[cfg(test)]
mod claim_index_tests;
mod claims;
mod helpers;
mod machines;
mod normalized_api;
mod normalized_delta;
mod normalized_load;
mod normalized_meta;
mod normalized_parity;
mod normalized_sync;
mod state_api;
mod swarms;
mod txn;
mod watch_log;
#[cfg(test)]
mod watch_log_tests;

pub(crate) use self::claim_index::ClaimIndexState;
pub(crate) use self::txn::{
    auto_migrate_legacy_fleet_if_needed, load_fleet_with_mode, save_fleet_with_mode,
};

use std::collections::BTreeMap;

use kiln_fleet_core::drift::{MachineDriftState, MachineObservedStatus, MachineSpec};
use kiln_fleet_core::finalizers::FinalizerState;
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint, PauseState};
use kiln_fleet_core::watch::WatchRing;
use kiln_fleet_core::{
    AttemptView, DecisionLedger, FleetClaimRegistry, SessionLedger, SwarmLedger,
};
use kiln_impl_core::{AttemptLedger, DEFAULT_LEASE_MS, WorkLedger};
use serde::{Deserialize, Serialize};

/// `implementation_state` row holding the fleet state.
pub const FLEET_STATE_KIND: &str = "fleet";
pub const FLEET_STATE_SCHEMA: &str = "kiln.fleet-state.v1";
/// Lease used only to probe whether ranked work could be claimed now. The
/// probe runs on a scratch copy of the attempt ledger; nothing is claimed.
const READINESS_PROBE_LEASE_MS: u64 = DEFAULT_LEASE_MS;
/// Maximum number of durable watch events retained in `fleet_watch_log`.
const MAX_DURABLE_WATCH_LOG_ROWS: u64 = 10_000;
/// Maximum number of watch events returned per `fleet_watch_since` query.
const WATCH_LOG_QUERY_LIMIT: usize = 512;
/// Maximum rows written to any single normalized fleet table in one sync transaction.
const MAX_NORMALIZED_TABLE_ROWS: usize = 10_000;

const META_KEY_SCHEMA: &str = "schema";
const META_KEY_HEAD_RV: &str = "head_rv";
const META_KEY_OLDEST_RETAINED_RV: &str = "oldest_retained_rv";
const META_KEY_BACKFILLED_AT_MS: &str = "backfilled_at_ms";
const META_KEY_MIGRATED_FROM_BLOB: &str = "migrated_from_blob";
const META_KEY_NEXT_FENCE: &str = "next_fence";
const META_KEY_STATE_VERSION: &str = "state_version";
const META_KEY_NORMALIZATION_VERSION: &str = "normalization_version";
const NORMALIZATION_VERSION_V2: &str = "2";

const NORMALIZED_FLEET_TABLES: [&str; 16] = [
    "fleet_claims",
    "fleet_claim_waiters",
    "fleet_resource_leases",
    "fleet_sessions",
    "fleet_session_placing",
    "fleet_decisions",
    "fleet_swarms",
    "fleet_swarm_members",
    "fleet_swarm_posts",
    "fleet_machine_specs",
    "fleet_machine_statuses",
    "fleet_pauses",
    "fleet_taints",
    "fleet_disruption_budgets",
    "fleet_finalizers",
    "fleet_meta",
];

/// Controls whether fleet mutations mirror state into both the legacy
/// `implementation_state` `"fleet"` blob and the normalized SQLite tables, or
/// write only the normalized tables.
// r[impl kiln.storage.dual_write] r[impl kiln.storage.retire_blob_dual_write]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DualWriteMode {
    Enabled,
    #[default]
    NormalizedOnly,
}

/// Summary returned by [`Implementer::backfill_normalized_fleet_tables`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedBackfillReport {
    pub schema: String,
    pub head_rv: u64,
    pub backfilled_at_ms: u64,
    pub claims: usize,
    #[serde(default)]
    pub sessions: usize,
    #[serde(default)]
    pub decisions: usize,
    #[serde(default)]
    pub swarms: usize,
    #[serde(default)]
    pub disruption_budgets: usize,
    pub machine_specs: usize,
    pub machine_statuses: usize,
    pub pauses: usize,
    pub taints: usize,
    pub finalizers: usize,
    pub watch_events: usize,
    pub already_migrated: bool,
}

/// One domain-level mismatch detected by [`Implementer::verify_normalized_fleet_parity`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedParityMismatch {
    pub domain: String,
    pub detail: String,
}

/// Comparison report between the legacy `implementation_state` `"fleet"` blob
/// and the normalized fleet tables read in one consistent transaction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedParityReport {
    pub in_sync: bool,
    pub legacy_head_rv: u64,
    pub normalized_head_rv: u64,
    pub claims_count: usize,
    #[serde(default)]
    pub sessions_count: usize,
    #[serde(default)]
    pub decisions_count: usize,
    #[serde(default)]
    pub swarms_count: usize,
    #[serde(default)]
    pub disruption_budgets_count: usize,
    pub machine_specs_count: usize,
    pub machine_statuses_count: usize,
    pub pauses_count: usize,
    pub taints_count: usize,
    pub finalizers_count: usize,
    pub mismatches: Vec<NormalizedParityMismatch>,
}

/// Fleet claims, sessions, decisions, swarm runs, drift, scheduling, finalizers and watch ring,
/// persisted as one versioned blob.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetState {
    pub schema: String,
    pub claims: FleetClaimRegistry,
    pub sessions: SessionLedger,
    pub decisions: DecisionLedger,
    #[serde(default)]
    pub swarms: SwarmLedger,
    #[serde(default)]
    pub machine_specs: BTreeMap<String, MachineSpec>,
    #[serde(default)]
    pub machine_statuses: BTreeMap<String, MachineObservedStatus>,
    #[serde(default)]
    pub machine_pauses: BTreeMap<String, PauseState>,
    #[serde(default)]
    pub machine_taints: BTreeMap<String, Vec<MachineTaint>>,
    #[serde(default)]
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    #[serde(default)]
    pub finalizers: BTreeMap<String, FinalizerState>,
    #[serde(default)]
    pub watch: WatchRing,
}

impl Default for FleetState {
    fn default() -> Self {
        Self {
            schema: FLEET_STATE_SCHEMA.to_string(),
            claims: FleetClaimRegistry::default(),
            sessions: SessionLedger::default(),
            decisions: DecisionLedger::default(),
            swarms: SwarmLedger::default(),
            machine_specs: BTreeMap::new(),
            machine_statuses: BTreeMap::new(),
            machine_pauses: BTreeMap::new(),
            machine_taints: BTreeMap::new(),
            disruption_budgets: Vec::new(),
            finalizers: BTreeMap::new(),
            watch: WatchRing::default(),
        }
    }
}

/// Consistent single-transaction read snapshot of fleet, work, and attempt state.
#[derive(Clone, Debug)]
pub struct FleetSnapshot {
    pub observation_version: String,
    pub head_rv: u64,
    pub fleet: FleetState,
    pub work: WorkLedger,
    pub attempts: AttemptLedger,
    pub ready_work: u32,
    pub attempt_views: Vec<AttemptView>,
}

/// Combined spec, observed status, and deterministic drift classification for one machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineDriftReport {
    pub machine: String,
    pub spec: Option<MachineSpec>,
    pub status: Option<MachineObservedStatus>,
    pub drift: MachineDriftState,
}

/// Outcome of forgetting a retired machine's persisted fleet records.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineForgetOutcome {
    pub machine: String,
    pub removed_spec: bool,
    pub removed_status: bool,
    pub removed_pause: bool,
    pub removed_taints: bool,
}

/// Persisted scheduling controls snapshot (pauses, static taints, disruption budgets).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetSchedulingState {
    pub pauses: BTreeMap<String, PauseState>,
    pub taints: BTreeMap<String, Vec<MachineTaint>>,
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
}

/// Work and attempt ledgers read beside the fleet state.
struct Ledgers {
    work: WorkLedger,
    attempts: AttemptLedger,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Access {
    Read,
    Write,
}
