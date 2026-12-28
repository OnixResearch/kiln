//! Durable implementation work and attempt ledger.
//!
//! This shell owns the atomic claim, lease, fence and budget transitions that
//! `kiln-core` defines. It stores the work and attempt ledgers as versioned
//! JSON rows in SQLite and uses an immediate transaction for every mutation, so
//! two schedulers cannot both claim one work unit.
//!
//! Execution and cancellation remain Lattice/provider concerns. Dedicated
//! trusted acquisition/verification modules run frozen profiles; canonical
//! Engine admission and separately journaled provider effects retain authority.

pub mod admission;
mod attempt_outcomes;
mod authority_bridge;
pub mod authority_config;
pub mod authority_state;
pub mod bounded_io;
pub mod campaign;
pub mod campaign_consumer;
pub mod campaign_operator;
pub mod cli_flags;
pub mod epistemic_op_brake;
pub mod fleet;
pub mod gc_roots;
pub mod grant_issuance;
pub mod host_owner;
pub mod mneme_export;
pub mod native_publication;
pub mod observation;
pub mod publication_effects;
pub mod queue;
pub mod recipe_distiller;
pub mod runbook_routing;
pub mod schema_migration;
pub mod stack_publication;
pub mod vein_distill;
pub mod verification;
pub mod workflow_effects;
pub mod workspace_branch;

mod claim_dispatch;
mod ledger_access;
mod open_ledger;
mod operator_records;
mod store_rows;
mod work_admission;

use fleet::ClaimIndexState;
use ledger_access::*;
use store_rows::*;

pub use fleet::{
    DualWriteMode, FLEET_STATE_KIND, FLEET_STATE_SCHEMA, FleetSchedulingState, FleetSnapshot,
    FleetState, MachineDriftReport, MachineForgetOutcome, NormalizedBackfillReport,
    NormalizedParityMismatch, NormalizedParityReport,
};
pub use queue::{DeliveryQueue, DeliveryQueueError, QueuedDelivery};
pub use runbook_routing::{RunbookRoutingLock, RunbookRoutingStore};

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_ci_core::nix_ci::CachedBuildHit;
use kiln_fleet_core::remediation::{
    MAX_BRANCH_BYTES, MAX_CANDIDATE_ID_BYTES, MAX_REMEDIATION_PROMPT_BYTES, MAX_REPOSITORY_BYTES,
    MAX_REVISION_BYTES, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_fleet_core::tokens::{
    ApiTokenRecord, AuthorAssociation, PrApprovalRecord, PrApprovalStatus, TokenRole,
    revoke_api_token,
};
use kiln_impl_core::authority::{
    AuthorityDecision, AuthorityRequest, AuthoritySelection, AuthoritySessionId,
    NO_EXPECTED_TARGET, ProtectedAuthority, ProtectedOperation,
};
use kiln_impl_core::{
    AcceptanceObligation, AdmissionDecision, AttemptLedger, AttemptMetrics, AttemptUsage,
    CandidateHandoff, CandidateVerification, DispatchReservation, Enrollment,
    IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT, ImplementationAttempt,
    ImplementationDispatchPlan, ImplementationWork, IntegrationReceipt, MAX_ATTEMPTS_BOUND,
    MAX_OBLIGATION_BYTES, MAX_OUTCOME_BYTES, MAX_TITLE_BYTES, PlanFeedback, PlanReviewCommand,
    PlanReviewResult, PublicationPlan, PublicationRecord, SourceMapping, SourceRef,
    SourceStatusPlan, SourceStatusReceipt, TerminalPolicy, VerificationOutcome, WorkBudget,
    WorkLedger, WorkSourceKind, WorkerObservation,
};
use kiln_types::{ContentId, ExternalRef};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

const WORK_KIND: &str = "work";
const ATTEMPT_KIND: &str = "attempts";
/// Recorded first launches, kept out of the `attempts` document so a binary
/// that re-saves attempts without knowing about launches cannot erase them.
const TRANSPORT_LAUNCH_KIND: &str = "transport_launches";
/// The request file each recorded launch sent, kept out of the launch
/// document so binaries that read launches without knowing about it still can.
const TRANSPORT_REQUEST_KIND: &str = "transport_requests";
const BUSY_TIMEOUT_MS: u64 = 10_000;
const WAL_BUSY_TIMEOUT_MS: u64 = 5_000;
const WAL_AUTOCHECKPOINT_PAGES: u32 = 1_000;
const SNAPSHOT_BACKUP_PAGES_PER_STEP: i32 = 128;
const SNAPSHOT_BACKUP_STEP_SLEEP_MS: u64 = 5;
/// The SQLite database header, and in it the file format write and read
/// versions, which are both `2` for a database in WAL mode
/// (<https://www.sqlite.org/fileformat.html#the_database_header>).
const SQLITE_HEADER_BYTES: u64 = 100;
const SQLITE_WRITE_VERSION_OFFSET: usize = 18;
const SQLITE_READ_VERSION_OFFSET: usize = 19;
const SQLITE_WAL_VERSION: u8 = 2;
/// Domain tag for deterministic closed-loop remediation work identities.
const REMEDIATION_WORK_IDENTITY_DOMAIN: &str = "kiln.remediation.work.v1";
/// Domain tag for deterministic operator-admitted work identities.
const OPERATOR_WORK_IDENTITY_DOMAIN: &str = "kiln.operator.work.v1";
/// Default wall-clock budget per attempt (minutes) for operator-admitted work.
const OPERATOR_WORK_MINUTES_PER_ATTEMPT: u32 = 30;
/// Maximum allowed priority value (`ImplementationWork.priority` is `u8`).
pub const MAX_WORK_PRIORITY: u16 = u8::MAX as u16;

/// Specification for admitting one operator-created work item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperatorWorkSpec {
    pub repository: String,
    pub title: String,
    pub requested_outcome: String,
    pub priority: u16,
    pub permitted_paths: Vec<String>,
    pub interactive: bool,
    pub budget_attempts: u32,
}

/// Outcome of an operator-initiated work queue mutation (`priority`,
/// `reset-budget`, or `promote-fleet`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkMutationOutcome {
    pub work_id: ContentId,
    pub new_work_id: ContentId,
    pub work: ImplementationWork,
}
/// Maximum total rows retained in `fleet_remediation_attempts`.
const MAX_REMEDIATION_ATTEMPT_ROWS: usize = 10_000;
/// Maximum UTF-8 bytes accepted for a remediation failure fingerprint.
const MAX_REMEDIATION_FINGERPRINT_BYTES: usize = 128;
/// Maximum UTF-8 bytes accepted for an optional remediation `work_identity`.
const MAX_REMEDIATION_WORK_IDENTITY_BYTES: usize = 128;
/// Superseded-history length above which [`Implementer::admit_cairn_snapshot_batch`]
/// automatically compacts redundant historical work entries in the same transaction.
pub const AUTO_COMPACT_SUPERSEDED_THRESHOLD: usize = 256;
/// Minimum removed superseded entries required for [`Implementer::admit_cairn_snapshot_batch`]
/// to run SQLite `VACUUM` after commit.
pub const AUTO_VACUUM_REMOVED_THRESHOLD: usize = 128;

/// Whether a database header names WAL mode in either version byte. A file
/// too short to hold the header has no journal mode.
fn sqlite_header_names_wal(header: &[u8]) -> bool {
    [SQLITE_WRITE_VERSION_OFFSET, SQLITE_READ_VERSION_OFFSET]
        .iter()
        .any(|offset| header.get(*offset) == Some(&SQLITE_WAL_VERSION))
}

fn sqlite_sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn sqlite_immutable_uri(path: &Path) -> Result<String, String> {
    let absolute = std::fs::canonicalize(path).map_err(text)?;
    let raw = absolute.to_str().ok_or_else(|| {
        format!(
            "database snapshot path is not valid UTF-8: {}",
            absolute.display()
        )
    })?;
    let mut encoded = String::with_capacity(raw.len().saturating_add(24));
    encoded.push_str("file:");
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    encoded.push_str("?immutable=1");
    Ok(encoded)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS implementation_state (
    kind TEXT PRIMARY KEY,
    version INTEGER NOT NULL,
    bytes BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_watch_log (
    rv INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    resource TEXT NOT NULL,
    key TEXT NOT NULL,
    observed_ms INTEGER NOT NULL,
    payload_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_fleet_watch_log_resource_rv
    ON fleet_watch_log (resource, rv);
CREATE INDEX IF NOT EXISTS idx_fleet_watch_log_observed_ms
    ON fleet_watch_log (observed_ms);
CREATE TABLE IF NOT EXISTS fleet_claims (
    claim_id TEXT PRIMARY KEY,
    target TEXT NOT NULL,
    scope_path TEXT NOT NULL,
    state TEXT NOT NULL,
    fence INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    holder_tool TEXT NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_claims_state_expires
    ON fleet_claims (state, expires_ms);
CREATE INDEX IF NOT EXISTS idx_fleet_claims_scope_state
    ON fleet_claims (target, scope_path, state);
CREATE TABLE IF NOT EXISTS fleet_claim_waiters (
    ordinal INTEGER PRIMARY KEY,
    waiter_id TEXT NOT NULL,
    claim_id TEXT NOT NULL,
    requested_at_ms INTEGER NOT NULL,
    auto_carve_at_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_claim_waiters_claim
    ON fleet_claim_waiters (claim_id, auto_carve_at_ms);
CREATE TABLE IF NOT EXISTS fleet_resource_leases (
    lease_id TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    fence INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    holder_tool TEXT NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_resource_leases_state_expires
    ON fleet_resource_leases (state, expires_ms);
CREATE TABLE IF NOT EXISTS fleet_machine_specs (
    host TEXT PRIMARY KEY,
    spec_generation INTEGER NOT NULL,
    target_rev TEXT NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_machine_statuses (
    host TEXT PRIMARY KEY,
    observed_generation INTEGER NOT NULL,
    observed_rev TEXT,
    updated_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_pauses (
    host TEXT PRIMARY KEY,
    paused INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_taints (
    host TEXT NOT NULL,
    taint_key TEXT NOT NULL,
    taint_effect TEXT NOT NULL,
    taint_value TEXT NOT NULL DEFAULT '',
    ordinal INTEGER NOT NULL DEFAULT 0,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (host, taint_key, taint_effect, taint_value, ordinal)
);
CREATE INDEX IF NOT EXISTS idx_fleet_taints_host
    ON fleet_taints (host, ordinal);
CREATE TABLE IF NOT EXISTS fleet_finalizers (
    attempt_id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    attempt_count INTEGER NOT NULL,
    next_retry_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_finalizers_status_retry
    ON fleet_finalizers (status, next_retry_ms);
CREATE TABLE IF NOT EXISTS fleet_sessions (
    session_id TEXT PRIMARY KEY,
    attempt_id TEXT NOT NULL,
    fence INTEGER NOT NULL,
    work_id TEXT NOT NULL,
    machine TEXT NOT NULL,
    kind TEXT NOT NULL,
    state_tag TEXT NOT NULL,
    ended INTEGER NOT NULL,
    observed_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_sessions_attempt
    ON fleet_sessions (attempt_id, fence);
CREATE INDEX IF NOT EXISTS idx_fleet_sessions_ended_observed
    ON fleet_sessions (ended, observed_ms);
CREATE TABLE IF NOT EXISTS fleet_session_placing (
    attempt_id TEXT PRIMARY KEY,
    fence INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_decisions (
    decision_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    is_open INTEGER NOT NULL,
    raised_ms INTEGER NOT NULL,
    closed_ms INTEGER,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_decisions_session_open
    ON fleet_decisions (session_id, is_open, raised_ms);
CREATE TABLE IF NOT EXISTS fleet_swarms (
    swarm_id TEXT PRIMARY KEY,
    phase TEXT NOT NULL,
    repair_round INTEGER NOT NULL,
    board_next_seq INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_swarms_phase_updated
    ON fleet_swarms (phase, updated_ms);
CREATE TABLE IF NOT EXISTS fleet_swarm_members (
    swarm_id TEXT NOT NULL,
    member_name TEXT NOT NULL,
    role TEXT NOT NULL,
    state_label TEXT NOT NULL,
    last_read_seq INTEGER NOT NULL,
    observed_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (swarm_id, member_name)
);
CREATE INDEX IF NOT EXISTS idx_fleet_swarm_members_state
    ON fleet_swarm_members (swarm_id, state_label);
CREATE TABLE IF NOT EXISTS fleet_swarm_posts (
    swarm_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    sender TEXT NOT NULL,
    kind TEXT NOT NULL,
    posted_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (swarm_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_fleet_swarm_posts_kind_ms
    ON fleet_swarm_posts (swarm_id, kind, posted_ms);
CREATE TABLE IF NOT EXISTS fleet_disruption_budgets (
    ordinal INTEGER PRIMARY KEY,
    budget_name TEXT NOT NULL,
    max_unavailable INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_disruption_budgets_name
    ON fleet_disruption_budgets (budget_name);
CREATE TABLE IF NOT EXISTS fleet_meta (
    meta_key TEXT PRIMARY KEY,
    meta_value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_api_tokens (
    token_id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    owner TEXT NOT NULL,
    role TEXT NOT NULL,
    allowed_repos_json TEXT NOT NULL,
    digest_blake3 TEXT NOT NULL UNIQUE,
    created_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER
);
CREATE TABLE IF NOT EXISTS fleet_pr_approvals (
    approval_id TEXT PRIMARY KEY,
    repository TEXT NOT NULL,
    pull_request_number INTEGER NOT NULL,
    candidate_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    author TEXT NOT NULL,
    association TEXT NOT NULL,
    status TEXT NOT NULL,
    decided_by TEXT,
    decided_ms INTEGER,
    reason TEXT,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS nix_build_reuse (
    drv_hash TEXT PRIMARY KEY,
    output_paths_json TEXT NOT NULL,
    built_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_remediation_attempts (
    attempt_key TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    candidate_id TEXT NOT NULL,
    repository TEXT NOT NULL,
    branch TEXT NOT NULL,
    revision TEXT NOT NULL,
    attempt_number INTEGER NOT NULL,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    active INTEGER NOT NULL,
    work_identity TEXT,
    prompt_summary TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fleet_remediation_fp_started
    ON fleet_remediation_attempts(fingerprint, started_ms);";

/// Result of evaluating and durably applying a closed-loop CI remediation decision.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationApplyOutcome {
    pub fingerprint: String,
    pub decision: RemediationDecision,
    pub enqueued: bool,
    pub attempt_key: Option<String>,
    pub work_identity: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovery {
    /// Attempts whose lease expired during this call.
    pub expired: Vec<ContentId>,
    /// Attempts still active and needing provider reconciliation.
    pub active: Vec<ContentId>,
}

/// Opaque, `Send`-safe SQLite connection extracted from an [`Implementer`] so
/// multi-threaded shells (such as `kiln-fleet`) can pool already-initialized
/// connections across requests without leaking `rusqlite` types or repeating
/// `Connection::open` / `CREATE TABLE` setup on every HTTP call.
pub struct PooledConnection(Connection);

impl std::fmt::Debug for PooledConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PooledConnection(..)")
    }
}

pub struct Implementer {
    connection: Connection,
    database: PathBuf,
    enrollment: Enrollment,
    mirror: Option<Box<dyn MirrorObserver>>,
    overlap: Option<OverlapCheck>,
    authority: Option<Box<dyn ProtectedAuthority>>,
    authority_profile: AuthoritySelection,
    authority_last: Option<(AuthoritySessionId, AuthorityRequest)>,
    clock_ms: Option<u64>,
    dual_write_mode: DualWriteMode,
    /// Decoded open-claim cache and readiness of the indexed claim fastpath.
    claim_index: ClaimIndexState,
}

impl std::fmt::Debug for Implementer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Implementer")
            .field("enrollment", &self.enrollment)
            .finish_non_exhaustive()
    }
}

/// External overlap check for one candidate work item.
pub type OverlapCheck = Box<dyn Fn(&ImplementationWork) -> Option<String>>;

/// Optional mirror observer for attempt claim and closure transitions.
///
/// The observer runs after a committed transition. Its failure is not an
/// attempt failure: the swarm records an outcome and never blocks admission.
pub trait MirrorObserver {
    /// Reconcile the observed attempts at `now_ms`.
    ///
    /// # Errors
    /// Returns a diagnostic when the mirror journal cannot be read or written.
    fn reconcile(
        &mut self,
        snapshots: &[kiln_impl_core::swarm::AttemptSnapshot],
        now_ms: u64,
    ) -> Result<(), String>;
}

/// One deferred claim pass: the claimed attempt, if any, and skipped candidates.
#[derive(Clone, Debug, Default)]
pub struct ClaimSelection {
    pub attempt: Option<ImplementationAttempt>,
    pub deferred: Vec<(String, String)>,
}

/// Summary of a single-transaction Cairn snapshot batch admission and reconciliation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnBatchIntakeReport {
    pub admitted: usize,
    pub duplicate: usize,
    pub superseded: usize,
    pub retired: usize,
    #[serde(default)]
    pub compacted_removed: usize,
}

/// Summary of a work-ledger superseded-history compaction and SQLite `VACUUM`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CompactionReport {
    pub before_superseded: usize,
    pub after_superseded: usize,
    pub removed: usize,
    pub vacuumed: bool,
}

/// One attempt's dispatch state, read by [`Implementer::dispatch_record`]
/// from a single ledger snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DispatchRecord {
    pub attempt: ImplementationAttempt,
    /// Whether the attempt's transport intent is recorded, as
    /// [`Implementer::dispatch_requires_recovery`] answers.
    pub transport_started: bool,
    /// The launch recorded for the attempt, as [`Implementer::dispatch_launch`] answers.
    pub launch: Option<kiln_impl_core::TransportLaunch>,
    /// The request that launch sent, as [`Implementer::dispatch_request`]
    /// answers: `None` for a launch an earlier binary recorded.
    pub request: Option<kiln_impl_core::FrozenRequest>,
}

/// Admit the exact `Dispatch` request of one reservation, for the attempt
/// that holds it.
fn authorize_reservation(
    gate: &mut authority_bridge::DispatchGate<'_>,
    work: &ImplementationWork,
    attempt: &ImplementationAttempt,
    reservation: &DispatchReservation,
) -> Result<(), String> {
    authority_bridge::authorize_dispatch(
        gate,
        work,
        attempt,
        &[
            reservation.plan.as_str(),
            reservation.provider_profile.as_str(),
        ],
    )
}

/// Shell-owned wall clock in Unix milliseconds for effect boundaries that do
/// not carry an explicit host time.
pub fn current_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod normalized_table_tests;
#[cfg(test)]
mod save_elision_tests;
