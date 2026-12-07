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
mod authority_bridge;
pub mod authority_config;
pub mod authority_state;
pub mod campaign;
pub mod campaign_consumer;
pub mod campaign_operator;
pub mod fleet;
pub mod gc_roots;
pub mod grant_issuance;
pub mod host_owner;
pub mod native_publication;
pub mod observation;
pub mod publication_effects;
pub mod queue;
pub mod runbook_routing;
pub mod stack_publication;
pub mod verification;
pub mod workflow_effects;
pub mod workspace_branch;

pub use fleet::{
    DualWriteMode, FLEET_STATE_KIND, FLEET_STATE_SCHEMA, FleetSchedulingState, FleetSnapshot,
    FleetState, MachineDriftReport, NormalizedBackfillReport, NormalizedParityMismatch,
    NormalizedParityReport,
};
pub use queue::{DeliveryQueue, DeliveryQueueError, QueuedDelivery};
pub use runbook_routing::{RunbookRoutingLock, RunbookRoutingStore};

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_core::fleet::remediation::{
    MAX_BRANCH_BYTES, MAX_CANDIDATE_ID_BYTES, MAX_REMEDIATION_PROMPT_BYTES, MAX_REPOSITORY_BYTES,
    MAX_REVISION_BYTES, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_core::fleet::tokens::{
    ApiTokenRecord, AuthorAssociation, PrApprovalRecord, PrApprovalStatus, TokenRole,
    revoke_api_token,
};
use kiln_core::implementation::authority::{
    AuthorityDecision, AuthorityRequest, AuthoritySelection, AuthoritySessionId,
    NO_EXPECTED_TARGET, ProtectedAuthority, ProtectedOperation,
};
use kiln_core::implementation::{
    AcceptanceObligation, AdmissionDecision, AttemptLedger, AttemptMetrics, AttemptUsage,
    CandidateHandoff, CandidateVerification, DispatchReservation, Enrollment,
    IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT, ImplementationAttempt,
    ImplementationDispatchPlan, ImplementationWork, IntegrationReceipt, MAX_ATTEMPTS_BOUND,
    MAX_OBLIGATION_BYTES, MAX_OUTCOME_BYTES, MAX_TITLE_BYTES, PlanFeedback, PlanReviewCommand,
    PlanReviewResult, PublicationPlan, PublicationRecord, SourceMapping, SourceRef,
    SourceStatusPlan, SourceStatusReceipt, TerminalPolicy, VerificationOutcome, WorkBudget,
    WorkLedger, WorkSourceKind, WorkerObservation,
};
use kiln_core::nix_ci::CachedBuildHit;
use kiln_core::types::{ContentId, ExternalRef};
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
        snapshots: &[kiln_core::implementation::swarm::AttemptSnapshot],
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
    pub launch: Option<kiln_core::implementation::TransportLaunch>,
    /// The request that launch sent, as [`Implementer::dispatch_request`]
    /// answers: `None` for a launch an earlier binary recorded.
    pub request: Option<kiln_core::implementation::FrozenRequest>,
}

impl Implementer {
    /// Open or create the durable ledger. The caller owns single-writer
    /// placement; conditional claims still serialize through SQLite.
    pub fn open(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        let mut connection = Connection::open(path).map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(text)?;
        connection
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        connection.execute_batch(SCHEMA).map_err(text)?;
        fleet::auto_migrate_legacy_fleet_if_needed(&mut connection)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Open or create the durable ledger in SQLite WAL mode for concurrent hot
    /// writer pools (`PRAGMA journal_mode = WAL`, `synchronous = NORMAL`,
    /// bounded `wal_autocheckpoint`, `busy_timeout = 5000`, `foreign_keys = ON`,
    /// and `temp_store = MEMORY`).
    ///
    /// # Errors
    /// Returns a diagnostic string when SQLite cannot open the database, enable
    /// WAL mode, or initialize the schema.
    // r[impl kiln.storage.wal_writer]
    pub fn open_wal(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        let mut connection = Connection::open(path).map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(WAL_BUSY_TIMEOUT_MS))
            .map_err(text)?;
        let journal_mode: String = connection
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .map_err(text)?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(format!(
                "failed to enable SQLite WAL journal mode (got `{journal_mode}`)"
            ));
        }
        connection
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(text)?;
        connection
            .pragma_update(None, "wal_autocheckpoint", WAL_AUTOCHECKPOINT_PAGES)
            .map_err(text)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(text)?;
        connection
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        connection.execute_batch(SCHEMA).map_err(text)?;
        fleet::auto_migrate_legacy_fleet_if_needed(&mut connection)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Construct an [`Implementer`] around a previously initialized [`PooledConnection`],
    /// skipping redundant SQLite open, `busy_timeout`, and schema initialization.
    #[must_use]
    pub fn from_pooled(pooled: PooledConnection, path: &Path, enrollment: Enrollment) -> Self {
        Self::with_connection(pooled.0, path, enrollment)
    }

    /// Reclaim the underlying initialized SQLite connection for reuse in a caller pool.
    /// Drops any request-scoped authority session or observer state.
    #[must_use]
    pub fn into_pooled(self) -> PooledConnection {
        PooledConnection(self.connection)
    }

    /// Open an existing ledger only to read it. [`Self::open`] creates a
    /// missing database file and its schema; this opens the file read-only
    /// with `query_only` set and never creates or initializes anything, so
    /// every mutating method fails inside SQLite before any change. A ledger
    /// in WAL mode is refused before SQLite opens it: a read-only connection
    /// to it may still create its `-wal` and `-shm` files
    /// (<https://www.sqlite.org/wal.html#read_only_databases>). Rollback-journal
    /// ledgers, which this crate creates, are read in place.
    ///
    /// # Errors
    /// Returns a message when the database is missing, unreadable or in WAL
    /// mode.
    // r[impl kiln.storage.read_only_snapshot.refusal]
    pub fn open_read_only(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        use std::io::Read;
        let mut header = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
            .map_err(text)?;
        if sqlite_header_names_wal(&header) {
            return Err(
                "the ledger is in WAL mode, which a read-only open may change by creating its -wal and -shm files; it is refused"
                    .into(),
            );
        }
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(text)?;
        connection
            .pragma_update(None, "query_only", true)
            .map_err(text)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Open a consistent point-in-time read-only snapshot of an existing ledger
    /// (either WAL-mode or rollback-journal) into an isolated in-memory SQLite
    /// connection with `PRAGMA query_only = ON`.
    ///
    /// Refuses missing files without creating any database or sidecar files.
    /// For a cleanly closed WAL file without `-wal`/`-shm` sidecars, reads the
    /// source with SQLite's `immutable=1` URI flag so zero sidecar files are
    /// created next to `path`; for an active WAL writer with live `-wal`/`-shm`
    /// sidecars, reads through SQLite's online backup API without blocking or
    /// mutating the source file.
    ///
    /// # Errors
    /// Returns a diagnostic string when `path` does not exist, cannot be read,
    /// or fails online backup into memory.
    // r[impl kiln.storage.read_only_snapshot]
    pub fn open_read_only_snapshot(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        use std::io::Read;
        if !path.is_file() {
            return Err(format!(
                "database snapshot source does not exist: {}",
                path.display()
            ));
        }
        let mut header = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
            .map_err(text)?;

        let wal_mode = sqlite_header_names_wal(&header);
        let has_wal_sidecar = sqlite_sidecar_path(path, "-wal").exists()
            || sqlite_sidecar_path(path, "-shm").exists();

        let source = if wal_mode && !has_wal_sidecar {
            let uri = sqlite_immutable_uri(path)?;
            Connection::open_with_flags(
                uri,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_URI
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(text)?
        } else {
            let conn = Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(text)?;
            conn.busy_timeout(Duration::from_millis(WAL_BUSY_TIMEOUT_MS))
                .map_err(text)?;
            conn.pragma_update(None, "query_only", true).map_err(text)?;
            conn
        };

        let mut snapshot = Connection::open_in_memory().map_err(text)?;
        {
            let backup = rusqlite::backup::Backup::new(&source, &mut snapshot).map_err(text)?;
            backup
                .run_to_completion(
                    SNAPSHOT_BACKUP_PAGES_PER_STEP,
                    Duration::from_millis(SNAPSHOT_BACKUP_STEP_SLEEP_MS),
                    None,
                )
                .map_err(text)?;
        }
        drop(source);

        snapshot
            .pragma_update(None, "foreign_keys", true)
            .map_err(text)?;
        snapshot
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        snapshot
            .pragma_update(None, "query_only", true)
            .map_err(text)?;
        Ok(Self::with_connection(snapshot, path, enrollment))
    }

    fn with_connection(connection: Connection, path: &Path, enrollment: Enrollment) -> Self {
        Self {
            connection,
            database: path.to_path_buf(),
            enrollment,
            mirror: None,
            overlap: None,
            authority: None,
            authority_profile: AuthoritySelection::Absent,
            authority_last: None,
            clock_ms: None,
            dual_write_mode: DualWriteMode::NormalizedOnly,
        }
    }

    /// Install one authority port with the profile selected for it. Shells
    /// compose through [`Self::select_authority`]; this seam exists for
    /// adapters and tests that wrap a composed port.
    pub fn set_authority(
        &mut self,
        authority: Box<dyn ProtectedAuthority>,
        selection: AuthoritySelection,
    ) {
        self.authority = Some(authority);
        self.authority_profile = selection;
        self.authority_last = None;
    }

    /// Select the explicit local-operator compatibility profile on this instance.
    ///
    /// # Errors
    /// Returns a message for an invalid operator identity.
    pub fn select_local_operator(&mut self, operator: impl Into<String>) -> Result<(), String> {
        // The local-operator profile loads no holder seed.
        self.select_authority(
            &authority_config::ImplementationAuthorityConfig::local_operator(operator),
            &std::collections::BTreeSet::new(),
        )
    }

    /// Open with the explicitly selected local-operator compatibility profile.
    ///
    /// This constructor exists for local operator shells and tests. It never
    /// authorizes projection-enabled routes and is not a fallback for a missing
    /// verified credential.
    ///
    /// # Errors
    /// Returns a message when the ledger cannot open or the operator is invalid.
    pub fn open_with_local_operator(
        path: &Path,
        enrollment: Enrollment,
        operator: impl Into<String>,
    ) -> Result<Self, String> {
        let mut implementer = Self::open(path, enrollment)?;
        implementer.select_local_operator(operator)?;
        Ok(implementer)
    }

    /// Open and select the authority profile resolved from a shell's explicit
    /// local operator or exported authority configuration; neither selects the
    /// absent profile, which denies every protected operation. Under the
    /// verified profile only the holder seeds of `roles`, the calling entry
    /// point's own holder roles, are loaded.
    ///
    /// # Errors
    /// Returns a message when the ledger cannot open or the selection is invalid.
    pub fn open_with_authority(
        path: &Path,
        enrollment: Enrollment,
        local_operator: Option<&str>,
        authority_config: Option<&Path>,
        roles: &std::collections::BTreeSet<kiln_core::implementation::grant::GrantRole>,
    ) -> Result<Self, String> {
        let config = authority_config::ImplementationAuthorityConfig::resolve(
            local_operator,
            authority_config,
        )?;
        let mut implementer = Self::open(path, enrollment)?;
        implementer.select_authority(&config, roles)?;
        Ok(implementer)
    }

    /// Persisted redacted decisions of the verified profile's durable store.
    ///
    /// # Errors
    /// Returns a message when the store cannot be read.
    pub fn persisted_authority_decisions(
        &self,
        range: std::ops::Range<u64>,
    ) -> Result<Vec<(u64, AuthorityDecision)>, String> {
        use authority_state::AuthorityStateStore as _;
        authority_state::SqliteAuthorityState::open(&authority_state::authority_state_path(
            &self.database,
        )?)?
        .decisions(range)
    }

    /// Fix the shell clock for deterministic replay and fixtures.
    ///
    /// Production callers leave this unset and use the wall clock. A fixed
    /// clock never creates authority; it only makes currentness observations
    /// reproducible for a given ledger.
    pub fn set_clock_ms(&mut self, now_ms: u64) {
        self.clock_ms = Some(now_ms);
    }

    /// Shell time for effect boundaries without an explicit host time.
    pub(crate) fn now_ms(&self) -> u64 {
        self.clock_ms.unwrap_or_else(current_unix_ms)
    }

    /// Bounded redacted decisions retained by the configured adapter.
    #[must_use]
    pub fn authority_decisions(&self) -> &[AuthorityDecision] {
        self.authority
            .as_ref()
            .map_or(&[], |authority| authority.decisions())
    }

    /// Admit one source observation through the pure work ledger.
    pub fn admit(
        &mut self,
        work: &ImplementationWork,
        mapping: Option<&SourceMapping>,
    ) -> Result<AdmissionDecision, String> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(text)?
            .as_millis();
        let now_ms = u64::try_from(now_ms).map_err(text)?;
        self.admit_with_supersession(
            work,
            mapping,
            kiln_core::implementation::SupersessionRule::AbortActive,
            now_ms,
        )
    }

    /// Admit a source observation and apply its configured supersession rule in
    /// the same transaction. The old attempt's contract is never rewritten.
    // r[impl kiln.implementation.current_authority]
    pub fn admit_with_supersession(
        &mut self,
        work: &ImplementationWork,
        mapping: Option<&SourceMapping>,
        rule: kiln_core::implementation::SupersessionRule,
        now_ms: u64,
    ) -> Result<AdmissionDecision, String> {
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let decision = ledger
            .admit(work, mapping, &enrollment)
            .map_err(diagnostic)?;
        let work_mutated = matches!(
            decision,
            AdmissionDecision::Admitted { .. } | AdmissionDecision::Superseded { .. }
        );
        let superseded = if matches!(decision, AdmissionDecision::Superseded { .. }) {
            let key = work.canonical_key().map_err(diagnostic)?;
            attempts
                .supersede(&key, work.revision, rule, now_ms)
                .map_err(diagnostic)?
                .map(|attempt_id| {
                    let is_unknown = attempts.get(&attempt_id).is_some_and(|attempt| {
                        attempt.failure == Some(kiln_core::implementation::FailureClass::Unknown)
                    });
                    (attempt_id, is_unknown)
                })
        } else {
            None
        };
        if work_mutated {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        if superseded.is_some() {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        if let Some((attempt_id, is_unknown)) = superseded
            && (rule == kiln_core::implementation::SupersessionRule::AbortActive || is_unknown)
        {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        Ok(decision)
    }

    /// Admit a complete Cairn implementation-ready snapshot and reconcile
    /// missing `cairn_task` entries for `repository` in one transaction.
    ///
    /// Never reconciles or retires on incomplete or non-final outcomes. Performs
    /// zero SQLite writes and zero ledger re-serialization when no work item
    /// is admitted, superseded, retired, or auto-compacted. When retained
    /// `superseded` history exceeds [`AUTO_COMPACT_SUPERSEDED_THRESHOLD`],
    /// automatically compacts redundant entries in the same transaction and runs
    /// `VACUUM` after commit when at least [`AUTO_VACUUM_REMOVED_THRESHOLD`]
    /// entries are removed.
    ///
    /// # Errors
    /// Returns a diagnostic when the snapshot outcome is incomplete/unsupported,
    /// the repository is not enrolled, any work item fails validation or belongs
    /// to another repository, or SQLite fails to commit.
    pub fn admit_cairn_snapshot_batch(
        &mut self,
        repository: &str,
        outcome: &str,
        complete: bool,
        works: &[ImplementationWork],
        now_ms: u64,
    ) -> Result<CairnBatchIntakeReport, String> {
        if !complete || !matches!(outcome, "ready" | "empty" | "blocked" | "completion_only") {
            return Err(format!(
                "cairn_snapshot_incomplete: refusing batch admission/reconciliation for outcome={outcome} complete={complete}"
            ));
        }
        if outcome == "ready" && works.is_empty() {
            return Err(
                "cairn_snapshot_selection: ready Cairn snapshot batch cannot be empty".into(),
            );
        }
        if outcome != "ready" && !works.is_empty() {
            return Err(
                "cairn_snapshot_selection: non-ready Cairn snapshot batch must have no works"
                    .into(),
            );
        }
        if !self.enrollment.repositories.contains(repository) {
            return Err(format!(
                "implementation_unenrolled: repository `{repository}` is not enrolled for implementation"
            ));
        }
        for work in works {
            if !work.repository.eq_ignore_ascii_case(repository) {
                return Err(format!(
                    "cairn_snapshot_repository_mismatch: work repository `{}` does not match `{repository}`",
                    work.repository
                ));
            }
        }
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let mut report = CairnBatchIntakeReport::default();
        let mut active_keys = std::collections::BTreeSet::new();
        let mut superseded_attempts: Vec<(ContentId, bool)> = Vec::new();
        let mut work_mutated = false;
        let mut attempts_mutated = false;

        for work in works {
            let key = work.canonical_key().map_err(diagnostic)?;
            active_keys.insert(key.as_str().to_owned());
            let decision = ledger.admit(work, None, &enrollment).map_err(diagnostic)?;
            match decision {
                AdmissionDecision::Admitted { .. } => {
                    report.admitted += 1;
                    work_mutated = true;
                }
                AdmissionDecision::Duplicate { .. } => {
                    report.duplicate += 1;
                }
                AdmissionDecision::Stale { .. } => {}
                AdmissionDecision::Superseded { .. } => {
                    report.superseded += 1;
                    work_mutated = true;
                    if let Some(attempt_id) = attempts
                        .supersede(
                            &key,
                            work.revision,
                            kiln_core::implementation::SupersessionRule::AbortActive,
                            now_ms,
                        )
                        .map_err(diagnostic)?
                    {
                        attempts_mutated = true;
                        let is_unknown = attempts.get(&attempt_id).is_some_and(|attempt| {
                            attempt.failure
                                == Some(kiln_core::implementation::FailureClass::Unknown)
                        });
                        superseded_attempts.push((attempt_id, is_unknown));
                    }
                }
            }
        }

        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let retired = ledger.retire_missing_cairn_work(repository, &active_keys, &referenced_work);
        report.retired = retired.len();
        if !retired.is_empty() {
            work_mutated = true;
        }
        if ledger.superseded().len() > AUTO_COMPACT_SUPERSEDED_THRESHOLD {
            let removed = ledger.compact_superseded(&referenced_work);
            report.compacted_removed = usize::try_from(removed).unwrap_or(usize::MAX);
            if removed > 0 {
                work_mutated = true;
            }
        }

        if work_mutated {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        if attempts_mutated {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;

        for (attempt_id, is_unknown) in superseded_attempts {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        if report.compacted_removed >= AUTO_VACUUM_REMOVED_THRESHOLD {
            self.connection.execute_batch("VACUUM").map_err(text)?;
        }
        Ok(report)
    }

    /// Compact redundant `WorkLedger.superseded` entries while preserving every
    /// `(work_identity, work_revision)` referenced by any retained attempt, save
    /// only if changed, and run SQLite `VACUUM` to reclaim disk space.
    ///
    /// # Errors
    /// Returns a diagnostic when the ledger cannot be loaded, saved, or vacuumed.
    pub fn compact_work_ledger(&mut self) -> Result<CompactionReport, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut work, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let before_superseded = work.superseded().len();
        let removed = work.compact_superseded(&referenced_work);
        let after_superseded = work.superseded().len();
        if removed > 0 {
            save(&transaction, WORK_KIND, work_version, &work)?;
        }
        transaction.commit().map_err(text)?;
        self.connection.execute_batch("VACUUM").map_err(text)?;
        Ok(CompactionReport {
            before_superseded,
            after_superseded,
            removed: usize::try_from(removed).unwrap_or(usize::MAX),
            vacuumed: true,
        })
    }

    /// Admit an operator-created work item through the work ledger in a single
    /// immediate transaction.
    ///
    /// # Errors
    /// Returns a diagnostic string when repository enrollment, text bounds,
    /// priority (`1..=255`), budget (`1..=10`), permitted paths, or SQLite fail.
    pub fn admit_operator_work(
        &mut self,
        spec: &OperatorWorkSpec,
        caller_actor: &str,
        _now_ms: u64,
    ) -> Result<(ContentId, AdmissionDecision, ImplementationWork), String> {
        if !self.enrollment.repositories.contains(&spec.repository) {
            return Err(format!(
                "implementation_unenrolled: repository `{}` is not enrolled for implementation",
                spec.repository
            ));
        }
        if spec.title.trim().is_empty()
            || spec.title.len() > MAX_TITLE_BYTES
            || spec.title.contains('\0')
        {
            return Err(
                "work_invalid: title must be non-empty, within bounds, and free of NUL bytes"
                    .to_owned(),
            );
        }
        if spec.requested_outcome.trim().is_empty()
            || spec.requested_outcome.len() > MAX_OUTCOME_BYTES
            || spec.requested_outcome.contains('\0')
        {
            return Err(
                "work_invalid: requested_outcome must be non-empty, within bounds, and free of NUL bytes"
                    .to_owned(),
            );
        }
        let priority = validate_work_priority(spec.priority)?;
        let budget_attempts = u8::try_from(spec.budget_attempts)
            .ok()
            .filter(|attempts| (1..=MAX_ATTEMPTS_BOUND).contains(attempts))
            .ok_or_else(|| {
                format!(
                    "work_budget_invalid: budget_attempts must be between 1 and {MAX_ATTEMPTS_BOUND}"
                )
            })?;
        let actor = if self.enrollment.actors.contains(caller_actor) {
            caller_actor.to_owned()
        } else if self.enrollment.actors.contains("operator") {
            "operator".to_owned()
        } else {
            self.enrollment
                .actors
                .iter()
                .next()
                .cloned()
                .ok_or_else(|| {
                    "implementation_unenrolled: no enrolled actor is configured".to_owned()
                })?
        };
        let native_id =
            operator_work_native_id(&spec.repository, &spec.title, &spec.requested_outcome);
        let source_version = ContentId::from_blake3_hex(&native_id)
            .map_err(|err| format!("work_invalid: {}: {}", err.code, err.message))?;
        let source_ref = SourceRef {
            kind: WorkSourceKind::CairnArtifact,
            source: ExternalRef::new("kiln", "operator_work", &native_id).map_err(diagnostic)?,
            native_id,
            version: source_version,
        };
        let mut permitted_effects = std::collections::BTreeSet::from(["write_source".to_owned()]);
        if spec.interactive {
            permitted_effects.insert(INTERACTIVE_AGENT_EFFECT.to_owned());
        }
        let project = spec
            .repository
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or(&spec.repository)
            .chars()
            .take(100)
            .collect();
        let acceptance_statement =
            truncate_utf8_bytes(&spec.requested_outcome, MAX_OBLIGATION_BYTES);

        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let verification_profile = ledger
            .current()
            .find(|existing| existing.repository == spec.repository)
            .map(|existing| existing.verification_profile.clone())
            .unwrap_or_else(default_operator_verification_profile);

        let work = ImplementationWork {
            schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor,
            repository: spec.repository.clone(),
            project,
            base: None,
            title: spec.title.clone(),
            requested_outcome: spec.requested_outcome.clone(),
            acceptance: vec![AcceptanceObligation {
                id: "operator_outcome".to_owned(),
                statement: acceptance_statement,
            }],
            dependencies: Vec::new(),
            permitted_paths: spec.permitted_paths.clone(),
            permitted_effects,
            verification_profile,
            budget: WorkBudget {
                attempts: budget_attempts,
                minutes_per_attempt: OPERATOR_WORK_MINUTES_PER_ATTEMPT,
            },
            terminal_policy: TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![source_ref],
        };
        let identity = work.identity().map_err(diagnostic)?;
        let decision = ledger.admit(&work, None, &enrollment).map_err(diagnostic)?;
        if matches!(
            decision,
            AdmissionDecision::Admitted { .. } | AdmissionDecision::Superseded { .. }
        ) {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        transaction.commit().map_err(text)?;
        Ok((identity, decision, work))
    }

    /// Update the priority (`1..=255`) of an active work item by bumping
    /// `revision + 1` and admitting it through `WorkLedger`.
    ///
    /// # Errors
    /// Returns a diagnostic when `priority` is out of range, `work_id` is not
    /// active, or SQLite fails to commit.
    pub fn reprioritize_work(
        &mut self,
        work_id: &ContentId,
        priority: u16,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        let priority = validate_work_priority(priority)?;
        self.mutate_active_work(work_id, |work, _| {
            work.priority = priority;
            Ok(())
        })
    }

    /// Increase an active work item's attempt budget (`budget.attempts`) by
    /// `add_attempts` above `max(consumed_attempts, current_budget)`, capped at
    /// `MAX_ATTEMPTS_BOUND` (`10`), on `revision + 1`.
    ///
    /// # Errors
    /// Returns a diagnostic when `add_attempts == 0`, the budget is already at
    /// `MAX_ATTEMPTS_BOUND`, `work_id` is not active, or SQLite fails to commit.
    pub fn reset_work_budget(
        &mut self,
        work_id: &ContentId,
        add_attempts: u32,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        if add_attempts == 0 {
            return Err("work_budget_invalid: add_attempts must be at least 1".to_owned());
        }
        self.mutate_active_work(work_id, |work, attempts| {
            let key = work.canonical_key().map_err(diagnostic)?;
            let consumed = attempts.consumed_attempts(&key);
            let base = u32::from(consumed).max(u32::from(work.budget.attempts));
            let max_attempts = u32::from(MAX_ATTEMPTS_BOUND);
            if base >= max_attempts {
                return Err(format!(
                    "work_budget_maxed: work item is already at maximum attempt budget ({MAX_ATTEMPTS_BOUND})"
                ));
            }
            let next = base.saturating_add(add_attempts).min(max_attempts);
            work.budget.attempts = u8::try_from(next).map_err(text)?;
            Ok(())
        })
    }

    /// Toggle `interactive_agent` in `permitted_effects` (and optionally
    /// replace `permitted_paths`) for an active work item on `revision + 1`.
    ///
    /// # Errors
    /// Returns a diagnostic when `work_id` is not active, `permitted_paths`
    /// fails validation, or SQLite fails to commit.
    pub fn promote_work_fleet(
        &mut self,
        work_id: &ContentId,
        interactive: bool,
        permitted_paths: Option<Vec<String>>,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        self.mutate_active_work(work_id, |work, _| {
            if interactive {
                work.permitted_effects
                    .insert(INTERACTIVE_AGENT_EFFECT.to_owned());
            } else {
                work.permitted_effects.remove(INTERACTIVE_AGENT_EFFECT);
            }
            if let Some(paths) = permitted_paths {
                work.permitted_paths = paths;
            }
            Ok(())
        })
    }

    /// Retire an active work item from `WorkLedger` while preserving referenced
    /// attempt history in `superseded`.
    ///
    /// # Errors
    /// Returns a diagnostic when `reason` is empty/invalid, `work_id` is not
    /// active in `WorkLedger`, or SQLite fails to commit.
    pub fn cancel_work(
        &mut self,
        work_id: &ContentId,
        reason: &str,
        _now_ms: u64,
    ) -> Result<ImplementationWork, String> {
        if reason.trim().is_empty()
            || reason.len() > MAX_TITLE_BYTES
            || reason.chars().any(char::is_control)
        {
            return Err(
                "work_cancel_reason_invalid: reason must be non-empty, within bounds, and free of control characters"
                    .to_owned(),
            );
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let retired = ledger
            .retire_work(work_id, &referenced_work)
            .ok_or_else(|| "work_not_found: work item is not active in the ledger".to_owned())?;
        save(&transaction, WORK_KIND, work_version, &ledger)?;
        transaction.commit().map_err(text)?;
        Ok(retired)
    }

    fn mutate_active_work(
        &mut self,
        work_id: &ContentId,
        mutate: impl FnOnce(&mut ImplementationWork, &AttemptLedger) -> Result<(), String>,
    ) -> Result<WorkMutationOutcome, String> {
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let existing = ledger
            .find_current_by_identity(work_id)
            .cloned()
            .ok_or_else(|| "work_not_found: work item is not active in the ledger".to_owned())?;
        let mut updated = existing.clone();
        updated.revision = existing
            .revision
            .checked_add(1)
            .ok_or_else(|| "work_revision_overflow: work revision overflow".to_owned())?;
        mutate(&mut updated, &attempts)?;
        let decision = ledger
            .admit(&updated, None, &enrollment)
            .map_err(diagnostic)?;
        let (new_work_id, resulting_work) = match &decision {
            AdmissionDecision::Admitted { identity, .. }
            | AdmissionDecision::Superseded { identity, .. } => {
                save(&transaction, WORK_KIND, work_version, &ledger)?;
                (identity.clone(), updated)
            }
            AdmissionDecision::Duplicate { identity } => (identity.clone(), existing),
            AdmissionDecision::Stale { current } => (current.clone(), existing),
        };
        transaction.commit().map_err(text)?;
        Ok(WorkMutationOutcome {
            work_id: work_id.clone(),
            new_work_id,
            work: resulting_work,
        })
    }

    /// Transactional currentness observation, not a physical resource grant.
    /// A caller must separately reserve its effect before external transport.
    pub fn authorize_current(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<ImplementationAttempt, String> {
        self.with_attempt_ledger_read(|attempts| {
            if !attempts.is_current(identity, fence, now_ms) {
                return Err(kiln_core::types::Diagnostic::new(
                    "implementation_fence_stale",
                    "attempt.fence",
                    "attempt does not own the current unexpired claim",
                ));
            }
            attempts.get(identity).cloned().ok_or_else(|| {
                kiln_core::types::Diagnostic::new(
                    "implementation_attempt_missing",
                    "attempt.identity",
                    "attempt is not retained",
                )
            })
        })
    }

    /// Resolve the frozen contract for one current active unexpired claim.
    /// Historical work is available only for an explicitly retained FinishActive
    /// supersession; this never authorizes publication of superseded results.
    // r[impl kiln.implementation.current_authority]
    pub fn active_work(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<ImplementationWork, String> {
        self.with_ledgers_read(|work, attempts| {
            let refusal = || kiln_core::types::Diagnostic::new(
                "implementation_frozen_work_stale", "attempt.work",
                "frozen work requires a current active claim and explicit finish-active lineage",
            );
            if !attempts.is_current(identity, fence, now_ms) { return Err(refusal()); }
            let attempt = attempts.get(identity).ok_or_else(refusal)?;
            let current = work.get(&attempt.canonical_key).ok_or_else(refusal)?;
            if current.identity()? == attempt.work_identity && current.revision == attempt.work_revision {
                return Ok(current.clone());
            }
            if attempt.superseded_by != Some(current.revision) || current.revision <= attempt.work_revision {
                return Err(refusal());
            }
            let mut frozen = work.superseded().iter().filter(|retained| {
                retained.revision == attempt.work_revision && retained.base == attempt.base
                    && retained.identity().is_ok_and(|id| id == attempt.work_identity)
                    && retained.canonical_key().is_ok_and(|key| key == attempt.canonical_key)
            });
            let retained = frozen.next().ok_or_else(refusal)?;
            if frozen.next().is_some() { return Err(refusal()); }
            Ok(retained.clone())
        })
    }

    /// Record an independently observed provider termination; never infer it
    /// from a timeout, expired lease, failed cancellation or missing process.
    pub fn reconcile_unknown(
        &mut self,
        identity: &ContentId,
        fence: u64,
        termination: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.reconcile_unknown(identity, fence, termination)
        })?;
        grant_issuance::resolve_unknown_for_attempt(&self.database, identity, termination)
    }

    /// Retain immutable operator-admitted resource/profile requirements for an
    /// exact current work version. Readiness never grants provider resources.
    pub fn attach_work_needs(
        &mut self,
        attachment: &kiln_core::inventory::WorkNeedsAttachment,
    ) -> Result<ContentId, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (admission, _) =
            load::<kiln_core::fair_admission::AdmissionLedger>(&transaction, "fair-admission-v1")?;
        let policy = admission
            .policy
            .as_ref()
            .ok_or("requirements need a current admitted policy")?
            .identity()
            .map_err(diagnostic)?;
        let current = work
            .current()
            .find(|work| {
                work.identity()
                    .is_ok_and(|id| id == attachment.work_identity)
                    && work.revision == attachment.work_revision
            })
            .ok_or("requirements do not bind current admitted work")?;
        attachment
            .validate_for(
                &current.identity().map_err(diagnostic)?,
                current.revision,
                &policy,
            )
            .map_err(text)?;
        let identity = attachment.identity().map_err(text)?;
        let key = format!(
            "needs:{}:{}",
            attachment.work_identity.as_str(),
            policy.as_str()
        );
        let (existing, version) =
            load::<Option<kiln_core::inventory::WorkNeedsAttachment>>(&transaction, &key)?;
        if existing
            .as_ref()
            .is_some_and(|existing| existing != attachment)
        {
            return Err("work version already has different admitted requirements".to_string());
        }
        if existing.is_none() {
            save(&transaction, &key, version, &Some(attachment))?;
        }
        transaction.commit().map_err(text)?;
        Ok(identity)
    }

    /// Return only requirements matching the current work and caller-selected
    /// policy. Historical attachments remain auditable but cannot explain new work.
    pub fn work_needs(
        &mut self,
        work_identity: &ContentId,
        policy_identity: &ContentId,
    ) -> Result<Option<kiln_core::inventory::WorkNeedsAttachment>, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (admission, _) =
            load::<kiln_core::fair_admission::AdmissionLedger>(&transaction, "fair-admission-v1")?;
        let policy = admission
            .policy
            .as_ref()
            .ok_or("requirements need a current admitted policy")?
            .identity()
            .map_err(diagnostic)?;
        if &policy != policy_identity {
            return Err("requirements policy is no longer current".into());
        }
        let current = work
            .current()
            .find(|work| work.identity().is_ok_and(|id| &id == work_identity))
            .ok_or("work identity is not current")?;
        let key = format!("needs:{}:{}", work_identity.as_str(), policy.as_str());
        let (attachment, _) =
            load::<Option<kiln_core::inventory::WorkNeedsAttachment>>(&transaction, &key)?;
        if let Some(attachment) = &attachment {
            attachment
                .validate_for(work_identity, current.revision, policy_identity)
                .map_err(text)?;
        }
        transaction.commit().map_err(text)?;
        Ok(attachment)
    }

    /// Persist the transport intent and, for a fresh start, its launch in the
    /// same transaction. `Recover` after a possible prior dispatch carries the
    /// recorded launch; the caller MUST recover with it instead of dispatching.
    /// The launch sends no frozen request of its own.
    pub fn begin_dispatch_transport(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        launch: Option<&kiln_core::implementation::TransportLaunch>,
    ) -> Result<kiln_core::implementation::TransportStart, String> {
        self.begin_dispatch_transport_sending(identity, fence, now_ms, plan, launch, None)
    }

    /// [`Self::begin_dispatch_transport`] for a launch that sends `request`:
    /// a fresh start records it for that launch in the same transaction as
    /// the intent and launch, under its own implementation-state kind.
    pub fn begin_dispatch_transport_sending(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        launch: Option<&kiln_core::implementation::TransportLaunch>,
        request: Option<&kiln_core::implementation::FrozenRequest>,
    ) -> Result<kiln_core::implementation::TransportStart, String> {
        self.with_launches(|attempts, launches, requests| {
            let previously_started =
                attempts.begin_dispatch_transport(identity, fence, now_ms, plan)?;
            let start = launches.start(identity, previously_started, launch)?;
            requests.record(identity, &start, launch, request);
            Ok(start)
        })
    }

    /// The launch recorded for an attempt, if any. It directs recovery only
    /// while the attempt's transport intent exists.
    pub fn dispatch_launch(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<kiln_core::implementation::TransportLaunch>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (launches, _) = load::<kiln_core::implementation::TransportLaunches>(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
        )?;
        transaction.commit().map_err(text)?;
        Ok(launches.recall(identity))
    }

    /// The request file the attempt's recorded launch sent, only while its
    /// transport intent and that exact launch are recorded. `None` for a
    /// launch an earlier binary recorded: it sent the admitted request.
    pub fn dispatch_request(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<kiln_core::implementation::FrozenRequest>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<kiln_core::implementation::TransportLaunches>(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
        )?;
        let (requests, _) = load::<kiln_core::implementation::TransportRequests>(
            &transaction,
            TRANSPORT_REQUEST_KIND,
        )?;
        transaction.commit().map_err(text)?;
        Ok(requests.recall(
            identity,
            launches.recall(identity).as_ref(),
            attempts.dispatch_requires_recovery(identity),
        ))
    }

    /// The attempt, its transport intent, recorded launch and sent request
    /// from one read transaction that saves nothing, so a read-only ledger
    /// ([`Self::open_read_only`]) answers it. `None` for an attempt the
    /// ledger does not hold.
    pub fn dispatch_record(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<DispatchRecord>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<kiln_core::implementation::TransportLaunches>(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
        )?;
        let (requests, _) = load::<kiln_core::implementation::TransportRequests>(
            &transaction,
            TRANSPORT_REQUEST_KIND,
        )?;
        transaction.commit().map_err(text)?;
        let Some(attempt) = attempts.get(identity).cloned() else {
            return Ok(None);
        };
        let transport_started = attempts.dispatch_requires_recovery(identity);
        let launch = launches.recall(identity);
        let request = requests.recall(identity, launch.as_ref(), transport_started);
        Ok(Some(DispatchRecord {
            attempt,
            transport_started,
            launch,
            request,
        }))
    }

    /// Install or remove the optional mirror observer.
    pub fn set_mirror(&mut self, mirror: Option<Box<dyn MirrorObserver>>) {
        self.mirror = mirror;
    }

    /// Install or remove the optional swarm overlap check.
    ///
    /// The check runs before an exact campaign claim and returns a cause when an
    /// open external claim overlaps the work. It cannot approve or widen work.
    pub fn set_overlap(&mut self, overlap: Option<OverlapCheck>) {
        self.overlap = overlap;
    }

    fn mirror_reconcile(&mut self, now_ms: u64) {
        if self.mirror.is_none() {
            return;
        }
        let Ok(snapshots) = self.swarm_snapshots() else {
            return;
        };
        if let Some(observer) = self.mirror.as_mut() {
            let _ = observer.reconcile(&snapshots, now_ms);
        }
    }

    /// Claim the highest-ranked eligible work unit that is not already claimed.
    ///
    /// A second scheduler receives `None` when no other eligible work remains.
    // r[impl kiln.implementation.durable_store]
    pub fn claim_next(
        &mut self,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<Option<ImplementationAttempt>, String> {
        Ok(self
            .claim_next_deferred(now_ms, lease_ms, &|_| None)?
            .attempt)
    }

    /// Claim the next eligible work unit, deferring candidates the caller names.
    ///
    /// A deferred candidate keeps its cause for operator output and does not
    /// consume budget or a lease. Everything else matches [`Self::claim_next`].
    /// The new claim is admitted as an exact `ClaimAcquire` invocation inside
    /// the claim transaction; a denial commits nothing.
    ///
    /// # Errors
    /// Returns the ledger diagnostic when admission fails for a reason other
    /// than another claimant, exhausted budget, prior verification or recovery,
    /// or the redacted authority refusal for the selected claim.
    pub fn claim_next_deferred(
        &mut self,
        now_ms: u64,
        lease_ms: u64,
        defer: &dyn Fn(&ImplementationWork) -> Option<String>,
    ) -> Result<ClaimSelection, String> {
        let lease = lease_ms.to_string();
        let selection = self.with_claim_ledgers(|ledger, attempts, governed, authority, profile| {
            let expired = attempts.expire(now_ms)?;
            let mut attempts_mutated = !expired.is_empty();
            let mut deferred = Vec::new();
            for row in ledger.ranked() {
                let Some(work) = ledger
                    .current()
                    .find(|work| {
                        work.identity()
                            .is_ok_and(|identity| identity == row.identity)
                    })
                    .cloned()
                else {
                    continue;
                };
                if let Some(cause) = defer(&work) {
                    let identity = work
                        .identity()
                        .map(|identity| identity.as_str().to_owned())
                        .unwrap_or_default();
                    deferred.push((identity, cause));
                    continue;
                }
                // r[impl kiln.admission.host_owner]
                // A host-owner policy counts only claims made through admission.
                if governed {
                    return Err(kiln_core::types::Diagnostic::new(
                        "host_owner_admission_required",
                        "attempt.claim",
                        "a host-owner admission policy governs this store; claim through admission",
                    ));
                }
                match attempts.claim(&work, now_ms, lease_ms) {
                    Ok(attempt) => {
                        admission::authorize_claim(
                            ledger,
                            authority,
                            profile,
                            Some(&attempt),
                            &[&lease],
                            now_ms,
                        )?;
                        attempts_mutated = true;
                        return Ok((
                            ClaimSelection {
                                attempt: Some(attempt),
                                deferred,
                            },
                            attempts_mutated,
                        ));
                    }
                    Err(error)
                        if matches!(
                            error.code.as_str(),
                            "implementation_already_claimed"
                                | "implementation_budget_exhausted"
                                | "implementation_already_verified"
                                | "implementation_reconciliation_required"
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok((
                ClaimSelection {
                    attempt: None,
                    deferred,
                },
                attempts_mutated,
            ))
        })?;
        if selection.attempt.is_some() {
            self.mirror_reconcile(now_ms);
        }
        Ok(selection)
    }

    /// Return every attempt with the work facts a swarm mirror needs.
    ///
    /// # Errors
    /// Returns the ledger diagnostic when the store cannot be read.
    pub fn swarm_snapshots(
        &mut self,
    ) -> Result<Vec<kiln_core::implementation::swarm::AttemptSnapshot>, String> {
        self.with_ledgers_read(|ledger, attempts| {
            let mut snapshots = Vec::new();
            for attempt in attempts.attempts() {
                let Some(work) = ledger.current().find(|work| {
                    work.identity()
                        .is_ok_and(|identity| identity == attempt.work_identity)
                }) else {
                    continue;
                };
                let scope = work
                    .permitted_paths
                    .first()
                    .cloned()
                    .unwrap_or_else(|| work.project.clone());
                let base_revision = attempt
                    .base
                    .as_ref()
                    .map(|base| base.native_id.as_str().to_owned())
                    .unwrap_or_default();
                let lease_ms = attempt.lease_until_ms.saturating_sub(attempt.claimed_at_ms);
                let lease_minutes = u32::try_from((lease_ms / 60_000).max(1)).unwrap_or(u32::MAX);
                snapshots.push(kiln_core::implementation::swarm::AttemptSnapshot {
                    identity: attempt.identity.as_str().to_owned(),
                    fence: attempt.fence,
                    terminal: !attempt.phase.is_active(),
                    repository: work.repository.clone(),
                    scope,
                    base_revision,
                    lease_minutes,
                });
            }
            Ok(snapshots)
        })
    }

    pub fn renew(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<u64, String> {
        let facts = self.authority_facts(identity, fence)?;
        let lease = lease_ms.to_string();
        let request = facts.request(
            ProtectedOperation::ClaimRenew,
            identity.as_str(),
            NO_EXPECTED_TARGET,
            &[&lease],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| attempts.renew(identity, fence, now_ms, lease_ms))
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Reserve one provider dispatch for a current attempt.
    ///
    /// The reservation's exact `Dispatch` request is admitted inside the
    /// transaction that writes it, after the attempt ledger's fence and phase
    /// checks and before anything is saved; a denial saves nothing.
    ///
    /// # Errors
    /// Returns the ledger refusal or the redacted authority denial.
    pub fn reserve_dispatch(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        provider_profile: &kiln_core::types::ProviderProfileId,
    ) -> Result<DispatchReservation, String> {
        self.with_dispatch_ledgers(now_ms, true, |work, attempts, gate| {
            let reservation = attempts
                .reserve_dispatch(identity, fence, now_ms, plan, provider_profile)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            let work = authority_bridge::frozen_work(work, attempt)
                .ok_or("authority: attempt work missing")?;
            authorize_reservation(gate, work, attempt, &reservation)?;
            Ok(reservation)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit and reserve one bounded dispatch plan for a current attempt.
    ///
    /// Like [`Self::reserve_dispatch`], the exact `Dispatch` request is
    /// admitted inside the reserving transaction before anything is saved. A
    /// session admitted by [`Self::authorize_dispatch_plan`] for the same
    /// request is revalidated rather than granted twice.
    ///
    /// # Errors
    /// Returns the attachment, ledger or redacted authority refusal.
    pub fn reserve_dispatch_plan(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ImplementationDispatchPlan,
    ) -> Result<DispatchReservation, String> {
        if let Some(execution) = &plan.execution {
            let retained =
                self.work_needs(&plan.work_identity, &execution.requirements.policy_identity)?;
            if retained.as_ref() != Some(&execution.requirements) {
                return Err("dispatch requirements differ from current admitted attachment".into());
            }
        }
        self.with_dispatch_ledgers(now_ms, true, |_, attempts, gate| {
            let reservation = attempts
                .reserve_dispatch_plan(work, identity, fence, now_ms, plan)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            authorize_reservation(gate, work, attempt, &reservation)?;
            Ok(reservation)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit the exact `Dispatch` request [`Self::reserve_dispatch_plan`]
    /// will make for `plan`, changing no attempt or reservation state.
    ///
    /// A shell that reads a credential before reserving calls this first, so
    /// an authority denial happens before the credential is read. The
    /// reservation then revalidates this session in its own transaction.
    ///
    /// # Errors
    /// Returns the ledger refusal the reservation would return or the
    /// redacted authority denial.
    pub fn authorize_dispatch_plan(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ImplementationDispatchPlan,
    ) -> Result<(), String> {
        self.with_dispatch_ledgers(now_ms, false, |work, attempts, gate| {
            let work = work
                .current()
                .chain(work.superseded().iter())
                .find(|work| {
                    work.identity()
                        .is_ok_and(|work_identity| work_identity == plan.work_identity)
                })
                .ok_or("authority: dispatch plan work is not retained")?;
            // The reservation is computed on this transaction's copy of the
            // ledger, which is never saved.
            let reservation = attempts
                .reserve_dispatch_plan(work, identity, fence, now_ms, plan)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            authorize_reservation(gate, work, attempt, &reservation)
        })
    }

    pub fn dispatch_plan(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<ImplementationDispatchPlan>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.dispatch_plan(identity).cloned()))
    }

    pub fn dispatch_requires_recovery(&mut self, identity: &ContentId) -> Result<bool, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.dispatch_requires_recovery(identity)))
    }

    pub fn dispatch_reservation(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<DispatchReservation>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.dispatch_reservation(identity).cloned())
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Record the started execution of a reserved dispatch: the durable
    /// launch record.
    ///
    /// The exact `Dispatch` request for the reservation's effect and this
    /// workflow is admitted inside the recording transaction, after the
    /// attempt ledger's checks and before anything is saved; a denial records
    /// nothing.
    ///
    /// # Errors
    /// Returns the ledger refusal or the redacted authority denial.
    pub fn start_execution(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        workflow: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        self.with_dispatch_ledgers(now_ms, true, |work, attempts, gate| {
            attempts
                .start_execution(identity, fence, now_ms, workflow)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            let work = authority_bridge::frozen_work(work, attempt)
                .ok_or("authority: attempt work missing")?;
            let plan = attempt
                .dispatch
                .as_ref()
                .map(|dispatch| dispatch.plan.as_str())
                .unwrap_or_default();
            authority_bridge::authorize_dispatch(
                gate,
                work,
                attempt,
                &[
                    plan,
                    workflow.provider_namespace.as_str(),
                    workflow.native_kind.as_str(),
                    workflow.native_id.as_str(),
                ],
            )
        })
    }

    pub fn reconcile_dispatch(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        observed: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        // r[impl kiln.implementation.authority.reconcile]
        // Adopting an observed run settles the original dispatch effect: a
        // fresh invocation (new nonce) bound to the same reservation effect.
        let facts = self.authority_facts(identity, fence)?;
        let effect = facts
            .attempt
            .dispatch
            .as_ref()
            .map(|dispatch| dispatch.effect_id.as_str().to_string())
            .ok_or("dispatch reconciliation requires a durable reservation")?;
        let request = facts.request(
            ProtectedOperation::Dispatch,
            &effect,
            NO_EXPECTED_TARGET,
            &[
                observed.provider_namespace.as_str(),
                observed.native_kind.as_str(),
                observed.native_id.as_str(),
            ],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.reconcile_dispatch(identity, fence, now_ms, observed)
        })
    }

    /// End an attempt whose provider states that no worker effect of it can
    /// have started; see `AttemptLedger::settle_dispatch_without_execution`.
    pub fn settle_dispatch_without_execution(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let result = self.with_launches(|attempts, launches, requests| {
            attempts.settle_dispatch_without_execution(identity, fence, now_ms, cause)?;
            launches.remove(identity);
            requests.remove(identity);
            Ok(())
        });
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn observe_metrics(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        usage: AttemptUsage,
        traces: Vec<kiln_core::types::ExternalRef>,
    ) -> Result<AttemptMetrics, String> {
        self.with_attempt_ledger_read(|attempts| {
            attempts.observe_metrics(identity, fence, now_ms, usage, traces)
        })
    }

    pub fn record_metrics(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        usage: AttemptUsage,
        traces: Vec<kiln_core::types::ExternalRef>,
    ) -> Result<AttemptMetrics, String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_metrics(identity, fence, now_ms, usage, traces)
        })
    }

    pub fn metrics(&mut self, identity: &ContentId) -> Result<Option<AttemptMetrics>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.metrics(identity).cloned()))
    }

    /// Observe a claim-time window without rewriting ledgers or row versions.
    pub fn metrics_report(
        &mut self,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<kiln_core::implementation::AttemptReport, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let report = kiln_core::implementation::AttemptReport::observe(&attempts, from_ms, to_ms)
            .map_err(diagnostic)?;
        transaction.commit().map_err(text)?;
        Ok(report)
    }

    /// Retain exact-fence worker metadata atomically, without granting authority.
    pub fn record_worker_observation(
        &mut self,
        identity: &ContentId,
        fence: u64,
        observation: &WorkerObservation,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_worker_observation(identity, fence, observation)
        })
    }

    /// Retain an independent verifier observation, not accepted CI evidence.
    pub fn record_verification_outcome(
        &mut self,
        identity: &ContentId,
        fence: u64,
        outcome: VerificationOutcome,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_verification_outcome(identity, fence, outcome)
        })
    }

    pub fn admit_candidate_handoff(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let handoff_identity =
            kiln_core::implementation::admit_candidate_handoff(work, &facts.attempt, handoff)
                .map_err(diagnostic)?;
        let request = facts.request(
            ProtectedOperation::CandidateSubmit,
            handoff_identity.as_str(),
            NO_EXPECTED_TARGET,
            &[handoff_identity.as_str()],
            Some(&handoff.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.admit_candidate_handoff(work, identity, fence, now_ms, handoff)
        })
    }

    // The preparation boundary intentionally names every exact input; bundling
    // them into a DTO would only move the same fields behind one name.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_publication(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
        verification: &CandidateVerification,
        plan: &PublicationPlan,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let expected = format!("refs/heads/{}@absent", plan.branch);
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            plan.handoff.as_str(),
            &expected,
            &[
                plan.handoff.as_str(),
                plan.verification.as_str(),
                plan.base_branch.as_str(),
                plan.branch.as_str(),
                plan.title.as_str(),
                plan.body.as_str(),
            ],
            Some(&plan.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        if stack_publication::has_retained_stack_plan(&transaction, identity)? {
            return Err("single-PR publication conflicts with retained stack publication".into());
        }
        let result = attempts
            .prepare_publication(kiln_core::implementation::PreparePublicationInput {
                work,
                identity,
                fence,
                handoff,
                verification,
                plan,
            })
            .map_err(diagnostic)?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub fn publication_record(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<PublicationRecord>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.publication_record(identity).cloned()))
    }

    pub fn record_integration(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        receipt: &IntegrationReceipt,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let expected = format!(
            "{}@{}",
            receipt.base_ref,
            receipt.merge_commit.native_id.as_str()
        );
        let request = facts.request(
            ProtectedOperation::IntegrationLand,
            receipt.pull_request.native_id.as_str(),
            &expected,
            &[
                receipt.handoff.as_str(),
                receipt.verification.as_str(),
                receipt.pull_request.provider_namespace.as_str(),
                receipt.pull_request.native_id.as_str(),
                receipt.merge_commit.native_id.as_str(),
                receipt.base_ref.as_str(),
            ],
            Some(&receipt.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_integration(work, identity, fence, receipt)
        })
    }

    pub fn integration_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<IntegrationReceipt>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.integration_receipt(identity).cloned())
        })
    }

    pub fn record_source_status(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &SourceStatusPlan,
        receipt: &SourceStatusReceipt,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let observed = receipt.observed_revision.to_string();
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            plan.source.native_id.as_str(),
            &observed,
            &[
                plan.source.native_id.as_str(),
                receipt.state.as_str(),
                &observed,
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_source_status(work, identity, fence, plan, receipt)
        })
    }

    pub fn source_status_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<SourceStatusReceipt>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.source_status_receipt(identity).cloned())
        })
    }

    pub fn record_branch_published(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        remote_head: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            identity.as_str(),
            remote_head.native_id.as_str(),
            &[
                remote_head.provider_namespace.as_str(),
                remote_head.native_kind.as_str(),
                remote_head.native_id.as_str(),
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_branch_published(identity, fence, remote_head)
        })
    }

    pub fn record_pull_request_published(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        pull_request: &kiln_core::types::ExternalRef,
        head: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            pull_request.native_id.as_str(),
            head.native_id.as_str(),
            &[
                pull_request.provider_namespace.as_str(),
                pull_request.native_id.as_str(),
                head.native_id.as_str(),
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_pull_request_published(identity, fence, pull_request, head)
        })
    }

    pub fn record_verification(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
        verification: &CandidateVerification,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let verification_identity = kiln_core::implementation::admit_candidate_verification(
            work,
            &facts.attempt,
            handoff,
            verification,
        )
        .map_err(diagnostic)?;
        let request = facts.request(
            ProtectedOperation::VerificationAdmit,
            verification_identity.as_str(),
            NO_EXPECTED_TARGET,
            &[verification_identity.as_str()],
            Some(&handoff.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let result = self.with_attempt_ledger(|attempts| {
            attempts.record_verification(kiln_core::implementation::RecordVerificationInput {
                work,
                identity,
                fence,
                now_ms,
                handoff,
                verification,
            })
        });
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn verification_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<CandidateVerification>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.verification_receipt(identity).cloned())
        })
    }

    pub fn candidate_handoff(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<CandidateHandoff>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.candidate_handoff(identity).cloned()))
    }

    pub fn produce_candidate(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        candidate: &kiln_core::types::ExternalRef,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.produce_candidate(identity, fence, now_ms, candidate)
        })
    }

    pub fn begin_verification(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| attempts.begin_verification(identity, fence, now_ms))
    }

    pub fn fail(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        class: kiln_core::implementation::FailureClass,
        cause: &str,
    ) -> Result<(), String> {
        let result = self
            .with_attempt_ledger(|attempts| attempts.fail(identity, fence, now_ms, class, cause));
        if result.is_ok() {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                identity,
                class == kiln_core::implementation::FailureClass::Unknown,
                now_ms,
            )?;
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn block(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let result =
            self.with_attempt_ledger(|attempts| attempts.block(identity, fence, now_ms, cause));
        if result.is_ok() {
            grant_issuance::fence_or_revoke_for_attempt(&self.database, identity, false, now_ms)?;
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn cancel(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let request = facts.request(
            ProtectedOperation::AttemptCancel,
            identity.as_str(),
            NO_EXPECTED_TARGET,
            &[cause],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let result = self.cancel_with_admission(identity, fence, now_ms, cause);
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn supersede(
        &mut self,
        canonical_key: &ContentId,
        new_revision: u64,
        rule: kiln_core::implementation::SupersessionRule,
        now_ms: u64,
    ) -> Result<Option<ContentId>, String> {
        let (superseded, is_unknown) = self.with_attempt_ledger(|attempts| {
            let superseded = attempts.supersede(canonical_key, new_revision, rule, now_ms)?;
            let is_unknown = superseded.as_ref().is_some_and(|attempt_id| {
                attempts.get(attempt_id).is_some_and(|a| {
                    a.failure == Some(kiln_core::implementation::FailureClass::Unknown)
                })
            });
            Ok((superseded, is_unknown))
        })?;
        if let Some(attempt_id) = superseded.as_ref()
            && (rule == kiln_core::implementation::SupersessionRule::AbortActive || is_unknown)
        {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        self.mirror_reconcile(now_ms);
        Ok(superseded)
    }

    /// Expire ended leases and return the active/reconciliation set.
    // r[impl kiln.implementation.recovery]
    pub fn recover(&mut self, now_ms: u64) -> Result<Recovery, String> {
        let (recovery, expired_statuses) = self.with_attempt_ledger(|attempts| {
            let expired = attempts.expire(now_ms)?;
            let statuses: Vec<(ContentId, bool)> = expired
                .iter()
                .map(|id| {
                    let is_unknown = attempts.get(id).is_some_and(|attempt| {
                        attempt.failure == Some(kiln_core::implementation::FailureClass::Unknown)
                    });
                    (id.clone(), is_unknown)
                })
                .collect();
            let active = attempts
                .attempts()
                .filter(|attempt| attempt.phase.is_active())
                .chain(attempts.unresolved())
                .map(|attempt| attempt.identity.clone())
                .collect();
            Ok((Recovery { expired, active }, statuses))
        })?;
        for (attempt_id, is_unknown) in expired_statuses {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        Ok(recovery)
    }

    pub fn work(&mut self) -> Result<WorkLedger, String> {
        self.with_work_ledger_read(|ledger| Ok(ledger.clone()))
    }

    pub fn attempts(&mut self) -> Result<AttemptLedger, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.clone()))
    }

    pub fn attempt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<ImplementationAttempt>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.get(identity).cloned()))
    }

    /// Apply one plan-review command in the work-ledger transaction (#93).
    /// Acceptance only records a decision; a claim still needs ready work.
    // r[impl kiln.implementation.plan_review]
    pub fn plan_review(&mut self, command: &PlanReviewCommand) -> Result<PlanReviewResult, String> {
        self.with_work_ledger(|ledger| ledger.apply_plan_review(command))
    }

    /// Feedback on the latest plan of one exact work version, for its author.
    pub fn plan_feedback(&mut self, work: &ContentId) -> Result<PlanFeedback, String> {
        self.with_work_ledger_read(|ledger| ledger.plan_feedback(work))
    }

    /// Insert or update one minted API token record in `fleet_api_tokens`.
    pub fn upsert_api_token(&mut self, record: &ApiTokenRecord) -> Result<(), String> {
        let role = encode_enum_tag(record.role, "token role")?;
        let allowed_repos_json = serde_json::to_string(&record.allowed_repos).map_err(text)?;
        let created_ms = u64_to_i64(record.created_ms)?;
        let expires_ms = u64_to_i64(record.expires_ms)?;
        let revoked_at_ms = record.revoked_at_ms.map(u64_to_i64).transpose()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_api_tokens (
                    token_id, label, owner, role, allowed_repos_json, digest_blake3,
                    created_ms, expires_ms, revoked_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(token_id) DO UPDATE SET
                    label = excluded.label,
                    owner = excluded.owner,
                    role = excluded.role,
                    allowed_repos_json = excluded.allowed_repos_json,
                    digest_blake3 = excluded.digest_blake3,
                    created_ms = excluded.created_ms,
                    expires_ms = excluded.expires_ms,
                    revoked_at_ms = excluded.revoked_at_ms",
                params![
                    record.token_id,
                    record.label,
                    record.owner,
                    role,
                    allowed_repos_json,
                    record.digest_blake3,
                    created_ms,
                    expires_ms,
                    revoked_at_ms,
                ],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Return all persisted API token records ordered deterministically by creation time.
    pub fn list_api_tokens(&self) -> Result<Vec<ApiTokenRecord>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT token_id, label, owner, role, allowed_repos_json, digest_blake3,
                        created_ms, expires_ms, revoked_at_ms
                 FROM fleet_api_tokens
                 ORDER BY created_ms ASC, token_id ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_api_token_row(row)?);
        }
        Ok(records)
    }

    /// Revoke a persisted API token record via `kiln_core::fleet::tokens::revoke_api_token`.
    pub fn revoke_api_token_record(
        &mut self,
        token_id: &str,
        now_ms: u64,
    ) -> Result<Option<ApiTokenRecord>, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let existing = match transaction.query_row(
            "SELECT token_id, label, owner, role, allowed_repos_json, digest_blake3,
                    created_ms, expires_ms, revoked_at_ms
             FROM fleet_api_tokens
             WHERE token_id = ?1",
            params![token_id],
            |row| Ok(decode_api_token_row(row)),
        ) {
            Ok(decoded) => decoded?,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                transaction.commit().map_err(text)?;
                return Ok(None);
            }
            Err(error) => return Err(text(error)),
        };
        let updated = revoke_api_token(&existing, now_ms).map_err(diagnostic)?;
        let revoked_at_ms = updated.revoked_at_ms.map(u64_to_i64).transpose()?;
        transaction
            .execute(
                "UPDATE fleet_api_tokens SET revoked_at_ms = ?2 WHERE token_id = ?1",
                params![token_id, revoked_at_ms],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)?;
        Ok(Some(updated))
    }

    /// Insert or update one candidate-bound PR approval record in `fleet_pr_approvals`.
    pub fn upsert_pr_approval(&mut self, record: &PrApprovalRecord) -> Result<(), String> {
        let pull_request_number = u64_to_i64(record.pull_request_number)?;
        let association = encode_enum_tag(record.association, "author association")?;
        let status = encode_enum_tag(record.status, "pr approval status")?;
        let decided_ms = record.decided_ms.map(u64_to_i64).transpose()?;
        let created_ms = u64_to_i64(record.created_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_pr_approvals (
                    approval_id, repository, pull_request_number, candidate_id, revision,
                    author, association, status, decided_by, decided_ms, reason, created_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(approval_id) DO UPDATE SET
                    repository = excluded.repository,
                    pull_request_number = excluded.pull_request_number,
                    candidate_id = excluded.candidate_id,
                    revision = excluded.revision,
                    author = excluded.author,
                    association = excluded.association,
                    status = excluded.status,
                    decided_by = excluded.decided_by,
                    decided_ms = excluded.decided_ms,
                    reason = excluded.reason,
                    created_ms = excluded.created_ms",
                params![
                    record.approval_id,
                    record.repository,
                    pull_request_number,
                    record.candidate_id,
                    record.revision,
                    record.author,
                    association,
                    status,
                    record.decided_by,
                    decided_ms,
                    record.reason,
                    created_ms,
                ],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Return all persisted PR approval records ordered deterministically by creation time.
    pub fn list_pr_approvals(&self) -> Result<Vec<PrApprovalRecord>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT approval_id, repository, pull_request_number, candidate_id, revision,
                        author, association, status, decided_by, decided_ms, reason, created_ms
                 FROM fleet_pr_approvals
                 ORDER BY created_ms ASC, approval_id ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_pr_approval_row(row)?);
        }
        Ok(records)
    }

    /// Record or update a realized Nix derivation build hit in `nix_build_reuse`.
    pub fn record_nix_build_reuse(&mut self, hit: &CachedBuildHit) -> Result<(), String> {
        let output_paths_json = serde_json::to_string(&hit.output_paths).map_err(text)?;
        let built_at_ms = u64_to_i64(hit.built_at_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO nix_build_reuse (drv_hash, output_paths_json, built_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(drv_hash) DO UPDATE SET
                    output_paths_json = excluded.output_paths_json,
                    built_at_ms = excluded.built_at_ms",
                params![hit.drv_hash, output_paths_json, built_at_ms],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Look up one previously realized Nix derivation build hit by `drv_hash`.
    pub fn lookup_nix_build_reuse(&self, drv_hash: &str) -> Result<Option<CachedBuildHit>, String> {
        match self.connection.query_row(
            "SELECT drv_hash, output_paths_json, built_at_ms
             FROM nix_build_reuse
             WHERE drv_hash = ?1",
            params![drv_hash],
            |row| {
                let drv_hash: String = row.get(0)?;
                let output_paths_json: String = row.get(1)?;
                let built_at_ms: i64 = row.get(2)?;
                Ok((drv_hash, output_paths_json, built_at_ms))
            },
        ) {
            Ok((drv_hash, output_paths_json, built_at_ms)) => Ok(Some(CachedBuildHit {
                drv_hash,
                output_paths: serde_json::from_str(&output_paths_json).map_err(text)?,
                built_at_ms: i64_to_u64(built_at_ms)?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(text(error)),
        }
    }

    /// Insert or update one remediation attempt record in `fleet_remediation_attempts`.
    ///
    /// Runs in an `IMMEDIATE` SQLite transaction, enforces [`MAX_REMEDIATION_ATTEMPT_ROWS`]
    /// on newly inserted rows, and rejects invalid or out-of-bounds field values.
    ///
    /// # Errors
    /// Returns a diagnostic string when validation fails, the bounded row limit is
    /// reached, or SQLite cannot commit the transaction.
    pub fn record_remediation_attempt(
        &mut self,
        record: &RemediationAttemptRecord,
        repository: &str,
        branch: &str,
        revision: &str,
        work_identity: Option<&str>,
        prompt_summary: &str,
    ) -> Result<(), String> {
        let finished_ms = if record.active {
            None
        } else {
            Some(self.now_ms().max(record.started_ms))
        };
        let row = RemediationAttemptRow {
            record,
            repository,
            branch,
            revision,
            finished_ms,
            work_identity,
            prompt_summary,
        };
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        upsert_remediation_attempt_tx(&transaction, &row, true)?;
        transaction.commit().map_err(text)
    }

    /// Return persisted remediation attempt records ordered deterministically by
    /// `started_ms ASC, attempt_number ASC`, optionally filtered by `fingerprint`.
    ///
    /// # Errors
    /// Returns a diagnostic string when `fingerprint` is invalid or SQLite fails
    /// to read or decode the stored rows.
    pub fn list_remediation_attempts(
        &self,
        fingerprint: Option<&str>,
    ) -> Result<Vec<RemediationAttemptRecord>, String> {
        query_remediation_attempts(&self.connection, fingerprint)
    }

    /// Evaluate a CI or deploy-guard failure report against `policy` and durable
    /// remediation history inside one `IMMEDIATE` SQLite transaction.
    ///
    /// Persists a new active `fleet_remediation_attempts` row with deterministic
    /// `attempt_key` and BLAKE3 `work_identity` only when [`plan_remediation`]
    /// returns [`RemediationDecision::EnqueueRepairWork`]. All non-enqueue
    /// outcomes persist nothing and return `enqueued: false`.
    ///
    /// # Errors
    /// Returns a diagnostic string when input validation fails, the bounded row
    /// limit is reached, or SQLite cannot commit the transaction.
    pub fn enqueue_remediation_work(
        &mut self,
        policy: &RemediationPolicy,
        report: &RemediationFailureReport,
        now_ms: u64,
    ) -> Result<RemediationApplyOutcome, String> {
        let fingerprint = compute_failure_fingerprint(report).map_err(diagnostic)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let history = query_remediation_attempts(&transaction, Some(&fingerprint))?;
        let decision = plan_remediation(policy, report, &history, now_ms).map_err(diagnostic)?;

        let (enqueued, attempt_key, work_identity) = match &decision {
            RemediationDecision::EnqueueRepairWork(plan) => {
                let attempt_key = remediation_attempt_key(&plan.fingerprint, plan.attempt_number);
                let work_identity = remediation_work_identity(&attempt_key, &plan.candidate_id)?;
                let record = RemediationAttemptRecord {
                    fingerprint: plan.fingerprint.clone(),
                    candidate_id: plan.candidate_id.clone(),
                    attempt_number: plan.attempt_number,
                    started_ms: now_ms,
                    active: true,
                };
                let row = RemediationAttemptRow {
                    record: &record,
                    repository: &plan.repository,
                    branch: &plan.branch,
                    revision: &plan.revision,
                    finished_ms: None,
                    work_identity: Some(&work_identity),
                    prompt_summary: &plan.prompt_summary,
                };
                upsert_remediation_attempt_tx(&transaction, &row, false)?;
                (true, Some(attempt_key), Some(work_identity))
            }
            RemediationDecision::Disabled
            | RemediationDecision::BranchNotEligible { .. }
            | RemediationDecision::SkipActiveDuplicate { .. }
            | RemediationDecision::DeferCooldown { .. }
            | RemediationDecision::EscalateOperator { .. } => (false, None, None),
        };

        transaction.commit().map_err(text)?;
        Ok(RemediationApplyOutcome {
            fingerprint,
            decision,
            enqueued,
            attempt_key,
            work_identity,
        })
    }

    pub(crate) fn with_attempt_ledger<T>(
        &mut self,
        apply: impl FnOnce(&mut AttemptLedger) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result =
            apply(&mut attempts).map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    fn with_attempt_ledger_read<T>(
        &mut self,
        apply: impl FnOnce(&AttemptLedger) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result =
            apply(&attempts).map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    fn with_work_ledger<T>(
        &mut self,
        apply: impl FnOnce(&mut WorkLedger) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut work, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let result =
            apply(&mut work).map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, WORK_KIND, work_version, &work)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    fn with_work_ledger_read<T>(
        &mut self,
        apply: impl FnOnce(&WorkLedger) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let result = apply(&work).map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    fn with_ledgers_read<T>(
        &mut self,
        apply: impl FnOnce(&WorkLedger, &AttemptLedger) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result = apply(&work, &attempts)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Read-only work ledger plus mutable attempt ledger, whether a host-owner
    /// admission policy governs every claim, and the selected authority that
    /// admits the claim before it commits. Never serializes or saves `work`,
    /// and saves `attempts` only when the closure reports a mutation.
    fn with_claim_ledgers<T>(
        &mut self,
        apply: impl FnOnce(
            &WorkLedger,
            &mut AttemptLedger,
            bool,
            &mut Option<Box<dyn ProtectedAuthority>>,
            &AuthoritySelection,
        ) -> Result<(T, bool), kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (admission, _) = load::<kiln_core::fair_admission::AdmissionLedger>(
            &transaction,
            admission::ADMISSION_KIND,
        )?;
        let governed = kiln_core::fair_admission::host_owner_governed(&admission)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        let (result, attempts_mutated) = apply(
            &work,
            &mut attempts,
            governed,
            &mut self.authority,
            &self.authority_profile,
        )
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
        if attempts_mutated {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Read-only work ledger plus mutable attempt ledger and a
    /// [`authority_bridge::DispatchGate`] over the selected authority and the
    /// recorded launches, read in the same transaction. `persist` saves
    /// `attempts` after `apply` succeeds (never `work`, which is read-only);
    /// an error from `apply`, including an authority denial, saves nothing.
    /// Without `persist` the transaction is read-only and its ledger copies
    /// are discarded.
    fn with_dispatch_ledgers<T>(
        &mut self,
        now_ms: u64,
        persist: bool,
        apply: impl FnOnce(
            &WorkLedger,
            &mut AttemptLedger,
            &mut authority_bridge::DispatchGate<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let behavior = if persist {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let transaction = self
            .connection
            .transaction_with_behavior(behavior)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<kiln_core::implementation::TransportLaunches>(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
        )?;
        let mut gate = authority_bridge::DispatchGate {
            authority: &mut self.authority,
            profile: &self.authority_profile,
            last: &mut self.authority_last,
            launches: &launches,
            now_ms,
        };
        let result = apply(&work, &mut attempts, &mut gate)?;
        if persist {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Apply one transition to the attempt ledger, the launch records and the
    /// records of the requests those launches sent, in a single transaction.
    /// Only these transitions touch launch and request records; every other
    /// save of `attempts` leaves them as they are.
    fn with_launches<T>(
        &mut self,
        apply: impl FnOnce(
            &mut AttemptLedger,
            &mut kiln_core::implementation::TransportLaunches,
            &mut kiln_core::implementation::TransportRequests,
        ) -> Result<T, kiln_core::types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (mut launches, launch_version) = load::<kiln_core::implementation::TransportLaunches>(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
        )?;
        let (mut requests, request_version) = load::<kiln_core::implementation::TransportRequests>(
            &transaction,
            TRANSPORT_REQUEST_KIND,
        )?;
        let result = apply(&mut attempts, &mut launches, &mut requests)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        save(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
            launch_version,
            &launches,
        )?;
        save(
            &transaction,
            TRANSPORT_REQUEST_KIND,
            request_version,
            &requests,
        )?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }
}

fn load_version(transaction: &Transaction<'_>, kind: &str) -> Result<u64, String> {
    let row = transaction.query_row(
        "SELECT version FROM implementation_state WHERE kind = ?1",
        params![kind],
        |row| row.get::<_, i64>(0),
    );
    match row {
        Ok(version) => u64::try_from(version).map_err(text),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(0),
        Err(error) => Err(text(error)),
    }
}

fn load<T: serde::de::DeserializeOwned + Default>(
    transaction: &Transaction<'_>,
    kind: &str,
) -> Result<(T, u64), String> {
    let row = transaction.query_row(
        "SELECT version, bytes FROM implementation_state WHERE kind = ?1",
        params![kind],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
    );
    match row {
        Ok((version, bytes)) => Ok((
            serde_json::from_slice(&bytes).map_err(text)?,
            u64::try_from(version).map_err(text)?,
        )),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok((T::default(), 0)),
        Err(error) => Err(text(error)),
    }
}

fn save<T: serde::Serialize>(
    transaction: &Transaction<'_>,
    kind: &str,
    version: u64,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(text)?;
    if version > 0 {
        let existing: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT bytes FROM implementation_state WHERE kind = ?1",
                params![kind],
                |row| row.get(0),
            )
            .ok();
        if existing.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
    }
    let version = version
        .checked_add(1)
        .ok_or("implementation state version exhausted")?;
    let version = i64::try_from(version).map_err(text)?;
    transaction
        .execute(
            "INSERT INTO implementation_state (kind, version, bytes) VALUES (?1, ?2, ?3)
             ON CONFLICT(kind) DO UPDATE SET version = excluded.version, bytes = excluded.bytes",
            params![kind, version, bytes],
        )
        .map_err(text)?;
    Ok(())
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn diagnostic(error: kiln_core::types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

fn u64_to_i64(value: u64) -> Result<i64, String> {
    i64::try_from(value).map_err(text)
}

fn i64_to_u64(value: i64) -> Result<u64, String> {
    u64::try_from(value).map_err(text)
}

fn encode_enum_tag<T: serde::Serialize>(value: T, label: &str) -> Result<String, String> {
    match serde_json::to_value(value).map_err(text)? {
        serde_json::Value::String(tag) => Ok(tag),
        other => Err(format!("unexpected serialized {label}: {other}")),
    }
}

fn decode_enum_tag<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

fn decode_api_token_row(row: &rusqlite::Row<'_>) -> Result<ApiTokenRecord, String> {
    let token_id: String = row.get(0).map_err(text)?;
    let label: String = row.get(1).map_err(text)?;
    let owner: String = row.get(2).map_err(text)?;
    let role_raw: String = row.get(3).map_err(text)?;
    let allowed_repos_json: String = row.get(4).map_err(text)?;
    let digest_blake3: String = row.get(5).map_err(text)?;
    let created_ms = i64_to_u64(row.get(6).map_err(text)?)?;
    let expires_ms = i64_to_u64(row.get(7).map_err(text)?)?;
    let revoked_at_ms = row
        .get::<_, Option<i64>>(8)
        .map_err(text)?
        .map(i64_to_u64)
        .transpose()?;
    let role: TokenRole = decode_enum_tag(&role_raw)?;
    let allowed_repos: Vec<String> = serde_json::from_str(&allowed_repos_json).map_err(text)?;
    Ok(ApiTokenRecord {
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

fn decode_pr_approval_row(row: &rusqlite::Row<'_>) -> Result<PrApprovalRecord, String> {
    let approval_id: String = row.get(0).map_err(text)?;
    let repository: String = row.get(1).map_err(text)?;
    let pull_request_number = i64_to_u64(row.get(2).map_err(text)?)?;
    let candidate_id: String = row.get(3).map_err(text)?;
    let revision: String = row.get(4).map_err(text)?;
    let author: String = row.get(5).map_err(text)?;
    let association_raw: String = row.get(6).map_err(text)?;
    let status_raw: String = row.get(7).map_err(text)?;
    let decided_by: Option<String> = row.get(8).map_err(text)?;
    let decided_ms = row
        .get::<_, Option<i64>>(9)
        .map_err(text)?
        .map(i64_to_u64)
        .transpose()?;
    let reason: Option<String> = row.get(10).map_err(text)?;
    let created_ms = i64_to_u64(row.get(11).map_err(text)?)?;
    let association: AuthorAssociation = decode_enum_tag(&association_raw)?;
    let status: PrApprovalStatus = decode_enum_tag(&status_raw)?;
    Ok(PrApprovalRecord {
        approval_id,
        repository,
        pull_request_number,
        candidate_id,
        revision,
        author,
        association,
        status,
        decided_by,
        decided_ms,
        reason,
        created_ms,
    })
}

struct RemediationAttemptRow<'a> {
    record: &'a RemediationAttemptRecord,
    repository: &'a str,
    branch: &'a str,
    revision: &'a str,
    finished_ms: Option<u64>,
    work_identity: Option<&'a str>,
    prompt_summary: &'a str,
}

fn is_bounded_ascii_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn validate_remediation_prompt_summary(prompt_summary: &str) -> Result<(), String> {
    if prompt_summary.len() > MAX_REMEDIATION_PROMPT_BYTES {
        return Err("remediation prompt_summary exceeds MAX_REMEDIATION_PROMPT_BYTES".to_owned());
    }
    if prompt_summary
        .chars()
        .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        return Err(
            "remediation prompt_summary contains non-whitespace control characters".to_owned(),
        );
    }
    if prompt_summary.trim().is_empty() {
        return Err("remediation prompt_summary must not be empty or whitespace-only".to_owned());
    }
    Ok(())
}

fn validate_remediation_attempt_row(row: &RemediationAttemptRow<'_>) -> Result<(), String> {
    if !is_bounded_ascii_token(&row.record.fingerprint, MAX_REMEDIATION_FINGERPRINT_BYTES) {
        return Err("remediation fingerprint must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(&row.record.candidate_id, MAX_CANDIDATE_ID_BYTES) {
        return Err("remediation candidate_id must be a bounded non-empty ASCII token".to_owned());
    }
    if row.record.attempt_number == 0 {
        return Err("remediation attempt_number must be at least 1".to_owned());
    }
    if !is_bounded_ascii_token(row.repository, MAX_REPOSITORY_BYTES) {
        return Err("remediation repository must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(row.branch, MAX_BRANCH_BYTES) {
        return Err("remediation branch must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(row.revision, MAX_REVISION_BYTES) {
        return Err("remediation revision must be a bounded non-empty ASCII token".to_owned());
    }
    if let Some(work_identity) = row.work_identity
        && !is_bounded_ascii_token(work_identity, MAX_REMEDIATION_WORK_IDENTITY_BYTES)
    {
        return Err("remediation work_identity must be a bounded non-empty ASCII token".to_owned());
    }
    validate_remediation_prompt_summary(row.prompt_summary)?;
    Ok(())
}

fn validate_work_priority(priority: u16) -> Result<u8, String> {
    u8::try_from(priority)
        .ok()
        .filter(|value| *value >= 1)
        .ok_or_else(|| {
            format!("work_priority_invalid: priority must be between 1 and {MAX_WORK_PRIORITY}")
        })
}

fn operator_work_native_id(repository: &str, title: &str, requested_outcome: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        OPERATOR_WORK_IDENTITY_DOMAIN,
        repository,
        title,
        requested_outcome,
    ] {
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn default_operator_verification_profile() -> ContentId {
    let hex = blake3::hash(b"kiln.operator.verification-profile.v1")
        .to_hex()
        .to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
}

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    value.get(..end).unwrap_or_default().to_owned()
}

fn remediation_attempt_key(fingerprint: &str, attempt_number: u32) -> String {
    format!("{fingerprint}:{attempt_number}")
}

fn remediation_work_identity(attempt_key: &str, candidate_id: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    for field in [REMEDIATION_WORK_IDENTITY_DOMAIN, attempt_key, candidate_id] {
        let len = u32::try_from(field.len())
            .map_err(|_| "remediation work_identity input exceeds encoding bound".to_owned())?;
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn decode_remediation_attempt_row(
    row: &rusqlite::Row<'_>,
) -> Result<RemediationAttemptRecord, String> {
    let fingerprint: String = row.get(0).map_err(text)?;
    let candidate_id: String = row.get(1).map_err(text)?;
    let attempt_number_raw: i64 = row.get(2).map_err(text)?;
    let attempt_number = u32::try_from(attempt_number_raw).map_err(text)?;
    let started_ms = i64_to_u64(row.get(3).map_err(text)?)?;
    let active_raw: i64 = row.get(4).map_err(text)?;
    let active = match active_raw {
        0 => false,
        1 => true,
        other => {
            return Err(format!(
                "invalid fleet_remediation_attempts active flag: {other}"
            ));
        }
    };
    Ok(RemediationAttemptRecord {
        fingerprint,
        candidate_id,
        attempt_number,
        started_ms,
        active,
    })
}

fn query_remediation_attempts(
    connection: &Connection,
    fingerprint: Option<&str>,
) -> Result<Vec<RemediationAttemptRecord>, String> {
    if let Some(fp) = fingerprint
        && !is_bounded_ascii_token(fp, MAX_REMEDIATION_FINGERPRINT_BYTES)
    {
        return Err(
            "remediation fingerprint filter must be a bounded non-empty ASCII token".to_owned(),
        );
    }
    let mut records = Vec::new();
    if let Some(fp) = fingerprint {
        let mut statement = connection
            .prepare(
                "SELECT fingerprint, candidate_id, attempt_number, started_ms, active
                 FROM fleet_remediation_attempts
                 WHERE fingerprint = ?1
                 ORDER BY started_ms ASC, attempt_number ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query(params![fp]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_remediation_attempt_row(row)?);
        }
    } else {
        let mut statement = connection
            .prepare(
                "SELECT fingerprint, candidate_id, attempt_number, started_ms, active
                 FROM fleet_remediation_attempts
                 ORDER BY started_ms ASC, attempt_number ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_remediation_attempt_row(row)?);
        }
    }
    Ok(records)
}

fn upsert_remediation_attempt_tx(
    transaction: &Transaction<'_>,
    row: &RemediationAttemptRow<'_>,
    allow_overwrite: bool,
) -> Result<String, String> {
    validate_remediation_attempt_row(row)?;
    let attempt_key = remediation_attempt_key(&row.record.fingerprint, row.record.attempt_number);
    let already_exists = match transaction.query_row(
        "SELECT 1 FROM fleet_remediation_attempts WHERE attempt_key = ?1 LIMIT 1",
        params![attempt_key],
        |existing| existing.get::<_, i64>(0),
    ) {
        Ok(_) => true,
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        Err(error) => return Err(text(error)),
    };
    if already_exists && !allow_overwrite {
        return Err(format!(
            "remediation attempt key already exists: {attempt_key}"
        ));
    }
    if !already_exists {
        let row_count: i64 = transaction
            .query_row("SELECT COUNT(*) FROM fleet_remediation_attempts", [], |r| {
                r.get(0)
            })
            .map_err(text)?;
        let row_count = usize::try_from(row_count).map_err(text)?;
        if row_count >= MAX_REMEDIATION_ATTEMPT_ROWS {
            return Err(format!(
                "fleet_remediation_attempts row limit reached ({MAX_REMEDIATION_ATTEMPT_ROWS})"
            ));
        }
    }
    let attempt_number = i64::from(row.record.attempt_number);
    let started_ms = u64_to_i64(row.record.started_ms)?;
    let finished_ms = row.finished_ms.map(u64_to_i64).transpose()?;
    let active: i64 = i64::from(row.record.active);
    transaction
        .execute(
            "INSERT INTO fleet_remediation_attempts (
                attempt_key, fingerprint, candidate_id, repository, branch, revision,
                attempt_number, started_ms, finished_ms, active, work_identity, prompt_summary
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(attempt_key) DO UPDATE SET
                fingerprint = excluded.fingerprint,
                candidate_id = excluded.candidate_id,
                repository = excluded.repository,
                branch = excluded.branch,
                revision = excluded.revision,
                attempt_number = excluded.attempt_number,
                started_ms = excluded.started_ms,
                finished_ms = CASE
                    WHEN excluded.active = 1 THEN NULL
                    ELSE COALESCE(fleet_remediation_attempts.finished_ms, excluded.finished_ms)
                END,
                active = excluded.active,
                work_identity = COALESCE(
                    excluded.work_identity,
                    fleet_remediation_attempts.work_identity
                ),
                prompt_summary = excluded.prompt_summary",
            params![
                attempt_key,
                row.record.fingerprint,
                row.record.candidate_id,
                row.repository,
                row.branch,
                row.revision,
                attempt_number,
                started_ms,
                finished_ms,
                active,
                row.work_identity,
                row.prompt_summary,
            ],
        )
        .map_err(text)?;
    Ok(attempt_key)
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
mod save_elision_tests {
    use super::*;

    #[test]
    fn save_elides_noop_writes_without_bumping_version() {
        let mut conn = match Connection::open_in_memory() {
            Ok(conn) => conn,
            Err(error) => unreachable!("in-memory sqlite failed: {error}"),
        };
        if let Err(error) = conn.execute_batch(
            "CREATE TABLE implementation_state (kind TEXT PRIMARY KEY, version INTEGER NOT NULL, bytes BLOB NOT NULL);",
        ) {
            unreachable!("schema setup failed: {error}");
        }
        let tx = match conn.transaction() {
            Ok(tx) => tx,
            Err(error) => unreachable!("tx failed: {error}"),
        };
        let initial = serde_json::json!({"schema": "test.v1", "items": [1, 2]});
        if let Err(error) = save(&tx, "fleet_state", 0, &initial) {
            unreachable!("initial save failed: {error}");
        }
        let (_, v1) = match load::<serde_json::Value>(&tx, "fleet_state") {
            Ok(loaded) => loaded,
            Err(error) => unreachable!("load v1 failed: {error}"),
        };
        assert_eq!(v1, 1);

        // Saving identical serialized state must not bump version.
        if let Err(error) = save(&tx, "fleet_state", v1, &initial) {
            unreachable!("noop save failed: {error}");
        }
        let (_, v2) = match load::<serde_json::Value>(&tx, "fleet_state") {
            Ok(loaded) => loaded,
            Err(error) => unreachable!("load v2 failed: {error}"),
        };
        assert_eq!(v2, 1);

        // Saving changed state must bump version.
        let changed = serde_json::json!({"schema": "test.v1", "items": [1, 2, 3]});
        if let Err(error) = save(&tx, "fleet_state", v2, &changed) {
            unreachable!("changed save failed: {error}");
        }
        let (_, v3) = match load::<serde_json::Value>(&tx, "fleet_state") {
            Ok(loaded) => loaded,
            Err(error) => unreachable!("load v3 failed: {error}"),
        };
        assert_eq!(v3, 2);
    }
}

#[cfg(test)]
mod normalized_table_tests {
    use std::collections::BTreeSet;
    use std::io::Read as _;

    use kiln_core::fleet::tokens::{
        ApiTokenMintSpec, AuthorAssociation, CreatePrApprovalInput, DecidePrApprovalInput,
        PrApprovalStatus, TokenRole, create_pr_approval, decide_pr_approval, mint_api_token_record,
    };

    use super::*;

    fn test_enrollment() -> Enrollment {
        Enrollment {
            repositories: BTreeSet::new(),
            actors: BTreeSet::new(),
        }
    }

    #[test]
    fn api_tokens_upsert_list_revoke_and_double_revoke_refusal() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        assert!(implementer.list_api_tokens()?.is_empty());

        let record = mint_api_token_record(
            &ApiTokenMintSpec {
                label: "ci-runner".to_owned(),
                owner: "alice".to_owned(),
                role: TokenRole::RepoWriter,
                allowed_repos: vec!["onixresearch/*".to_owned()],
                ttl_secs: Some(3600),
            },
            "kiln_0123456789abcdef0123456789",
            10_000,
        )
        .map_err(diagnostic)?;

        implementer.upsert_api_token(&record)?;
        let listed = implementer.list_api_tokens()?;
        assert_eq!(listed, vec![record.clone()]);

        let mut updated = record.clone();
        updated.label = "ci-runner-v2".to_owned();
        implementer.upsert_api_token(&updated)?;
        assert_eq!(implementer.list_api_tokens()?, vec![updated.clone()]);

        assert_eq!(
            implementer.revoke_api_token_record("missing-token", 15_000)?,
            None
        );

        let revoked = implementer
            .revoke_api_token_record(&record.token_id, 20_000)?
            .ok_or_else(|| "expected minted token to be revoked".to_owned())?;
        assert_eq!(revoked.revoked_at_ms, Some(20_000));
        assert_eq!(implementer.list_api_tokens()?, vec![revoked]);

        let second_revoke = implementer.revoke_api_token_record(&record.token_id, 25_000);
        assert!(second_revoke.is_err());

        Ok(())
    }

    #[test]
    fn pr_approvals_upsert_update_and_list() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        assert!(implementer.list_pr_approvals()?.is_empty());

        let pending = create_pr_approval(&CreatePrApprovalInput {
            repository: "OnixResearch/kiln",
            pull_request_number: 42,
            candidate_id: "cand-42",
            revision: "rev-abc",
            author: "contributor-1",
            association: AuthorAssociation::FirstTimeContributor,
            now_ms: 1_000,
        })
        .map_err(diagnostic)?;
        implementer.upsert_pr_approval(&pending)?;
        assert_eq!(implementer.list_pr_approvals()?, vec![pending.clone()]);

        let approved = decide_pr_approval(
            &pending,
            &DecidePrApprovalInput {
                approver: "maintainer",
                approver_role: TokenRole::Admin,
                expected_candidate_id: "cand-42",
                approve: true,
                reason: Some("looks safe"),
                now_ms: 2_000,
            },
        )
        .map_err(diagnostic)?;
        implementer.upsert_pr_approval(&approved)?;

        let listed = implementer.list_pr_approvals()?;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed.first().map(|entry| entry.status),
            Some(PrApprovalStatus::Approved)
        );
        assert_eq!(listed, vec![approved]);

        Ok(())
    }

    #[test]
    fn nix_build_reuse_record_update_and_lookup_hit_miss() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        assert_eq!(implementer.lookup_nix_build_reuse("missing-drv")?, None);

        let initial = CachedBuildHit {
            drv_hash: "drv-hash-1".to_owned(),
            output_paths: vec!["/nix/store/aaa-out".to_owned()],
            built_at_ms: 5_000,
        };
        implementer.record_nix_build_reuse(&initial)?;
        assert_eq!(
            implementer.lookup_nix_build_reuse("drv-hash-1")?,
            Some(initial)
        );

        let refreshed = CachedBuildHit {
            drv_hash: "drv-hash-1".to_owned(),
            output_paths: vec![
                "/nix/store/aaa-out".to_owned(),
                "/nix/store/bbb-dev".to_owned(),
            ],
            built_at_ms: 9_000,
        };
        implementer.record_nix_build_reuse(&refreshed)?;
        assert_eq!(
            implementer.lookup_nix_build_reuse("drv-hash-1")?,
            Some(refreshed)
        );

        Ok(())
    }

    #[test]
    fn normalized_tables_persist_and_preserve_rollback_journal() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");

        let token = mint_api_token_record(
            &ApiTokenMintSpec {
                label: "reader".to_owned(),
                owner: "bob".to_owned(),
                role: TokenRole::ReadOnly,
                allowed_repos: vec!["*".to_owned()],
                ttl_secs: Some(600),
            },
            "kiln_fedcba9876543210fedcba9876",
            1_000,
        )
        .map_err(diagnostic)?;
        let approval = create_pr_approval(&CreatePrApprovalInput {
            repository: "OnixResearch/kiln",
            pull_request_number: 7,
            candidate_id: "cand-7",
            revision: "rev-7",
            author: "guest",
            association: AuthorAssociation::None,
            now_ms: 2_000,
        })
        .map_err(diagnostic)?;
        let hit = CachedBuildHit {
            drv_hash: "drv-7".to_owned(),
            output_paths: vec!["/nix/store/777-pkg".to_owned()],
            built_at_ms: 3_000,
        };

        {
            let mut implementer = Implementer::open(&db_path, test_enrollment())?;
            implementer.upsert_api_token(&token)?;
            implementer.upsert_pr_approval(&approval)?;
            implementer.record_nix_build_reuse(&hit)?;

            let journal_mode: String = implementer
                .connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .map_err(text)?;
            assert_ne!(journal_mode.to_ascii_lowercase(), "wal");
        }

        let mut header = Vec::new();
        std::fs::File::open(&db_path)
            .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
            .map_err(text)?;
        assert!(!sqlite_header_names_wal(&header));
        assert!(!dir.path().join("ledger.sqlite-wal").exists());
        assert!(!dir.path().join("ledger.sqlite-shm").exists());

        let mut read_only = Implementer::open_read_only(&db_path, test_enrollment())?;
        assert_eq!(read_only.list_api_tokens()?, vec![token.clone()]);
        assert_eq!(read_only.list_pr_approvals()?, vec![approval.clone()]);
        assert_eq!(
            read_only.lookup_nix_build_reuse("drv-7")?,
            Some(hit.clone())
        );

        assert!(read_only.upsert_api_token(&token).is_err());
        assert!(read_only.upsert_pr_approval(&approval).is_err());
        assert!(read_only.record_nix_build_reuse(&hit).is_err());

        Ok(())
    }

    #[test]
    fn open_wal_and_snapshot_configure_exact_pragmas() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("wal-pragmas.sqlite");

        {
            let implementer = Implementer::open_wal(&db_path, test_enrollment())?;
            let journal_mode: String = implementer
                .connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .map_err(text)?;
            let synchronous: i64 = implementer
                .connection
                .query_row("PRAGMA synchronous", [], |row| row.get(0))
                .map_err(text)?;
            let wal_autocheckpoint: i64 = implementer
                .connection
                .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))
                .map_err(text)?;
            let busy_timeout: i64 = implementer
                .connection
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .map_err(text)?;
            let foreign_keys: i64 = implementer
                .connection
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .map_err(text)?;
            let temp_store: i64 = implementer
                .connection
                .query_row("PRAGMA temp_store", [], |row| row.get(0))
                .map_err(text)?;

            assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
            assert_eq!(synchronous, 1);
            assert_eq!(wal_autocheckpoint, i64::from(WAL_AUTOCHECKPOINT_PAGES));
            assert_eq!(busy_timeout, u64_to_i64(WAL_BUSY_TIMEOUT_MS)?);
            assert_eq!(foreign_keys, 1);
            assert_eq!(temp_store, 2);
        }

        let snapshot = Implementer::open_read_only_snapshot(&db_path, test_enrollment())?;
        let query_only: i64 = snapshot
            .connection
            .query_row("PRAGMA query_only", [], |row| row.get(0))
            .map_err(text)?;
        let foreign_keys: i64 = snapshot
            .connection
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .map_err(text)?;
        let temp_store: i64 = snapshot
            .connection
            .query_row("PRAGMA temp_store", [], |row| row.get(0))
            .map_err(text)?;
        assert_eq!(query_only, 1);
        assert_eq!(foreign_keys, 1);
        assert_eq!(temp_store, 2);
        Ok(())
    }

    #[test]
    fn operator_work_admit_reprioritize_reset_budget_promote_and_cancel_lifecycle()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("operator-work.sqlite");
        let enrollment = Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let mut implementer =
            Implementer::open_with_local_operator(&db_path, enrollment, "operator")?;

        // Invalid priority, budget, unenrolled repo, and escaping paths fail cleanly.
        assert!(
            implementer
                .admit_operator_work(
                    &OperatorWorkSpec {
                        repository: "unknown/repo".to_owned(),
                        title: "fix".to_owned(),
                        requested_outcome: "fix it".to_owned(),
                        priority: 50,
                        permitted_paths: vec![],
                        interactive: true,
                        budget_attempts: 2,
                    },
                    "operator",
                    1_000,
                )
                .is_err()
        );
        assert!(
            implementer
                .admit_operator_work(
                    &OperatorWorkSpec {
                        repository: "onix/kiln".to_owned(),
                        title: "fix".to_owned(),
                        requested_outcome: "fix it".to_owned(),
                        priority: 256,
                        permitted_paths: vec![],
                        interactive: true,
                        budget_attempts: 2,
                    },
                    "operator",
                    1_000,
                )
                .is_err()
        );
        assert!(
            implementer
                .admit_operator_work(
                    &OperatorWorkSpec {
                        repository: "onix/kiln".to_owned(),
                        title: "fix".to_owned(),
                        requested_outcome: "fix it".to_owned(),
                        priority: 50,
                        permitted_paths: vec![],
                        interactive: true,
                        budget_attempts: 11,
                    },
                    "operator",
                    1_000,
                )
                .is_err()
        );

        let (work_id, decision, work) = implementer.admit_operator_work(
            &OperatorWorkSpec {
                repository: "onix/kiln".to_owned(),
                title: "Operator task".to_owned(),
                requested_outcome: "Make the queue actionable".to_owned(),
                priority: 40,
                permitted_paths: vec!["crates/kiln-fleet".to_owned()],
                interactive: false,
                budget_attempts: 1,
            },
            "britton-desktop",
            1_000,
        )?;
        assert!(matches!(decision, AdmissionDecision::Admitted { .. }));
        assert!(!work.permitted_effects.contains(INTERACTIVE_AGENT_EFFECT));

        // Exhaust the budget by claiming and blocking one attempt.
        let claimed = implementer
            .claim_next(2_000, 10_000)?
            .ok_or("missing claim")?;
        implementer.block(&claimed.identity, claimed.fence, 2_100, "failed")?;
        assert!(implementer.claim_next(2_200, 10_000)?.is_none());

        // Reset budget (+2 attempts above 1 consumed -> budget = 3), reprioritize, promote to fleet.
        let budget_out = implementer.reset_work_budget(&work_id, 2, 3_000)?;
        assert_eq!(budget_out.work.budget.attempts, 3);
        assert_eq!(budget_out.work.revision, 2);

        let prio_out = implementer.reprioritize_work(&budget_out.new_work_id, 95, 3_100)?;
        assert_eq!(prio_out.work.priority, 95);
        assert_eq!(prio_out.work.revision, 3);

        let promo_out = implementer.promote_work_fleet(
            &prio_out.new_work_id,
            true,
            Some(vec![
                "crates/kiln-fleet".to_owned(),
                "crates/kiln-implementer".to_owned(),
            ]),
            3_200,
        )?;
        assert!(
            promo_out
                .work
                .permitted_effects
                .contains(INTERACTIVE_AGENT_EFFECT)
        );
        assert_eq!(promo_out.work.permitted_paths.len(), 2);
        assert_eq!(promo_out.work.revision, 4);

        // Old work_id is no longer active; mutating it must fail.
        assert!(implementer.reprioritize_work(&work_id, 10, 3_300).is_err());

        // Now it is eligible for claim again.
        let claimed_again = implementer.claim_next(3_400, 10_000)?;
        assert!(claimed_again.is_some());

        // Cancel work retires it from WorkLedger while keeping referenced attempt history.
        let retired = implementer.cancel_work(&promo_out.new_work_id, "no longer needed", 3_500)?;
        assert_eq!(retired.title, "Operator task");
        assert!(
            implementer
                .work()?
                .find_current_by_identity(&promo_out.new_work_id)
                .is_none()
        );
        assert!(
            implementer
                .cancel_work(&promo_out.new_work_id, "repeat", 3_600)
                .is_err()
        );
        Ok(())
    }
}
