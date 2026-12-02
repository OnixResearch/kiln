//! Fleet API v1: routing and handlers.
//!
//! Every request is first bound to an authenticated machine (see
//! [`crate::identity`]); handlers then act as that machine. Bodies are
//! bounded JSON with unknown fields refused. Store refusals map to statuses
//! through [`crate::store::classify`]. Returned text written by agents is
//! data, never instructions.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use kiln_adapter_herdr::client::{MAX_PROMPT_BYTES, codes, pane_handle};
use kiln_adapter_herdr::hc::{validate_window_keys, validate_window_text};
use kiln_adapter_herdr::{FailureClass, HerdrClient, HerdrFailure, HerdrInventory, MachineLoad};
use kiln_adapter_linear::mirror::{
    LinearClaimMirror, LinearClaimMirrorEvent, extract_linear_issue_identifier,
};
use kiln_fleet_core::autoscaler::{AutoscaleObservation, AutoscalePoolSpec, plan_compute_scale};
use kiln_fleet_core::drift::{
    ConditionStatus, DEFAULT_STATUS_STALE_AFTER_MS, MachineCondition, MachineConditionKind,
    MachineObservedStatus, SpecUpdateRequest, classify_machine_drift,
};
use kiln_fleet_core::fairness::{
    DEFAULT_MAX_ACTIVE_ATTEMPTS, FairWorkCandidate, FleetCapacity, TenantUsage,
    rank_work_fair_share,
};
use kiln_fleet_core::finalizers::{FinalizerCommand, FinalizerKey};
use kiln_fleet_core::live_policy::{
    LiveMachineSlotOverride, LivePolicyPatch, LivePolicyState, apply_live_policy_patch,
    validate_live_policy_patch,
};
use kiln_fleet_core::multi_user::{PaneControlConflict, PaneLeaseRegistry, PrincipalIdentity};
use kiln_fleet_core::reconciler::{
    FinalizerBackoffPolicy, HostReconcileInput, RolloutPolicy, plan_drift_reconcile,
    plan_finalizer_reconcile,
};
use kiln_fleet_core::remediation::{
    FailureSource, MAX_ERROR_SUMMARY_BYTES, MAX_REVISION_BYTES, RemediationAttemptRecord,
    RemediationFailureReport, RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_fleet_core::renewal::{recommended_renew_after_ms, session_claims_to_renew};
use kiln_fleet_core::routes::{FleetRpcId, QueryKind};
use kiln_fleet_core::rpc_registry::{AccessTier, FleetRpcSpec, HttpMethod, lookup_rpc};
use kiln_fleet_core::scheduling::{
    DEFAULT_DRAIN_TIMEOUT_MS, FleetDisruptionBudget, MachineTaint, PauseState,
};
use kiln_fleet_core::tokens::{
    API_TOKEN_PREFIX, ApiTokenAction, ApiTokenMintSpec, ApiTokenRecord, AuthorAssociation,
    TokenRole, create_pr_approval, decide_pr_approval, mint_api_token_record, role_permits,
    verify_api_token,
};
use kiln_fleet_core::watch::{WatchError, WatchEvent};
use kiln_fleet_core::wire_types::{
    BulkWindowsResponse, CairnArchiveRequest, CairnArtifactKind as WireCairnArtifactKind,
    CairnArtifactRequest, CairnCreateRequest, CairnDependAction as WireCairnDependAction,
    CairnDependRequest, CairnPromoteRequest, CairnValidateRequest, HcConnectionId,
    HcConnectionRegisterRequest, HcConnectionRemoveRequest, HexIdentity, MachineLabel,
    MergeTrainDequeueRequest, MergeTrainFlushRequest, MergeTrainPauseRequest,
    MergeTrainResumeRequest, PaneControlAcquireRequest, PaneControlReleaseRequest,
    PresenceHeartbeatRequest, ProjectEnrollRequest, ProjectMode as WireProjectMode,
    ProjectRemoveRequest, ProjectsSyncCairnsRequest, ProjectsSyncCairnsResponse,
    RenewSessionRequest, RenewSessionResponse, RenewedClaimSummaryDto, SlurmCairnDagLaunchRequest,
    SlurmCancelRequest, SlurmSubmitRequest, TenantId, WindowSendKeysRequest, WindowSendTextRequest,
    WorkAdmitRequest, WorkCancelRequest, WorkPriorityRequest, WorkPromoteFleetRequest,
    WorkResetBudgetRequest,
};
use kiln_fleet_core::workload_identity::{
    UcanCapability, WorkloadTokenFormat, WorkloadTokenRequest,
};
use kiln_fleet_core::{
    BoardPostKind, ClaimCommand, ClaimOutcome, DEFAULT_STALE_AFTER_MS, FleetAgent, FleetScope,
    FleetSession, FleetTarget, ForeignClaim, MentionTarget, Observation, QuotaFailoverRequest,
    ScopePath, SessionState, SpawnMemberRequest, SwarmEnvelope, SwarmMemberState, SwarmRole,
    SwarmRunConfig, VerdictDecision, max_lease_for, parse_scope_text,
};
use kiln_impl_core::{
    AdmissionDecision, AttemptLedger, Eligibility, INTERACTIVE_AGENT_EFFECT, WorkLedger,
    WorkSourceKind,
};
use kiln_implementer::{OperatorWorkSpec, WorkMutationOutcome};
use kiln_review_core::merge_train::{
    DEFAULT_TARGET_BRANCH, MAX_IDENT_BYTES as MAX_MERGE_TRAIN_IDENT_BYTES, MergeTrainBatch,
    MergeTrainCommand, MergeTrainError, MergeTrainEvent, MergeTrainEventKind,
};
use kiln_types::{ContentId, Diagnostic};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::autoscaler::{SlurmComputeProvisioner, apply_compute_scale, provisioner_for_provider};
use crate::cairn_dag_slurm::{
    CairnDagError, deterministic_cairn_auto_import_id, launch_slurm_cairn_dag,
    promote_cairn_change_work, sync_all_enrolled_cairns, sync_project_cairns,
};
use crate::cairn_lifecycle::{
    CairnArtifactKind, CairnDependAction, CairnError, MAX_CAIRN_CHANGE_ID_BYTES, archive_change,
    create_change, extract_summary, get_detail, list_changes, update_artifact_cas,
    update_dependency, validate_change, validate_change_id,
};
use crate::config::{FleetConfig, fleet_console_target, machine_label, validate_console_url};
use crate::controls::{
    ControlStore, FleetControls, MAX_EXPIRED_CLAIMS, MAX_PANE_TEXT_BYTES, RequestIdConflict,
    TickSummary, WindowCaptureFormat, bound_ansi_output, parse_claims_query,
    parse_pane_lines_query, parse_window_capture_query_with_connection, payload_hash,
    project_foreign_claim, project_inventory_machine, project_machine_slots, sanitize_pane_output,
    select_expired_claims, validate_reason, validate_request_id,
};
use crate::hc_connections::{
    HcConnectionError, HcConnectionStore, ResolvedHcConnection, ScopedHcClient,
    principal_owns_or_admin,
};
use crate::http::{Request, Response};
use crate::identity::PeerIdentity;
use crate::log;
use crate::merge_train::{MergeTrainStore, MergeTrainStoreError, dispatch_merge_train_event};
use crate::pane_hub::{
    PANE_STREAM_DEFAULT_HISTORY, PANE_STREAM_MAX_HISTORY, PaneAttachSpec, PaneCache,
    PaneStreamBroker, format_fallback_sse_data,
};
use crate::projects::{ProjectError, ProjectMode, ProjectRegistry, validate_repo_name};
use crate::slurm::{SlurmClusterBridge, SlurmCommandRunner, SlurmError};
use crate::store::{Store, classify, error_code};
use crate::swarm::SwarmLink;
use crate::workload_identity::{DEFAULT_WORKLOAD_AUDIENCES, WorkloadIdentityIssuer};

pub const API_VERSION: &str = "v1";
pub const MAX_LISTED_WORK: usize = 500;
pub const MAX_LISTED_ATTEMPTS: usize = 256;
pub const MAX_LISTED_DECISIONS: usize = 256;
pub const MS_PER_MINUTE: u64 = 60_000;
/// Handoffs name a full SHA-1 commit, the only form the herdr receipt admits.
pub const HANDOFF_COMMIT_HEX: usize = 40;
/// A probe expires after three dispatch intervals without a new observation.
const MACHINE_STALE_TICKS: u64 = 3;
// Core sends heartbeats every fifteen seconds; missing two expires the view.
const CORE_STALE_MS: u64 = 30_000;
/// Maximum long-poll wait accepted by `/v1/watch` and `/v1/version`.
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;
/// Keep the escaped JSON transcript below the smallest Web bridge response cap.
const MAX_WINDOW_TEXT_BYTES: usize = 24 * 1_024;
/// Raw bound for a visible-screen ANSI snapshot sent to the browser viewer.
const MAX_WINDOW_ANSI_BYTES: usize = 64 * 1_024;
/// Bounded count of work tenant/owner attribution records cached in memory.
const MAX_WORK_META_ENTRIES: usize = 4_096;
/// Maximum byte length of a `POST /v1/presence` view label.
const MAX_PRESENCE_VIEW_BYTES: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkMeta {
    tenant: Option<String>,
    owner: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct WorkFilter {
    repo: Option<String>,
    owner: Option<String>,
    tenant: Option<String>,
    mine_principal: Option<String>,
}

/// Verified parameters returned by [`Service::authorize_pane_stream`] for the
/// async SSE PTY streamer in `server.rs`.
#[derive(Clone, Debug)]
pub struct AuthorizedPaneStream {
    pub connection_id: String,
    pub principal: String,
    pub machine: String,
    pub pane_id: String,
    pub attach_spec: Result<PaneAttachSpec, String>,
}

#[derive(Debug, Default)]
struct CoreObservations {
    latest: BTreeMap<String, crate::core_observer::CoreHost>,
    observed_at_ms: Option<u64>,
    last_seen: BTreeMap<String, u64>,
    invalidated: bool,
}

impl CoreObservations {
    fn update(
        &mut self,
        incoming: Option<BTreeMap<String, crate::core_observer::CoreHost>>,
        now: u64,
    ) {
        let Some(incoming) = incoming else {
            self.invalidated = true;
            return;
        };
        for (machine, observation) in &incoming {
            if observation.connected {
                self.last_seen.insert(machine.clone(), now);
            }
        }
        self.latest = incoming;
        self.observed_at_ms = Some(now);
        self.invalidated = false;
    }

    fn project(&self, machine: &str, now: u64) -> Value {
        let last_seen = self.last_seen.get(machine).copied();
        let row = self.latest.get(machine);
        let fresh = !self.invalidated
            && self
                .observed_at_ms
                .and_then(|at| now.checked_sub(at))
                .is_some_and(|age| age < CORE_STALE_MS);
        let state = match (fresh, row, last_seen) {
            (true, Some(row), _) if row.connected => "reporting",
            (_, _, Some(_)) => "stale",
            (true, None, _) => "not_reporting",
            _ => "unreachable",
        };
        let reporting = row.filter(|_| state == "reporting");
        json!({
            "state": state,
            "observed_at_ms": row.and(self.observed_at_ms).or(last_seen),
            "last_seen_at_ms": last_seen,
            "terminals": reporting.and_then(|row| row.terminals),
            "statuses": reporting.and_then(|row| row.statuses.as_ref()),
        })
    }
}

#[cfg(test)]
#[test]
fn core_counts_expire_and_missing_hosts_are_not_idle() {
    use crate::core_observer::CoreHost;
    let mut view = CoreObservations::default();
    assert_eq!(
        view.project("local", 1)
            .get("state")
            .and_then(Value::as_str),
        Some("unreachable")
    );
    view.update(
        Some(BTreeMap::from([(
            "local".to_owned(),
            CoreHost {
                connected: true,
                terminals: Some(0),
                statuses: Some(BTreeMap::new()),
            },
        )])),
        2,
    );
    assert_eq!(
        view.project("local", 2)
            .get("terminals")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert_eq!(
        view.project("absent", 2)
            .get("state")
            .and_then(Value::as_str),
        Some("not_reporting")
    );
    assert_eq!(
        view.project("local", 2 + CORE_STALE_MS)
            .get("state")
            .and_then(Value::as_str),
        Some("stale")
    );
    view.update(None, 3);
    let stale = view.project("local", 3);
    assert_eq!(stale.get("state").and_then(Value::as_str), Some("stale"));
    assert_eq!(
        stale.get("last_seen_at_ms").and_then(Value::as_u64),
        Some(2)
    );
    assert!(
        stale.get("terminals").is_some_and(Value::is_null)
            && stale.get("statuses").is_some_and(Value::is_null)
    );
}

#[derive(Debug)]
struct MachineObservation {
    has_route: bool,
    observed_at_ms: Option<u64>,
    last_seen_at_ms: Option<u64>,
    sessions: Option<usize>,
    load: Option<MachineLoad>,
    pressure: Option<kiln_adapter_herdr::HostPressure>,
}

/// Shared service state for the API and the dispatch thread.
#[derive(Debug)]
pub struct Service {
    pub config: Arc<FleetConfig>,
    pub store: Store,
    pub identity: PeerIdentity,
    pub swarm: Option<Arc<SwarmLink>>,
    pub linear_mirror: Option<Arc<LinearClaimMirror>>,
    pub clock: fn() -> u64,
    machine_observations: Mutex<BTreeMap<String, MachineObservation>>,
    core_observations: Mutex<CoreObservations>,
    controls: ControlStore,
    herdr: Mutex<Option<HerdrClient>>,
    last_tick: Mutex<Option<TickSummary>>,
    watch_notifier: Arc<(Mutex<u64>, Condvar)>,
    workload_issuer: Mutex<WorkloadIdentityIssuer>,
    workload_identity_key_path: Option<PathBuf>,
    live_policy: RwLock<LivePolicyState>,
    merge_train: MergeTrainStore,
    pub(crate) projects: ProjectRegistry,
    pane_leases: Mutex<PaneLeaseRegistry>,
    pane_cache: PaneCache,
    pane_stream_broker: Arc<PaneStreamBroker>,
    hc_connections: HcConnectionStore,
    work_meta: Mutex<BTreeMap<String, WorkMeta>>,
    slurm: Arc<SlurmClusterBridge>,
    slurm_provisioner: Arc<SlurmComputeProvisioner>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {
    scope: String,
    tool: String,
    session: String,
    purpose: String,
    #[serde(default)]
    lease_minutes: Option<u64>,
    /// Accepted for clients that declare it, and always replaced by the
    /// authenticated machine.
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenewBody {
    fence: u64,
    #[serde(default)]
    lease_minutes: Option<u64>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseBody {
    fence: u64,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WidenBody {
    fence: u64,
    scope: String,
    #[serde(default)]
    lease_minutes: Option<u64>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NarrowBody {
    fence: u64,
    scope: String,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffBody {
    fence: u64,
    commit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelBody {
    reason: String,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    text: String,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineDrainBody {
    draining: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttemptPromptBody {
    text: String,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AttemptInterruptBody {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchControlBody {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

const fn default_swarm_concurrency() -> u32 {
    4
}

const fn default_swarm_repair_rounds() -> u32 {
    3
}

const fn default_swarm_budget() -> u64 {
    10_000
}

const fn default_swarm_stale_after_ms() -> u64 {
    DEFAULT_STALE_AFTER_MS
}

const fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmCreateBody {
    title: String,
    allowed_scopes: Vec<String>,
    #[serde(default = "default_swarm_concurrency")]
    max_concurrency: u32,
    #[serde(default = "default_swarm_repair_rounds")]
    max_repair_rounds: u32,
    #[serde(default = "default_swarm_budget")]
    budget_ceiling_units: u64,
    #[serde(default = "default_swarm_stale_after_ms")]
    stale_after_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmSpawnBody {
    name: String,
    role: SwarmRole,
    #[serde(default)]
    host: Option<String>,
    harness: String,
    model: String,
    #[serde(default)]
    scope: Option<String>,
    brief: String,
    #[serde(default)]
    requester: Option<String>,
    #[serde(default)]
    attempt: Option<ContentId>,
    #[serde(default)]
    claim_identity: Option<ContentId>,
    #[serde(default)]
    claim_fence: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmMemberStateUpdateBody {
    #[serde(default)]
    action: Option<String>,
    member: String,
    state: SwarmMemberState,
    #[serde(default)]
    budget_draw_delta: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SwarmMemberBody {
    UpdateState(SwarmMemberStateUpdateBody),
    Spawn(SwarmSpawnBody),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmPostBody {
    sender: String,
    kind: BoardPostKind,
    #[serde(default)]
    mentions: Vec<MentionTarget>,
    body: String,
    #[serde(default)]
    in_reply_to: Option<u64>,
    #[serde(default)]
    candidate_commit: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmVerdictBody {
    verifier: String,
    author: String,
    commit: String,
    verdict: String,
    #[serde(default)]
    findings: Vec<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmWatchdogBody {
    #[serde(default = "default_true")]
    apply: bool,
}

const fn default_workload_token_format() -> WorkloadTokenFormat {
    WorkloadTokenFormat::OidcJwt
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkloadTokenBody {
    audience: String,
    #[serde(default = "default_workload_token_format")]
    format: WorkloadTokenFormat,
    repository: String,
    revision: String,
    branch: String,
    candidate_id: String,
    #[serde(default)]
    attempt_id: Option<String>,
    #[serde(default)]
    fence: Option<u64>,
    #[serde(default)]
    is_pull_request: bool,
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    requested_ttl_secs: Option<u64>,
    #[serde(default)]
    requested_capabilities: Vec<UcanCapability>,
}

const fn default_token_role() -> TokenRole {
    TokenRole::ReadOnly
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTokenBody {
    label: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default = "default_token_role")]
    role: TokenRole,
    #[serde(default)]
    allowed_repos: Vec<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovePrBody {
    #[serde(default)]
    expected_candidate_id: Option<String>,
    #[serde(default)]
    candidate_id: Option<String>,
    #[serde(default)]
    approve: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    pull_request_number: Option<u64>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    association: Option<AuthorAssociation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediationFailureReportBody {
    repository: String,
    branch: String,
    revision: String,
    candidate_id: String,
    source: FailureSource,
    error_summary: String,
    #[serde(default)]
    log_tail: String,
    #[serde(default)]
    eval_warnings: Vec<String>,
    #[serde(default)]
    reported_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediatePlanBody {
    #[serde(default)]
    policy: Option<RemediationPolicy>,
    report: RemediationFailureReportBody,
    #[serde(default)]
    history: Vec<RemediationAttemptRecord>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct LivePolicyPatchBody {
    machine_slots: Vec<LiveMachineSlotOverride>,
    autonomous_reconcile: Option<bool>,
    auto_remediate: Option<bool>,
    tick_ms: Option<u64>,
    workload_identity_audiences: Option<Vec<String>>,
    reload_from_disk: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediateApplyBody {
    #[serde(default)]
    policy: Option<RemediationPolicy>,
    report: RemediationFailureReportBody,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoscaleObservationBody {
    queue_depth: u32,
    active_workers: u32,
    idle_workers: u32,
    #[serde(default)]
    draining_workers: u32,
    pressure_permille: u16,
    #[serde(default)]
    now_ms: Option<u64>,
    #[serde(default)]
    last_scale_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputeScaleBody {
    spec: AutoscalePoolSpec,
    observation: AutoscaleObservationBody,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeTrainEnqueueBody {
    pr_number: u64,
    repository: String,
    #[serde(default)]
    target_branch: Option<String>,
    head_sha: String,
    #[serde(default)]
    change_id: Option<String>,
    author: String,
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    reviewed: bool,
    #[serde(default)]
    last_green_ms: Option<u64>,
    #[serde(default)]
    enqueued_at_ms: Option<u64>,
    #[serde(default)]
    touched_paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeTrainReorderBody {
    pr_number: u64,
    new_position: usize,
    #[serde(default)]
    actor: Option<String>,
}

const fn wire_project_mode(mode: WireProjectMode) -> ProjectMode {
    match mode {
        WireProjectMode::Observed => ProjectMode::Observed,
        WireProjectMode::Dispatchable => ProjectMode::Dispatchable,
    }
}

const fn wire_cairn_artifact_kind(kind: WireCairnArtifactKind) -> CairnArtifactKind {
    match kind {
        WireCairnArtifactKind::Proposal => CairnArtifactKind::Proposal,
        WireCairnArtifactKind::Design => CairnArtifactKind::Design,
        WireCairnArtifactKind::Tasks => CairnArtifactKind::Tasks,
    }
}

const fn wire_cairn_depend_action(action: WireCairnDependAction) -> CairnDependAction {
    match action {
        WireCairnDependAction::Add => CairnDependAction::Add,
        WireCairnDependAction::Remove => CairnDependAction::Remove,
    }
}

type Handled = Result<Response, Response>;

impl Service {
    /// Build the service from a validated configuration (defaults to rollback
    /// journal unless `config.wal_mode` is explicitly set to `Some(true)`).
    ///
    /// # Errors
    /// Returns the enrollment or swarm diagnostic.
    pub fn new(config: FleetConfig) -> Result<Self, String> {
        let wal_mode = config.wal_mode.unwrap_or(false);
        Self::new_with_wal(config, wal_mode)
    }

    /// Build the service from a validated configuration with an explicit SQLite
    /// WAL journal mode selection.
    ///
    /// # Errors
    /// Returns the enrollment or swarm diagnostic.
    pub fn new_with_wal(config: FleetConfig, wal_mode: bool) -> Result<Self, String> {
        if let Some(console_url) = &config.console_url {
            validate_console_url(console_url)?;
        }
        let store = Store::load(
            &config.implementer.database,
            &config.implementer.enrollment,
            config.authority_operator.as_deref(),
            config.authority_config.as_deref(),
        )?
        .with_wal(wal_mode);
        let swarm = match config.active_swarm() {
            Some(swarm) => Some(Arc::new(SwarmLink::new(swarm)?)),
            None => None,
        };
        let linear_mirror = match config.active_linear_mirror() {
            Some(mirror_cfg) => Some(Arc::new(
                LinearClaimMirror::from_config(mirror_cfg.clone())
                    .map_err(|error| format!("linear_mirror setup failed: {error:?}"))?,
            )),
            None => None,
        };
        let controls = ControlStore::load(&config.implementer.database)?;
        let merge_train = MergeTrainStore::open(&config.implementer.database)?;
        let projects = ProjectRegistry::load(&config, &store.enrollment)?;
        let hc_connections = HcConnectionStore::load(&config)?;
        // Seed static disruption_budgets and taints from config on first startup
        // without clobbering any runtime operator updates already persisted.
        if (!config.disruption_budgets.is_empty() || !config.taints.is_empty())
            && let Ok(mut implementer) = store.open_route("GET /v1/disruption-budgets")
            && let Ok(existing) = implementer.fleet_scheduling_state()
        {
            let now_ms = log::now_ms();
            if existing.disruption_budgets.is_empty() && !config.disruption_budgets.is_empty() {
                let _ = implementer.fleet_set_disruption_budgets(
                    config.disruption_budgets.clone(),
                    None,
                    &config.machine,
                    true,
                    now_ms,
                );
            }
            for (host, taints) in &config.taints {
                if !existing.taints.contains_key(host) && !taints.is_empty() {
                    let _ = implementer.fleet_set_machine_taints(
                        host,
                        taints.clone(),
                        None,
                        &config.machine,
                        true,
                        now_ms,
                    );
                }
            }
        }
        let issuer_url = config
            .workload_identity_issuer
            .clone()
            .unwrap_or_else(|| format!("http://{}:8095", config.machine));
        let allowed_audiences = if config.workload_identity_audiences.is_empty() {
            DEFAULT_WORKLOAD_AUDIENCES
                .iter()
                .map(|audience| (*audience).to_owned())
                .collect()
        } else {
            config.workload_identity_audiences.clone()
        };
        let workload_identity_key_path = config.workload_identity_key_path.clone().or_else(|| {
            config
                .implementer
                .database
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.join("workload-identity-keys.json"))
        });
        let workload_issuer = match &workload_identity_key_path {
            Some(path) => {
                WorkloadIdentityIssuer::load_or_create(path, issuer_url, allowed_audiences)?
            }
            None => WorkloadIdentityIssuer::new_ephemeral(issuer_url, allowed_audiences)?,
        };
        let initial_audiences = if config.workload_identity_audiences.is_empty() {
            None
        } else {
            Some(config.workload_identity_audiences.clone())
        };
        let initial_live_policy = LivePolicyState {
            generation: 0,
            machine_slot_overrides: BTreeMap::new(),
            autonomous_reconcile: config.autonomous_reconcile,
            auto_remediate: config.auto_remediate,
            tick_ms: Some(config.policy.tick_ms),
            workload_identity_audiences: initial_audiences,
            updated_ms: 0,
        };
        let slurm = Arc::new(SlurmClusterBridge::new(config.slurm.clone()));
        let slurm_provisioner = Arc::new(SlurmComputeProvisioner::new(Arc::clone(&slurm)));
        Ok(Self {
            identity: PeerIdentity::new(&config),
            config: Arc::new(config),
            store,
            swarm,
            linear_mirror,
            clock: log::now_ms,
            machine_observations: Mutex::default(),
            core_observations: Mutex::default(),
            controls,
            herdr: Mutex::default(),
            last_tick: Mutex::default(),
            watch_notifier: Arc::new((Mutex::new(0), Condvar::new())),
            workload_issuer: Mutex::new(workload_issuer),
            workload_identity_key_path,
            live_policy: RwLock::new(initial_live_policy),
            merge_train,
            projects,
            pane_leases: Mutex::new(PaneLeaseRegistry::new()),
            pane_cache: PaneCache::default(),
            pane_stream_broker: Arc::new(PaneStreamBroker::new()),
            hc_connections,
            work_meta: Mutex::default(),
            slurm,
            slurm_provisioner,
        })
    }

    /// Reconfigure SQLite WAL journal mode on the service store.
    #[must_use]
    pub fn with_wal(mut self, enabled: bool) -> Self {
        self.store = self.store.with_wal(enabled);
        self
    }

    /// Replace the Slurm CLI runner (for deterministic integration tests).
    #[must_use]
    pub fn with_slurm_runner(mut self, runner: Arc<dyn SlurmCommandRunner>) -> Self {
        let slurm = Arc::new(SlurmClusterBridge::with_runner(
            self.config.slurm.clone(),
            runner,
        ));
        self.slurm_provisioner = Arc::new(SlurmComputeProvisioner::new(Arc::clone(&slurm)));
        self.slurm = slurm;
        self
    }

    /// Install an explicit Linear live claim mirror (for deterministic integration tests).
    #[must_use]
    pub fn with_linear_mirror(mut self, mirror: Option<Arc<LinearClaimMirror>>) -> Self {
        self.linear_mirror = mirror;
        self
    }

    /// Best-effort post-commit Linear claim mirror hook.
    ///
    /// Mirror failures are logged and isolated: they never fail an API request or
    /// mutate Kiln's authoritative SQLite claim state.
    pub(crate) fn mirror_linear_event(&self, event: LinearClaimMirrorEvent) {
        let Some(mirror) = &self.linear_mirror else {
            return;
        };
        if let Err(error) = mirror.mirror_event(&event) {
            log::warn(
                "linear.mirror_failed",
                json!({
                    "issue": event.issue_identifier(),
                    "error": format!("{error:?}"),
                }),
            );
        }
    }

    pub(crate) fn resolve_linear_issue_for_claim(
        &self,
        claim: &kiln_fleet_core::FleetClaim,
        implementer: &mut kiln_implementer::Implementer,
    ) -> Option<String> {
        let mirror = self.linear_mirror.as_ref()?;
        if let Some(attempt_id) = &claim.attempt
            && let Some(issue) = self.resolve_linear_issue_for_attempt(attempt_id, implementer)
        {
            return Some(issue);
        }
        extract_linear_issue_identifier(&claim.purpose, &mirror.config().team_keys)
    }

    pub(crate) fn resolve_linear_issue_for_attempt(
        &self,
        attempt_id: &ContentId,
        implementer: &mut kiln_implementer::Implementer,
    ) -> Option<String> {
        let attempt = implementer.attempt(attempt_id).ok().flatten()?;
        let ledger = implementer.work().ok()?;
        let work = ledger.get(&attempt.canonical_key)?;
        work.aliases
            .iter()
            .find(|alias| alias.kind == WorkSourceKind::LinearIssue)
            .map(|alias| alias.native_id.clone())
    }

    /// Shared Slurm cluster bridge.
    #[must_use]
    pub fn slurm_bridge(&self) -> Arc<SlurmClusterBridge> {
        Arc::clone(&self.slurm)
    }

    /// Snapshot the current hot-reloaded live policy state.
    #[must_use]
    pub fn live_policy_snapshot(&self) -> LivePolicyState {
        self.live_policy
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Effective slot ceiling for `machine`, checking live policy overrides
    /// before falling back to static Herdr inventory or Cloud Hypervisor endpoints.
    #[must_use]
    pub fn effective_machine_slots(&self, machine: &str) -> u32 {
        if let Ok(guard) = self.live_policy.read()
            && let Some(override_slots) = guard.machine_slot_overrides.get(machine)
        {
            return *override_slots;
        }
        if let Some(herdr) = self.herdr_client()
            && let Some(host) = herdr.inventory().machine(machine)
        {
            return host
                .agents
                .iter()
                .map(|agent| agent.slots)
                .fold(0_u32, u32::saturating_add);
        }
        if let Some(endpoint) = self
            .config
            .cloud_hypervisor_endpoints
            .iter()
            .find(|endpoint| endpoint.machine == machine)
        {
            return endpoint.max_slots;
        }
        0
    }

    /// Reload live policy overrides from `config.source_path` on disk, atomically
    /// updating `live_policy` and refreshing workload identity audiences if changed.
    ///
    /// Callable from both `POST /v1/config/reload` and `SIGHUP` in `kiln-fleet serve`.
    ///
    /// # Errors
    /// Returns a diagnostic if no `source_path` is configured, the disk file is
    /// unreadable/malformed/invalid, or lock/audience refresh fails.
    pub fn reload_config_from_disk(&self, now_ms: u64) -> Result<LivePolicyState, String> {
        let patch = LivePolicyPatch {
            reload_from_disk: true,
            ..LivePolicyPatch::default()
        };
        self.apply_live_policy_with_optional_disk(&patch, now_ms)
    }

    fn apply_live_policy_with_optional_disk(
        &self,
        inline_patch: &LivePolicyPatch,
        now_ms: u64,
    ) -> Result<LivePolicyState, String> {
        validate_live_policy_patch(inline_patch)
            .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;

        let effective_patch = if inline_patch.reload_from_disk {
            let Some(path) = self.config.source_path.as_deref() else {
                return Err(
                    "live_policy_no_source_path: fleet configuration has no source_path on disk"
                        .to_owned(),
                );
            };
            let disk_config = FleetConfig::load(path)
                .map_err(|error| format!("live_policy_disk_reload: {error}"))?;
            let mut merged_slots: BTreeMap<String, u32> = disk_config
                .cloud_hypervisor_endpoints
                .iter()
                .map(|endpoint| (endpoint.machine.clone(), endpoint.max_slots))
                .collect();
            for entry in &inline_patch.machine_slots {
                merged_slots.insert(entry.machine.clone(), entry.max_slots);
            }
            let machine_slots: Vec<LiveMachineSlotOverride> = merged_slots
                .into_iter()
                .map(|(machine, max_slots)| LiveMachineSlotOverride { machine, max_slots })
                .collect();
            LivePolicyPatch {
                machine_slots,
                autonomous_reconcile: inline_patch
                    .autonomous_reconcile
                    .or(Some(disk_config.autonomous_reconcile)),
                auto_remediate: inline_patch
                    .auto_remediate
                    .or(Some(disk_config.auto_remediate)),
                tick_ms: inline_patch.tick_ms.or(Some(disk_config.policy.tick_ms)),
                workload_identity_audiences: inline_patch
                    .workload_identity_audiences
                    .clone()
                    .or_else(|| Some(disk_config.workload_identity_audiences.clone())),
                reload_from_disk: true,
            }
        } else {
            inline_patch.clone()
        };

        let mut guard = self
            .live_policy
            .write()
            .map_err(|_| "live_policy_lock: live policy lock is poisoned".to_owned())?;
        let next = apply_live_policy_patch(&guard, &effective_patch, now_ms)
            .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
        if let Some(audiences) = &effective_patch.workload_identity_audiences {
            self.update_workload_issuer_audiences(audiences)?;
        }
        *guard = next.clone();
        Ok(next)
    }

    fn update_workload_issuer_audiences(&self, audiences: &[String]) -> Result<(), String> {
        let resolved: Vec<String> = if audiences.is_empty() {
            DEFAULT_WORKLOAD_AUDIENCES
                .iter()
                .map(|audience| (*audience).to_owned())
                .collect()
        } else {
            audiences.to_vec()
        };
        let mut issuer = self
            .workload_issuer
            .lock()
            .map_err(|_| "workload_identity_lock: workload issuer lock is poisoned".to_owned())?;
        if issuer.policy().allowed_audiences == resolved {
            return Ok(());
        }
        let issuer_url = issuer.policy().issuer_url.clone();
        let refreshed = match &self.workload_identity_key_path {
            Some(path) => WorkloadIdentityIssuer::load_or_create(path, issuer_url, resolved)?,
            None => WorkloadIdentityIssuer::new_ephemeral(issuer_url, resolved)?,
        };
        *issuer = refreshed;
        Ok(())
    }

    /// Rotate the active Ed25519 workload identity signing key while keeping
    /// previously active public keys in JWKS for zero-downtime verification.
    ///
    /// # Errors
    /// Returns a diagnostic if the issuer lock is poisoned or key rotation/persistence fails.
    pub fn rotate_workload_identity_key(&self) -> Result<String, String> {
        let mut issuer = self
            .workload_issuer
            .lock()
            .map_err(|_| "workload_identity_lock: workload issuer lock is poisoned".to_owned())?;
        issuer.rotate_key(self.workload_identity_key_path.as_deref())
    }

    /// Wake all threads long-polling `/v1/watch` or `/v1/version`.
    pub fn notify_watch(&self) {
        let (lock, cvar) = &*self.watch_notifier;
        if let Ok(mut epoch) = lock.lock() {
            *epoch = epoch.wrapping_add(1);
            cvar.notify_all();
        }
    }

    fn watch_epoch(&self) -> u64 {
        let (lock, _) = &*self.watch_notifier;
        lock.lock().map_or(0, |guard| *guard)
    }

    /// Wait on the in-process notifier until the epoch advances past `seen` or
    /// `deadline` elapses. Returns `Some(new_epoch)` if woken by a mutation, or
    /// `None` on timeout.
    fn wait_watch_change(&self, seen: u64, deadline: Instant) -> Option<u64> {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        let (lock, cvar) = &*self.watch_notifier;
        let Ok(guard) = lock.lock() else {
            return None;
        };
        let Ok((guard, _)) = cvar.wait_timeout_while(guard, remaining, |epoch| *epoch == seen)
        else {
            return None;
        };
        (*guard != seen).then_some(*guard)
    }

    // r[impl kiln.fleet.api]
    /// Authenticate the peer, resolve its [`PrincipalIdentity`], then route.
    #[must_use]
    pub fn handle(&self, peer: IpAddr, request: &Request) -> Response {
        if matches!(
            request.path.as_str(),
            "/.well-known/openid-configuration" | "/.well-known/jwks.json" | "/jwks.json"
        ) {
            if request.method != "GET" {
                return Response::error(405, "fleet_method", "method not allowed on this route");
            }
            let Ok(issuer) = self.workload_issuer.lock() else {
                return Response::error(
                    500,
                    "workload_identity_lock",
                    "workload identity issuer lock is poisoned",
                );
            };
            return if request.path == "/.well-known/openid-configuration" {
                match issuer.discovery_document() {
                    Ok(document) => Response::new(200, json!(document)),
                    Err(error) => Response::error(500, "workload_identity_discovery", error),
                }
            } else {
                match issuer.jwks_document() {
                    Ok(jwks) => Response::new(200, json!(jwks)),
                    Err(error) => Response::error(500, "workload_identity_jwks", error),
                }
            };
        }
        let now_ms = (self.clock)();
        match self.identity.identify_principal(peer, now_ms) {
            Ok(peer_principal) => {
                match self.resolve_principal(
                    &peer_principal.machine,
                    peer_principal.user_login.as_deref(),
                    request,
                    now_ms,
                ) {
                    Ok(principal) => self.route_with_principal(&principal, request, now_ms),
                    Err(response) => {
                        log::warn(
                            "api.refused_token",
                            json!({ "peer": peer.to_string(), "path": request.path }),
                        );
                        response
                    }
                }
            }
            Err(error) => {
                if request.bearer_token().is_some() {
                    match self.resolve_principal("", None, request, now_ms) {
                        Ok(principal) => self.route_with_principal(&principal, request, now_ms),
                        Err(response) => {
                            log::warn(
                                "api.refused_token",
                                json!({ "peer": peer.to_string(), "path": request.path }),
                            );
                            response
                        }
                    }
                } else {
                    log::warn(
                        "api.refused_peer",
                        json!({ "peer": peer.to_string(), "reason": error }),
                    );
                    Response::error(403, "fleet_peer", error)
                }
            }
        }
    }

    /// Resolve a caller's [`PrincipalIdentity`] from either an explicit
    /// `Authorization: Bearer kiln_...` token or the authenticated Tailscale/loopback
    /// peer machine + optional Tailscale `UserProfile.LoginName`.
    ///
    /// # Errors
    /// Returns `401 Unauthorized` when a Bearer token is supplied and fails
    /// verification (invalid, expired, or revoked), or a store error if token
    /// lookup fails.
    pub fn resolve_principal(
        &self,
        peer_machine: &str,
        peer_user_login: Option<&str>,
        request: &Request,
        now_ms: u64,
    ) -> Result<PrincipalIdentity, Response> {
        if let Some(bearer) = request.bearer_token() {
            let records = match self.store.list_api_tokens_read_only() {
                Some(records) => records,
                None => self
                    .open("GET /v1/tokens")?
                    .list_api_tokens()
                    .map_err(|error| store_error(&error))?,
            };
            let auth = verify_api_token(
                bearer,
                &records,
                ApiTokenAction::ReadFleet,
                None,
                now_ms,
                None,
            )
            .map_err(|diagnostic| Response::error(401, &diagnostic.code, diagnostic.message))?;
            let allowed_repos = records
                .iter()
                .find(|record| record.token_id == auth.token_id)
                .map(|record| record.allowed_repos.clone())
                .unwrap_or_default();
            let machine = if peer_machine.is_empty() {
                format!("token:{}", auth.owner)
            } else {
                peer_machine.to_owned()
            };
            return Ok(PrincipalIdentity {
                machine,
                user_login: Some(auth.owner),
                token_id: Some(auth.token_id),
                role: auth.role,
                allowed_repos,
            });
        }

        if self.config.is_operator(peer_machine) {
            return Ok(PrincipalIdentity {
                machine: peer_machine.to_owned(),
                user_login: peer_user_login.map(ToOwned::to_owned),
                token_id: None,
                role: TokenRole::Admin,
                allowed_repos: vec!["*".to_owned()],
            });
        }

        Ok(PrincipalIdentity {
            machine: peer_machine.to_owned(),
            user_login: peer_user_login.map(ToOwned::to_owned),
            token_id: None,
            role: TokenRole::ReadOnly,
            allowed_repos: Vec::new(),
        })
    }

    /// Shared broker for live `GET /v1/machines/{name}/windows/{pane}/stream` SSE sessions.
    #[must_use]
    pub fn pane_stream_broker(&self) -> Arc<PaneStreamBroker> {
        Arc::clone(&self.pane_stream_broker)
    }

    /// Shared coalesced per-host pane cache.
    #[must_use]
    pub const fn pane_cache(&self) -> &PaneCache {
        &self.pane_cache
    }

    /// Record or refresh an active observer for `(machine, pane_id)`.
    pub fn record_pane_observer(&self, machine: &str, pane_id: &str, principal: &str) {
        let now_ms = (self.clock)();
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _ = registry.record_observer(machine, pane_id, principal, now_ms);
        }
    }

    /// Authenticate, authorize (`PaneObserve`), validate query/target, and record
    /// observer presence for an async live `GET /v1/machines/{name}/windows/{pane}/stream`
    /// connection before opening the shared `hc attach` stream.
    ///
    /// # Errors
    /// Returns the exact HTTP error response (`400`, `401`, `403`, or `404`) when
    /// authentication, authorization, or target validation fails.
    pub fn authorize_pane_stream(
        &self,
        peer: IpAddr,
        request: &Request,
        host: &str,
        pane_id: &str,
    ) -> Result<AuthorizedPaneStream, Response> {
        let now_ms = (self.clock)();
        let principal = match self.identity.identify_principal(peer, now_ms) {
            Ok(peer_principal) => self.resolve_principal(
                &peer_principal.machine,
                peer_principal.user_login.as_deref(),
                request,
                now_ms,
            )?,
            Err(error) => {
                if request.bearer_token().is_some() {
                    self.resolve_principal("", None, request, now_ms)?
                } else {
                    return Err(Response::error(403, "fleet_peer", error));
                }
            }
        };
        if let Err((status, code, message)) =
            match_rpc_endpoint("GET", &request.path, request.query.as_deref())
        {
            return Err(Response::error(status, code, message));
        }
        self.authorize_principal(&principal, ApiTokenAction::PaneObserve, None)?;
        if !machine_label(host) || !self.config.machines().contains(host) {
            return Err(Response::error(
                404,
                "fleet_herdr_host_unknown",
                "host is not configured for Herdr windows",
            ));
        }
        if !pane_handle(pane_id) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        let (history, connection_id) = parse_pane_stream_query(request.query.as_deref())?;
        let resolved = self
            .hc_connections
            .resolve_for(connection_id.as_deref(), &principal, self.herdr_client())
            .map_err(hc_connection_error_response)?;
        let display = principal.display_name();
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _ = registry.record_observer(host, pane_id, &display, now_ms);
        }
        let configured_machines = self.config.machines();
        let attach_spec = resolved.build_attach_spec(
            host,
            pane_id,
            history,
            &self.config.machine,
            &configured_machines,
        );
        Ok(AuthorizedPaneStream {
            connection_id: resolved.connection_id,
            principal: display,
            machine: host.to_owned(),
            pane_id: pane_id.to_owned(),
            attach_spec,
        })
    }

    // r[impl kiln.fleet.unified_console_surface]
    /// Route one request from an authenticated `machine`.
    #[must_use]
    pub fn route(&self, machine: &str, request: &Request, now_ms: u64) -> Response {
        match self.resolve_principal(machine, None, request, now_ms) {
            Ok(principal) => self.route_with_principal(&principal, request, now_ms),
            Err(response) => response,
        }
    }

    /// Route one request with an already-resolved [`PrincipalIdentity`].
    #[must_use]
    pub fn route_with_principal(
        &self,
        principal: &PrincipalIdentity,
        request: &Request,
        now_ms: u64,
    ) -> Response {
        let machine = principal.machine.as_str();
        if matches!(request.path.as_str(), "/" | "/ui") {
            if request.method != "GET" {
                return Response::error(405, "fleet_method", "method not allowed on this route");
            }
            return console_pointer_response(self.config.console_url.as_deref());
        }
        let Some(rest) = request.path.strip_prefix("/v1/") else {
            return Response::error(404, "fleet_route", "no such route");
        };
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let method = request.method.as_str();
        if principal.token_id.is_some() {
            let action = required_token_action(method, &request.path);
            if !role_permits(principal.role, action) {
                return Response::error(
                    403,
                    "fleet_token",
                    format!(
                        "api token role `{:?}` does not permit `{:?}`",
                        principal.role, action
                    ),
                );
            }
        }
        if let Some(spec) = lookup_rpc_route(method, &request.path)
            && let Err(response) = self.enforce_rpc_access_tier(spec, principal)
        {
            return response;
        }
        if let Err((status, code, message)) =
            match_rpc_endpoint(method, &request.path, request.query.as_deref())
        {
            return Response::error(status, code, message);
        }
        let no_slash = !rest.ends_with('/');
        let outcome = match (method, segments.as_slice()) {
            ("GET", ["health"]) => Ok(Response::new(
                200,
                json!({ "machine": self.config.machine, "version": env!("CARGO_PKG_VERSION"), "api": API_VERSION, "peer": machine }),
            )),
            ("GET", ["whoami"]) => Ok(Response::new(200, json!(principal.to_whoami_dto()))),
            ("GET", ["snapshot"]) => self.snapshot(principal, request, now_ms),
            ("GET", ["watch"]) => self.watch(request.query.as_deref(), now_ms),
            ("GET", ["machines"]) => self.machines(now_ms),
            ("GET", ["machines", "drift"]) => self.machines_drift(now_ms),
            ("POST", ["machines", name, "spec"]) => {
                self.set_machine_spec(machine, name, &request.body, now_ms)
            }
            ("POST", ["machines", name, "status"]) => {
                self.report_machine_status(machine, name, &request.body, now_ms)
            }
            ("POST", ["machines", name, "pause"]) => {
                self.pause_machine(machine, name, &request.body, now_ms)
            }
            ("POST", ["machines", name, "resume"]) => {
                self.resume_machine(machine, name, &request.body, now_ms)
            }
            ("POST", ["machines", name, "taints"]) => {
                self.set_machine_taints(machine, name, &request.body, now_ms)
            }
            ("GET", ["disruption-budgets"]) => self.get_disruption_budgets(),
            ("POST", ["disruption-budgets"]) => {
                self.set_disruption_budgets(machine, &request.body, now_ms)
            }
            ("GET", ["finalizers"]) => self.list_finalizers(),
            ("POST", ["finalizers", id, "confirm"]) => {
                self.confirm_finalizer(machine, id, &request.body, now_ms)
            }
            ("POST", ["finalizers", id, "force-clear"]) => {
                self.force_clear_finalizer(machine, id, &request.body, now_ms)
            }
            ("GET", ["windows"]) => self.bulk_windows(principal, request, now_ms),
            ("GET", ["machines", name, "windows"]) if !rest.ends_with('/') => {
                self.herdr_windows(principal, name, request, now_ms)
            }
            ("POST", ["machines", name, "windows", pane, "capture"]) if !rest.ends_with('/') => {
                self.capture_herdr_window(principal, name, pane, request)
            }
            ("POST", ["machines", name, "windows", pane, "send"]) if !rest.ends_with('/') => {
                self.send_herdr_window(principal, name, pane, request, now_ms)
            }
            ("POST", ["machines", name, "windows", pane, "keys"]) if !rest.ends_with('/') => {
                self.keys_herdr_window(principal, name, pane, request, now_ms)
            }
            ("POST", ["machines", name, "windows", pane, "interrupt"]) if !rest.ends_with('/') => {
                self.interrupt_herdr_window(principal, name, pane, request, now_ms)
            }
            ("GET", ["machines", name, "windows", pane, "control"]) if !rest.ends_with('/') => {
                self.pane_control_get(principal, name, pane, now_ms)
            }
            ("POST", ["machines", name, "windows", pane, "control", "acquire"]) if no_slash => {
                self.pane_control_acquire(principal, name, pane, &request.body, now_ms)
            }
            ("POST", ["machines", name, "windows", pane, "control", "release"]) if no_slash => {
                self.pane_control_release(principal, name, pane, &request.body, now_ms)
            }
            ("GET", ["machines", name, "windows", pane, "stream"]) if !rest.ends_with('/') => {
                self.pane_stream_sync_fallback(principal, name, pane, request, now_ms)
            }
            ("GET", ["presence"]) => self.presence_list(now_ms),
            ("POST", ["presence"]) => self.presence_heartbeat(principal, &request.body, now_ms),
            ("GET", ["fairness"]) => self.fairness_status(now_ms),
            ("GET", ["repositories"]) => self.repositories(request.query.as_deref(), now_ms),
            ("POST", ["machines", name, "drain"]) => {
                self.drain_machine(machine, name, &request.body, now_ms)
            }
            ("GET", ["version"]) => self.state_version(machine, request.query.as_deref(), now_ms),
            ("GET", ["claims"]) => self.list_claims(request.query.as_deref(), now_ms),
            ("POST", ["claims"]) => self.acquire(machine, &request.body, now_ms),
            ("POST", ["claims", id, "renew"]) => self.renew(machine, id, &request.body, now_ms),
            ("POST", ["claims", id, "release"]) => self.release(machine, id, &request.body, now_ms),
            ("POST", ["claims", id, "widen"]) => self.widen(machine, id, &request.body, now_ms),
            ("POST", ["claims", id, "narrow"]) => self.narrow(machine, id, &request.body, now_ms),
            ("POST", ["claims", "renew-session"]) => {
                self.renew_session_claims(machine, &request.body, now_ms)
            }
            ("GET", ["work"]) => self.work(principal, request, now_ms),
            ("POST", ["work", "admit"]) => self.admit_work(principal, &request.body, now_ms),
            ("POST", ["work", id, "priority"]) => {
                self.reprioritize_work(principal, id, &request.body, now_ms)
            }
            ("POST", ["work", id, "reset-budget"]) => {
                self.reset_work_budget(principal, id, &request.body, now_ms)
            }
            ("POST", ["work", id, "promote-fleet"]) => {
                self.promote_work_fleet(principal, id, &request.body, now_ms)
            }
            ("POST", ["work", id, "cancel"]) => {
                self.cancel_work(principal, id, &request.body, now_ms)
            }
            ("GET", ["attempts"]) => self.attempts(now_ms),
            ("GET", ["attempts", id, "pane"]) => self.attempt_pane(id, request.query.as_deref()),
            ("POST", ["attempts", id, "prompt"]) => {
                self.attempt_prompt(machine, id, &request.body, now_ms)
            }
            ("POST", ["attempts", id, "interrupt"]) => {
                self.attempt_interrupt(machine, id, &request.body, now_ms)
            }
            ("POST", ["attempts", id, "handoff"]) => {
                self.handoff(machine, id, &request.body, now_ms)
            }
            ("POST", ["attempts", id, "cancel"]) => self.cancel(machine, id, &request.body, now_ms),
            ("GET", ["decisions"]) => self.decisions(),
            ("GET", ["metrics"]) => self.metrics(now_ms),
            ("POST", ["decisions", id, "answer"]) => {
                self.answer(machine, id, &request.body, now_ms)
            }
            ("GET", ["dispatch", "status"]) => Ok(self.dispatch_status()),
            ("POST", ["dispatch", "pause"]) => self.dispatch_pause(machine, &request.body, now_ms),
            ("POST", ["dispatch", "resume"]) => {
                self.dispatch_resume(machine, &request.body, now_ms)
            }
            ("GET", ["placement", "capabilities"]) => self.placement_capabilities(machine, request),
            ("POST", ["placement", "split", "plan"]) => {
                self.placement_preview(machine, request, now_ms)
            }
            ("POST", ["placement", "split"]) => self.placement_submit(machine, request, now_ms),
            ("GET", ["placement", "split", id]) if *id != "plan" => {
                self.placement_status(machine, request, id, now_ms)
            }
            ("POST", ["placement", "move", "plan"]) => self.move_preview(machine, request, now_ms),
            ("POST", ["placement", "move"]) => self.move_submit(machine, request, now_ms),
            ("GET", ["placement", "move", id]) if *id != "plan" => {
                self.move_status(machine, request, id, now_ms)
            }
            ("GET", ["placement", "guest-move"]) => self.guest_move_overview(machine, request),
            ("POST", ["placement", "guest-move", "plan"]) => {
                self.guest_move_preview(machine, request, now_ms)
            }
            ("POST", ["placement", "guest-move"]) => {
                self.guest_move_submit(machine, request, now_ms)
            }
            ("GET", ["placement", "guest-move", id]) if *id != "plan" => {
                self.guest_move_status(machine, request, id)
            }
            ("GET", ["swarms"]) => self.list_swarms(),
            ("POST", ["swarms"]) => self.create_swarm(machine, &request.body, now_ms),
            ("GET", ["swarms", id]) => self.get_swarm(id),
            ("POST", ["swarms", id, "members"]) => {
                self.swarm_member(machine, id, &request.body, now_ms)
            }
            ("GET", ["swarms", id, "board"]) => self.read_swarm_board(id, request.query.as_deref()),
            ("POST", ["swarms", id, "board"]) => {
                self.post_swarm_board(machine, id, &request.body, now_ms)
            }
            ("POST", ["swarms", id, "verdicts"]) => {
                self.swarm_verdict(machine, id, &request.body, now_ms)
            }
            ("POST", ["swarms", id, "watchdog"]) => {
                self.swarm_watchdog(machine, id, &request.body, now_ms)
            }
            ("POST", ["swarms", id, "failover"]) => {
                self.swarm_failover(machine, id, &request.body, now_ms)
            }
            ("GET", ["swarms", id, "graph"]) => self.swarm_graph(id, request.query.as_deref()),
            ("GET", ["reconcile", "plan"]) => self.reconcile_plan(now_ms),
            ("POST", ["workload-identity", "token"]) => {
                self.issue_workload_identity(machine, &request.body, now_ms)
            }
            ("GET", ["tokens"]) => self.list_tokens(),
            ("POST", ["tokens"]) => self.create_token(machine, &request.body, now_ms),
            ("POST", ["tokens", id, "revoke"]) => self.revoke_token(machine, id, now_ms),
            ("GET", ["approvals"]) => self.list_approvals(),
            ("POST", ["approvals", id, "approve"]) => {
                self.approve_pr(machine, id, &request.body, now_ms)
            }
            ("POST", ["remediate", "plan"]) => self.remediate_plan(&request.body, now_ms),
            ("POST", ["config", "reload"]) => self.reload_config(machine, &request.body, now_ms),
            ("POST", ["remediate", "apply"]) => {
                self.remediate_apply(machine, &request.body, now_ms)
            }
            ("POST", ["compute", "scale", "plan"]) => {
                self.compute_scale_plan(&request.body, now_ms)
            }
            ("POST", ["compute", "scale", "apply"]) => {
                self.compute_scale_apply(machine, &request.body, now_ms)
            }
            ("GET", ["merge-train", "status"]) => self.merge_train_status(request, now_ms),
            ("POST", ["merge-train", "enqueue"]) => {
                self.merge_train_enqueue(machine, &request.body, now_ms)
            }
            ("POST", ["merge-train", "dequeue"]) => {
                self.merge_train_dequeue(machine, &request.body, now_ms)
            }
            ("POST", ["merge-train", "pause"]) => {
                self.merge_train_pause(machine, &request.body, now_ms)
            }
            ("POST", ["merge-train", "resume"]) => {
                self.merge_train_resume(machine, &request.body, now_ms)
            }
            ("POST", ["merge-train", "reorder"]) => {
                self.merge_train_reorder(machine, &request.body, now_ms)
            }
            ("POST", ["merge-train", "flush"]) => {
                self.merge_train_flush(principal, &request.body, now_ms)
            }
            ("GET", ["projects"]) => self.list_projects(request),
            ("POST", ["projects", "enroll"]) => {
                self.enroll_project(principal, &request.body, now_ms)
            }
            ("POST", ["projects", "remove"]) => {
                self.remove_project(principal, &request.body, now_ms)
            }
            ("POST", ["projects", "sync-cairns"]) => {
                self.projects_sync_cairns(principal, &request.body, now_ms)
            }
            ("GET", ["cairn", "changes"]) => self.cairn_changes(request),
            ("GET", ["cairn", "detail"]) => self.cairn_detail(request.query.as_deref()),
            ("POST", ["cairn", "create"]) => self.cairn_create(principal, &request.body),
            ("POST", ["cairn", "artifact"]) => self.cairn_artifact(principal, &request.body),
            ("POST", ["cairn", "validate"]) => self.cairn_validate(principal, &request.body),
            ("POST", ["cairn", "depend"]) => self.cairn_depend(principal, &request.body),
            ("POST", ["cairn", "promote"]) => self.cairn_promote(principal, &request.body, now_ms),
            ("POST", ["cairn", "archive"]) => self.cairn_archive(principal, &request.body, now_ms),
            ("GET", ["slurm", "status"]) => self.slurm_status(principal, request, now_ms),
            ("POST", ["slurm", "submit"]) => self.slurm_submit(principal, &request.body, now_ms),
            ("GET", ["slurm", "jobs", id]) => self.slurm_job_detail(principal, id, now_ms),
            ("POST", ["slurm", "jobs", id, "cancel"]) => {
                self.slurm_job_cancel(principal, id, &request.body, now_ms)
            }
            ("POST", ["slurm", "cairn-dag", "launch"]) => {
                self.slurm_cairn_dag_launch(principal, &request.body, now_ms)
            }
            ("GET", ["hc", "connections"]) => self.list_hc_connections(principal, request),
            ("POST", ["hc", "connections", "register"]) => {
                self.register_hc_connection(principal, &request.body, now_ms)
            }
            ("POST", ["hc", "connections", "remove"]) => {
                self.remove_hc_connection(principal, &request.body)
            }
            (
                _,
                [
                    "health" | "whoami" | "snapshot" | "watch" | "machines" | "windows"
                    | "presence" | "fairness" | "repositories" | "version" | "claims" | "work"
                    | "attempts" | "decisions" | "metrics" | "swarms" | "disruption-budgets"
                    | "finalizers" | "tokens" | "approvals" | "projects",
                ]
                | ["machines", "drift"]
                | ["projects", "enroll" | "remove" | "sync-cairns"]
                | [
                    "cairn",
                    "changes" | "detail" | "create" | "artifact" | "validate" | "depend"
                    | "promote" | "archive",
                ]
                | ["reconcile", "plan"]
                | ["workload-identity", "token"]
                | ["remediate", "plan" | "apply"]
                | ["config", "reload"]
                | ["compute", "scale", "plan" | "apply"]
                | [
                    "merge-train",
                    "status" | "enqueue" | "dequeue" | "pause" | "resume" | "reorder" | "flush",
                ]
                | ["tokens", _, "revoke"]
                | ["approvals", _, "approve"]
                | [
                    "machines",
                    _,
                    "drain" | "spec" | "status" | "pause" | "resume" | "taints",
                ]
                | ["machines", _, "windows"]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "capture" | "send" | "keys" | "interrupt" | "control" | "stream",
                ]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "control",
                    "acquire" | "release",
                ]
                | ["work", "admit"]
                | [
                    "work",
                    _,
                    "priority" | "reset-budget" | "promote-fleet" | "cancel",
                ]
                | ["finalizers", _, "confirm" | "force-clear"]
                | ["dispatch", "status" | "pause" | "resume"]
                | [
                    "placement",
                    "capabilities" | "split" | "move" | "guest-move",
                ]
                | ["placement", "split" | "move" | "guest-move", _]
                | ["swarms", _]
                | [
                    "swarms",
                    _,
                    "members" | "board" | "verdicts" | "watchdog" | "failover" | "graph",
                ]
                | ["claims", "renew-session"]
                | ["claims", _, "renew" | "release" | "widen" | "narrow"]
                | ["slurm", "status" | "submit"]
                | ["slurm", "cairn-dag", "launch"]
                | ["slurm", "jobs", _]
                | ["slurm", "jobs", _, "cancel"]
                | ["hc", "connections"]
                | ["hc", "connections", "register" | "remove"]
                | [
                    "attempts",
                    _,
                    "pane" | "prompt" | "interrupt" | "handoff" | "cancel",
                ]
                | ["decisions", _, "answer"],
            ) => Err(Response::error(
                405,
                "fleet_method",
                "method not allowed on this route",
            )),
            _ => Err(Response::error(404, "fleet_route", "no such route")),
        };
        let response = outcome.unwrap_or_else(|response| response);
        if method != "GET" && (200..300).contains(&response.status) {
            self.notify_watch();
        }
        response
    }

    /// Attach the live `HerdrClient` and initialize machine observation slots.
    pub fn set_herdr(&self, client: HerdrClient) {
        self.configure_machine_observations(client.inventory());
        self.projects
            .refresh_from_inventory(client.inventory(), &self.config.machine);
        if let Ok(mut guard) = self.herdr.lock() {
            *guard = Some(client);
        }
    }

    pub(crate) fn herdr_client(&self) -> Option<HerdrClient> {
        self.herdr.lock().ok().and_then(|guard| guard.clone())
    }

    #[must_use]
    pub fn controls_snapshot(&self) -> FleetControls {
        self.controls.snapshot()
    }

    #[must_use]
    pub fn is_machine_draining(&self, machine: &str) -> bool {
        self.controls.snapshot().is_draining(machine)
    }

    pub(crate) fn record_tick_summary(&self, summary: TickSummary) {
        if let Ok(mut guard) = self.last_tick.lock() {
            *guard = Some(summary);
        }
    }

    pub(crate) fn configure_machine_observations(&self, inventory: &HerdrInventory) {
        if let Ok(mut observations) = self.machine_observations.lock() {
            *observations = inventory
                .machines
                .iter()
                .map(|machine| {
                    (
                        machine.label.clone(),
                        MachineObservation {
                            // Only the coordinator can be reached via the local Herdr session.
                            has_route: machine.label == self.config.machine
                                || machine.herdr_machine.is_some(),
                            observed_at_ms: None,
                            last_seen_at_ms: None,
                            sessions: None,
                            load: None,
                            pressure: None,
                        },
                    )
                })
                .collect();
        }
    }

    pub(crate) fn record_machine_load(
        &self,
        machine: &str,
        sessions: Option<usize>,
        load: MachineLoad,
    ) {
        if let Ok(mut observations) = self.machine_observations.lock()
            && let Some(observation) = observations.get_mut(machine)
            && observation.has_route
        {
            let now_ms = (self.clock)();
            observation.observed_at_ms = Some(now_ms);
            if sessions.is_some() {
                observation.last_seen_at_ms = Some(now_ms);
            }
            observation.sessions = sessions;
            observation.load = Some(load);
        }
    }

    pub(crate) fn record_machine_pressure(
        &self,
        machine: &str,
        pressure: kiln_adapter_herdr::HostPressure,
    ) {
        if let Ok(mut observations) = self.machine_observations.lock()
            && let Some(observation) = observations.get_mut(machine)
            && observation.has_route
        {
            observation.pressure = Some(pressure);
        }
    }

    pub(crate) fn observe_core(&self) {
        const RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        let Some(config) = &self.config.herdr_core else {
            return;
        };
        let mut last_error = None;
        loop {
            let result = crate::core_observer::observe(
                &config.socket,
                &config.version,
                &config.hosts,
                |value| {
                    if value.is_some() && last_error.take().is_some() {
                        log::info("core.observation_restored", json!({}));
                    }
                    if let Ok(mut observations) = self.core_observations.lock() {
                        observations.update(value, (self.clock)());
                    }
                },
            );
            if let Ok(mut observations) = self.core_observations.lock() {
                observations.update(None, (self.clock)());
            }
            if let Err(reason) = result
                && last_error != Some(reason)
            {
                log::warn("core.observation_unavailable", json!({ "reason": reason }));
                last_error = Some(reason);
            }
            std::thread::sleep(RECONNECT_DELAY);
        }
    }

    // r[impl kiln.fleet.aggregate_workspace]
    // r[impl kiln.fleet.herdr_core_observation]
    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn machines(&self, now_ms: u64) -> Handled {
        let mut implementer = self.open("GET /v1/machines")?;
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| store_error(&error))?;
        let fleet_state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let mut active_by_machine: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for view in &views {
            let session = fleet_state
                .sessions
                .sessions
                .values()
                .filter(|session| {
                    session.attempt == view.attempt
                        && session.fence == view.fence
                        && !session.state.is_ended()
                })
                .max_by_key(|session| session.created_ms);
            if let Some(session) = session {
                active_by_machine
                    .entry(session.machine.clone())
                    .or_default()
                    .push(json!({
                        "attempt": view.attempt,
                        "fence": view.fence,
                        "state": view.state,
                        "kind": session.kind,
                        "session": session.identity,
                        "session_state": session_state_label(&session.state),
                        "agent_name": session.agent_name,
                    }));
            }
        }
        let herdr = self.herdr_client();
        let controls = self.controls.snapshot();
        let observations = self.machine_observations.lock().ok();
        let core = self.core_observations.lock().ok();
        let max_age = self
            .config
            .policy
            .tick_ms
            .saturating_mul(MACHINE_STALE_TICKS);
        let machines: Vec<Value> = self
            .config
            .machines()
            .into_iter()
            .map(|machine| {
                let observation = observations.as_ref().and_then(|rows| rows.get(machine));
                let observed_at_ms = observation.and_then(|row| row.observed_at_ms);
                let last_seen_at_ms = observation.and_then(|row| row.last_seen_at_ms);
                let sessions = observation.and_then(|row| row.sessions);
                let load = observation.and_then(|row| row.load.as_ref());
                let pressure = observation.and_then(|row| row.pressure.as_ref());
                let state = match observed_at_ms {
                    None => "not_reporting",
                    Some(at) if !now_ms.checked_sub(at).is_some_and(|age| age < max_age) => "stale",
                    Some(_) if sessions.is_none() => "unreachable",
                    Some(_) => "reporting",
                };
                let inventory_machine = herdr
                    .as_ref()
                    .and_then(|client| client.inventory().machine(machine));
                let (available, slots, error) =
                    project_machine_slots(state, inventory_machine, load, herdr.is_some());
                let drain = controls.drain_record(machine);
                let active_attempts = active_by_machine.get(machine).cloned().unwrap_or_default();
                let pause = fleet_state
                    .machine_pauses
                    .get(machine)
                    .cloned()
                    .unwrap_or(PauseState::Active);
                let taints = fleet_state
                    .machine_taints
                    .get(machine)
                    .cloned()
                    .unwrap_or_default();
                let spec = fleet_state.machine_specs.get(machine);
                let status = fleet_state.machine_statuses.get(machine);
                let mut entry = json!({
                    "machine": machine,
                    "placement_configured": observation.is_some(),
                    "herdr_windows_configured": inventory_machine.is_some_and(|host| {
                        machine == self.config.machine || host.herdr_machine.is_some()
                    }),
                    "observed_at_ms": observed_at_ms,
                    "last_seen_at_ms": last_seen_at_ms,
                    "state": state,
                    "sessions": if state == "reporting" { sessions } else { None },
                    "health": if available { "available" } else { "unavailable" },
                    "error": error,
                    "slots": slots,
                    "active_attempts": active_attempts,
                    "draining": drain.is_some() || matches!(pause, PauseState::Paused { .. }),
                    "drain_reason": drain.and_then(|record| record.reason.clone()),
                    "drained_at_ms": drain.map(|record| record.updated_at_ms),
                    "inventory": inventory_machine.map(project_inventory_machine),
                });
                if let Some(obj) = entry.as_object_mut() {
                    if matches!(pause, PauseState::Paused { .. }) {
                        obj.insert("pause".to_owned(), json!(pause));
                    }
                    if !taints.is_empty() {
                        obj.insert("taints".to_owned(), json!(taints));
                    }
                    if spec.is_some() || status.is_some() {
                        let drift = classify_machine_drift(
                            spec,
                            status,
                            DEFAULT_STATUS_STALE_AFTER_MS,
                            now_ms,
                        );
                        obj.insert("drift".to_owned(), json!(drift));
                    }
                }
                if let (Some(reading), Some(obj)) = (pressure, entry.as_object_mut()) {
                    let pressure_policy = kiln_adapter_herdr::PressurePolicy::default();
                    let fresh = reading.is_fresh(now_ms, pressure_policy.stale_after_ms);
                    obj.insert(
                        "pressure".to_owned(),
                        json!({
                            "cpu_permille": reading.cpu_permille,
                            "memory_permille": reading.memory_permille,
                            "gpu_permille": reading.gpu_permille,
                            "observed_at_ms": reading.observed_at_ms,
                            "fresh": fresh,
                            "overloaded": fresh && reading.exceeds_ceiling(&pressure_policy),
                            "score_permille": reading.composite_score_permille(),
                        }),
                    );
                }
                if self
                    .config
                    .herdr_core
                    .as_ref()
                    .is_some_and(|config| config.hosts.contains_key(machine))
                    && let Some(obj) = entry.as_object_mut()
                {
                    obj.insert(
                        "core".to_owned(),
                        core.as_ref().map_or_else(
                            || CoreObservations::default().project(machine, now_ms),
                            |view| view.project(machine, now_ms),
                        ),
                    );
                }
                entry
            })
            .collect();
        Ok(Response::new(200, json!({ "machines": machines })))
    }

    // r[impl kiln.fleet.local_copy_census]
    fn repositories(&self, query: Option<&str>, now_ms: u64) -> Handled {
        if query.is_some() {
            return Err(Response::error(
                400,
                "fleet_query",
                "repositories route accepts no query parameters",
            ));
        }
        let herdr = self.herdr_client();
        let response = crate::repositories::collect_repositories(
            &self.config,
            herdr.as_ref().map(HerdrClient::inventory),
            now_ms,
        );
        Ok(Response::new(200, json!(response)))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn drain_machine(&self, machine: &str, name: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        if !self.config.machines().contains(name) {
            return Err(Response::error(
                404,
                "fleet_machine_unknown",
                format!("unknown fleet machine {name}"),
            ));
        }
        let body: MachineDrainBody = parse_body(body)?;
        let reason = validate_reason(body.reason.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let request_id = validate_request_id(body.request_id.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let hash = payload_hash(&json!({ "draining": body.draining, "reason": &reason }));
        let req_key = request_id.as_ref().map(|id| format!("drain:{name}:{id}"));
        let response_json = self
            .controls
            .mutate(|controls| {
                if let Some(key) = &req_key {
                    match controls.lookup_request(key, &hash) {
                        Ok(Some(cached)) => return Ok(cached.clone()),
                        Ok(None) => {}
                        Err(RequestIdConflict) => return Err("request_id_conflict".to_owned()),
                    }
                }
                controls.set_machine_drain(name, body.draining, reason.clone(), machine, now_ms);
                let drain = controls.drain_record(name);
                let reply = json!({
                    "machine": name,
                    "draining": drain.is_some(),
                    "drain_reason": drain.and_then(|record| record.reason.clone()),
                    "drained_at_ms": drain.map(|record| record.updated_at_ms),
                    "request_id": request_id,
                });
                if let Some(key) = req_key {
                    controls.record_request(key, hash, reply.clone());
                }
                Ok(reply)
            })
            .map_err(|error| {
                if error == "request_id_conflict" {
                    Response::error(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different drain payload",
                    )
                } else {
                    Response::error(500, "fleet_controls_persist", error)
                }
            })?;
        log::info(
            "api.machine_drain",
            json!({ "target": name, "draining": body.draining, "actor": machine }),
        );
        Ok(Response::new(200, response_json))
    }

    /// Open only the holder seeds admitted for this route, merging active dynamic
    /// enrolled repositories into the effective `Enrollment`.
    fn open(&self, route: &str) -> Result<crate::store::PooledImplementer, Response> {
        let mut store = self.store.clone();
        store.enrollment = self.projects.effective_enrollment(&self.store.enrollment);
        store.open_route(route).map_err(|error| store_error(&error))
    }

    fn foreign(&self, now_ms: u64) -> Result<Vec<ForeignClaim>, Response> {
        match &self.swarm {
            Some(swarm) => swarm
                .foreign(now_ms)
                .map_err(|error| Response::error(503, "fleet_swarm_unavailable", error)),
            None => Ok(Vec::new()),
        }
    }

    fn lease_ms_for(&self, scope: &FleetScope, minutes: Option<u64>) -> Result<u64, Response> {
        let policy = &self.config.policy;
        let scope_max = policy.max_claim_lease_ms.min(max_lease_for(scope));
        let Some(minutes) = minutes else {
            return Ok(policy.claim_lease_ms.min(scope_max));
        };
        minutes
            .checked_mul(MS_PER_MINUTE)
            .filter(|lease| *lease <= scope_max)
            .ok_or_else(|| {
                Response::error(
                    400,
                    "fleet_claim_lease",
                    format!(
                        "lease_minutes exceeds {} minutes for scope {}",
                        scope_max / MS_PER_MINUTE,
                        scope.text()
                    ),
                )
            })
    }

    fn state_version(&self, machine: &str, query: Option<&str>, now_ms: u64) -> Handled {
        let mut after: Option<&str> = None;
        let mut wait_ms: u64 = 0;
        if let Some(raw) = query {
            for pair in raw.split('&').filter(|part| !part.is_empty()) {
                let (key, val) = pair.split_once('=').ok_or_else(|| {
                    Response::error(400, "fleet_query", "version query must be key=value pairs")
                })?;
                match key {
                    "after" => {
                        if val.len() != 64
                            || !val
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        {
                            return Err(Response::error(
                                400,
                                "fleet_query",
                                "after must be a 64-character lowercase hex version",
                            ));
                        }
                        after = Some(val);
                    }
                    "wait_ms" => {
                        let parsed = val.parse::<u64>().map_err(|_| {
                            Response::error(
                                400,
                                "fleet_query",
                                "wait_ms must be an unsigned integer",
                            )
                        })?;
                        if parsed > MAX_WATCH_WAIT_MS {
                            return Err(Response::error(
                                400,
                                "fleet_query",
                                format!("wait_ms must be at most {MAX_WATCH_WAIT_MS}"),
                            ));
                        }
                        wait_ms = parsed;
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            "version accepts only after and wait_ms parameters",
                        ));
                    }
                }
            }
        }
        let deadline = (wait_ms > 0)
            .then(|| Instant::now().checked_add(Duration::from_millis(wait_ms)))
            .flatten();
        let version = loop {
            let epoch = self.watch_epoch();
            let current = self
                .open("GET /v1/version")?
                .fleet_observation_version()
                .map_err(|error| store_error(&error))?;
            if let (Some(expected), Some(deadline)) = (after, deadline)
                && current == expected
                && self.wait_watch_change(epoch, deadline).is_some()
            {
                continue;
            }
            break current;
        };
        Ok(Response::new(
            200,
            json!({
                "machine": self.config.machine,
                "peer": machine,
                "version": version,
                "observed_ms": now_ms,
            }),
        ))
    }

    /// Single-transaction consistent snapshot replacing 7 sequential HTTP polls.
    fn snapshot(&self, principal: &PrincipalIdentity, request: &Request, now_ms: u64) -> Handled {
        let machine = principal.machine.as_str();
        let mut implementer = self.open("GET /v1/snapshot")?;
        let snap = implementer
            .fleet_snapshot(now_ms)
            .map_err(|error| store_error(&error))?;
        let (merge_train_status, merge_train_updated_ms) =
            match self.merge_train.status_with_updated_ms(now_ms) {
                Ok((status, updated_ms)) => (Some(status), updated_ms),
                Err(_) => (None, 0),
            };
        let mt_digest = merge_train_status
            .as_ref()
            .and_then(|status| serde_json::to_vec(status).ok())
            .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
            .unwrap_or_default();
        let etag = format!(
            "\"rv-{}-{}-mt-{}-{}\"",
            snap.head_rv,
            short_hex(&snap.observation_version),
            merge_train_updated_ms,
            short_hex(&mt_digest),
        );
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        let state = &snap.fleet;
        let ledger = &snap.work;
        let attempts_ledger = &snap.attempts;

        // Health
        let health = json!({
            "machine": self.config.machine,
            "version": env!("CARGO_PKG_VERSION"),
            "api": API_VERSION,
            "peer": machine,
        });

        // Claims (matching `/v1/claims?include=foreign,expired`)
        let live_claims: Vec<_> = state.claims.live(now_ms).cloned().collect();
        let (foreign_claims, foreign_mirror) = match &self.swarm {
            Some(swarm) => match swarm.foreign(now_ms) {
                Ok(rows) => (
                    rows.iter()
                        .map(|claim| project_foreign_claim(claim, now_ms))
                        .collect::<Vec<_>>(),
                    json!({ "configured": true, "status": "ok", "error": null }),
                ),
                Err(error) => (
                    Vec::new(),
                    json!({ "configured": true, "status": "unavailable", "error": error }),
                ),
            },
            None => (
                Vec::new(),
                json!({ "configured": false, "status": "unconfigured", "error": null }),
            ),
        };
        let (expired_claims, expired_truncated) =
            select_expired_claims(&state.claims.claims, now_ms, MAX_EXPIRED_CLAIMS);
        let claims_payload = json!({
            "claims": live_claims,
            "foreign_claims": foreign_claims,
            "foreign_mirror": foreign_mirror,
            "expired_claims": expired_claims,
            "expired_truncated": expired_truncated,
        });

        // Work (matching `/v1/work`)
        let work_payload =
            self.build_work_payload(ledger, attempts_ledger, snap.ready_work, now_ms);

        // Attempts (matching `/v1/attempts`)
        let policy = self.config.policy.fleet();
        let listed_attempts: Vec<Value> = snap
            .attempt_views
            .iter()
            .take(MAX_LISTED_ATTEMPTS)
            .map(|view| {
                let attempt = attempts_ledger.get(&view.attempt);
                let work = attempt.and_then(|attempt| {
                    ledger
                        .current()
                        .chain(ledger.superseded())
                        .find(|work| work.identity().is_ok_and(|id| id == attempt.work_identity))
                });
                let session = state
                    .sessions
                    .sessions
                    .values()
                    .filter(|session| {
                        session.attempt == view.attempt && session.fence == view.fence
                    })
                    .max_by_key(|session| session.created_ms);
                let observation_age_ms = session.map(|session| session.observation_age_ms(now_ms));
                let observation_stale =
                    session.is_some_and(|session| session.is_observation_stale(now_ms, &policy));
                let reservation = attempt
                    .and_then(|attempt| attempt.dispatch.as_ref())
                    .filter(|reserved| {
                        reserved.provider_profile.as_str()
                            == kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE
                    });
                let queued_move_eligible = reservation.is_some()
                    && session.is_none()
                    && implementer
                        .fleet_queued_move_eligible(&view.attempt, view.fence, now_ms)
                        .unwrap_or(false);
                json!({
                    "attempt": view.attempt,
                    "fence": view.fence,
                    "state": view.state,
                    "lease_expires_ms": view.lease_expires_ms,
                    "held_by_fleet": view.held_by_fleet,
                    "phase": attempt.map(|attempt| attempt.phase),
                    "reservation": reservation.map(|reserved| &reserved.effect_id),
                    "queued_move_eligible": queued_move_eligible,
                    "work": attempt.map(|attempt| &attempt.work_identity),
                    "repository": work.map(|work| &work.repository),
                    "title": work.map(|work| &work.title),
                    "observation_age_ms": observation_age_ms,
                    "observation_stale": observation_stale,
                    "sources": work.map(|work| &work.aliases),
                    "session": session,
                    "finalizers": state.finalizers.get(view.attempt.as_str()),
                })
            })
            .collect();
        let attempts_payload = json!({
            "attempts": listed_attempts,
            "truncated": snap.attempt_views.len() > MAX_LISTED_ATTEMPTS,
        });

        // Decisions (matching `/v1/decisions`)
        let mut decisions: Vec<_> = state.decisions.decisions.values().collect();
        decisions.sort_by_key(|decision| std::cmp::Reverse(decision.raised_ms));
        decisions.truncate(MAX_LISTED_DECISIONS);
        let decisions_payload = json!({ "decisions": decisions });

        // Machines + Drift + Scheduling
        let machines_resp = self.machines(now_ms)?;
        let drift: BTreeMap<String, Value> = self
            .config
            .machines()
            .into_iter()
            .map(|name| {
                let spec = state.machine_specs.get(name);
                let status = state.machine_statuses.get(name);
                let classification =
                    classify_machine_drift(spec, status, DEFAULT_STATUS_STALE_AFTER_MS, now_ms);
                (
                    name.to_owned(),
                    json!({
                        "machine": name,
                        "spec": spec,
                        "status": status,
                        "drift": classification,
                    }),
                )
            })
            .collect();

        let mut pauses: BTreeMap<String, PauseState> = state.machine_pauses.clone();
        for name in self.config.machines() {
            pauses.entry(name.to_owned()).or_insert(PauseState::Active);
        }

        Ok(Response::new(
            200,
            json!({
                "version": snap.observation_version,
                "head_rv": snap.head_rv,
                "observed_ms": now_ms,
                "health": health,
                "claims": claims_payload,
                "work": work_payload,
                "attempts": attempts_payload,
                "decisions": decisions_payload,
                "machines": machines_resp.body,
                "drift": drift,
                "scheduling": {
                    "pauses": pauses,
                    "taints": state.machine_taints,
                    "disruption_budgets": state.disruption_budgets,
                },
                "finalizers": state.finalizers,
                "merge_train": merge_train_status,
            }),
        )
        .with_etag(etag))
    }

    // r[impl kiln.fleet.watch.monotonic]
    // r[impl kiln.fleet.watch.resume]
    // r[impl kiln.fleet.watch.too_old]
    fn watch(&self, query: Option<&str>, now_ms: u64) -> Handled {
        let mut since_rv: u64 = 0;
        let mut sse_format = false;
        let mut wait_ms: u64 = 0;
        let mut repo_filter: Option<String> = None;
        if let Some(raw) = query {
            for pair in raw.split('&').filter(|part| !part.is_empty()) {
                let (key, val) = pair.split_once('=').ok_or_else(|| {
                    Response::error(400, "fleet_query", "watch query must be key=value pairs")
                })?;
                match key {
                    "since" => {
                        since_rv = val.parse::<u64>().map_err(|_| {
                            Response::error(400, "fleet_query", "since must be an unsigned integer")
                        })?;
                    }
                    "format" => match val {
                        "sse" => sse_format = true,
                        "json" => sse_format = false,
                        _ => {
                            return Err(Response::error(
                                400,
                                "fleet_query",
                                "format must be json or sse",
                            ));
                        }
                    },
                    "wait_ms" => {
                        let parsed = val.parse::<u64>().map_err(|_| {
                            Response::error(
                                400,
                                "fleet_query",
                                "wait_ms must be an unsigned integer",
                            )
                        })?;
                        if parsed > MAX_WATCH_WAIT_MS {
                            return Err(Response::error(
                                400,
                                "fleet_query",
                                format!("wait_ms must be at most {MAX_WATCH_WAIT_MS}"),
                            ));
                        }
                        wait_ms = parsed;
                    }
                    "repo" if repo_filter.is_none() => {
                        repo_filter = Some(decode_query_repo(val)?);
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            "watch accepts only since, format, wait_ms, and repo parameters",
                        ));
                    }
                }
            }
        }
        let deadline = (wait_ms > 0)
            .then(|| Instant::now().checked_add(Duration::from_millis(wait_ms)))
            .flatten();
        let outcome = loop {
            let epoch = self.watch_epoch();
            let outcome = self
                .open("GET /v1/watch")?
                .fleet_watch_since(since_rv)
                .map_err(|error| store_error(&error))?;
            if let Ok((_, ref events)) = outcome {
                let matched_any = match &repo_filter {
                    Some(repo) => events.iter().any(|ev| watch_event_matches_repo(ev, repo)),
                    None => !events.is_empty(),
                };
                if !matched_any
                    && let Some(deadline) = deadline
                    && self.wait_watch_change(epoch, deadline).is_some()
                {
                    continue;
                }
            }
            break outcome;
        };
        match outcome {
            Ok((head_rv, mut events)) => {
                if let Some(ref repo) = repo_filter {
                    events.retain(|ev| watch_event_matches_repo(ev, repo));
                }
                let bookmark = WatchEvent {
                    rv: head_rv,
                    kind: kiln_fleet_core::watch::WatchEventKind::Bookmark,
                    resource: kiln_fleet_core::watch::WatchResourceKind::Bookmark,
                    key: "bookmark".to_owned(),
                    observed_ms: now_ms,
                    payload_json: None,
                };
                if sse_format {
                    use std::fmt::Write as _;
                    let mut out = String::new();
                    for event in &events {
                        let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
                        let _ = writeln!(out, "id: {}\nevent: watch\ndata: {data}\n", event.rv);
                    }
                    let bm_data =
                        serde_json::to_string(&bookmark).unwrap_or_else(|_| "{}".to_owned());
                    let _ = writeln!(
                        out,
                        "id: {}\nevent: bookmark\ndata: {bm_data}\n",
                        bookmark.rv
                    );
                    Ok(Response::sse(out))
                } else {
                    Ok(Response::new(
                        200,
                        json!({
                            "head_rv": head_rv,
                            "since_rv": since_rv,
                            "events": events,
                            "bookmark": bookmark,
                        }),
                    ))
                }
            }
            Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv,
            }) => Ok(Response::new(
                410,
                json!({
                    "code": "resync_required",
                    "error": format!(
                        "watch cursor rv {cursor_rv} was evicted (oldest retained rv {oldest_rv})"
                    ),
                    "cursor_rv": cursor_rv,
                    "oldest_rv": oldest_rv,
                    "current_head_rv": current_head_rv,
                }),
            )),
            Err(WatchError::CursorAhead {
                cursor_rv,
                current_head_rv,
            }) => Err(Response::error(
                400,
                "fleet_watch_cursor_ahead",
                format!("cursor rv {cursor_rv} exceeds current head rv {current_head_rv}"),
            )),
            Err(WatchError::InvalidEvent { field, message }) => Err(Response::error(
                400,
                "fleet_watch_invalid",
                format!("{field}: {message}"),
            )),
        }
    }

    // r[impl kiln.fleet.machine_drift.classify]
    fn machines_drift(&self, now_ms: u64) -> Handled {
        let names: Vec<String> = self
            .config
            .machines()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let reports = self
            .open("GET /v1/machines/drift")?
            .fleet_machine_drift(&names, DEFAULT_STATUS_STALE_AFTER_MS, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "observed_ms": now_ms, "machines": reports }),
        ))
    }

    // r[impl kiln.fleet.machine_drift.cas]
    // r[impl kiln.fleet.machine_drift.cas.conflict]
    fn set_machine_spec(&self, machine: &str, name: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            target_rev: String,
            target_flake_ref: String,
            #[serde(default)]
            expected_generation: Option<u64>,
            #[serde(default)]
            expected_resource_version: Option<u64>,
        }
        let body: Body = parse_body(body)?;
        let req = SpecUpdateRequest {
            machine: name.to_owned(),
            target_rev: body.target_rev,
            target_flake_ref: body.target_flake_ref,
            expected_generation: body.expected_generation,
        };
        let (spec, rv) = self
            .open("POST /v1/machines/{name}/spec")?
            .fleet_set_machine_spec(
                &req,
                body.expected_resource_version,
                machine,
                self.config.is_operator(machine),
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "spec": spec, "rv": rv })))
    }

    fn report_machine_status(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        if machine != name && !self.config.is_operator(machine) {
            return Err(Response::error(
                403,
                "fleet_operator_required",
                "only the host itself or an operator may report machine status",
            ));
        }
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            #[serde(default)]
            observed_rev: Option<String>,
            #[serde(default)]
            observed_generation: u64,
            #[serde(default)]
            system_path: Option<String>,
            #[serde(default)]
            conditions: Vec<MachineCondition>,
        }
        let body: Body = parse_body(body)?;
        let status = MachineObservedStatus {
            machine: name.to_owned(),
            observed_rev: body.observed_rev,
            observed_generation: body.observed_generation,
            system_path: body.system_path,
            conditions: body.conditions,
            reported_ms: now_ms,
        };
        let (report, rv) = self
            .open("POST /v1/machines/{name}/status")?
            .fleet_report_machine_status(status, now_ms)
            .map_err(|error| store_error(&error))?;
        let mut payload = json!({ "report": report, "rv": rv });
        if let Some(observed) = report.status.as_ref()
            && let Some(remediation) = plan_deploy_guard_remediation(
                &report.machine,
                observed,
                report.spec.as_ref().map(|spec| spec.target_rev.as_str()),
                now_ms,
            )
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("remediation".to_owned(), remediation);
        }
        Ok(Response::new(200, payload))
    }

    // r[impl kiln.fleet.pause.no_schedule]
    // r[impl kiln.fleet.fdb.admit]
    fn pause_machine(&self, machine: &str, name: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            reason: String,
            #[serde(default)]
            drain_timeout_ms: Option<u64>,
            #[serde(default)]
            expected_resource_version: Option<u64>,
        }
        let body: Body = parse_body(body)?;
        let reason = validate_reason(Some(&body.reason))
            .map_err(|msg| Response::error(400, "fleet_body", msg))?
            .ok_or_else(|| Response::error(400, "fleet_body", "pause reason is required"))?;
        let deadline =
            now_ms.saturating_add(body.drain_timeout_ms.unwrap_or(DEFAULT_DRAIN_TIMEOUT_MS));
        let (pause, rv) = self
            .open("POST /v1/machines/{name}/pause")?
            .fleet_pause_machine(
                name,
                reason,
                deadline,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "machine": name, "pause": pause, "rv": rv }),
        ))
    }

    fn resume_machine(&self, machine: &str, name: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        #[derive(Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        struct Body {
            #[serde(default)]
            expected_resource_version: Option<u64>,
        }
        let body: Body = if body.is_empty() {
            Body::default()
        } else {
            parse_body(body)?
        };
        let (pause, rv) = self
            .open("POST /v1/machines/{name}/resume")?
            .fleet_resume_machine(name, body.expected_resource_version, machine, true, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "machine": name, "pause": pause, "rv": rv }),
        ))
    }

    fn set_machine_taints(&self, machine: &str, name: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        if !machine_label(name) {
            return Err(Response::error(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            taints: Vec<MachineTaint>,
            #[serde(default)]
            expected_resource_version: Option<u64>,
        }
        let body: Body = parse_body(body)?;
        let (taints, rv) = self
            .open("POST /v1/machines/{name}/taints")?
            .fleet_set_machine_taints(
                name,
                body.taints,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "machine": name, "taints": taints, "rv": rv }),
        ))
    }

    fn get_disruption_budgets(&self) -> Handled {
        let scheduling = self
            .open("GET /v1/disruption-budgets")?
            .fleet_scheduling_state()
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "disruption_budgets": scheduling.disruption_budgets }),
        ))
    }

    fn set_disruption_budgets(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            disruption_budgets: Vec<FleetDisruptionBudget>,
            #[serde(default)]
            expected_resource_version: Option<u64>,
        }
        let body: Body = parse_body(body)?;
        let (budgets, rv) = self
            .open("POST /v1/disruption-budgets")?
            .fleet_set_disruption_budgets(
                body.disruption_budgets,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "disruption_budgets": budgets, "rv": rv }),
        ))
    }

    fn list_finalizers(&self) -> Handled {
        let finalizers = self
            .open("GET /v1/finalizers")?
            .fleet_finalizers()
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "finalizers": finalizers })))
    }

    fn confirm_finalizer(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            key: FinalizerKey,
        }
        let body: Body = parse_body(body)?;
        let (state, effects, rv) = self
            .open("POST /v1/finalizers/{id}/confirm")?
            .fleet_step_finalizer(
                id,
                FinalizerCommand::Complete {
                    key: body.key,
                    now_ms,
                },
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "attempt": id, "finalizer": state, "effects": effects, "rv": rv }),
        ))
    }

    fn force_clear_finalizer(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            key: FinalizerKey,
            reason: String,
        }
        let body: Body = parse_body(body)?;
        let (state, effects, rv) = self
            .open("POST /v1/finalizers/{id}/force-clear")?
            .fleet_step_finalizer(
                id,
                FinalizerCommand::OperatorForceClear {
                    key: body.key,
                    operator: machine.to_owned(),
                    reason: body.reason,
                    now_ms,
                },
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "attempt": id, "finalizer": state, "effects": effects, "rv": rv }),
        ))
    }

    // r[impl kiln.fleet.reconcile.dry_run_plan]
    fn reconcile_plan(&self, now_ms: u64) -> Handled {
        let state = self
            .open("GET /v1/reconcile/plan")?
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let live_claims: Vec<_> = state.claims.live(now_ms).collect();
        let inputs: Vec<HostReconcileInput> = self
            .config
            .machines()
            .into_iter()
            .map(|host| {
                let active_attempts = state
                    .sessions
                    .sessions
                    .values()
                    .filter(|session| session.machine == host && !session.state.is_ended())
                    .count();
                let system_claim_held = live_claims.iter().any(|claim| {
                    matches!(
                        (&claim.scope.target, &claim.scope.path),
                        (FleetTarget::Machine(claimed_host), ScopePath::Whole)
                            if claimed_host == host
                    ) || matches!(
                        (&claim.scope.target, &claim.scope.path),
                        (FleetTarget::Machine(claimed_host), ScopePath::Path(path))
                            if claimed_host == host && path == "system"
                    )
                });
                HostReconcileInput {
                    machine: host.to_owned(),
                    spec: state.machine_specs.get(host).cloned(),
                    status: state.machine_statuses.get(host).cloned(),
                    pause: state.machine_pauses.get(host).cloned(),
                    active_attempts,
                    system_claim_held,
                }
            })
            .collect();
        let drift_plan = plan_drift_reconcile(
            &inputs,
            &state.disruption_budgets,
            &RolloutPolicy::default(),
            now_ms,
        );
        let finalizer_plan = plan_finalizer_reconcile(
            &state.finalizers,
            &BTreeMap::new(),
            &FinalizerBackoffPolicy::default(),
            now_ms,
        );
        Ok(Response::new(
            200,
            json!({
                "observed_ms": now_ms,
                "dry_run": true,
                "drift_plan": drift_plan,
                "finalizer_plan": finalizer_plan,
            }),
        ))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn list_claims(&self, query: Option<&str>, now_ms: u64) -> Handled {
        let include =
            parse_claims_query(query).map_err(|msg| Response::error(400, "fleet_query", msg))?;
        let state = self
            .open("GET /v1/claims")?
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let claims: Vec<_> = state.claims.live(now_ms).cloned().collect();
        let mut payload = json!({ "claims": claims });
        if include.foreign {
            let (foreign_claims, foreign_mirror) = match &self.swarm {
                Some(swarm) => match swarm.foreign(now_ms) {
                    Ok(rows) => (
                        rows.iter()
                            .map(|claim| project_foreign_claim(claim, now_ms))
                            .collect::<Vec<_>>(),
                        json!({
                            "configured": true,
                            "status": "ok",
                            "error": null,
                        }),
                    ),
                    Err(error) => (
                        Vec::new(),
                        json!({
                            "configured": true,
                            "status": "unavailable",
                            "error": error,
                        }),
                    ),
                },
                None => (
                    Vec::new(),
                    json!({
                        "configured": false,
                        "status": "unconfigured",
                        "error": null,
                    }),
                ),
            };
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("foreign_claims".to_owned(), Value::Array(foreign_claims));
                obj.insert("foreign_mirror".to_owned(), foreign_mirror);
            }
        }
        if include.expired {
            let (expired_claims, expired_truncated) =
                select_expired_claims(&state.claims.claims, now_ms, MAX_EXPIRED_CLAIMS);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("expired_claims".to_owned(), json!(expired_claims));
                obj.insert("expired_truncated".to_owned(), json!(expired_truncated));
            }
        }
        Ok(Response::new(200, payload))
    }

    // r[impl kiln.fleet.api.scenario.identity]
    fn acquire(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        let body: ClaimBody = parse_body(body)?;
        let _request_id = validate_request_id(body.request_id.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        if body.host.as_deref().is_some_and(|host| host != machine) {
            log::info(
                "api.claim_host_replaced",
                json!({ "declared": body.host, "machine": machine }),
            );
        }
        let scope = parse_scope_text(&body.scope)
            .map_err(|error| Response::error(400, &error.code, error.message))?;
        let holder = FleetAgent {
            tool: body.tool,
            host: machine.to_owned(),
            session: body.session,
        };
        let lease_ms = self.lease_ms_for(&scope, body.lease_minutes)?;
        let foreign = self.foreign(now_ms)?;
        let (outcome, _) = self
            .open("POST /v1/claims")?
            .fleet_claim(
                ClaimCommand::Acquire {
                    scope,
                    holder,
                    purpose: body.purpose,
                    lease_ms,
                    attempt: None,
                },
                now_ms,
                &self.config.machine,
                &foreign,
            )
            .map_err(|error| store_error(&error))?;
        let next_renew_after_ms = recommended_renew_after_ms(lease_ms);
        Ok(match outcome {
            ClaimOutcome::Granted(claim) => {
                if let Some(mirror) = &self.linear_mirror
                    && let Some(issue_identifier) =
                        extract_linear_issue_identifier(&claim.purpose, &mirror.config().team_keys)
                {
                    self.mirror_linear_event(LinearClaimMirrorEvent::Grant {
                        issue_identifier,
                        holder: format!(
                            "{}@{}/{}",
                            claim.holder.tool, claim.holder.host, claim.holder.session
                        ),
                        scope: claim.scope.text(),
                        fence: claim.fence,
                        expires_ms: claim.expires_ms,
                        purpose: claim.purpose.clone(),
                    });
                }
                Response::new(
                    201,
                    json!({
                        "outcome": "granted",
                        "claim": claim,
                        "next_renew_after_ms": next_renew_after_ms,
                    }),
                )
            }
            ClaimOutcome::Existing(claim) => Response::new(
                200,
                json!({
                    "outcome": "existing",
                    "claim": claim,
                    "next_renew_after_ms": next_renew_after_ms,
                }),
            ),
            ClaimOutcome::Conflict(conflict) => Response::new(
                409,
                json!({ "outcome": "conflict", "code": "fleet_claim_conflict", "error": "the scope overlaps an existing claim", "conflict": conflict }),
            ),
            other => Response::new(200, json!({ "outcome": other })),
        })
    }

    fn holder_check(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        machine: &str,
        identity: &ContentId,
    ) -> Result<(), Response> {
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let claim =
            state.claims.claims.get(identity).ok_or_else(|| {
                Response::error(404, "fleet_claim_unknown", "no such fleet claim")
            })?;
        if claim.holder.host != machine && !self.config.is_operator(machine) {
            return Err(Response::error(
                403,
                "fleet_claim_machine",
                "only the holder's machine or an operator may change this claim",
            ));
        }
        Ok(())
    }

    fn check_idempotent(
        &self,
        namespace: &str,
        target: &str,
        request_id: Option<&str>,
        payload: &Value,
    ) -> Result<Option<(String, String, Option<Response>)>, Response> {
        let Some(request_id) = validate_request_id(request_id)
            .map_err(|error| Response::error(400, "fleet_body", error))?
        else {
            return Ok(None);
        };
        let key = format!("{namespace}:{target}:{request_id}");
        let hash = payload_hash(payload);
        match self.controls.snapshot().lookup_request(&key, &hash) {
            Ok(Some(cached)) => Ok(Some((key, hash, Some(Response::new(200, cached.clone()))))),
            Ok(None) => Ok(Some((key, hash, None))),
            Err(RequestIdConflict) => Err(Response::error(
                409,
                "fleet_request_id_conflict",
                "request_id already used with a different payload",
            )),
        }
    }

    fn record_idempotent(
        &self,
        token: Option<(String, String, Option<Response>)>,
        reply: &Value,
    ) -> Result<(), Response> {
        if let Some((key, hash, None)) = token {
            self.controls
                .mutate(|controls| {
                    controls.record_request(key, hash, reply.clone());
                    Ok(())
                })
                .map_err(|error| Response::error(500, "fleet_controls_persist", error))?;
        }
        Ok(())
    }

    fn renew(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: RenewBody = parse_body(body)?;
        let idemp = self.check_idempotent(
            "renew",
            identity.as_str(),
            body.request_id.as_deref(),
            &json!({ "fence": body.fence, "lease_minutes": body.lease_minutes }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut implementer = self.open("POST /v1/claims/{id}/renew")?;
        self.holder_check(&mut implementer, machine, &identity)?;
        let (claim_scope, previous_expires_ms) = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?
            .claims
            .claims
            .get(&identity)
            .map(|claim| (claim.scope.clone(), claim.expires_ms))
            .ok_or_else(|| Response::error(404, "fleet_claim_unknown", "no such fleet claim"))?;
        let lease_ms = self.lease_ms_for(&claim_scope, body.lease_minutes)?;
        let (outcome, _) = implementer
            .fleet_claim(
                ClaimCommand::Renew {
                    identity,
                    fence: body.fence,
                    lease_ms,
                },
                now_ms,
                &self.config.machine,
                &[],
            )
            .map_err(|error| store_error(&error))?;
        if let ClaimOutcome::Renewed(ref claim) = outcome
            && let Some(issue_identifier) =
                self.resolve_linear_issue_for_claim(claim, &mut implementer)
        {
            self.mirror_linear_event(LinearClaimMirrorEvent::Renew {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    claim.holder.tool, claim.holder.host, claim.holder.session
                ),
                scope: claim.scope.text(),
                fence: claim.fence,
                previous_expires_ms,
                expires_ms: claim.expires_ms,
            });
        }
        let mut response = claim_response(outcome);
        if response.status == 200
            && response.body.get("outcome").and_then(Value::as_str) == Some("renewed")
            && let Some(object) = response.body.as_object_mut()
        {
            object.insert(
                "next_renew_after_ms".to_owned(),
                json!(recommended_renew_after_ms(lease_ms)),
            );
        }
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    fn renew_session_claims(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        let req: RenewSessionRequest = parse_body(body)?;
        if req.session.trim().is_empty()
            || req.session.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
            || req.session.chars().any(char::is_control)
        {
            return Err(Response::error(
                400,
                "fleet_body",
                "session must be non-empty, bounded, and free of control characters",
            ));
        }
        if let Some(tool) = &req.tool
            && (tool.trim().is_empty()
                || tool.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
                || tool.chars().any(char::is_control))
        {
            return Err(Response::error(
                400,
                "fleet_body",
                "tool must be non-empty, bounded, and free of control characters",
            ));
        }
        if let Some(minutes) = req.lease_minutes {
            let max_ms = self.config.policy.max_claim_lease_ms;
            let valid = minutes > 0
                && minutes
                    .checked_mul(MS_PER_MINUTE)
                    .is_some_and(|ms| ms <= max_ms);
            if !valid {
                return Err(Response::error(
                    400,
                    "fleet_claim_lease",
                    format!(
                        "lease_minutes must lie within 1..={}",
                        max_ms / MS_PER_MINUTE
                    ),
                ));
            }
        }
        let mut implementer = self.open("POST /v1/claims/renew-session")?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let all_claims: Vec<_> = state.claims.claims.values().cloned().collect();
        let targets = session_claims_to_renew(
            &all_claims,
            machine,
            &req.session,
            req.tool.as_deref(),
            now_ms,
        );
        let mut renewed = Vec::with_capacity(targets.len());
        let mut skipped = Vec::new();
        for (id_hex, previous_fence) in targets {
            let Ok(identity) = ContentId::from_blake3_hex(&id_hex) else {
                skipped.push(format!("{id_hex}: invalid claim identity"));
                continue;
            };
            let Some(existing) = state.claims.claims.get(&identity) else {
                skipped.push(format!("{id_hex}: claim no longer present"));
                continue;
            };
            let scope_max = self
                .config
                .policy
                .max_claim_lease_ms
                .min(max_lease_for(&existing.scope));
            let lease_ms = match req.lease_minutes {
                Some(minutes) => minutes.saturating_mul(MS_PER_MINUTE).min(scope_max),
                None => self.config.policy.claim_lease_ms.min(scope_max),
            };
            let previous_expires_ms = existing.expires_ms;
            match implementer.fleet_claim(
                ClaimCommand::Renew {
                    identity,
                    fence: previous_fence,
                    lease_ms,
                },
                now_ms,
                &self.config.machine,
                &[],
            ) {
                Ok((ClaimOutcome::Renewed(claim), _)) => {
                    if let Some(issue_identifier) =
                        self.resolve_linear_issue_for_claim(&claim, &mut implementer)
                    {
                        self.mirror_linear_event(LinearClaimMirrorEvent::Renew {
                            issue_identifier,
                            holder: format!(
                                "{}@{}/{}",
                                claim.holder.tool, claim.holder.host, claim.holder.session
                            ),
                            scope: claim.scope.text(),
                            fence: claim.fence,
                            previous_expires_ms,
                            expires_ms: claim.expires_ms,
                        });
                    }
                    if let Ok(hex_id) = HexIdentity::parse(claim.identity.as_str()) {
                        renewed.push(RenewedClaimSummaryDto {
                            identity: hex_id,
                            scope: claim.scope.text(),
                            previous_fence,
                            fence: claim.fence,
                            expires_ms: claim.expires_ms,
                            next_renew_after_ms: recommended_renew_after_ms(lease_ms),
                        });
                    } else {
                        skipped.push(format!("{id_hex}: non-canonical identity"));
                    }
                }
                Ok((other, _)) => {
                    skipped.push(format!("{id_hex}: unexpected outcome {other:?}"));
                }
                Err(error) => {
                    skipped.push(format!("{id_hex}: {error}"));
                }
            }
        }
        let payload = RenewSessionResponse {
            session: req.session,
            renewed,
            skipped,
        };
        Ok(Response::new(200, json!(payload)))
    }

    fn release(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: ReleaseBody = parse_body(body)?;
        let idemp = self.check_idempotent(
            "release",
            identity.as_str(),
            body.request_id.as_deref(),
            &json!({ "fence": body.fence, "note": &body.note }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut implementer = self.open("POST /v1/claims/{id}/release")?;
        self.holder_check(&mut implementer, machine, &identity)?;
        let release_note = body.note.unwrap_or_default();
        let (outcome, _) = implementer
            .fleet_claim(
                ClaimCommand::Release {
                    identity,
                    fence: body.fence,
                    note: release_note.clone(),
                },
                now_ms,
                &self.config.machine,
                &[],
            )
            .map_err(|error| store_error(&error))?;
        if let ClaimOutcome::Released(ref claim) = outcome
            && let Some(issue_identifier) =
                self.resolve_linear_issue_for_claim(claim, &mut implementer)
        {
            self.mirror_linear_event(LinearClaimMirrorEvent::Release {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    claim.holder.tool, claim.holder.host, claim.holder.session
                ),
                scope: claim.scope.text(),
                fence: claim.fence,
                reason: release_note,
                expired: false,
            });
        }
        let response = claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    fn widen(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: WidenBody = parse_body(body)?;
        let new_scope = parse_scope_text(&body.scope)
            .map_err(|error| Response::error(400, &error.code, error.message))?;
        let idemp = self.check_idempotent(
            "widen",
            identity.as_str(),
            body.request_id.as_deref(),
            &json!({
                "fence": body.fence,
                "scope": new_scope.text(),
                "lease_minutes": body.lease_minutes
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let lease_ms = self.lease_ms_for(&new_scope, body.lease_minutes)?;
        let foreign = self.foreign(now_ms)?;
        let mut implementer = self.open("POST /v1/claims/{id}/widen")?;
        self.holder_check(&mut implementer, machine, &identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                ClaimCommand::Widen {
                    identity,
                    fence: body.fence,
                    new_scope,
                    lease_ms,
                },
                now_ms,
                &self.config.machine,
                &foreign,
            )
            .map_err(|error| store_error(&error))?;
        let response = claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    fn narrow(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: NarrowBody = parse_body(body)?;
        let new_scope = parse_scope_text(&body.scope)
            .map_err(|error| Response::error(400, &error.code, error.message))?;
        let idemp = self.check_idempotent(
            "narrow",
            identity.as_str(),
            body.request_id.as_deref(),
            &json!({
                "fence": body.fence,
                "scope": new_scope.text(),
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut implementer = self.open("POST /v1/claims/{id}/narrow")?;
        self.holder_check(&mut implementer, machine, &identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                ClaimCommand::Narrow {
                    identity,
                    fence: body.fence,
                    new_scope,
                },
                now_ms,
                &self.config.machine,
                &[],
            )
            .map_err(|error| store_error(&error))?;
        let response = claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    fn work_meta_for(&self, work_id: &str) -> Option<WorkMeta> {
        self.work_meta
            .lock()
            .ok()
            .and_then(|guard| guard.get(work_id).cloned())
    }

    fn record_work_meta(&self, work_id: &str, tenant: Option<String>, owner: String) {
        if let Ok(mut guard) = self.work_meta.lock() {
            if guard.len() >= MAX_WORK_META_ENTRIES
                && !guard.contains_key(work_id)
                && let Some(first_key) = guard.keys().next().cloned()
            {
                guard.remove(&first_key);
            }
            guard.insert(work_id.to_owned(), WorkMeta { tenant, owner });
        }
    }

    fn propagate_work_meta(&self, old_work_id: &str, new_work_id: &str) {
        if old_work_id == new_work_id {
            return;
        }
        if let Ok(mut guard) = self.work_meta.lock()
            && let Some(meta) = guard.get(old_work_id).cloned()
        {
            guard.insert(new_work_id.to_owned(), meta);
        }
    }

    fn current_fleet_rv(&self) -> Result<u64, Response> {
        if let Some(rv) = self.store.fleet_head_rv_read_only() {
            return Ok(rv);
        }
        self.open("GET /v1/snapshot")?
            .fleet_head_rv()
            .map_err(|error| store_error(&error))
    }

    fn check_fleet_cas(&self, expected_rv: Option<u64>, current_rv: u64) -> Result<(), Response> {
        let Some(expected) = expected_rv else {
            return Ok(());
        };
        if expected == current_rv {
            Ok(())
        } else {
            Err(Response::new(
                409,
                json!({
                    "code": "fleet_cas_conflict",
                    "error": format!(
                        "fleet resource version conflict: expected rv {expected}, current rv {current_rv}"
                    ),
                    "expected_rv": expected,
                    "current_rv": current_rv,
                }),
            ))
        }
    }

    fn authorize_principal(
        &self,
        principal: &PrincipalIdentity,
        action: ApiTokenAction,
        repo: Option<&str>,
    ) -> Result<(), Response> {
        principal.authorize(action, repo).map_err(|message| {
            let code = if principal.token_id.is_some() {
                "fleet_token"
            } else {
                "fleet_operator"
            };
            Response::error(403, code, message)
        })
    }

    fn build_work_payload(
        &self,
        ledger: &WorkLedger,
        attempts_ledger: &AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
    ) -> Value {
        self.build_work_payload_filtered(ledger, attempts_ledger, ready_unclaimed, now_ms, None)
    }

    fn build_work_payload_filtered(
        &self,
        ledger: &WorkLedger,
        attempts_ledger: &AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
        filter: Option<&WorkFilter>,
    ) -> Value {
        let ready = ledger.ranked();
        let mut attempt_counts: BTreeMap<ContentId, usize> = BTreeMap::new();
        for attempt in attempts_ledger.attempts() {
            *attempt_counts
                .entry(attempt.canonical_key.clone())
                .or_insert(0) += 1;
        }
        let mut deferrals: BTreeMap<String, String> = BTreeMap::new();
        if let Ok(guard) = self.last_tick.lock()
            && let Some(tick) = guard.as_ref()
        {
            for item in &tick.deferred {
                if let Some(work_id) = &item.work {
                    deferrals
                        .entry(work_id.clone())
                        .or_insert_with(|| item.reason.clone());
                }
            }
        }
        let mut probe = attempts_ledger.clone();
        let all_ranked: Vec<Value> = ready
            .iter()
            .filter_map(|row| {
                let work = ledger.get(&row.canonical_key)?;
                let meta = self.work_meta_for(row.identity.as_str());
                let owner = meta
                    .as_ref()
                    .map(|m| m.owner.clone())
                    .unwrap_or_else(|| work.actor.clone());
                let tenant = meta
                    .and_then(|m| m.tenant)
                    .unwrap_or_else(|| work.repository.to_ascii_lowercase());
                if let Some(f) = filter
                    && !work_matches_filter(f, &work.repository, &owner, &work.actor, &tenant)
                {
                    return None;
                }
                let interactive = work
                    .permitted_effects
                    .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
                let exhausted = matches!(
                    probe.claim(work, now_ms, 1),
                    Err(ref diag) if diag.code == "implementation_budget_exhausted"
                );
                let attempt_count = attempt_counts.get(&row.canonical_key).copied().unwrap_or(0);
                let dispatch_target = if interactive { "fleet" } else { "lattice" };
                let deferral_reason = deferrals
                    .get(row.identity.as_str())
                    .cloned()
                    .or_else(|| exhausted.then(|| "attempt budget exhausted".to_owned()))
                    .or_else(|| {
                        (!interactive).then(|| {
                            "work does not permit interactive_agent; left for Lattice".to_owned()
                        })
                    });
                let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
                Some(json!({
                    "identity": row.identity,
                    "priority": row.priority,
                    "repository": work.repository,
                    "title": work.title,
                    "requested_outcome": work.requested_outcome,
                    "revision": work.revision,
                    "permitted_paths": work.permitted_paths,
                    "source_kind": source_kind,
                    "sources": work.aliases,
                    "interactive": interactive,
                    "exhausted": exhausted,
                    "attempt_count": attempt_count,
                    "budget_attempts": work.budget.attempts,
                    "dispatch_target": dispatch_target,
                    "deferral_reason": deferral_reason,
                    "tenant": tenant,
                    "owner": owner,
                }))
            })
            .collect();
        let total_ranked = all_ranked.len();
        let ranked: Vec<Value> = all_ranked.into_iter().take(MAX_LISTED_WORK).collect();

        let all_blocked: Vec<_> = ledger
            .current()
            .filter_map(|work| {
                let key = work.canonical_key().ok()?;
                match ledger.eligibility_of(&key)? {
                    Eligibility::Blocked { reasons } => {
                        let identity = work.identity().ok()?;
                        let meta = self.work_meta_for(identity.as_str());
                        let owner = meta
                            .as_ref()
                            .map(|m| m.owner.clone())
                            .unwrap_or_else(|| work.actor.clone());
                        let tenant = meta
                            .and_then(|m| m.tenant)
                            .unwrap_or_else(|| work.repository.to_ascii_lowercase());
                        if let Some(f) = filter
                            && !work_matches_filter(
                                f,
                                &work.repository,
                                &owner,
                                &work.actor,
                                &tenant,
                            )
                        {
                            return None;
                        }
                        Some((identity, work, reasons, owner, tenant))
                    }
                    Eligibility::Ready => None,
                }
            })
            .collect();
        let total_blocked = all_blocked.len();
        let blocked_rows: Vec<Value> = all_blocked
            .into_iter()
            .take(MAX_LISTED_WORK)
            .map(|(identity, work, reasons, owner, tenant)| {
                let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
                json!({
                    "identity": identity,
                    "priority": work.priority,
                    "repository": work.repository,
                    "title": work.title,
                    "requested_outcome": work.requested_outcome,
                    "revision": work.revision,
                    "permitted_paths": work.permitted_paths,
                    "source_kind": source_kind,
                    "sources": work.aliases,
                    "reasons": reasons,
                    "tenant": tenant,
                    "owner": owner,
                })
            })
            .collect();
        let truncated = total_ranked > MAX_LISTED_WORK || total_blocked > MAX_LISTED_WORK;
        json!({
            "ready_unclaimed": ready_unclaimed,
            "total_ranked": total_ranked,
            "total_blocked": total_blocked,
            "ranked": ranked,
            "blocked": blocked_rows,
            "truncated": truncated,
        })
    }

    fn work(&self, principal: &PrincipalIdentity, request: &Request, now_ms: u64) -> Handled {
        let filter = parse_work_list_query(request.query.as_deref(), principal)?;
        let mut implementer = self.open("GET /v1/work")?;
        let head_rv = implementer
            .fleet_head_rv()
            .map_err(|error| store_error(&error))?;
        let ledger = implementer.work().map_err(|error| store_error(&error))?;
        let attempts = implementer
            .attempts()
            .map_err(|error| store_error(&error))?;
        let ready_unclaimed = implementer
            .fleet_ready_work(now_ms)
            .map_err(|error| store_error(&error))?;
        let payload = self.build_work_payload_filtered(
            &ledger,
            &attempts,
            ready_unclaimed,
            now_ms,
            filter.as_ref(),
        );
        let etag = compute_json_etag("rv", head_rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn admit_work(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        let parsed: WorkAdmitRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::WorkMutate,
            Some(parsed.repository.as_str()),
        )?;
        let actor = principal.display_name();
        let tenant = parsed.tenant.map(|t| t.into_inner());
        let spec = OperatorWorkSpec {
            repository: parsed.repository.into_inner(),
            title: parsed.title,
            requested_outcome: parsed.requested_outcome,
            priority: parsed.priority.as_u16(),
            permitted_paths: parsed.permitted_paths,
            interactive: parsed.interactive,
            budget_attempts: parsed.budget_attempts.get(),
        };
        let mut implementer = self.open("POST /v1/work/admit")?;
        let (work_id, decision, work) = implementer
            .admit_operator_work(&spec, &actor, now_ms)
            .map_err(|error| work_mutation_error(&error))?;
        let effective_tenant = tenant
            .clone()
            .unwrap_or_else(|| work.repository.to_ascii_lowercase());
        self.record_work_meta(work_id.as_str(), tenant, actor.clone());
        let outcome = match decision {
            AdmissionDecision::Admitted { .. } => "admitted",
            AdmissionDecision::Duplicate { .. } => "duplicate",
            AdmissionDecision::Superseded { .. } => "superseded",
            AdmissionDecision::Stale { .. } => "stale",
        };
        let interactive = work.permitted_effects.contains(INTERACTIVE_AGENT_EFFECT);
        log::info(
            "api.work_admitted",
            json!({
                "actor": actor,
                "work_id": work_id,
                "repository": work.repository,
                "tenant": effective_tenant,
                "outcome": outcome,
                "interactive": interactive,
            }),
        );
        Ok(Response::new(
            201,
            json!({
                "work_id": work_id,
                "outcome": outcome,
                "repository": work.repository,
                "title": work.title,
                "requested_outcome": work.requested_outcome,
                "priority": work.priority,
                "permitted_paths": work.permitted_paths,
                "interactive": interactive,
                "budget_attempts": work.budget.attempts,
                "revision": work.revision,
                "tenant": effective_tenant,
                "owner": actor,
            }),
        ))
    }

    fn reprioritize_work(
        &self,
        principal: &PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let work_id = path_identity(id)?;
        let parsed: WorkPriorityRequest = parse_body(body)?;
        let mut implementer = self.open("POST /v1/work/{id}/priority")?;
        let repo = find_work_repository(&mut implementer, &work_id)?;
        self.authorize_principal(principal, ApiTokenAction::WorkMutate, repo.as_deref())?;
        if parsed.expected_rv.is_some() {
            let current_rv = implementer
                .fleet_head_rv()
                .map_err(|error| store_error(&error))?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let actor = principal.display_name();
        let out = implementer
            .reprioritize_work(&work_id, parsed.priority.as_u16(), now_ms)
            .map_err(|error| work_mutation_error(&error))?;
        self.propagate_work_meta(out.work_id.as_str(), out.new_work_id.as_str());
        Ok(Self::work_mutation_response(
            "api.work_reprioritized",
            &actor,
            out,
        ))
    }

    fn reset_work_budget(
        &self,
        principal: &PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let work_id = path_identity(id)?;
        let parsed: WorkResetBudgetRequest = parse_body(body)?;
        let mut implementer = self.open("POST /v1/work/{id}/reset-budget")?;
        let repo = find_work_repository(&mut implementer, &work_id)?;
        self.authorize_principal(principal, ApiTokenAction::WorkMutate, repo.as_deref())?;
        let actor = principal.display_name();
        let out = implementer
            .reset_work_budget(&work_id, parsed.add_attempts.get(), now_ms)
            .map_err(|error| work_mutation_error(&error))?;
        self.propagate_work_meta(out.work_id.as_str(), out.new_work_id.as_str());
        Ok(Self::work_mutation_response(
            "api.work_budget_reset",
            &actor,
            out,
        ))
    }

    fn promote_work_fleet(
        &self,
        principal: &PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let work_id = path_identity(id)?;
        let parsed: WorkPromoteFleetRequest = parse_body(body)?;
        let mut implementer = self.open("POST /v1/work/{id}/promote-fleet")?;
        let repo = find_work_repository(&mut implementer, &work_id)?;
        self.authorize_principal(principal, ApiTokenAction::WorkMutate, repo.as_deref())?;
        let actor = principal.display_name();
        let out = implementer
            .promote_work_fleet(&work_id, parsed.interactive, parsed.permitted_paths, now_ms)
            .map_err(|error| work_mutation_error(&error))?;
        self.propagate_work_meta(out.work_id.as_str(), out.new_work_id.as_str());
        Ok(Self::work_mutation_response(
            "api.work_promoted_fleet",
            &actor,
            out,
        ))
    }

    fn cancel_work(
        &self,
        principal: &PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let work_id = path_identity(id)?;
        let parsed: WorkCancelRequest = parse_body(body)?;
        let mut implementer = self.open("POST /v1/work/{id}/cancel")?;
        let repo = find_work_repository(&mut implementer, &work_id)?;
        self.authorize_principal(principal, ApiTokenAction::WorkMutate, repo.as_deref())?;
        let actor = principal.display_name();
        let retired = implementer
            .cancel_work(&work_id, &parsed.reason, now_ms)
            .map_err(|error| work_mutation_error(&error))?;
        log::info(
            "api.work_cancelled",
            json!({
                "actor": actor,
                "work_id": work_id,
                "repository": retired.repository,
                "reason": parsed.reason.trim(),
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "work_id": work_id,
                "outcome": "cancelled",
                "repository": retired.repository,
                "title": retired.title,
            }),
        ))
    }

    fn work_mutation_response(event: &str, actor: &str, out: WorkMutationOutcome) -> Response {
        let interactive = out
            .work
            .permitted_effects
            .contains(INTERACTIVE_AGENT_EFFECT);
        log::info(
            event,
            json!({
                "actor": actor,
                "work_id": out.work_id,
                "new_work_id": out.new_work_id,
                "priority": out.work.priority,
                "budget_attempts": out.work.budget.attempts,
                "interactive": interactive,
                "revision": out.work.revision,
            }),
        );
        Response::new(
            200,
            json!({
                "work_id": out.work_id,
                "new_work_id": out.new_work_id,
                "priority": out.work.priority,
                "budget_attempts": out.work.budget.attempts,
                "interactive": interactive,
                "permitted_paths": out.work.permitted_paths,
                "revision": out.work.revision,
            }),
        )
    }

    fn attempts(&self, now_ms: u64) -> Handled {
        let mut implementer = self.open("GET /v1/attempts")?;
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| store_error(&error))?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let attempts = implementer
            .attempts()
            .map_err(|error| store_error(&error))?;
        let ledger = implementer.work().map_err(|error| store_error(&error))?;
        let policy = self.config.policy.fleet();
        let listed: Vec<Value> = views
            .iter()
            .take(MAX_LISTED_ATTEMPTS)
            .map(|view| {
                let attempt = attempts.get(&view.attempt);
                let work = attempt.and_then(|attempt| {
                    ledger
                        .current()
                        .chain(ledger.superseded())
                        .find(|work| work.identity().is_ok_and(|id| id == attempt.work_identity))
                });
                let session = state
                    .sessions
                    .sessions
                    .values()
                    .filter(|session| {
                        session.attempt == view.attempt && session.fence == view.fence
                    })
                    .max_by_key(|session| session.created_ms);
                let observation_age_ms = session.map(|session| session.observation_age_ms(now_ms));
                let observation_stale =
                    session.is_some_and(|session| session.is_observation_stale(now_ms, &policy));
                let reservation = attempt
                    .and_then(|attempt| attempt.dispatch.as_ref())
                    .filter(|reserved| {
                        reserved.provider_profile.as_str()
                            == kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE
                    });
                let queued_move_eligible = reservation.is_some()
                    && session.is_none()
                    && implementer
                        .fleet_queued_move_eligible(&view.attempt, view.fence, now_ms)
                        .unwrap_or(false);
                json!({
                    "attempt": view.attempt,
                    "fence": view.fence,
                    "state": view.state,
                    "lease_expires_ms": view.lease_expires_ms,
                    "held_by_fleet": view.held_by_fleet,
                    "phase": attempt.map(|attempt| attempt.phase),
                    "reservation": reservation.map(|reserved| &reserved.effect_id),
                    "queued_move_eligible": queued_move_eligible,
                    "work": attempt.map(|attempt| &attempt.work_identity),
                    "repository": work.map(|work| &work.repository),
                    "title": work.map(|work| &work.title),
                    "observation_age_ms": observation_age_ms,
                    "observation_stale": observation_stale,
                    "sources": work.map(|work| &work.aliases),
                    "session": session,
                })
            })
            .collect();
        Ok(Response::new(
            200,
            json!({ "attempts": listed, "truncated": views.len() > MAX_LISTED_ATTEMPTS }),
        ))
    }

    // r[impl kiln.fleet.capture]
    fn handoff(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let attempt = path_identity(id)?;
        let body: HandoffBody = parse_body(body)?;
        if body.commit.len() != HANDOFF_COMMIT_HEX
            || !body
                .commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Response::error(
                400,
                "fleet_handoff_commit",
                "commit must be a full 40-character lowercase hexadecimal id",
            ));
        }
        let mut implementer = self.open("POST /v1/attempts/{id}/handoff")?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let session = state
            .sessions
            .sessions
            .values()
            .find(|session| {
                session.attempt == attempt
                    && session.fence == body.fence
                    && !session.state.is_ended()
            })
            .ok_or_else(|| {
                Response::error(
                    404,
                    "fleet_session_unknown",
                    "no live session follows this attempt and fence",
                )
            })?;
        if session.machine != machine {
            return Err(Response::error(
                403,
                "fleet_handoff_machine",
                "a handoff is accepted only from the machine hosting the session",
            ));
        }
        implementer
            .authorize_current(&attempt, body.fence, now_ms)
            .map_err(|error| store_error(&error))?;
        let handoff_commit = body.commit.clone();
        let observed = implementer
            .fleet_observe(
                &session.identity,
                Observation::Handoff {
                    commit: body.commit,
                },
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        if let Some(issue_identifier) =
            self.resolve_linear_issue_for_attempt(&attempt, &mut implementer)
        {
            let claim_scope = state
                .claims
                .claims
                .values()
                .find(|claim| claim.attempt.as_ref() == Some(&attempt))
                .map(|claim| claim.scope.text())
                .unwrap_or_else(|| format!("attempt {}", attempt.as_str()));
            self.mirror_linear_event(LinearClaimMirrorEvent::Handoff {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    observed.kind,
                    machine,
                    observed.identity.as_str()
                ),
                scope: claim_scope,
                fence: body.fence,
                commit: handoff_commit,
                attempt: attempt.as_str().to_owned(),
            });
        }
        log::info(
            "api.handoff",
            json!({ "attempt": attempt, "fence": body.fence, "session": observed.identity, "machine": machine }),
        );
        Ok(Response::new(202, json!({ "session": observed })))
    }

    fn cancel(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        let attempt = path_identity(id)?;
        let body: CancelBody = parse_body(body)?;
        let idemp = self.check_idempotent(
            "cancel",
            attempt.as_str(),
            body.request_id.as_deref(),
            &json!({ "reason": &body.reason }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut implementer = self.open("POST /v1/attempts/{id}/cancel")?;
        let current = implementer
            .attempt(&attempt)
            .map_err(|error| store_error(&error))?
            .ok_or_else(|| {
                Response::error(404, "implementation_attempt_missing", "no such attempt")
            })?;
        implementer
            .cancel(&attempt, current.fence, now_ms, &body.reason)
            .map_err(|error| store_error(&error))?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let mut sessions = Vec::new();
        for session in state.sessions.sessions.values().filter(|session| {
            session.attempt == attempt
                && session.fence == current.fence
                && !session.state.is_ended()
        }) {
            match implementer.fleet_observe(
                &session.identity,
                Observation::Cancelled {
                    cause: body.reason.clone(),
                },
                now_ms,
            ) {
                Ok(observed) => sessions.push(observed),
                Err(error) => log::warn(
                    "api.cancel_session",
                    json!({ "session": session.identity, "error": error }),
                ),
            }
        }
        log::info(
            "api.cancel",
            json!({ "attempt": attempt, "fence": current.fence, "machine": machine }),
        );
        let reply = json!({ "attempt": attempt, "fence": current.fence, "cancelled": true, "sessions": sessions });
        self.record_idempotent(idemp, &reply)?;
        Ok(Response::new(200, reply))
    }

    fn metrics(&self, now_ms: u64) -> Handled {
        let mut implementer = self.open("GET /v1/metrics")?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let version = implementer
            .fleet_version()
            .map_err(|error| store_error(&error))?;
        let ledger = implementer.work().map_err(|error| store_error(&error))?;
        let ready = implementer
            .fleet_ready_work(now_ms)
            .map_err(|error| store_error(&error))?;
        let attempts = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| store_error(&error))?
            .len();
        let claims = state.claims.live(now_ms).count();
        let horizon = now_ms.saturating_add(15 * MS_PER_MINUTE);
        let expiring = state
            .claims
            .live(now_ms)
            .filter(|claim| claim.expires_ms <= horizon)
            .count();
        let blocked = ledger
            .current()
            .filter_map(|work| {
                let key = work.canonical_key().ok()?;
                matches!(ledger.eligibility_of(&key)?, Eligibility::Blocked { .. }).then_some(())
            })
            .count();
        let decisions = state.decisions.decisions.values().count();
        let open_decisions = state
            .decisions
            .decisions
            .values()
            .filter(|decision| decision.is_open())
            .count();
        let policy = self.config.policy.fleet();
        let max_observation_age_ms = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.state.requires_observation())
            .map(|session| session.observation_age_ms(now_ms))
            .max()
            .unwrap_or(0);
        let stale_sessions = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.is_observation_stale(now_ms, &policy))
            .count();
        let mut text = String::new();
        use std::fmt::Write as _;
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_state_version Monotonic persisted fleet state version.\n# TYPE kiln_fleet_state_version gauge\nkiln_fleet_state_version {version}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_claims Live claims.\n# TYPE kiln_fleet_claims gauge\nkiln_fleet_claims {claims}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_claims_expiring_15m Live claims expiring within 15 minutes.\n# TYPE kiln_fleet_claims_expiring_15m gauge\nkiln_fleet_claims_expiring_15m {expiring}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_ready_work Canonical work currently eligible for a new attempt.\n# TYPE kiln_fleet_ready_work gauge\nkiln_fleet_ready_work {ready}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_blocked_work Canonical work with a recorded eligibility reason.\n# TYPE kiln_fleet_blocked_work gauge\nkiln_fleet_blocked_work {blocked}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_attempts Current attempt views.\n# TYPE kiln_fleet_attempts gauge\nkiln_fleet_attempts {attempts}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_decisions Decisions retained by the coordinator.\n# TYPE kiln_fleet_decisions gauge\nkiln_fleet_decisions {decisions}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_decisions_open Decisions neither answered nor closed.\n# TYPE kiln_fleet_decisions_open gauge\nkiln_fleet_decisions_open {open_decisions}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_session_max_observation_age_ms Maximum observation age across live observed sessions in milliseconds.\n# TYPE kiln_fleet_session_max_observation_age_ms gauge\nkiln_fleet_session_max_observation_age_ms {max_observation_age_ms}"
        );
        let _ = writeln!(
            text,
            "# HELP kiln_fleet_sessions_stale Live sessions whose observation age reached the stale bound.\n# TYPE kiln_fleet_sessions_stale gauge\nkiln_fleet_sessions_stale {stale_sessions}"
        );
        Ok(Response::text(200, text))
    }

    fn decisions(&self) -> Handled {
        let state = self
            .open("GET /v1/decisions")?
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let mut decisions: Vec<_> = state.decisions.decisions.values().collect();
        decisions.sort_by_key(|decision| std::cmp::Reverse(decision.raised_ms));
        decisions.truncate(MAX_LISTED_DECISIONS);
        Ok(Response::new(200, json!({ "decisions": decisions })))
    }

    // r[impl kiln.fleet.decisions]
    fn answer(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        let decision = path_identity(id)?;
        let body: AnswerBody = parse_body(body)?;
        let idemp = self.check_idempotent(
            "answer",
            decision.as_str(),
            body.request_id.as_deref(),
            &json!({ "text": &body.text }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let prompt = self
            .open("POST /v1/decisions/{id}/answer")?
            .fleet_answer_decision(&decision, body.text, machine, true, now_ms)
            .map_err(|error| store_error(&error))?;
        log::info(
            "api.answer",
            json!({ "decision": decision, "machine": machine }),
        );
        let reply = json!({ "decision": decision, "answered": true, "prompt": prompt });
        self.record_idempotent(idemp, &reply)?;
        Ok(Response::new(200, reply))
    }

    fn live_attempt_session(
        implementer: &mut kiln_implementer::Implementer,
        attempt_id: &ContentId,
    ) -> Result<(u64, FleetSession, String), Response> {
        let attempt = implementer
            .attempt(attempt_id)
            .map_err(|error| store_error(&error))?
            .ok_or_else(|| {
                Response::error(404, "implementation_attempt_missing", "no such attempt")
            })?;
        let state = implementer
            .fleet_state()
            .map_err(|error| store_error(&error))?;
        let session = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.attempt == *attempt_id && session.fence == attempt.fence)
            .max_by_key(|session| session.created_ms)
            .cloned()
            .ok_or_else(|| {
                Response::error(
                    404,
                    "fleet_session_unknown",
                    "no herdr session exists for this attempt and fence",
                )
            })?;
        if session.state.is_ended() {
            return Err(Response::error(
                409,
                "fleet_session_ended",
                "the attempt session has already ended",
            ));
        }
        let agent = session.agent_name.clone().ok_or_else(|| {
            Response::error(
                409,
                "fleet_session_not_started",
                "the attempt session has not started an agent yet",
            )
        })?;
        Ok((attempt.fence, session, agent))
    }

    fn window_host_for(
        &self,
        host: &str,
        connection_id: Option<&str>,
        principal: &PrincipalIdentity,
    ) -> Result<(ResolvedHcConnection, ScopedHcClient), Response> {
        let resolved = self
            .hc_connections
            .resolve_for(connection_id, principal, self.herdr_client())
            .map_err(hc_connection_error_response)?;
        let configured_machines = self.config.machines();
        let client = resolved
            .client_for_host(host, &self.config.machine, &configured_machines)
            .map_err(hc_connection_error_response)?;
        Ok((resolved, client))
    }

    fn list_hc_connections(&self, principal: &PrincipalIdentity, request: &Request) -> Handled {
        let resp = self
            .hc_connections
            .list_for(principal, self.herdr_client().as_ref())
            .map_err(hc_connection_error_response)?;
        let payload = json!(resp);
        let etag = compute_json_etag("hc", resp.rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn register_hc_connection(
        &self,
        principal: &PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let parsed: HcConnectionRegisterRequest = parse_body(body)?;
        let (profile, rv) = self
            .hc_connections
            .register(&parsed, principal, self.herdr_client().as_ref(), now_ms)
            .map_err(hc_connection_error_response)?;
        self.pane_cache.invalidate_connection(&profile.id);
        let actor = principal.display_name();
        log::info(
            "api.hc_connection_registered",
            json!({
                "actor": actor,
                "id": profile.id,
                "owner": profile.owner,
                "rv": rv,
            }),
        );
        Ok(Response::new(201, json!(profile)))
    }

    fn remove_hc_connection(&self, principal: &PrincipalIdentity, body: &[u8]) -> Handled {
        let parsed: HcConnectionRemoveRequest = parse_body(body)?;
        let (removed_id, rv) = self
            .hc_connections
            .remove(&parsed, principal)
            .map_err(hc_connection_error_response)?;
        self.pane_cache.invalidate_connection(&removed_id);
        let actor = principal.display_name();
        log::info(
            "api.hc_connection_removed",
            json!({
                "actor": actor,
                "id": removed_id,
                "rv": rv,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "id": removed_id,
                "rv": rv,
                "outcome": "removed",
            }),
        ))
    }

    // r[impl kiln.sdlc.herdr_windows]
    fn herdr_windows(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneObserve, None)?;
        if !request.body.is_empty() {
            return Err(Response::error(
                400,
                "fleet_query",
                "window inventory does not accept a request body",
            ));
        }
        let connection_id = parse_optional_connection_query(request.query.as_deref())?;
        let (resolved, client) = self.window_host_for(host, connection_id.as_deref(), principal)?;
        let cached = self
            .pane_cache
            .get_or_fetch_for(&resolved.connection_id, host, now_ms, || {
                client.list_panes(host)
            })
            .map_err(window_read_error)?;
        let payload = json!({ "machine": host, "windows": cached.windows });
        let etag_payload = json!({
            "connection": resolved.connection_id,
            "machine": host,
            "windows": cached.windows,
        });
        let etag = compute_json_etag("win", self.pane_cache.rv(), &etag_payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn bulk_windows(
        &self,
        principal: &PrincipalIdentity,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneObserve, None)?;
        let mut machine_filter: Option<String> = None;
        let mut connection_filter: Option<String> = None;
        let mut owner_filter: Option<String> = None;
        if let Some(raw) = request.query.as_deref() {
            for pair in raw.split('&').filter(|part| !part.is_empty()) {
                let Some((key, value)) = pair.split_once('=') else {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        "malformed query parameter",
                    ));
                };
                match key {
                    "machine" if machine_filter.is_none() => {
                        let parsed = MachineLabel::parse(value)
                            .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                        machine_filter = Some(parsed.into_inner());
                    }
                    "connection" if connection_filter.is_none() => {
                        let parsed = HcConnectionId::parse(value)
                            .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                        connection_filter = Some(parsed.into_inner());
                    }
                    "owner" if owner_filter.is_none() => {
                        let parsed = TenantId::parse(value)
                            .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                        owner_filter = Some(parsed.into_inner());
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            format!("duplicate or unknown query parameter `{key}`"),
                        ));
                    }
                }
            }
        }

        if let Some(ref requested_owner) = owner_filter
            && !requested_owner.eq_ignore_ascii_case("all")
            && !principal_owns_or_admin(principal, requested_owner)
        {
            return Err(Response::error(
                403,
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot query hc windows owned by `{requested_owner}`",
                    principal.display_name()
                ),
            ));
        }

        let effective_connection = match (connection_filter, owner_filter.as_deref()) {
            (Some(conn), _) => Some(conn),
            (None, Some(owner)) => {
                match self
                    .hc_connections
                    .first_connection_id_for_owner(owner, principal)
                    .map_err(hc_connection_error_response)?
                {
                    Some(found) => Some(found),
                    None => {
                        let rv = self.pane_cache.rv();
                        let bulk = BulkWindowsResponse {
                            rv,
                            cached_at_ms: now_ms,
                            hosts: Vec::new(),
                            connection: None,
                            owner: Some(owner.to_owned()),
                        };
                        let etag_payload = json!({
                            "rv": bulk.rv,
                            "connection": bulk.connection,
                            "owner": bulk.owner,
                            "hosts": bulk.hosts,
                        });
                        let etag = compute_json_etag("win", bulk.rv, &etag_payload);
                        if request.matches_etag(&etag) {
                            return Ok(Response::not_modified(etag));
                        }
                        return Ok(Response::new(200, json!(bulk)).with_etag(etag));
                    }
                }
            }
            (None, None) => None,
        };

        let resolved = self
            .hc_connections
            .resolve_for(
                effective_connection.as_deref(),
                principal,
                self.herdr_client(),
            )
            .map_err(hc_connection_error_response)?;
        if let Some(ref requested_owner) = owner_filter
            && !resolved.owner.eq_ignore_ascii_case(requested_owner)
        {
            return Err(Response::error(
                404,
                "fleet_hc_connection_unknown",
                format!(
                    "hc connection `{}` is not owned by `{requested_owner}`",
                    resolved.connection_id
                ),
            ));
        }

        let configured_machines = self.config.machines();
        let target_hosts = resolved
            .target_hosts(
                machine_filter.as_deref(),
                &self.config.machine,
                &configured_machines,
            )
            .map_err(hc_connection_error_response)?;

        let mut hosts = Vec::with_capacity(target_hosts.len());
        for host in &target_hosts {
            let entry = match &resolved.client {
                Some(client) => {
                    if resolved.has_route_for_host(host, &self.config.machine) {
                        self.pane_cache.get_or_fetch_bulk_for(
                            &resolved.connection_id,
                            host,
                            now_ms,
                            || client.list_panes(host),
                        )
                    } else {
                        kiln_fleet_core::wire_types::BulkWindowsHostDto {
                            machine: host.clone(),
                            windows: Vec::new(),
                            cached_at_ms: 0,
                            stale: true,
                            error: Some("no Herdr route is configured for this host".to_owned()),
                        }
                    }
                }
                None => kiln_fleet_core::wire_types::BulkWindowsHostDto {
                    machine: host.clone(),
                    windows: Vec::new(),
                    cached_at_ms: 0,
                    stale: true,
                    error: Some("no Herdr inventory is attached".to_owned()),
                },
            };
            hosts.push(entry);
        }

        let rv = self.pane_cache.rv();
        let bulk = BulkWindowsResponse {
            rv,
            cached_at_ms: now_ms,
            hosts,
            connection: Some(resolved.connection_id.clone()),
            owner: Some(resolved.owner.clone()),
        };
        let etag_payload = json!({
            "rv": bulk.rv,
            "connection": bulk.connection,
            "owner": bulk.owner,
            "hosts": bulk.hosts,
        });
        let etag = compute_json_etag("win", bulk.rv, &etag_payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, json!(bulk)).with_etag(etag))
    }

    // POST deliberately uses the Web bridge's operator-only, same-origin JSON admission.
    fn capture_herdr_window(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &Request,
    ) -> Handled {
        let actor = principal.machine.as_str();
        self.operator(actor)?;
        if !matches!(parse_body::<Value>(&request.body)?, Value::Object(fields) if fields.is_empty())
        {
            return Err(Response::error(
                400,
                "fleet_body",
                "capture expects an empty JSON object",
            ));
        }
        if !pane_handle(pane_id) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        let (query, connection_id) =
            parse_window_capture_query_with_connection(request.query.as_deref())
                .map_err(|message| Response::error(400, "fleet_query", message))?;
        let requested_lines = query.lines;
        let (resolved, herdr) = self.window_host_for(host, connection_id.as_deref(), principal)?;
        if query.format == WindowCaptureFormat::Ansi {
            let (window, size, raw) = herdr
                .read_observed_pane_ansi(host, pane_id, requested_lines)
                .map_err(window_read_error)?;
            let pane = bound_ansi_output(&raw, requested_lines, MAX_WINDOW_ANSI_BYTES);
            log::info(
                "api.herdr_window_captured",
                json!({ "actor": actor, "connection": resolved.connection_id, "machine": host, "pane_id": pane_id, "requested_lines": requested_lines, "format": "ansi" }),
            );
            return Ok(Response::new(
                200,
                json!({
                    "machine": host,
                    "window": window,
                    "requested_lines": requested_lines,
                    "format": "ansi",
                    "source": "visible",
                    "columns": size.map(|size| size.columns),
                    "rows": size.map(|size| size.rows),
                    "line_count": pane.line_count,
                    "truncated": pane.truncated,
                    "ansi": pane.text,
                }),
            ));
        }
        let (window, raw) = herdr
            .read_observed_pane(host, pane_id, requested_lines)
            .map_err(window_read_error)?;
        let pane = sanitize_pane_output(&raw, requested_lines, MAX_WINDOW_TEXT_BYTES);
        log::info(
            "api.herdr_window_captured",
            json!({ "actor": actor, "connection": resolved.connection_id, "machine": host, "pane_id": pane_id, "requested_lines": requested_lines }),
        );
        Ok(Response::new(
            200,
            json!({
                "machine": host,
                "window": window,
                "requested_lines": requested_lines,
                "line_count": pane.line_count,
                "truncated": pane.truncated,
                "text": pane.text,
            }),
        ))
    }

    fn validate_window_control_target(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        query: Option<&str>,
    ) -> Result<(String, ScopedHcClient), Response> {
        self.authorize_principal(principal, ApiTokenAction::PaneControl, None)?;
        let connection_id = parse_optional_connection_query(query)?;
        if !pane_handle(pane_id) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        let (resolved, client) = self.window_host_for(host, connection_id.as_deref(), principal)?;
        Ok((resolved.connection_id, client))
    }

    fn check_pane_floor_control(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> Result<(), Response> {
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        registry
            .check_control(host, pane_id, &actor, &principal.machine, now_ms)
            .map(|_| ())
            .map_err(|conflict| pane_conflict_response(&conflict))
    }

    fn send_herdr_window(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        let (connection_id, herdr) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        let body: WindowSendTextRequest = parse_body(&request.body)?;
        if let Err(failure) = validate_window_text(&body.text) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                failure.detail,
            ));
        }
        self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
        herdr
            .send_window_text(host, pane_id, &body.text)
            .map_err(window_control_error)?;
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        log::info(
            "api.herdr_window_sent",
            json!({ "actor": actor, "connection": connection_id, "machine": host, "pane_id": pane_id, "bytes": body.text.len() }),
        );
        Ok(Response::new(
            200,
            json!({
                "machine": host,
                "pane_id": pane_id,
                "sent": true,
            }),
        ))
    }

    fn keys_herdr_window(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        let (connection_id, herdr) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        let body: WindowSendKeysRequest = parse_body(&request.body)?;
        if let Err(failure) = validate_window_keys(&body.keys) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                failure.detail,
            ));
        }
        self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
        herdr
            .send_window_keys(host, pane_id, &body.keys)
            .map_err(window_control_error)?;
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        log::info(
            "api.herdr_window_keys",
            json!({ "actor": actor, "connection": connection_id, "machine": host, "pane_id": pane_id, "count": body.keys.len() }),
        );
        Ok(Response::new(
            200,
            json!({
                "machine": host,
                "pane_id": pane_id,
                "keys": body.keys,
            }),
        ))
    }

    fn interrupt_herdr_window(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        let (connection_id, herdr) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        if !request.body.is_empty()
            && !matches!(parse_body::<Value>(&request.body)?, Value::Object(fields) if fields.is_empty())
        {
            return Err(Response::error(
                400,
                "fleet_body",
                "interrupt expects an empty JSON object",
            ));
        }
        self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
        herdr
            .interrupt_window(host, pane_id)
            .map_err(window_control_error)?;
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        log::info(
            "api.herdr_window_interrupted",
            json!({ "actor": actor, "connection": connection_id, "machine": host, "pane_id": pane_id }),
        );
        Ok(Response::new(
            200,
            json!({
                "machine": host,
                "pane_id": pane_id,
                "interrupted": true,
            }),
        ))
    }

    fn validate_pane_host_and_id(&self, host: &str, pane_id: &str) -> Result<(), Response> {
        if !machine_label(host) || !self.config.machines().contains(host) {
            return Err(Response::error(
                404,
                "fleet_herdr_host_unknown",
                "host is not configured for Herdr windows",
            ));
        }
        if !pane_handle(pane_id) {
            return Err(Response::error(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        Ok(())
    }

    fn pane_control_get(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneObserve, None)?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        Ok(Response::new(
            200,
            json!(registry.state(host, pane_id, now_ms)),
        ))
    }

    fn pane_control_acquire(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneControl, None)?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let parsed: PaneControlAcquireRequest = if body.trim_ascii().is_empty() {
            PaneControlAcquireRequest::default()
        } else {
            parse_body(body)?
        };
        if parsed.force && !principal.is_admin() {
            return Err(Response::error(
                403,
                "fleet_pane_force_admin",
                "only an admin may force-acquire pane control",
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let state = registry
            .acquire(
                host,
                pane_id,
                &actor,
                &principal.machine,
                parsed.ttl_ms,
                parsed.force && principal.is_admin(),
                now_ms,
            )
            .map_err(|conflict| pane_conflict_response(&conflict))?;
        log::info(
            "api.pane_control_acquired",
            json!({
                "actor": actor,
                "machine": host,
                "pane_id": pane_id,
                "fence": state.fence,
                "force": parsed.force,
            }),
        );
        Ok(Response::new(200, json!(state)))
    }

    fn pane_control_release(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneControl, None)?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let parsed: PaneControlReleaseRequest = if body.trim_ascii().is_empty() {
            PaneControlReleaseRequest::default()
        } else {
            parse_body(body)?
        };
        if parsed.force && !principal.is_admin() {
            return Err(Response::error(
                403,
                "fleet_pane_force_admin",
                "only an admin may force-release pane control",
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let state = registry
            .release(
                host,
                pane_id,
                &actor,
                parsed.force && principal.is_admin(),
                now_ms,
            )
            .map_err(|conflict| pane_conflict_response(&conflict))?;
        log::info(
            "api.pane_control_released",
            json!({
                "actor": actor,
                "machine": host,
                "pane_id": pane_id,
                "force": parsed.force,
            }),
        );
        Ok(Response::new(200, json!(state)))
    }

    fn pane_stream_sync_fallback(
        &self,
        principal: &PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::PaneObserve, None)?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let (_history, connection_id) = parse_pane_stream_query(request.query.as_deref())?;
        let _resolved = self
            .hc_connections
            .resolve_for(connection_id.as_deref(), principal, self.herdr_client())
            .map_err(hc_connection_error_response)?;
        let actor = principal.display_name();
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _ = registry.record_observer(host, pane_id, &actor, now_ms);
        }
        let data = format_fallback_sse_data(
            "live PTY streaming requires the async HTTP server; fall back to snapshot polling",
        );
        Ok(Response::sse(format!("event: fallback\ndata: {data}\n\n")))
    }

    fn presence_list(&self, now_ms: u64) -> Handled {
        let registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        Ok(Response::new(
            200,
            json!({ "entries": registry.all_presence(now_ms) }),
        ))
    }

    fn presence_heartbeat(
        &self,
        principal: &PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let parsed: PresenceHeartbeatRequest = parse_body(body)?;
        let view = parsed.view.trim();
        if view.is_empty()
            || view.len() > MAX_PRESENCE_VIEW_BYTES
            || view.chars().any(char::is_control)
        {
            return Err(Response::error(
                400,
                "fleet_body",
                format!(
                    "presence view must be non-empty single-line text within {MAX_PRESENCE_VIEW_BYTES} bytes"
                ),
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            Response::error(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let entry = registry.record_presence(&actor, &principal.machine, &parsed, now_ms);
        Ok(Response::new(200, json!(entry)))
    }

    fn fairness_status(&self, now_ms: u64) -> Handled {
        let mut implementer = self.open("GET /v1/fairness")?;
        let snap = implementer
            .fleet_snapshot(now_ms)
            .map_err(|error| store_error(&error))?;
        let ledger = &snap.work;
        let attempts_ledger = &snap.attempts;

        let configured_slots: usize = self
            .config
            .machines()
            .into_iter()
            .map(|m| usize::try_from(self.effective_machine_slots(m)).unwrap_or(0))
            .fold(0_usize, usize::saturating_add);
        let total_attempt_slots = if configured_slots > 0 {
            configured_slots
        } else {
            self.config
                .machines()
                .len()
                .max(1)
                .saturating_mul(DEFAULT_MAX_ACTIVE_ATTEMPTS)
        };
        let capacity = FleetCapacity {
            total_attempt_slots,
            total_gpu_slots: 0,
        };

        let mut active_by_tenant: BTreeMap<String, usize> = BTreeMap::new();
        for view in &snap.attempt_views {
            if !view.held_by_fleet {
                continue;
            }
            let tenant = attempts_ledger
                .get(&view.attempt)
                .and_then(|attempt| {
                    let meta = self.work_meta_for(attempt.work_identity.as_str());
                    if let Some(t) = meta.and_then(|m| m.tenant) {
                        return Some(t);
                    }
                    ledger
                        .current()
                        .chain(ledger.superseded())
                        .find(|w| w.identity().is_ok_and(|id| id == attempt.work_identity))
                        .map(|w| w.repository.to_ascii_lowercase())
                })
                .unwrap_or_else(|| "default".to_owned());
            *active_by_tenant.entry(tenant).or_insert(0) += 1;
        }
        let usage: Vec<TenantUsage> = active_by_tenant
            .into_iter()
            .map(|(tenant, active_attempts)| TenantUsage {
                tenant,
                active_attempts,
                active_gpu_slots: 0,
            })
            .collect();

        let candidates: Vec<FairWorkCandidate> = ledger
            .ranked()
            .iter()
            .filter_map(|row| {
                let work = ledger.get(&row.canonical_key)?;
                let tenant = self
                    .work_meta_for(row.identity.as_str())
                    .and_then(|m| m.tenant)
                    .unwrap_or_else(|| work.repository.to_ascii_lowercase());
                Some(FairWorkCandidate {
                    work_id: row.identity.as_str().to_owned(),
                    tenant,
                    repository: work.repository.clone(),
                    priority: row.priority,
                    needs_gpu: false,
                })
            })
            .collect();

        let plan = rank_work_fair_share(&candidates, &[], &usage, capacity);
        Ok(Response::new(200, json!(plan.status)))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn attempt_pane(&self, id: &str, query: Option<&str>) -> Handled {
        let attempt_id = path_identity(id)?;
        let requested_lines = parse_pane_lines_query(query)
            .map_err(|msg| Response::error(400, "fleet_query", msg))?;
        let mut implementer = self.open("GET /v1/attempts/{id}/pane")?;
        let (fence, session, agent) = Self::live_attempt_session(&mut implementer, &attempt_id)?;
        let herdr = self.herdr_client().ok_or_else(|| {
            Response::error(
                503,
                "fleet_herdr_unavailable",
                "herdr inventory is not attached or dispatch is disabled",
            )
        })?;
        let raw = herdr
            .read(&session.machine, &agent, requested_lines)
            .map_err(|failure| herdr_error_response(&failure))?;
        let pane = sanitize_pane_output(&raw, requested_lines, MAX_PANE_TEXT_BYTES);
        let pane_id = session
            .workspace
            .as_ref()
            .map_or("", |workspace| workspace.pane.as_str());
        Ok(Response::new(
            200,
            json!({
                "attempt": attempt_id,
                "fence": fence,
                "session": session.identity,
                "machine": session.machine,
                "agent": agent,
                "pane_id": pane_id,
                "session_state": session_state_label(&session.state),
                "requested_lines": requested_lines,
                "line_count": pane.line_count,
                "truncated": pane.truncated,
                "text": pane.text,
                "lines": pane.lines,
            }),
        ))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn attempt_prompt(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        let attempt_id = path_identity(id)?;
        let body: AttemptPromptBody = parse_body(body)?;
        if body.text.is_empty()
            || body.text.len() > MAX_PROMPT_BYTES
            || body
                .text
                .chars()
                .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        {
            return Err(Response::error(
                400,
                "fleet_prompt_invalid",
                "prompt text is empty, oversized, or contains control characters",
            ));
        }
        let request_id = validate_request_id(body.request_id.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let hash = payload_hash(&json!({ "text": &body.text }));
        let req_key = request_id
            .as_ref()
            .map(|req| format!("prompt:{}:{req}", attempt_id.as_str()));
        if let Some(key) = &req_key {
            match self.controls.snapshot().lookup_request(key, &hash) {
                Ok(Some(cached)) => return Ok(Response::new(200, cached.clone())),
                Ok(None) => {}
                Err(RequestIdConflict) => {
                    return Err(Response::error(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different prompt payload",
                    ));
                }
            }
        }
        let mut implementer = self.open("POST /v1/attempts/{id}/prompt")?;
        let (fence, session, agent) = Self::live_attempt_session(&mut implementer, &attempt_id)?;
        if matches!(session.state, SessionState::HandoffReceived { .. }) {
            return Err(Response::error(
                409,
                "fleet_session_state",
                "cannot prompt a session after candidate handoff",
            ));
        }
        let herdr = self.herdr_client().ok_or_else(|| {
            Response::error(
                503,
                "fleet_herdr_unavailable",
                "herdr inventory is not attached or dispatch is disabled",
            )
        })?;
        herdr
            .prompt(&session.machine, &agent, &body.text)
            .map_err(|failure| herdr_error_response(&failure))?;
        if let Err(error) =
            implementer.fleet_observe(&session.identity, Observation::Prompted, now_ms)
        {
            log::warn(
                "api.prompt_observe_failed",
                json!({ "session": session.identity, "error": error }),
            );
        }
        let reply = json!({
            "attempt": attempt_id,
            "fence": fence,
            "session": session.identity,
            "machine": session.machine,
            "agent": agent,
            "prompted": true,
            "request_id": request_id,
        });
        if let Some(key) = req_key {
            self.controls
                .mutate(|controls| {
                    controls.record_request(key, hash, reply.clone());
                    Ok(())
                })
                .map_err(|error| Response::error(500, "fleet_controls_persist", error))?;
        }
        log::info(
            "api.attempt_prompt",
            json!({ "attempt": attempt_id, "fence": fence, "session": session.identity, "actor": machine }),
        );
        Ok(Response::new(200, reply))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn attempt_interrupt(&self, machine: &str, id: &str, body: &[u8], _now_ms: u64) -> Handled {
        self.operator(machine)?;
        let attempt_id = path_identity(id)?;
        let body: AttemptInterruptBody = if body.is_empty() {
            AttemptInterruptBody::default()
        } else {
            parse_body(body)?
        };
        let reason = validate_reason(body.reason.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let request_id = validate_request_id(body.request_id.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let hash = payload_hash(&json!({ "reason": &reason }));
        let req_key = request_id
            .as_ref()
            .map(|req| format!("interrupt:{}:{req}", attempt_id.as_str()));
        if let Some(key) = &req_key {
            match self.controls.snapshot().lookup_request(key, &hash) {
                Ok(Some(cached)) => return Ok(Response::new(200, cached.clone())),
                Ok(None) => {}
                Err(RequestIdConflict) => {
                    return Err(Response::error(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different interrupt payload",
                    ));
                }
            }
        }
        let mut implementer = self.open("POST /v1/attempts/{id}/interrupt")?;
        let (fence, session, agent) = Self::live_attempt_session(&mut implementer, &attempt_id)?;
        let herdr = self.herdr_client().ok_or_else(|| {
            Response::error(
                503,
                "fleet_herdr_unavailable",
                "herdr inventory is not attached or dispatch is disabled",
            )
        })?;
        herdr
            .interrupt(&session.machine, &agent)
            .map_err(|failure| herdr_error_response(&failure))?;
        let reply = json!({
            "attempt": attempt_id,
            "fence": fence,
            "session": session.identity,
            "machine": session.machine,
            "agent": agent,
            "interrupted": true,
            "reason": reason,
            "request_id": request_id,
        });
        if let Some(key) = req_key {
            self.controls
                .mutate(|controls| {
                    controls.record_request(key, hash, reply.clone());
                    Ok(())
                })
                .map_err(|error| Response::error(500, "fleet_controls_persist", error))?;
        }
        log::info(
            "api.attempt_interrupt",
            json!({ "attempt": attempt_id, "fence": fence, "session": session.identity, "actor": machine }),
        );
        Ok(Response::new(200, reply))
    }

    fn dispatch_status_payload(&self, controls: &FleetControls) -> Value {
        let last_tick = self.last_tick.lock().ok().and_then(|guard| guard.clone());
        json!({
            "enabled": self.config.dispatch.enabled,
            "state": if controls.dispatch_pause.paused { "paused" } else { "running" },
            "paused_reason": controls.dispatch_pause.reason,
            "paused_at_ms": controls.dispatch_pause.paused_at_ms,
            "paused_by": controls.dispatch_pause.paused_by,
            "draining_machines": controls.draining_machines(),
            "last_tick": last_tick,
        })
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn dispatch_status(&self) -> Response {
        let controls = self.controls.snapshot();
        Response::new(200, self.dispatch_status_payload(&controls))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn dispatch_pause(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.toggle_dispatch_pause(machine, true, body, now_ms)
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    fn dispatch_resume(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.toggle_dispatch_pause(machine, false, body, now_ms)
    }

    fn toggle_dispatch_pause(
        &self,
        machine: &str,
        paused: bool,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        self.operator(machine)?;
        let body: DispatchControlBody = if body.is_empty() {
            DispatchControlBody::default()
        } else {
            parse_body(body)?
        };
        let reason = validate_reason(body.reason.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let request_id = validate_request_id(body.request_id.as_deref())
            .map_err(|error| Response::error(400, "fleet_body", error))?;
        let action = if paused { "pause" } else { "resume" };
        let hash = payload_hash(&json!({ "paused": paused, "reason": &reason }));
        let req_key = request_id
            .as_ref()
            .map(|req| format!("dispatch:{action}:{req}"));
        let reply = self
            .controls
            .mutate(|controls| {
                if let Some(key) = &req_key {
                    match controls.lookup_request(key, &hash) {
                        Ok(Some(cached)) => return Ok(cached.clone()),
                        Ok(None) => {}
                        Err(RequestIdConflict) => return Err("request_id_conflict".to_owned()),
                    }
                }
                controls.set_dispatch_pause(paused, reason.clone(), machine, now_ms);
                let mut payload = self.dispatch_status_payload(controls);
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("request_id".to_owned(), json!(request_id));
                }
                if let Some(key) = req_key {
                    controls.record_request(key, hash, payload.clone());
                }
                Ok(payload)
            })
            .map_err(|error| {
                if error == "request_id_conflict" {
                    Response::error(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different dispatch control payload",
                    )
                } else {
                    Response::error(500, "fleet_controls_persist", error)
                }
            })?;
        log::info(
            if paused {
                "api.dispatch_paused"
            } else {
                "api.dispatch_resumed"
            },
            json!({ "actor": machine, "reason": reason }),
        );
        Ok(Response::new(200, reply))
    }

    fn operator(&self, machine: &str) -> Result<(), Response> {
        if self.config.is_operator(machine) {
            Ok(())
        } else {
            Err(Response::error(
                403,
                "fleet_operator",
                "only an operator machine may use this route",
            ))
        }
    }

    fn swarm_member_host_check(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        machine: &str,
        swarm_id: &ContentId,
        member_name: &str,
    ) -> Result<(), Response> {
        if self.config.is_operator(machine) {
            return Ok(());
        }
        let swarm = implementer
            .fleet_swarm(swarm_id)
            .map_err(|error| store_error(&error))?
            .ok_or_else(|| Response::error(404, "fleet_swarm_unknown", "no such swarm run"))?;
        let member = swarm.members.get(member_name).ok_or_else(|| {
            Response::error(
                404,
                "fleet_swarm_member_unknown",
                "no such member in this swarm run",
            )
        })?;
        if member.host != machine {
            return Err(Response::error(
                403,
                "fleet_swarm_host_mismatch",
                "only the member's authenticated host or an operator may act as this member",
            ));
        }
        Ok(())
    }

    fn placement_admission(&self, machine: &str, request: &Request) -> Result<(), Response> {
        self.operator(machine)?;
        if request.query.is_some() {
            return Err(Response::error(
                400,
                "fleet_query",
                "placement does not accept query parameters",
            ));
        }
        Ok(())
    }

    fn placement_capabilities(&self, machine: &str, request: &Request) -> Handled {
        self.placement_admission(machine, request)?;
        Ok(Response::new(
            200,
            json!(crate::dispatch::placement::capabilities(self)),
        ))
    }

    // r[impl kiln.sdlc.workload_placement]
    fn placement_preview(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/split/plan")?;
        let plan = crate::dispatch::placement::preview(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({"plan": plan})))
    }

    fn placement_submit(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/split")?;
        let placement = crate::dispatch::placement::submit(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(202, json!({"placement": placement})))
    }

    fn placement_status(&self, machine: &str, request: &Request, id: &str, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let identity = path_identity(id)?;
        let mut store = self.open("GET /v1/placement/split/{id}")?;
        let placement = crate::dispatch::placement::status(self, &mut store, &identity, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({"placement": placement})))
    }

    // r[impl kiln.sdlc.queued_workload_move]
    fn move_preview(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/move/plan")?;
        let plan = crate::dispatch::placement::preview_move(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({"plan": plan})))
    }

    fn move_submit(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/move")?;
        let placement = crate::dispatch::placement::submit_move(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(202, json!({"placement": placement})))
    }

    fn move_status(&self, machine: &str, request: &Request, id: &str, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let id = path_identity(id)?;
        let mut store = self.open("GET /v1/placement/move/{id}")?;
        let placement = crate::dispatch::placement::status_move(&mut store, &id, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({"placement": placement})))
    }

    // r[impl kiln.sdlc.guest_move]
    fn guest_move_overview(&self, machine: &str, request: &Request) -> Handled {
        self.placement_admission(machine, request)?;
        let _store = self.open("GET /v1/placement/guest-move")?;
        let overview =
            crate::guest_move::guest_move_overview(self).map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!(overview)))
    }

    fn guest_move_preview(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/guest-move/plan")?;
        let plan = crate::guest_move::preview_guest_move(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "plan": plan })))
    }

    fn guest_move_submit(&self, machine: &str, request: &Request, now_ms: u64) -> Handled {
        self.placement_admission(machine, request)?;
        let body = parse_body(&request.body)?;
        let mut store = self.open("POST /v1/placement/guest-move")?;
        let guest_move = crate::guest_move::submit_guest_move(self, &mut store, body, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(202, json!({ "guest_move": guest_move })))
    }

    fn guest_move_status(&self, machine: &str, request: &Request, id: &str) -> Handled {
        self.placement_admission(machine, request)?;
        let id = path_identity(id)?;
        let _store = self.open("GET /v1/placement/guest-move/{id}")?;
        let guest_move =
            crate::guest_move::guest_move_status(self, &id).map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "guest_move": guest_move })))
    }

    // r[impl kiln.fleet.swarm.surface]
    fn list_swarms(&self) -> Handled {
        let swarms = self
            .open("GET /v1/swarms")?
            .fleet_swarms()
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "swarms": swarms })))
    }

    // r[impl kiln.fleet.swarm.surface]
    fn create_swarm(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        let body: SwarmCreateBody = parse_body(body)?;
        let mut allowed_scopes = Vec::with_capacity(body.allowed_scopes.len());
        for raw in &body.allowed_scopes {
            let scope = parse_scope_text(raw)
                .map_err(|error| Response::error(400, &error.code, error.message))?;
            allowed_scopes.push(scope);
        }
        let config = SwarmRunConfig {
            title: body.title,
            envelope: SwarmEnvelope { allowed_scopes },
            max_concurrency: body.max_concurrency,
            max_repair_rounds: body.max_repair_rounds,
            budget_ceiling_units: body.budget_ceiling_units,
            stale_after_ms: body.stale_after_ms,
        };
        let swarm = self
            .open("POST /v1/swarms")?
            .fleet_swarm_create(config, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(201, json!({ "swarm": swarm })))
    }

    // r[impl kiln.fleet.swarm.surface]
    fn get_swarm(&self, id: &str) -> Handled {
        let identity = path_identity(id)?;
        let swarm = self
            .open("GET /v1/swarms/{id}")?
            .fleet_swarm(&identity)
            .map_err(|error| store_error(&error))?
            .ok_or_else(|| Response::error(404, "fleet_swarm_unknown", "no such swarm run"))?;
        Ok(Response::new(200, json!({ "swarm": swarm })))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.delegation]
    fn swarm_member(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let payload: SwarmMemberBody = parse_body(body)?;
        let mut implementer = self.open("POST /v1/swarms/{id}/members")?;
        match payload {
            SwarmMemberBody::UpdateState(update) => {
                if let Some(action) = update.action.as_deref()
                    && action != "update_state"
                {
                    return Err(Response::error(
                        400,
                        "fleet_body",
                        "unknown member action; expected update_state",
                    ));
                }
                self.swarm_member_host_check(&mut implementer, machine, &identity, &update.member)?;
                let member = implementer
                    .fleet_swarm_update_member(
                        &identity,
                        &update.member,
                        update.state,
                        update.budget_draw_delta,
                        now_ms,
                    )
                    .map_err(|error| store_error(&error))?;
                Ok(Response::new(200, json!({ "member": member })))
            }
            SwarmMemberBody::Spawn(spawn) => {
                match spawn.requester.as_deref() {
                    None => self.operator(machine)?,
                    Some(requester) => {
                        self.swarm_member_host_check(
                            &mut implementer,
                            machine,
                            &identity,
                            requester,
                        )?;
                    }
                }
                if spawn.host.as_deref().is_some_and(|host| host != machine) {
                    self.operator(machine)?;
                }
                let scope = match spawn.scope.as_deref() {
                    Some(text) => Some(
                        parse_scope_text(text)
                            .map_err(|error| Response::error(400, &error.code, error.message))?,
                    ),
                    None => None,
                };
                let request = SpawnMemberRequest {
                    name: spawn.name,
                    role: spawn.role,
                    host: spawn.host.unwrap_or_else(|| machine.to_owned()),
                    harness: spawn.harness,
                    model: spawn.model,
                    scope,
                    brief: spawn.brief,
                    attempt: spawn.attempt,
                    claim_identity: spawn.claim_identity,
                    claim_fence: spawn.claim_fence,
                };
                let (member, post) = implementer
                    .fleet_swarm_spawn(&identity, spawn.requester.as_deref(), request, now_ms)
                    .map_err(|error| store_error(&error))?;
                Ok(Response::new(
                    201,
                    json!({ "member": member, "post": post }),
                ))
            }
        }
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    fn read_swarm_board(&self, id: &str, query: Option<&str>) -> Handled {
        let identity = path_identity(id)?;
        let mut since: Option<u64> = None;
        let mut limit: Option<usize> = None;
        let mut seqs: Option<Vec<u64>> = None;
        let mut member: Option<String> = None;
        if let Some(raw) = query
            && !raw.is_empty()
        {
            for pair in raw.split('&') {
                let (key, value) = pair.split_once('=').ok_or_else(|| {
                    Response::error(400, "fleet_query", "malformed query parameter")
                })?;
                match key {
                    "since" => {
                        since = Some(value.parse::<u64>().map_err(|_| {
                            Response::error(
                                400,
                                "fleet_query",
                                "since must be a non-negative integer",
                            )
                        })?);
                    }
                    "limit" => {
                        limit = Some(value.parse::<usize>().map_err(|_| {
                            Response::error(400, "fleet_query", "limit must be a positive integer")
                        })?);
                    }
                    "seqs" => {
                        let mut parsed = Vec::new();
                        for token in value.split(',').filter(|s| !s.is_empty()) {
                            parsed.push(token.parse::<u64>().map_err(|_| {
                                Response::error(
                                    400,
                                    "fleet_query",
                                    "seqs must be comma-separated integers",
                                )
                            })?);
                        }
                        seqs = Some(parsed);
                    }
                    "member" => {
                        if value.is_empty() {
                            return Err(Response::error(
                                400,
                                "fleet_query",
                                "member must not be empty",
                            ));
                        }
                        member = Some(value.to_owned());
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            "unknown query parameter on board route",
                        ));
                    }
                }
            }
        }
        let result = self
            .open("GET /v1/swarms/{id}/board")?
            .fleet_swarm_read_board(&identity, member.as_deref(), since, seqs.as_deref(), limit)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!(result)))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    fn post_swarm_board(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: SwarmPostBody = parse_body(body)?;
        let mut implementer = self.open("POST /v1/swarms/{id}/board")?;
        self.swarm_member_host_check(&mut implementer, machine, &identity, &body.sender)?;
        let post = implementer
            .fleet_swarm_post(
                &identity,
                &body.sender,
                body.kind,
                body.mentions,
                body.body,
                body.in_reply_to,
                body.candidate_commit,
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(201, json!({ "post": post })))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.verdict]
    fn swarm_verdict(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let body: SwarmVerdictBody = parse_body(body)?;
        let decision = match body.verdict.as_str() {
            "approve" => VerdictDecision::Approve,
            "request_changes" => VerdictDecision::RequestChanges {
                findings: body.findings,
            },
            "blocked" => VerdictDecision::Blocked {
                reason: body.reason.unwrap_or_default(),
            },
            _ => {
                return Err(Response::error(
                    400,
                    "fleet_swarm_verdict",
                    "verdict must be approve, request_changes, or blocked",
                ));
            }
        };
        let mut implementer = self.open("POST /v1/swarms/{id}/verdicts")?;
        self.swarm_member_host_check(&mut implementer, machine, &identity, &body.verifier)?;
        let (verdict, outcome, post) = implementer
            .fleet_swarm_verdict(
                &identity,
                &body.verifier,
                &body.author,
                body.commit,
                decision,
                now_ms,
            )
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            201,
            json!({ "verdict": verdict, "outcome": outcome, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    fn swarm_watchdog(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let identity = path_identity(id)?;
        let apply = if body.is_empty() {
            true
        } else {
            let parsed: SwarmWatchdogBody = parse_body(body)?;
            parsed.apply
        };
        if apply {
            self.operator(machine)?;
        }
        let (actions, post) = self
            .open("POST /v1/swarms/{id}/watchdog")?
            .fleet_swarm_watchdog(&identity, apply, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "actions": actions, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    fn swarm_failover(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator(machine)?;
        let identity = path_identity(id)?;
        let request: QuotaFailoverRequest = parse_body(body)?;
        let (member, post) = self
            .open("POST /v1/swarms/{id}/failover")?
            .fleet_swarm_failover(&identity, request, now_ms)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(
            200,
            json!({ "member": member, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface]
    fn swarm_graph(&self, id: &str, query: Option<&str>) -> Handled {
        let identity = path_identity(id)?;
        let mut up_to_seq: Option<u64> = None;
        if let Some(raw) = query
            && !raw.is_empty()
        {
            let (key, value) = raw
                .split_once('=')
                .ok_or_else(|| Response::error(400, "fleet_query", "malformed query parameter"))?;
            if key != "up_to_seq" || value.contains('&') {
                return Err(Response::error(
                    400,
                    "fleet_query",
                    "only optional up_to_seq=<u64> is accepted on graph route",
                ));
            }
            up_to_seq = Some(value.parse::<u64>().map_err(|_| {
                Response::error(
                    400,
                    "fleet_query",
                    "up_to_seq must be a non-negative integer",
                )
            })?);
        }
        let graph = self
            .open("GET /v1/swarms/{id}/graph")?
            .fleet_swarm_graph(&identity, up_to_seq)
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "graph": graph })))
    }

    fn issue_workload_identity(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        let parsed: WorkloadTokenBody = parse_body(body)?;
        let request = WorkloadTokenRequest {
            audience: parsed.audience,
            format: parsed.format,
            repository: parsed.repository,
            revision: parsed.revision,
            branch: parsed.branch,
            candidate_id: parsed.candidate_id,
            attempt_id: parsed.attempt_id,
            fence: parsed.fence,
            is_pull_request: parsed.is_pull_request,
            actor: parsed.actor.unwrap_or_else(|| machine.to_owned()),
            requested_ttl_secs: parsed.requested_ttl_secs,
            requested_capabilities: parsed.requested_capabilities,
        };
        let (token, prepared) = {
            let issuer = self.workload_issuer.lock().map_err(|_| {
                Response::error(
                    500,
                    "workload_identity_lock",
                    "workload identity issuer lock is poisoned",
                )
            })?;
            issuer
                .issue_token(&request, now_ms)
                .map_err(|error| workload_identity_error(&error))?
        };
        log::info(
            "api.workload_identity_issued",
            json!({
                "actor": machine,
                "jti": prepared.jti,
                "aud": prepared.claims.aud,
                "repository": prepared.claims.repository,
                "candidate_id": prepared.claims.candidate_id,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "token": token,
                "jti": prepared.jti,
                "expires_ms": prepared.expires_ms,
                "claims": prepared.claims,
            }),
        ))
    }

    fn list_tokens(&self) -> Handled {
        let records = self
            .open("GET /v1/tokens")?
            .list_api_tokens()
            .map_err(|error| store_error(&error))?;
        let tokens: Vec<Value> = records.iter().map(redact_token_record).collect();
        Ok(Response::new(200, json!({ "tokens": tokens })))
    }

    fn create_token(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        if !self.config.is_operator(machine) && !machine.starts_with("token:") {
            return Err(Response::error(
                403,
                "fleet_operator",
                "only an operator machine or admin token may create API tokens",
            ));
        }
        let parsed: CreateTokenBody = parse_body(body)?;
        let mut entropy = [0u8; 24];
        getrandom::fill(&mut entropy).map_err(|error| {
            Response::error(
                500,
                "fleet_token_entropy",
                format!("token randomness unavailable: {error}"),
            )
        })?;
        let mut plaintext = String::with_capacity(API_TOKEN_PREFIX.len() + entropy.len() * 2);
        plaintext.push_str(API_TOKEN_PREFIX);
        for byte in entropy {
            use std::fmt::Write as _;
            let _ = write!(plaintext, "{byte:02x}");
        }
        let spec = ApiTokenMintSpec {
            label: parsed.label,
            owner: parsed.owner.unwrap_or_else(|| machine.to_owned()),
            role: parsed.role,
            allowed_repos: parsed.allowed_repos,
            ttl_secs: parsed.ttl_secs,
        };
        let record = mint_api_token_record(&spec, &plaintext, now_ms)
            .map_err(|diagnostic| Response::error(400, &diagnostic.code, diagnostic.message))?;
        self.open("POST /v1/tokens")?
            .upsert_api_token(&record)
            .map_err(|error| store_error(&error))?;
        log::info(
            "api.token_created",
            json!({
                "actor": machine,
                "token_id": record.token_id,
                "label": record.label,
                "owner": record.owner,
                "role": record.role,
            }),
        );
        Ok(Response::new(
            201,
            json!({
                "token": plaintext,
                "record": redact_token_record(&record),
            }),
        ))
    }

    fn revoke_token(&self, machine: &str, id: &str, now_ms: u64) -> Handled {
        if !self.config.is_operator(machine) && !machine.starts_with("token:") {
            return Err(Response::error(
                403,
                "fleet_operator",
                "only an operator machine or admin token may revoke API tokens",
            ));
        }
        let updated = self
            .open("POST /v1/tokens/{id}/revoke")?
            .revoke_api_token_record(id, now_ms)
            .map_err(|error| {
                if error_code(&error) == Some("fleet_token_already_revoked") {
                    Response::error(409, "fleet_token_already_revoked", error)
                } else {
                    store_error(&error)
                }
            })?;
        let Some(record) = updated else {
            return Err(Response::error(
                404,
                "fleet_token_unknown",
                "no such API token",
            ));
        };
        log::info(
            "api.token_revoked",
            json!({ "actor": machine, "token_id": record.token_id }),
        );
        Ok(Response::new(
            200,
            json!({ "token": redact_token_record(&record) }),
        ))
    }

    fn list_approvals(&self) -> Handled {
        let approvals = self
            .open("GET /v1/approvals")?
            .list_pr_approvals()
            .map_err(|error| store_error(&error))?;
        Ok(Response::new(200, json!({ "approvals": approvals })))
    }

    fn approve_pr(&self, machine: &str, id: &str, body: &[u8], now_ms: u64) -> Handled {
        let parsed: ApprovePrBody = parse_body(body)?;
        let approver_role = if self.config.is_operator(machine) {
            TokenRole::Admin
        } else if machine.starts_with("token:") {
            TokenRole::RepoWriter
        } else {
            TokenRole::ReadOnly
        };
        let mut implementer = self.open("POST /v1/approvals/{id}/approve")?;
        let approvals = implementer
            .list_pr_approvals()
            .map_err(|error| store_error(&error))?;
        if let Some(existing) = approvals
            .into_iter()
            .find(|record| record.approval_id == id)
        {
            let expected_candidate = parsed
                .expected_candidate_id
                .as_deref()
                .or(parsed.candidate_id.as_deref())
                .ok_or_else(|| {
                    Response::error(
                        400,
                        "fleet_pr_approval_candidate",
                        "expected_candidate_id is required to decide a PR approval",
                    )
                })?;
            let approve = parsed.approve.unwrap_or(true);
            let decided = decide_pr_approval(
                &existing,
                machine,
                approver_role,
                expected_candidate,
                approve,
                parsed.reason.as_deref(),
                now_ms,
            )
            .map_err(pr_approval_diagnostic_error)?;
            implementer
                .upsert_pr_approval(&decided)
                .map_err(|error| store_error(&error))?;
            log::info(
                "api.pr_approval_decided",
                json!({
                    "actor": machine,
                    "approval_id": decided.approval_id,
                    "status": decided.status,
                    "candidate_id": decided.candidate_id,
                }),
            );
            return Ok(Response::new(200, json!({ "approval": decided })));
        }

        if let (
            Some(repository),
            Some(pull_request_number),
            Some(candidate_id),
            Some(revision),
            Some(author),
        ) = (
            parsed.repository.as_deref(),
            parsed.pull_request_number,
            parsed.candidate_id.as_deref(),
            parsed.revision.as_deref(),
            parsed.author.as_deref(),
        ) {
            if !matches!(approver_role, TokenRole::Admin | TokenRole::RepoWriter) {
                return Err(Response::error(
                    403,
                    "fleet_pr_approval_forbidden",
                    "approver role must be admin or repo_writer",
                ));
            }
            let association = parsed.association.unwrap_or(AuthorAssociation::Contributor);
            let created = create_pr_approval(
                repository,
                pull_request_number,
                candidate_id,
                revision,
                author,
                association,
                now_ms,
            )
            .map_err(pr_approval_diagnostic_error)?;
            let final_record = match parsed.approve {
                Some(approve) => {
                    let expected_candidate = parsed
                        .expected_candidate_id
                        .as_deref()
                        .unwrap_or(candidate_id);
                    decide_pr_approval(
                        &created,
                        machine,
                        approver_role,
                        expected_candidate,
                        approve,
                        parsed.reason.as_deref(),
                        now_ms,
                    )
                    .map_err(pr_approval_diagnostic_error)?
                }
                None => created,
            };
            implementer
                .upsert_pr_approval(&final_record)
                .map_err(|error| store_error(&error))?;
            log::info(
                "api.pr_approval_recorded",
                json!({
                    "actor": machine,
                    "approval_id": final_record.approval_id,
                    "status": final_record.status,
                    "candidate_id": final_record.candidate_id,
                }),
            );
            return Ok(Response::new(201, json!({ "approval": final_record })));
        }

        Err(Response::error(
            404,
            "fleet_pr_approval_unknown",
            "no such PR approval record",
        ))
    }

    fn remediate_plan(&self, body: &[u8], now_ms: u64) -> Handled {
        let parsed: RemediatePlanBody = parse_body(body)?;
        let report = RemediationFailureReport {
            repository: parsed.report.repository,
            branch: parsed.report.branch,
            revision: parsed.report.revision,
            candidate_id: parsed.report.candidate_id,
            source: parsed.report.source,
            error_summary: parsed.report.error_summary,
            log_tail: parsed.report.log_tail,
            eval_warnings: parsed.report.eval_warnings,
            reported_ms: parsed.report.reported_ms.unwrap_or(now_ms),
        };
        let policy = parsed.policy.unwrap_or_default();
        let fingerprint = compute_failure_fingerprint(&report)
            .map_err(|diagnostic| Response::error(400, &diagnostic.code, diagnostic.message))?;
        let decision = plan_remediation(&policy, &report, &parsed.history, now_ms)
            .map_err(|diagnostic| Response::error(400, &diagnostic.code, diagnostic.message))?;
        Ok(Response::new(
            200,
            json!({
                "fingerprint": fingerprint,
                "decision": decision,
            }),
        ))
    }

    fn operator_or_token(&self, machine: &str) -> Result<(), Response> {
        if self.config.is_operator(machine) || machine.starts_with("token:") {
            Ok(())
        } else {
            Err(Response::error(
                403,
                "fleet_operator",
                "only an operator machine or authorized admin token may use this route",
            ))
        }
    }

    // r[impl kiln.fleet.rpc_registry.surface_parity]
    fn enforce_rpc_access_tier(
        &self,
        spec: &FleetRpcSpec,
        principal: &PrincipalIdentity,
    ) -> Result<(), Response> {
        let machine = principal.machine.as_str();
        match spec.access {
            AccessTier::PublicRead | AccessTier::PeerWrite => Ok(()),
            AccessTier::OperatorWrite => {
                let token_admitted = matches!(
                    spec.id,
                    "fleet.machines.windows.send"
                        | "fleet.machines.windows.keys"
                        | "fleet.machines.windows.interrupt"
                        | "fleet.machines.windows.control.acquire"
                        | "fleet.machines.windows.control.release"
                        | "fleet.work.admit"
                        | "fleet.work.priority"
                        | "fleet.work.reset_budget"
                        | "fleet.work.promote_fleet"
                        | "fleet.work.cancel"
                        | "fleet.tokens.create"
                        | "fleet.tokens.revoke"
                        | "fleet.approvals.approve"
                        | "fleet.config.reload"
                        | "fleet.remediate.apply"
                        | "fleet.compute.scale_apply"
                        | "fleet.merge_train.enqueue"
                        | "fleet.merge_train.dequeue"
                        | "fleet.merge_train.pause"
                        | "fleet.merge_train.resume"
                        | "fleet.merge_train.reorder"
                        | "fleet.merge_train.flush"
                        | "fleet.projects.enroll"
                        | "fleet.projects.remove"
                        | "fleet.projects.sync_cairns"
                        | "fleet.cairn.create"
                        | "fleet.cairn.artifact"
                        | "fleet.cairn.validate"
                        | "fleet.cairn.depend"
                        | "fleet.cairn.promote"
                        | "fleet.cairn.archive"
                        | "fleet.slurm.submit"
                        | "fleet.slurm.jobs.cancel"
                        | "fleet.slurm.cairn_dag_launch"
                );
                let allowed = if token_admitted {
                    principal.is_admin()
                        || (principal.token_id.is_some()
                            && role_permits(
                                principal.role,
                                required_token_action(spec.method.as_str(), spec.path),
                            ))
                } else {
                    self.config.is_operator(machine) && principal.token_id.is_none()
                };
                if allowed {
                    Ok(())
                } else {
                    log::warn(
                        "api.rpc_access_denied",
                        json!({
                            "rpc_id": spec.id,
                            "route": spec.authority_route,
                            "actor": principal.display_name(),
                        }),
                    );
                    if spec.id == "fleet.approvals.approve" {
                        Err(Response::error(
                            403,
                            "fleet_pr_approval_forbidden",
                            "approver role must be admin or repo_writer",
                        ))
                    } else if principal.token_id.is_some() {
                        Err(Response::error(
                            403,
                            "fleet_token",
                            "api token role does not permit this route",
                        ))
                    } else if token_admitted {
                        Err(Response::error(
                            403,
                            "fleet_operator",
                            "only an operator machine or authorized token may use this route",
                        ))
                    } else {
                        Err(Response::error(
                            403,
                            "fleet_operator",
                            "only an operator machine may use this route",
                        ))
                    }
                }
            }
        }
    }

    fn reload_config(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let trimmed = body.trim_ascii();
        let patch = if trimmed.is_empty() {
            LivePolicyPatch {
                reload_from_disk: self.config.source_path.is_some(),
                ..LivePolicyPatch::default()
            }
        } else {
            let raw: Value = parse_body(trimmed)?;
            if matches!(&raw, Value::Object(map) if map.is_empty()) {
                LivePolicyPatch {
                    reload_from_disk: self.config.source_path.is_some(),
                    ..LivePolicyPatch::default()
                }
            } else {
                let parsed: LivePolicyPatchBody = serde_json::from_value(raw).map_err(|error| {
                    Response::error(
                        400,
                        "fleet_body",
                        format!("request body is invalid: {error}"),
                    )
                })?;
                LivePolicyPatch {
                    machine_slots: parsed.machine_slots,
                    autonomous_reconcile: parsed.autonomous_reconcile,
                    auto_remediate: parsed.auto_remediate,
                    tick_ms: parsed.tick_ms,
                    workload_identity_audiences: parsed.workload_identity_audiences,
                    reload_from_disk: parsed.reload_from_disk,
                }
            }
        };
        let updated = self
            .apply_live_policy_with_optional_disk(&patch, now_ms)
            .map_err(|error| live_policy_error(&error))?;
        log::info(
            "api.config_reloaded",
            json!({
                "actor": machine,
                "generation": updated.generation,
                "reload_from_disk": patch.reload_from_disk,
                "autonomous_reconcile": updated.autonomous_reconcile,
                "auto_remediate": updated.auto_remediate,
                "slot_override_count": updated.machine_slot_overrides.len(),
            }),
        );
        Ok(Response::new(200, json!({ "policy": updated })))
    }

    fn remediate_apply(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: RemediateApplyBody = parse_body(body)?;
        let report = RemediationFailureReport {
            repository: parsed.report.repository,
            branch: parsed.report.branch,
            revision: parsed.report.revision,
            candidate_id: parsed.report.candidate_id,
            source: parsed.report.source,
            error_summary: parsed.report.error_summary,
            log_tail: parsed.report.log_tail,
            eval_warnings: parsed.report.eval_warnings,
            reported_ms: parsed.report.reported_ms.unwrap_or(now_ms),
        };
        let policy = parsed.policy.unwrap_or_default();
        let outcome = self
            .open("POST /v1/remediate/apply")?
            .enqueue_remediation_work(&policy, &report, now_ms)
            .map_err(|error| remediation_apply_error(&error))?;
        log::info(
            "api.remediation_applied",
            json!({
                "actor": machine,
                "fingerprint": outcome.fingerprint,
                "enqueued": outcome.enqueued,
                "attempt_key": outcome.attempt_key,
                "work_identity": outcome.work_identity,
            }),
        );
        let status = if outcome.enqueued { 201 } else { 200 };
        Ok(Response::new(status, json!(outcome)))
    }

    fn compute_scale_plan(&self, body: &[u8], now_ms: u64) -> Handled {
        let parsed: ComputeScaleBody = parse_body(body)?;
        let observation = AutoscaleObservation {
            queue_depth: parsed.observation.queue_depth,
            active_workers: parsed.observation.active_workers,
            idle_workers: parsed.observation.idle_workers,
            draining_workers: parsed.observation.draining_workers,
            pressure_permille: parsed.observation.pressure_permille,
            now_ms: parsed.observation.now_ms.unwrap_or(now_ms),
            last_scale_ms: parsed.observation.last_scale_ms,
        };
        let decision = plan_compute_scale(&parsed.spec, &observation)
            .map_err(|diagnostic| Response::error(400, &diagnostic.code, diagnostic.message))?;
        Ok(Response::new(200, json!({ "decision": decision })))
    }

    fn compute_scale_apply(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: ComputeScaleBody = parse_body(body)?;
        let observation = AutoscaleObservation {
            queue_depth: parsed.observation.queue_depth,
            active_workers: parsed.observation.active_workers,
            idle_workers: parsed.observation.idle_workers,
            draining_workers: parsed.observation.draining_workers,
            pressure_permille: parsed.observation.pressure_permille,
            now_ms: parsed.observation.now_ms.unwrap_or(now_ms),
            last_scale_ms: parsed.observation.last_scale_ms,
        };
        let provisioner = provisioner_for_provider(
            parsed.spec.provider,
            self.config.autoscale_state_dir.as_deref(),
            Some(Arc::clone(&self.slurm_provisioner)),
        )
        .map_err(|error| autoscale_error(&error))?;
        let report = apply_compute_scale(&parsed.spec, &observation, provisioner.as_ref())
            .map_err(|error| autoscale_error(&error))?;
        log::info(
            "api.compute_scale_applied",
            json!({
                "actor": machine,
                "pool_id": report.pool_id,
                "provider": report.provider,
                "applied": report.applied,
                "provisioned": report.provisioned.len(),
                "retired": report.retired.len(),
            }),
        );
        Ok(Response::new(200, json!({ "report": report })))
    }

    fn slurm_status(
        &self,
        principal: &PrincipalIdentity,
        request: &Request,
        now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::ReadFleet, None)?;
        let status = self.slurm.status(now_ms);
        let payload = json!(status);
        let etag = compute_json_etag("slurm", self.slurm.cache_rv(), &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn slurm_submit(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::TriggerBuild, None)?;
        let parsed: SlurmSubmitRequest = parse_body(body)?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let summary = self
            .slurm
            .submit_job(&parsed, &principal.display_name(), now_ms)
            .map_err(slurm_error_response)?;
        Ok(Response::new(201, json!(summary)))
    }

    fn slurm_job_detail(&self, principal: &PrincipalIdentity, id: &str, now_ms: u64) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::ReadFleet, None)?;
        let detail = self
            .slurm
            .job_detail(id, now_ms)
            .map_err(slurm_error_response)?;
        Ok(Response::new(200, json!(detail)))
    }

    fn slurm_job_cancel(
        &self,
        principal: &PrincipalIdentity,
        id: &str,
        body: &[u8],
        _now_ms: u64,
    ) -> Handled {
        self.authorize_principal(principal, ApiTokenAction::AdminControl, None)?;
        let parsed: SlurmCancelRequest = if body.trim_ascii().is_empty() {
            SlurmCancelRequest::default()
        } else {
            parse_body(body)?
        };
        let summary = self
            .slurm
            .cancel_job(id, parsed.reason.as_deref(), &principal.display_name())
            .map_err(slurm_error_response)?;
        Ok(Response::new(200, json!(summary)))
    }

    fn slurm_cairn_dag_launch(
        &self,
        principal: &PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let parsed: SlurmCairnDagLaunchRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::TriggerBuild,
            Some(parsed.repository.as_str()),
        )?;
        let response = launch_slurm_cairn_dag(
            &self.projects,
            &self.slurm,
            &parsed,
            &principal.display_name(),
            now_ms,
        )
        .map_err(cairn_dag_error_response)?;
        let status = if response.dry_run { 200 } else { 201 };
        Ok(Response::new(status, json!(response)))
    }

    fn merge_train_status(&self, request: &Request, now_ms: u64) -> Handled {
        let (status, updated_ms) = self
            .merge_train
            .status_with_updated_ms(now_ms)
            .map_err(|error| Response::error(500, "fleet_merge_train_store", error))?;
        let payload = json!(status);
        let etag = compute_json_etag("mt", updated_ms, &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn merge_train_enqueue(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainEnqueueBody = parse_body(body)?;
        let actor = validate_merge_train_actor(parsed.actor.as_deref())?;
        let target_branch = parsed
            .target_branch
            .unwrap_or_else(|| DEFAULT_TARGET_BRANCH.to_owned());
        let enqueued_at_ms = parsed.enqueued_at_ms.unwrap_or(now_ms);
        let repository = parsed.repository;
        let enqueue_command = MergeTrainCommand::Enqueue {
            pr_number: parsed.pr_number,
            repository: repository.clone(),
            target_branch,
            head_sha: parsed.head_sha,
            change_id: parsed.change_id,
            author: parsed.author,
            reviewed: parsed.reviewed,
            last_green_ms: parsed.last_green_ms,
            enqueued_at_ms,
        };
        let (status, outcome) = if parsed.touched_paths.is_empty() {
            self.merge_train
                .apply(enqueue_command, now_ms)
                .map_err(merge_train_error_response)?
        } else {
            let commands = vec![
                enqueue_command,
                MergeTrainCommand::SetTouchedPaths {
                    pr_number: parsed.pr_number,
                    touched_paths: parsed.touched_paths,
                },
            ];
            let (status, outcomes) = self
                .merge_train
                .apply_sequence(commands, now_ms)
                .map_err(merge_train_error_response)?;
            let outcome = outcomes.into_iter().next().unwrap_or_default();
            (status, outcome)
        };
        if !self.config.merge_train_hooks.is_empty() {
            let mut event = MergeTrainEvent::new(
                MergeTrainEventKind::Enqueued,
                status.repository.clone().unwrap_or(repository),
                status.target_branch.clone(),
                now_ms,
            )
            .with_pr_numbers(vec![parsed.pr_number])
            .with_actor(actor.clone());
            if let Some(base_sha) = &status.target_base_sha {
                event = event.with_base_sha(base_sha.clone());
            }
            if let Some(position) = outcome.queue_position {
                event = event.with_details(format!("enqueued at position {position}"));
            }
            dispatch_merge_train_event(&self.config.merge_train_hooks, &event);
        }
        log::info(
            "api.merge_train_enqueued",
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "position": outcome.queue_position,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn merge_train_dequeue(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainDequeueRequest = parse_body(body)?;
        let actor = validate_merge_train_actor(parsed.actor.as_deref())?;
        let reason = parsed
            .reason
            .map(|raw| raw.trim().to_owned())
            .filter(|trimmed| !trimmed.is_empty())
            .unwrap_or_else(|| "operator dequeue".to_owned());
        let command = MergeTrainCommand::Dequeue {
            pr_number: parsed.pr_number,
            actor: actor.clone(),
            reason: reason.clone(),
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() {
            let mut event = MergeTrainEvent::new(
                MergeTrainEventKind::Dequeued,
                status.repository.clone().unwrap_or_default(),
                status.target_branch.clone(),
                now_ms,
            )
            .with_pr_numbers(vec![parsed.pr_number])
            .with_actor(actor.clone())
            .with_details(reason.clone());
            if let Some(base_sha) = &status.target_base_sha {
                event = event.with_base_sha(base_sha.clone());
            }
            dispatch_merge_train_event(&self.config.merge_train_hooks, &event);
        }
        log::info(
            "api.merge_train_dequeued",
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "reason": reason,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn merge_train_pause(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainPauseRequest = parse_body(body)?;
        let actor = validate_merge_train_actor(parsed.actor.as_deref())?;
        let reason = parsed
            .reason
            .map(|raw| raw.trim().to_owned())
            .unwrap_or_default();
        let command = MergeTrainCommand::Pause {
            actor: actor.clone(),
            reason: reason.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() {
            let mut event = MergeTrainEvent::new(
                MergeTrainEventKind::Paused,
                status.repository.clone().unwrap_or_default(),
                status.target_branch.clone(),
                now_ms,
            )
            .with_actor(actor.clone());
            if !reason.is_empty() {
                event = event.with_details(reason.clone());
            }
            if let Some(base_sha) = &status.target_base_sha {
                event = event.with_base_sha(base_sha.clone());
            }
            dispatch_merge_train_event(&self.config.merge_train_hooks, &event);
        }
        log::info(
            "api.merge_train_paused",
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "reason": reason,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn merge_train_resume(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainResumeRequest = parse_body(body)?;
        let actor = validate_merge_train_actor(parsed.actor.as_deref())?;
        let command = MergeTrainCommand::Resume {
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() {
            let mut event = MergeTrainEvent::new(
                MergeTrainEventKind::Resumed,
                status.repository.clone().unwrap_or_default(),
                status.target_branch.clone(),
                now_ms,
            )
            .with_actor(actor.clone());
            if let Some(base_sha) = &status.target_base_sha {
                event = event.with_base_sha(base_sha.clone());
            }
            dispatch_merge_train_event(&self.config.merge_train_hooks, &event);
        }
        log::info(
            "api.merge_train_resumed",
            json!({
                "actor": actor,
                "authenticated_as": machine,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn merge_train_reorder(&self, machine: &str, body: &[u8], now_ms: u64) -> Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainReorderBody = parse_body(body)?;
        let actor = validate_merge_train_actor(parsed.actor.as_deref())?;
        let command = MergeTrainCommand::Reorder {
            pr_number: parsed.pr_number,
            new_position: parsed.new_position,
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(merge_train_error_response)?;
        log::info(
            "api.merge_train_reordered",
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "new_position": parsed.new_position,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn merge_train_flush(
        &self,
        principal: &PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let machine = principal.machine.as_str();
        self.operator_or_token(machine)?;
        let parsed: MergeTrainFlushRequest = if body.is_empty() {
            MergeTrainFlushRequest::default()
        } else {
            parse_body(body)?
        };
        let fallback_actor;
        let raw_actor = match parsed.actor.as_deref() {
            Some(explicit) => Some(explicit),
            None => {
                fallback_actor = principal.display_name();
                Some(fallback_actor.as_str())
            }
        };
        let actor = validate_merge_train_actor(raw_actor)?;
        let command = MergeTrainCommand::FlushBatch {
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty()
            && let Some(batch) = &outcome.planned_batch
        {
            let mut event = MergeTrainEvent::new(
                MergeTrainEventKind::BatchPlanned,
                batch.repository.clone(),
                batch.target_branch.clone(),
                now_ms,
            )
            .with_batch_id(batch.batch_id.clone())
            .with_pr_numbers(batch.pr_numbers())
            .with_actor(actor.clone())
            .with_details(format!(
                "operator flushed batch of {} PR(s)",
                batch.entries.len()
            ));
            if !batch.base_sha.is_empty() {
                event = event.with_base_sha(batch.base_sha.clone());
            } else if let Some(base_sha) = &status.target_base_sha {
                event = event.with_base_sha(base_sha.clone());
            }
            dispatch_merge_train_event(&self.config.merge_train_hooks, &event);
        }
        log::info(
            "api.merge_train_flushed",
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "batch_id": outcome.planned_batch.as_ref().map(|batch| &batch.batch_id),
                "pr_numbers": outcome.planned_batch.as_ref().map(MergeTrainBatch::pr_numbers),
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "actor": actor,
                "authenticated_as": machine,
                "status": status,
                "outcome": outcome,
            }),
        ))
    }

    fn list_projects(&self, request: &Request) -> Handled {
        let projects = self.projects.list().map_err(project_error_response)?;
        let payload = json!({ "projects": projects });
        let rv = self.current_fleet_rv().unwrap_or(0);
        let etag = compute_json_etag("proj", rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn enroll_project(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        let parsed: ProjectEnrollRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::ProjectManage,
            Some(parsed.repository.as_str()),
        )?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let checkout = parsed.checkout.as_deref().map(std::path::Path::new);
        let project = self
            .projects
            .enroll(
                parsed.repository.as_str(),
                parsed.project.as_deref(),
                checkout,
                wire_project_mode(parsed.mode),
                now_ms,
            )
            .map_err(project_error_response)?;
        let actor = principal.display_name();
        let cairn_import = if project.cairn_detected {
            match self.open("POST /v1/projects/enroll") {
                Ok(mut implementer) => {
                    match sync_project_cairns(
                        &project,
                        &mut implementer,
                        &self.store.enrollment.actors,
                        &actor,
                        false,
                        now_ms,
                    ) {
                        Ok(summary) => Some(summary),
                        Err(err) => {
                            log::warn(
                                "api.project_enroll_cairn_import_failed",
                                json!({
                                    "repository": project.repository,
                                    "error": err.message(),
                                }),
                            );
                            None
                        }
                    }
                }
                Err(_) => None,
            }
        } else {
            None
        };
        log::info(
            "api.project_enrolled",
            json!({
                "actor": actor,
                "repository": project.repository,
                "mode": project.mode,
                "source": project.source,
                "cairn_imported": cairn_import.as_ref().map_or(0, |s| s.imported.len()),
            }),
        );
        let mut payload = json!({
            "project": project,
            "outcome": "enrolled",
        });
        if let (Some(summary), Some(obj)) = (cairn_import, payload.as_object_mut()) {
            obj.insert("cairn_import".to_owned(), json!(summary));
        }
        Ok(Response::new(201, payload))
    }

    fn projects_sync_cairns(
        &self,
        principal: &PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Handled {
        let parsed: ProjectsSyncCairnsRequest = if body.trim_ascii().is_empty() {
            ProjectsSyncCairnsRequest::default()
        } else {
            parse_body(body)?
        };
        self.authorize_principal(
            principal,
            ApiTokenAction::ProjectManage,
            parsed.repository.as_deref(),
        )?;
        let actor = principal.display_name();
        let mut implementer = self.open("POST /v1/projects/sync-cairns")?;
        let response = if let Some(raw_repo) = parsed.repository.as_deref() {
            let project = self
                .projects
                .get(raw_repo)
                .map_err(project_error_response)?;
            let summary = sync_project_cairns(
                &project,
                &mut implementer,
                &self.store.enrollment.actors,
                &actor,
                parsed.include_incomplete,
                now_ms,
            )
            .map_err(cairn_dag_error_response)?;
            let total_imported = summary.imported.len();
            let total_skipped = summary.skipped.len();
            let total_failed = summary.failed.len();
            ProjectsSyncCairnsResponse {
                summaries: vec![summary],
                total_imported,
                total_skipped,
                total_failed,
            }
        } else {
            sync_all_enrolled_cairns(
                &self.projects,
                &mut implementer,
                &self.store.enrollment.actors,
                &actor,
                parsed.include_incomplete,
                now_ms,
            )
            .map_err(cairn_dag_error_response)?
        };
        log::info(
            "api.projects_cairns_synced",
            json!({
                "actor": actor,
                "repository": parsed.repository,
                "include_incomplete": parsed.include_incomplete,
                "total_imported": response.total_imported,
                "total_skipped": response.total_skipped,
                "total_failed": response.total_failed,
            }),
        );
        Ok(Response::new(200, json!(response)))
    }

    fn remove_project(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        let parsed: ProjectRemoveRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::ProjectManage,
            Some(parsed.repository.as_str()),
        )?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let canonical = parsed.repository.as_str();
        let mut cancelled_work: usize = 0;
        if parsed.cancel_queued_work {
            let mut implementer = self.open("POST /v1/projects/remove")?;
            let ledger = implementer.work().map_err(|error| store_error(&error))?;
            let mut matching_ids = Vec::new();
            for work in ledger.current() {
                if work.repository.eq_ignore_ascii_case(canonical) {
                    let work_id = work
                        .identity()
                        .map_err(|diag| store_error(&format!("{}: {}", diag.code, diag.message)))?;
                    matching_ids.push(work_id);
                }
            }
            for work_id in &matching_ids {
                match implementer.cancel_work(work_id, "project removed", now_ms) {
                    Ok(_) => cancelled_work = cancelled_work.saturating_add(1),
                    Err(err) if error_code(&err) == Some("work_not_found") => {}
                    Err(err) => return Err(work_mutation_error(&err)),
                }
            }
        }
        let repository = self
            .projects
            .remove(canonical)
            .map_err(project_error_response)?;
        let actor = principal.display_name();
        log::info(
            "api.project_removed",
            json!({
                "actor": actor,
                "repository": repository,
                "cancelled_work": cancelled_work,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "repository": repository,
                "outcome": "removed",
                "cancelled_work": cancelled_work,
            }),
        ))
    }

    fn cairn_changes(&self, request: &Request) -> Handled {
        let query = request.query.as_deref();
        let mut repository: Option<String> = None;
        let mut include_archived = false;
        let mut seen_archived = false;
        if let Some(raw) = query {
            for pair in raw.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let Some((key, value)) = pair.split_once('=') else {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        "malformed query parameter",
                    ));
                };
                match key {
                    "repository" if repository.is_none() => {
                        repository = Some(decode_query_repo(value)?);
                    }
                    "include_archived" if !seen_archived => {
                        seen_archived = true;
                        include_archived = match value {
                            "true" => true,
                            "false" => false,
                            _ => {
                                return Err(Response::error(
                                    400,
                                    "fleet_query",
                                    "include_archived must be true or false",
                                ));
                            }
                        };
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            format!("duplicate or unknown query parameter `{key}`"),
                        ));
                    }
                }
            }
        }
        let projects = self.projects.list().map_err(project_error_response)?;
        let (changes, repositories) =
            list_changes(&projects, repository.as_deref(), include_archived)
                .map_err(cairn_error_response)?;
        let payload = json!({
            "changes": changes,
            "repositories": repositories,
        });
        let etag = compute_json_etag("cairn", 0, &payload);
        if request.matches_etag(&etag) {
            return Ok(Response::not_modified(etag));
        }
        Ok(Response::new(200, payload).with_etag(etag))
    }

    fn cairn_detail(&self, query: Option<&str>) -> Handled {
        let mut repository: Option<String> = None;
        let mut change_id: Option<String> = None;
        let mut archived = false;
        let mut seen_archived = false;
        if let Some(raw) = query {
            for pair in raw.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let Some((key, value)) = pair.split_once('=') else {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        "malformed query parameter",
                    ));
                };
                match key {
                    "repository" if repository.is_none() => {
                        repository = Some(decode_query_repo(value)?);
                    }
                    "change" if change_id.is_none() => {
                        let valid = validate_change_id(value)
                            .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                        change_id = Some(valid);
                    }
                    "archived" if !seen_archived => {
                        seen_archived = true;
                        archived = match value {
                            "true" => true,
                            "false" => false,
                            _ => {
                                return Err(Response::error(
                                    400,
                                    "fleet_query",
                                    "archived must be true or false",
                                ));
                            }
                        };
                    }
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            format!("duplicate or unknown query parameter `{key}`"),
                        ));
                    }
                }
            }
        }
        let repository = repository.ok_or_else(|| {
            Response::error(
                400,
                "fleet_query",
                "missing required `repository` query parameter",
            )
        })?;
        let change_id = change_id.ok_or_else(|| {
            Response::error(
                400,
                "fleet_query",
                "missing required `change` query parameter",
            )
        })?;
        let project = self
            .projects
            .get(&repository)
            .map_err(project_error_response)?;
        let detail = get_detail(&project, &change_id, archived).map_err(cairn_error_response)?;
        Ok(Response::new(200, json!(detail)))
    }

    fn cairn_create(&self, principal: &PrincipalIdentity, body: &[u8]) -> Handled {
        let parsed: CairnCreateRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        let change = create_change(
            &project,
            parsed.change_id.as_str(),
            &parsed.request,
            parsed.domain.as_deref(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(cairn_error_response)?;
        let actor = principal.display_name();
        log::info(
            "api.cairn_created",
            json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": change.change_id,
            }),
        );
        Ok(Response::new(
            201,
            json!({
                "change": change,
                "outcome": "created",
            }),
        ))
    }

    fn cairn_artifact(&self, principal: &PrincipalIdentity, body: &[u8]) -> Handled {
        let parsed: CairnArtifactRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let artifact = wire_cairn_artifact_kind(parsed.artifact);
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        let (change, content_blake3) = update_artifact_cas(
            &project,
            parsed.change_id.as_str(),
            artifact,
            &parsed.content,
            parsed.expected_blake3.as_deref(),
        )
        .map_err(cairn_error_response)?;
        let actor = principal.display_name();
        log::info(
            "api.cairn_artifact_updated",
            json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": change.change_id,
                "artifact": artifact,
                "stage": change.stage,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "change": change,
                "content_blake3": content_blake3,
                "outcome": "updated",
            }),
        ))
    }

    fn cairn_validate(&self, principal: &PrincipalIdentity, body: &[u8]) -> Handled {
        let parsed: CairnValidateRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        let result = validate_change(
            &project,
            parsed.change_id.as_str(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(cairn_error_response)?;
        Ok(Response::new(200, json!(result)))
    }

    fn cairn_depend(&self, principal: &PrincipalIdentity, body: &[u8]) -> Handled {
        let parsed: CairnDependRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        let depends_on = update_dependency(
            &project,
            parsed.change_id.as_str(),
            parsed.dependency.as_str(),
            wire_cairn_depend_action(parsed.action),
        )
        .map_err(cairn_error_response)?;
        Ok(Response::new(
            200,
            json!({
                "repository": project.repository,
                "change_id": parsed.change_id,
                "depends_on": depends_on,
            }),
        ))
    }

    fn cairn_promote(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        let parsed: CairnPromoteRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        self.authorize_principal(
            principal,
            ApiTokenAction::WorkMutate,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        if project.mode != ProjectMode::Dispatchable {
            return Err(Response::error(
                400,
                "cairn_project_observed",
                format!(
                    "project `{}` is in observed mode; enroll as dispatchable to promote work",
                    project.repository
                ),
            ));
        }
        let validation = validate_change(
            &project,
            parsed.change_id.as_str(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(cairn_error_response)?;
        if !validation.passed {
            return Err(Response::error(
                400,
                "cairn_gates_failed",
                format!(
                    "cairn change `{}` failed validation gates: {}",
                    validation.change_id,
                    validation.errors.join("; ")
                ),
            ));
        }
        let caller_display = principal.display_name();
        let auth_ctx = kiln_fleet_core::action_witnesses::CallerAuthContext {
            connected: true,
            role: principal.role,
            is_peer_operator: principal.is_admin() && principal.token_id.is_none(),
            principal: caller_display.as_str(),
            machine: principal.machine.as_str(),
            allowed_repos: principal.allowed_repos.as_slice(),
        };
        let witness = kiln_fleet_core::action_witnesses::prove_cairn_promote(
            &auth_ctx,
            &kiln_fleet_core::action_witnesses::CairnPromoteInput {
                repository: project.repository.as_str(),
                change_id: validation.change_id.as_str(),
                project_has_checkout: project.checkout.is_some(),
                is_dispatchable: project.mode == ProjectMode::Dispatchable,
                archived: false,
                validation_passed: validation.passed,
                task_done: validation.task_done,
                task_total: validation.task_total,
                priority: parsed.priority.as_u16(),
                budget_attempts: parsed.budget_attempts.get(),
            },
        )
        .map_err(|block| match block {
            kiln_fleet_core::action_witnesses::ActionBlock::CairnTasksAlreadyCompleted => {
                Response::error(
                    409,
                    block.error_code(),
                    format!(
                        "cairn change `{}` already has all {}/{} tasks complete — archive instead",
                        validation.change_id, validation.task_done, validation.task_total
                    ),
                )
            }
            other => Response::error(other.http_status(), other.error_code(), other.reason()),
        })?;
        let verified_promote = witness.into_inner();
        let detail = get_detail(&project, verified_promote.change_id.as_str(), false)
            .map_err(cairn_error_response)?;
        let summary = extract_summary(&detail.proposal, &detail.change_id);
        let priority = verified_promote.priority.get();
        let budget_attempts =
            u8::try_from(verified_promote.budget_attempts.get()).map_err(|_| {
                Response::error(
                    400,
                    "work_budget_invalid",
                    format!(
                        "budget_attempts must be between 1 and {}",
                        kiln_impl_core::MAX_ATTEMPTS_BOUND
                    ),
                )
            })?;
        let actor = principal.display_name();
        let mut implementer = self.open("POST /v1/cairn/promote")?;
        let (work_id, _decision, work) = promote_cairn_change_work(
            &project,
            &detail.change_id,
            &summary,
            priority,
            parsed.permitted_paths,
            parsed.interactive,
            budget_attempts,
            &mut implementer,
            &self.store.enrollment.actors,
            &actor,
        )
        .map_err(cairn_dag_error_response)?;
        self.record_work_meta(work_id.as_str(), None, actor.clone());
        let interactive = work.permitted_effects.contains(INTERACTIVE_AGENT_EFFECT);
        let base_commit = crate::dispatch::git_base(&work);
        let _ = now_ms;
        log::info(
            "api.cairn_promoted",
            json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": detail.change_id,
                "work_id": work_id,
                "interactive": interactive,
                "priority": work.priority,
                "base_commit": base_commit,
            }),
        );
        Ok(Response::new(
            201,
            json!({
                "work_id": work_id,
                "repository": project.repository,
                "change_id": detail.change_id,
                "interactive": interactive,
                "priority": work.priority,
                "base_commit": base_commit,
                "outcome": "promoted",
            }),
        ))
    }

    fn cairn_archive(&self, principal: &PrincipalIdentity, body: &[u8], now_ms: u64) -> Handled {
        let parsed: CairnArchiveRequest = parse_body(body)?;
        self.authorize_principal(
            principal,
            ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(project_error_response)?;
        let archived_id = archive_change(&project, parsed.change_id.as_str(), now_ms)
            .map_err(cairn_error_response)?;
        let reason = parsed
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cairn change archived");
        let change_prefix = format!("cairn:{}", parsed.change_id.as_str());
        let auto_import_id =
            deterministic_cairn_auto_import_id(&project.repository, parsed.change_id.as_str());
        let mut implementer = self.open("POST /v1/cairn/archive")?;
        let ledger = implementer.work().map_err(|error| store_error(&error))?;
        let mut matching_ids = Vec::new();
        for work in ledger.current() {
            if work.repository.eq_ignore_ascii_case(&project.repository)
                && (work.title == change_prefix
                    || work.aliases.iter().any(|alias| {
                        alias.native_id == parsed.change_id.as_str()
                            || alias.native_id == auto_import_id
                    }))
            {
                let work_id = work
                    .identity()
                    .map_err(|diag| store_error(&format!("{}: {}", diag.code, diag.message)))?;
                matching_ids.push(work_id);
            }
        }
        for work_id in &matching_ids {
            let _ = implementer.cancel_work(work_id, reason, now_ms);
        }
        let actor = principal.display_name();
        log::info(
            "api.cairn_archived",
            json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": parsed.change_id,
                "archived_id": archived_id,
            }),
        );
        Ok(Response::new(
            200,
            json!({
                "repository": project.repository,
                "change_id": parsed.change_id,
                "archived_id": archived_id,
                "outcome": "archived",
            }),
        ))
    }
}

fn decode_query_repo(raw: &str) -> Result<String, Response> {
    let decoded = raw.replace("%2F", "/").replace("%2f", "/");
    if decoded.contains('%') {
        return Err(Response::error(
            400,
            "fleet_query",
            "repository query parameter contains unsupported percent encoding",
        ));
    }
    validate_repo_name(&decoded).map_err(|msg| Response::error(400, "fleet_query", msg))
}

fn project_error_response(error: ProjectError) -> Response {
    match error {
        ProjectError::Invalid { code, message } => Response::error(400, code, message),
        ProjectError::NotFound { code, message } => Response::error(404, code, message),
        ProjectError::Internal { code, message } => Response::error(500, code, message),
    }
}

fn cairn_error_response(error: CairnError) -> Response {
    match error {
        CairnError::Invalid { code, message } => Response::error(400, code, message),
        CairnError::Forbidden { code, message } => Response::error(403, code, message),
        CairnError::NotFound { code, message } => Response::error(404, code, message),
        CairnError::Conflict { code, message } => Response::error(409, code, message),
        CairnError::CasConflict {
            code,
            message,
            expected_blake3,
            current_blake3,
        } => Response::new(
            409,
            json!({
                "code": code,
                "error": message,
                "expected_blake3": expected_blake3,
                "current_blake3": current_blake3,
            }),
        ),
        CairnError::Internal { code, message } => Response::error(500, code, message),
    }
}

fn pane_conflict_response(conflict: &PaneControlConflict) -> Response {
    Response::new(
        409,
        json!({
            "code": "fleet_pane_control_conflict",
            "error": conflict.message(),
            "machine": conflict.machine,
            "pane_id": conflict.pane_id,
            "holder": conflict.holder,
            "holder_machine": conflict.holder_machine,
            "fence": conflict.fence,
            "expires_ms": conflict.expires_ms,
            "capacity_exhausted": conflict.capacity_exhausted,
        }),
    )
}

fn short_hex(hex: &str) -> &str {
    hex.get(..16).unwrap_or(hex)
}

fn compute_json_etag(prefix: &str, rv: u64, payload: &Value) -> String {
    let encoded = serde_json::to_vec(payload).unwrap_or_default();
    let digest = blake3::hash(&encoded).to_hex().to_string();
    format!("\"{prefix}-{rv}-{}\"", short_hex(&digest))
}

fn find_work_repository(
    implementer: &mut kiln_implementer::Implementer,
    work_id: &ContentId,
) -> Result<Option<String>, Response> {
    let ledger = implementer.work().map_err(|error| store_error(&error))?;
    Ok(ledger
        .current()
        .find(|work| work.identity().is_ok_and(|id| &id == work_id))
        .map(|work| work.repository.clone()))
}

fn parse_work_list_query(
    query: Option<&str>,
    principal: &PrincipalIdentity,
) -> Result<Option<WorkFilter>, Response> {
    let Some(raw) = query else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let mut filter = WorkFilter::default();
    let mut seen_mine = false;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(Response::error(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "repo" if filter.repo.is_none() => {
                filter.repo = Some(decode_query_repo(value)?);
            }
            "owner" if filter.owner.is_none() => {
                if value.is_empty()
                    || value.len() > 128
                    || value.bytes().any(|b| b.is_ascii_control())
                {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        "owner must be non-empty single-line text within 128 bytes",
                    ));
                }
                filter.owner = Some(value.to_owned());
            }
            "tenant" if filter.tenant.is_none() => {
                let parsed = TenantId::parse(value)
                    .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                filter.tenant = Some(parsed.into_inner());
            }
            "mine" if !seen_mine => {
                seen_mine = true;
                match value {
                    "true" => filter.mine_principal = Some(principal.display_name()),
                    "false" => {}
                    _ => {
                        return Err(Response::error(
                            400,
                            "fleet_query",
                            "mine must be true or false",
                        ));
                    }
                }
            }
            _ => {
                return Err(Response::error(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    Ok(Some(filter))
}

fn work_matches_filter(
    filter: &WorkFilter,
    repository: &str,
    owner: &str,
    actor: &str,
    tenant: &str,
) -> bool {
    if let Some(ref repo) = filter.repo
        && !repository.eq_ignore_ascii_case(repo)
    {
        return false;
    }
    if let Some(ref wanted_owner) = filter.owner
        && !owner.eq_ignore_ascii_case(wanted_owner)
        && !actor.eq_ignore_ascii_case(wanted_owner)
    {
        return false;
    }
    if let Some(ref mine) = filter.mine_principal
        && !owner.eq_ignore_ascii_case(mine)
        && !actor.eq_ignore_ascii_case(mine)
    {
        return false;
    }
    if let Some(ref wanted_tenant) = filter.tenant
        && !tenant.eq_ignore_ascii_case(wanted_tenant)
    {
        return false;
    }
    true
}

fn parse_optional_connection_query(query: Option<&str>) -> Result<Option<String>, Response> {
    let Some(raw) = query else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(Response::error(
            400,
            "fleet_query",
            "query must not be empty",
        ));
    }
    let mut connection: Option<String> = None;
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(Response::error(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        if key == "connection" && connection.is_none() {
            let parsed = HcConnectionId::parse(value)
                .map_err(|msg| Response::error(400, "fleet_query", msg))?;
            connection = Some(parsed.into_inner());
        } else {
            return Err(Response::error(
                400,
                "fleet_query",
                format!("duplicate or unknown query parameter `{key}`"),
            ));
        }
    }
    Ok(connection)
}

fn parse_pane_stream_query(query: Option<&str>) -> Result<(u32, Option<String>), Response> {
    let mut history = PANE_STREAM_DEFAULT_HISTORY;
    let mut connection: Option<String> = None;
    let Some(raw) = query else {
        return Ok((history, connection));
    };
    let mut seen_history = false;
    let mut seen_observe = false;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(Response::error(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "history" if !seen_history => {
                seen_history = true;
                let parsed = value.parse::<u32>().map_err(|_| {
                    Response::error(400, "fleet_query", "history must be an unsigned integer")
                })?;
                if parsed > PANE_STREAM_MAX_HISTORY {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        format!("history must be within 0..={PANE_STREAM_MAX_HISTORY}"),
                    ));
                }
                history = parsed;
            }
            "observe" if !seen_observe => {
                seen_observe = true;
                if value != "true" && value != "false" {
                    return Err(Response::error(
                        400,
                        "fleet_query",
                        "observe must be true or false",
                    ));
                }
            }
            "connection" if connection.is_none() => {
                let parsed = HcConnectionId::parse(value)
                    .map_err(|msg| Response::error(400, "fleet_query", msg))?;
                connection = Some(parsed.into_inner());
            }
            _ => {
                return Err(Response::error(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    Ok((history, connection))
}

fn hc_connection_error_response(error: HcConnectionError) -> Response {
    match error {
        HcConnectionError::Invalid { code, message } => Response::error(400, code, message),
        HcConnectionError::Forbidden { code, message } => Response::error(403, code, message),
        HcConnectionError::NotFound { code, message } => Response::error(404, code, message),
        HcConnectionError::Conflict {
            code,
            message,
            expected_rv: Some(expected),
            current_rv: Some(current),
        } => Response::new(
            409,
            json!({
                "code": code,
                "error": message,
                "expected_rv": expected,
                "current_rv": current,
            }),
        ),
        HcConnectionError::Conflict { code, message, .. } => Response::error(409, code, message),
        HcConnectionError::Unavailable { code, message } => Response::error(503, code, message),
        HcConnectionError::Internal { code, message } => Response::error(500, code, message),
    }
}

fn watch_event_matches_repo(event: &WatchEvent, repo: &str) -> bool {
    let needle = repo.to_ascii_lowercase();
    if event.key.to_ascii_lowercase().contains(&needle) {
        return true;
    }
    event
        .payload_json
        .as_deref()
        .is_some_and(|payload| payload.to_ascii_lowercase().contains(&needle))
}

fn validate_merge_train_actor(raw: Option<&str>) -> Result<String, Response> {
    let Some(raw) = raw else {
        return Err(Response::error(
            400,
            "merge_train_empty_actor",
            "caller actor identity is required for merge train mutations",
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("anonymous")
        || trimmed.eq_ignore_ascii_case("anon")
        || trimmed.eq_ignore_ascii_case("unknown")
    {
        return Err(Response::error(
            400,
            "merge_train_empty_actor",
            "caller actor identity must be a non-empty non-anonymous identity",
        ));
    }
    if trimmed.len() > MAX_MERGE_TRAIN_IDENT_BYTES || trimmed.chars().any(char::is_control) {
        return Err(Response::error(
            400,
            "merge_train_invalid_actor",
            "caller actor identity exceeds bounds or contains control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn merge_train_error_response(error: MergeTrainStoreError) -> Response {
    match error {
        MergeTrainStoreError::Domain(domain_err) => {
            let status = match domain_err {
                MergeTrainError::EntryNotFound { .. } | MergeTrainError::BatchNotFound { .. } => {
                    404
                }
                ref other if other.is_conflict() => 409,
                _ => 400,
            };
            let code = format!("merge_train_{}", domain_err.code());
            Response::error(status, &code, domain_err.to_string())
        }
        MergeTrainStoreError::Storage(message) => {
            Response::error(500, "fleet_merge_train_store", message)
        }
    }
}

const DEPLOY_GUARD_REPOSITORY: &str = "fleet/deploy-guard";
const DEPLOY_GUARD_BRANCH: &str = "main";

fn sanitize_bounded_summary(raw: &str, fallback: &str, max_bytes: usize) -> String {
    let mut normalized = String::new();
    for word in raw.split_whitespace() {
        let cleaned: String = word.chars().filter(|ch| !ch.is_control()).collect();
        if cleaned.is_empty() {
            continue;
        }
        if !normalized.is_empty() {
            if normalized.len().saturating_add(1) > max_bytes {
                break;
            }
            normalized.push(' ');
        }
        let remaining = max_bytes.saturating_sub(normalized.len());
        if remaining == 0 {
            break;
        }
        if cleaned.len() <= remaining {
            normalized.push_str(&cleaned);
        } else {
            let mut end = remaining;
            while end > 0 && !cleaned.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            normalized.push_str(cleaned.get(..end).unwrap_or_default());
            break;
        }
    }
    if normalized.is_empty() {
        fallback.to_owned()
    } else {
        normalized
    }
}

fn sanitize_bounded_revision(candidate: Option<&str>) -> String {
    match candidate {
        Some(rev)
            if !rev.is_empty()
                && rev.len() <= MAX_REVISION_BYTES
                && rev.bytes().all(|byte| byte.is_ascii_graphic()) =>
        {
            rev.to_owned()
        }
        _ => "unknown".to_owned(),
    }
}

fn plan_deploy_guard_remediation(
    host: &str,
    status: &MachineObservedStatus,
    target_rev: Option<&str>,
    now_ms: u64,
) -> Option<Value> {
    let (failed_check, reason, default_reason) = status
        .conditions
        .iter()
        .find(|cond| {
            cond.kind == MachineConditionKind::Degraded && cond.status == ConditionStatus::True
        })
        .map(|cond| {
            (
                "degraded",
                cond.reason.as_str(),
                "machine reported degraded",
            )
        })
        .or_else(|| {
            status
                .conditions
                .iter()
                .find(|cond| {
                    cond.kind == MachineConditionKind::SmokePassed
                        && cond.status == ConditionStatus::False
                })
                .map(|cond| {
                    (
                        "smoke_passed",
                        cond.reason.as_str(),
                        "machine smoke check failed",
                    )
                })
        })?;

    let failure_report = RemediationFailureReport {
        repository: DEPLOY_GUARD_REPOSITORY.to_owned(),
        branch: DEPLOY_GUARD_BRANCH.to_owned(),
        revision: sanitize_bounded_revision(status.observed_rev.as_deref().or(target_rev)),
        candidate_id: format!("deploy-guard-{host}-gen-{}", status.observed_generation),
        source: FailureSource::DeployGuardDegraded {
            host: host.to_owned(),
            failed_check: failed_check.to_owned(),
        },
        error_summary: sanitize_bounded_summary(reason, default_reason, MAX_ERROR_SUMMARY_BYTES),
        log_tail: String::new(),
        eval_warnings: Vec::new(),
        reported_ms: now_ms,
    };
    let policy = RemediationPolicy::default();
    let fingerprint = compute_failure_fingerprint(&failure_report).ok()?;
    let decision = plan_remediation(&policy, &failure_report, &[], now_ms).ok()?;
    Some(json!({
        "fingerprint": fingerprint,
        "decision": decision,
    }))
}

fn required_token_action(method: &str, path: &str) -> ApiTokenAction {
    let trimmed = path.trim_end_matches('/');
    if method == "GET" {
        if trimmed == "/v1/windows"
            || (trimmed.starts_with("/v1/machines/") && trimmed.contains("/windows"))
        {
            return ApiTokenAction::PaneObserve;
        }
        return ApiTokenAction::ReadFleet;
    }
    if trimmed == "/v1/presence" {
        ApiTokenAction::ReadFleet
    } else if trimmed == "/v1/tokens" || trimmed.starts_with("/v1/tokens/") {
        ApiTokenAction::ManageTokens
    } else if trimmed.starts_with("/v1/approvals/") {
        ApiTokenAction::ApprovePr
    } else if trimmed == "/v1/claims"
        || trimmed.starts_with("/v1/claims/")
        || trimmed == "/v1/hc/connections/register"
        || trimmed == "/v1/hc/connections/remove"
    {
        ApiTokenAction::ManageClaims
    } else if trimmed == "/v1/work/admit" || trimmed.starts_with("/v1/work/") {
        ApiTokenAction::WorkMutate
    } else if trimmed == "/v1/projects/enroll"
        || trimmed == "/v1/projects/remove"
        || trimmed == "/v1/projects/sync-cairns"
    {
        ApiTokenAction::ProjectManage
    } else if trimmed == "/v1/cairn/promote" {
        ApiTokenAction::WorkMutate
    } else if trimmed.starts_with("/v1/cairn/") {
        ApiTokenAction::CairnWrite
    } else if trimmed.starts_with("/v1/machines/")
        && (trimmed.ends_with("/send")
            || trimmed.ends_with("/keys")
            || trimmed.ends_with("/interrupt")
            || trimmed.ends_with("/control/acquire")
            || trimmed.ends_with("/control/release"))
    {
        ApiTokenAction::PaneControl
    } else if trimmed == "/v1/workload-identity/token" || trimmed == "/v1/remediate/apply" {
        ApiTokenAction::ManageEffects
    } else if trimmed == "/v1/slurm/submit" || trimmed == "/v1/slurm/cairn-dag/launch" {
        ApiTokenAction::TriggerBuild
    } else if trimmed == "/v1/remediate/plan" || trimmed == "/v1/compute/scale/plan" {
        ApiTokenAction::ReadFleet
    } else {
        ApiTokenAction::AdminControl
    }
}

fn slurm_error_response(error: SlurmError) -> Response {
    Response::error(error.status(), error.code(), error.message())
}

fn cairn_dag_error_response(error: CairnDagError) -> Response {
    Response::error(error.status(), error.code(), error.message())
}

fn live_policy_error(error: &str) -> Response {
    let code = error_code(error);
    let status = match code {
        Some(
            "live_policy_invalid_patch"
            | "live_policy_override_cap"
            | "live_policy_no_source_path"
            | "live_policy_disk_reload",
        ) => 400,
        Some("live_policy_generation_overflow") => 409,
        _ => 500,
    };
    Response::error(status, code.unwrap_or("live_policy_error"), error)
}

fn remediation_apply_error(error: &str) -> Response {
    let code = error_code(error);
    match code {
        Some(other) if other.starts_with("remediation_") => Response::error(400, other, error),
        Some("fleet_remediation_limit" | "fleet_remediation_exists") => {
            Response::error(409, code.unwrap_or("fleet_remediation"), error)
        }
        _ => store_error(error),
    }
}

fn autoscale_error(error: &str) -> Response {
    let code = error_code(error);
    let status = match code {
        Some(
            "autoscaler_invalid_spec"
            | "autoscaler_invalid_observation"
            | "autoscaler_pool_id"
            | "autoscaler_path"
            | "autoscaler_config"
            | "autoscaler_scale_up",
        ) => 400,
        Some(
            "compute_provisioner_unavailable"
            | "compute_provisioner_mismatch"
            | "autoscaler_capacity"
            | "autoscaler_scale_down"
            | "slurm_max_in_flight",
        ) => 409,
        Some("slurm_not_configured") => 501,
        Some(other)
            if other.starts_with("slurm_sbatch_") || other.starts_with("slurm_scancel_") =>
        {
            502
        }
        _ => 500,
    };
    Response::error(status, code.unwrap_or("autoscaler_error"), error)
}

fn redact_token_record(record: &ApiTokenRecord) -> Value {
    json!({
        "token_id": record.token_id,
        "label": record.label,
        "owner": record.owner,
        "role": record.role,
        "allowed_repos": record.allowed_repos,
        "created_ms": record.created_ms,
        "expires_ms": record.expires_ms,
        "revoked_at_ms": record.revoked_at_ms,
    })
}

fn workload_identity_error(error: &str) -> Response {
    let code = error_code(error);
    let status = match code {
        Some(
            "workload_identity_audience"
            | "workload_identity_pr_denied"
            | "workload_identity_revoked"
            | "workload_identity_revocation_untrusted",
        ) => 403,
        Some(other) if other.starts_with("workload_identity_") => 400,
        _ => 500,
    };
    Response::error(status, code.unwrap_or("workload_identity"), error)
}

fn pr_approval_diagnostic_error(diagnostic: Diagnostic) -> Response {
    let status = match diagnostic.code.as_str() {
        "fleet_pr_approval_forbidden" => 403,
        "fleet_pr_approval_already_decided" | "fleet_pr_approval_candidate_mismatch" => 409,
        _ => 400,
    };
    Response::error(status, &diagnostic.code, diagnostic.message)
}

fn claim_response(outcome: ClaimOutcome) -> Response {
    match outcome {
        ClaimOutcome::Renewed(claim) => {
            Response::new(200, json!({ "outcome": "renewed", "claim": claim }))
        }
        ClaimOutcome::Released(claim) => {
            Response::new(200, json!({ "outcome": "released", "claim": claim }))
        }
        ClaimOutcome::Widened(claim) => {
            Response::new(200, json!({ "outcome": "widened", "claim": claim }))
        }
        ClaimOutcome::Narrowed(claim) => {
            Response::new(200, json!({ "outcome": "narrowed", "claim": claim }))
        }
        ClaimOutcome::Conflict(conflict) => Response::new(
            409,
            json!({
                "outcome": "conflict",
                "code": "fleet_claim_conflict",
                "error": "the scope overlaps an existing claim",
                "conflict": conflict
            }),
        ),
        other => Response::new(200, json!({ "outcome": other })),
    }
}

fn window_read_error(failure: HerdrFailure) -> Response {
    // Provider diagnostics can include untrusted data. Do not echo them from
    // the inventory endpoint, or log them when a capture fails.
    if failure.is_code(codes::PANE_NOT_FOUND) {
        Response::error(
            404,
            "fleet_herdr_window_unknown",
            "window is not present on this host",
        )
    } else if failure.class == FailureClass::Unavailable {
        Response::error(
            503,
            "fleet_herdr_unavailable",
            "Herdr is unavailable on this host",
        )
    } else {
        Response::error(
            502,
            "fleet_herdr_window_read",
            "Herdr returned an invalid or refused window read",
        )
    }
}

fn window_control_error(failure: HerdrFailure) -> Response {
    if failure.is_code(codes::PANE_NOT_FOUND) {
        Response::error(
            404,
            "fleet_herdr_window_unknown",
            "window is not present on this host",
        )
    } else if failure.class == FailureClass::Unavailable {
        Response::error(
            503,
            "fleet_herdr_unavailable",
            "Herdr is unavailable on this host",
        )
    } else if failure.class == FailureClass::Rejected {
        Response::error(
            400,
            "fleet_herdr_window_rejected",
            "Herdr rejected the window control request",
        )
    } else {
        Response::error(
            502,
            "fleet_herdr_window_control",
            "Herdr returned an uncertain or invalid window control outcome",
        )
    }
}

fn work_mutation_error(error: &str) -> Response {
    let code = error_code(error);
    match code {
        Some("work_not_found") => Response::error(404, "fleet_work_not_found", error),
        Some("work_budget_maxed" | "work_revision_overflow") => {
            Response::error(409, code.unwrap_or("fleet_work_conflict"), error)
        }
        Some(
            "work_priority_invalid"
            | "work_budget_invalid"
            | "work_cancel_reason_invalid"
            | "work_invalid",
        ) => Response::error(400, code.unwrap_or("fleet_work_invalid"), error),
        Some(other) if other.starts_with("implementation_") => Response::error(400, other, error),
        _ => store_error(error),
    }
}

fn parse_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|error| {
        Response::error(
            400,
            "fleet_body",
            format!("request body is invalid: {error}"),
        )
    })
}

fn path_identity(id: &str) -> Result<ContentId, Response> {
    ContentId::from_blake3_hex(id).map_err(|_| {
        Response::error(
            400,
            "fleet_identity",
            "path identity is not a BLAKE3 hex id",
        )
    })
}

/// One store refusal as a response.
#[must_use]
pub fn store_error(error: &str) -> Response {
    let class = classify(error);
    let code = error_code(error).unwrap_or("fleet_store");
    Response::error(class.status(), code, error)
}

const fn session_state_label(state: &SessionState) -> &'static str {
    match state {
        SessionState::Placing => "placing",
        SessionState::Starting => "starting",
        SessionState::Prompted => "prompted",
        SessionState::Working => "working",
        SessionState::Blocked { .. } => "blocked",
        SessionState::Ready { .. } => "ready",
        SessionState::HandoffReceived { .. } => "handoff_received",
        SessionState::Captured => "captured",
        SessionState::Failed { .. } => "failed",
        SessionState::Cancelled { .. } => "cancelled",
    }
}

fn herdr_error_response(failure: &HerdrFailure) -> Response {
    let (status, code) = match failure.class {
        FailureClass::Unavailable => (503, "fleet_herdr_unavailable"),
        FailureClass::Rejected if failure.is_code(codes::AGENT_NOT_FOUND) => {
            (404, "fleet_agent_gone")
        }
        FailureClass::Rejected => (409, "fleet_herdr_rejected"),
        FailureClass::Unknown => (502, "fleet_herdr_unknown"),
    };
    Response::new(
        status,
        json!({
            "error": failure.to_string(),
            "code": code,
            "failure": {
                "class": failure.class.as_str(),
                "code": failure.code,
                "detail": failure.detail,
            },
        }),
    )
}

fn console_pointer_response(console_url: Option<&str>) -> Response {
    match console_url {
        Some(raw) => match fleet_console_target(raw) {
            Ok(target) => Response::redirect(target.clone(), redirect_html(&target)),
            Err(error) => Response::error(500, "fleet_console_url", error),
        },
        None => Response::html(200, unconfigured_pointer_html()),
    }
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

fn redirect_html(target: &str) -> String {
    let escaped = escape_html(target);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>Kiln Fleet Console</title></head>\n<body>\n<h1>Kiln Fleet</h1>\n<p>The Fleet UI has moved to the unified Kiln Factory Control Plane.</p>\n<p><a href=\"{escaped}\">Open Factory Control Plane (Fleet)</a></p>\n</body>\n</html>\n"
    )
}

fn unconfigured_pointer_html() -> String {
    "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>Kiln Fleet Console</title></head>\n<body>\n<h1>Kiln Fleet</h1>\n<p>The standalone Fleet UI has been combined into the unified <code>kiln-web-service</code> Factory Control Plane (<code>/?page=fleet</code>).</p>\n<p>Configure <code>console_url</code> (or <code>KILN_CONSOLE_URL</code> / <code>--console-url</code>) on <code>kiln-fleet</code> to redirect <code>/</code> and <code>/ui</code> to your Factory Control Plane, or use the <code>kiln-fleet</code> CLI (<code>kiln-fleet status</code>, <code>kiln-fleet watch</code>, <code>kiln-fleet claims</code>) and <code>/v1/*</code> API endpoints.</p>\n</body>\n</html>\n".to_owned()
}

/// Maximum line count accepted by pane/capture query parameters.
pub const MAX_PANE_QUERY_LINES: u64 = 1_000;
/// Maximum byte length for free-text query parameter values (e.g. `member`).
pub const MAX_QUERY_PARAM_TEXT_BYTES: usize = 256;

/// Declarative validation bound for one Fleet `/v1/*` query parameter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryParamBound {
    UnsignedRange { min: u64, max: u64 },
    Enum(&'static [&'static str]),
    Hex64,
    CommaSet(&'static [&'static str]),
    CommaU64List,
    NonEmptyText { max_bytes: usize },
    RepoSlug,
    ChangeId,
    TenantId,
    MachineLabel,
    HcConnectionId,
}

/// Named query parameter bound attached to a registered Fleet RPC endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueryParamSpec {
    pub key: &'static str,
    pub bound: QueryParamBound,
}

const WATCH_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "since",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: u64::MAX,
        },
    },
    QueryParamSpec {
        key: "format",
        bound: QueryParamBound::Enum(&["json", "sse"]),
    },
    QueryParamSpec {
        key: "wait_ms",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: MAX_WATCH_WAIT_MS,
        },
    },
    QueryParamSpec {
        key: "repo",
        bound: QueryParamBound::RepoSlug,
    },
];

const WORK_LIST_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repo",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "owner",
        bound: QueryParamBound::NonEmptyText { max_bytes: 128 },
    },
    QueryParamSpec {
        key: "tenant",
        bound: QueryParamBound::TenantId,
    },
    QueryParamSpec {
        key: "mine",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

const WINDOWS_CONNECTION_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "connection",
    bound: QueryParamBound::HcConnectionId,
}];

const WINDOWS_LIST_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "machine",
        bound: QueryParamBound::MachineLabel,
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
    QueryParamSpec {
        key: "owner",
        bound: QueryParamBound::TenantId,
    },
];

const WINDOWS_STREAM_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "history",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: PANE_STREAM_MAX_HISTORY as u64,
        },
    },
    QueryParamSpec {
        key: "observe",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
];

const VERSION_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "after",
        bound: QueryParamBound::Hex64,
    },
    QueryParamSpec {
        key: "wait_ms",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: MAX_WATCH_WAIT_MS,
        },
    },
];

const CLAIMS_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "include",
    bound: QueryParamBound::CommaSet(&["foreign", "expired"]),
}];

const PANE_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "lines",
    bound: QueryParamBound::UnsignedRange {
        min: 1,
        max: MAX_PANE_QUERY_LINES,
    },
}];

const WINDOW_CAPTURE_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "lines",
        bound: QueryParamBound::UnsignedRange {
            min: 1,
            max: MAX_PANE_QUERY_LINES,
        },
    },
    QueryParamSpec {
        key: "format",
        bound: QueryParamBound::Enum(&["text", "ansi"]),
    },
    QueryParamSpec {
        key: "source",
        bound: QueryParamBound::Enum(&["visible"]),
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
];

const SWARM_BOARD_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "since",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: u64::MAX,
        },
    },
    QueryParamSpec {
        key: "limit",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: usize::MAX as u64,
        },
    },
    QueryParamSpec {
        key: "seqs",
        bound: QueryParamBound::CommaU64List,
    },
    QueryParamSpec {
        key: "member",
        bound: QueryParamBound::NonEmptyText {
            max_bytes: MAX_QUERY_PARAM_TEXT_BYTES,
        },
    },
];

const SWARM_GRAPH_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "up_to_seq",
    bound: QueryParamBound::UnsignedRange {
        min: 0,
        max: u64::MAX,
    },
}];

const CAIRN_CHANGES_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repository",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "include_archived",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

const CAIRN_DETAIL_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repository",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "change",
        bound: QueryParamBound::ChangeId,
    },
    QueryParamSpec {
        key: "archived",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

/// Declarative query parameter bounds for one registered Fleet RPC identifier.
#[must_use]
pub fn rpc_query_bounds(rpc_id: &str) -> &'static [QueryParamSpec] {
    let Some(route) = FleetRpcId::from_spec_id(rpc_id) else {
        return &[];
    };
    match route.query_kind() {
        QueryKind::Watch => WATCH_QUERY_BOUNDS,
        QueryKind::Version => VERSION_QUERY_BOUNDS,
        QueryKind::ClaimsList => CLAIMS_QUERY_BOUNDS,
        QueryKind::WorkList => WORK_LIST_QUERY_BOUNDS,
        QueryKind::AttemptPane => PANE_QUERY_BOUNDS,
        QueryKind::WindowCapture => WINDOW_CAPTURE_QUERY_BOUNDS,
        QueryKind::WindowsConnection => WINDOWS_CONNECTION_QUERY_BOUNDS,
        QueryKind::WindowsList => WINDOWS_LIST_QUERY_BOUNDS,
        QueryKind::WindowsStream => WINDOWS_STREAM_QUERY_BOUNDS,
        QueryKind::SwarmBoard => SWARM_BOARD_QUERY_BOUNDS,
        QueryKind::SwarmGraph => SWARM_GRAPH_QUERY_BOUNDS,
        QueryKind::CairnChanges => CAIRN_CHANGES_QUERY_BOUNDS,
        QueryKind::CairnDetail => CAIRN_DETAIL_QUERY_BOUNDS,
        QueryKind::None => &[],
    }
}

/// Resolve a concrete `(method, path)` against `FLEET_RPC_REGISTRY`, preserving
/// exact trailing-slash and `placement/*/plan` route boundaries.
#[must_use]
pub fn lookup_rpc_route(method: &str, path: &str) -> Option<&'static FleetRpcSpec> {
    let http_method = match method {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        _ => return None,
    };
    let rest = path.strip_prefix("/v1/")?;
    let trimmed = rest.trim_end_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    if rest.ends_with('/')
        && matches!(
            segments.as_slice(),
            ["machines", _, "windows"]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "capture" | "send" | "keys" | "interrupt" | "control" | "stream",
                ]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "control",
                    "acquire" | "release"
                ]
        )
    {
        return None;
    }
    if http_method == HttpMethod::Get
        && matches!(
            segments.as_slice(),
            ["placement", "split" | "move" | "guest-move", "plan"]
        )
    {
        return None;
    }
    let normalized = format!("/v1/{trimmed}");
    lookup_rpc(http_method, &normalized)
}

/// Validate one query string against the declarative [`QueryParamBound`] list
/// for `spec`.
///
/// # Errors
/// Returns a bounded diagnostic when unknown keys or out-of-range values appear.
pub fn validate_rpc_query(spec: &FleetRpcSpec, query: Option<&str>) -> Result<(), String> {
    let bounds = rpc_query_bounds(spec.id);
    let Some(raw) = query else {
        return Ok(());
    };
    if bounds.is_empty() {
        return Err(format!(
            "{} does not accept query parameters",
            spec.authority_route
        ));
    }
    let allow_empty = matches!(
        spec.id,
        "fleet.watch"
            | "fleet.version"
            | "fleet.swarms.board.read"
            | "fleet.swarms.graph"
            | "fleet.work.list"
            | "fleet.windows.list"
            | "fleet.machines.windows.stream"
    );
    if raw.is_empty() {
        if allow_empty {
            return Ok(());
        }
        return Err("query must not be empty".to_owned());
    }
    let skip_empty_pairs = matches!(
        spec.id,
        "fleet.watch"
            | "fleet.version"
            | "fleet.work.list"
            | "fleet.windows.list"
            | "fleet.machines.windows.stream"
    );
    for pair in raw.split('&') {
        if pair.is_empty() && skip_empty_pairs {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err("malformed query parameter".to_owned());
        };
        let Some(param) = bounds.iter().find(|entry| entry.key == key) else {
            return Err(format!(
                "unknown query parameter `{key}` for {}",
                spec.authority_route
            ));
        };
        validate_query_bound(key, value, param.bound)?;
    }
    Ok(())
}

fn validate_query_bound(key: &str, value: &str, bound: QueryParamBound) -> Result<(), String> {
    match bound {
        QueryParamBound::UnsignedRange { min, max } => {
            let parsed = value
                .parse::<u64>()
                .map_err(|_| format!("{key} must be an unsigned integer"))?;
            if !(min..=max).contains(&parsed) {
                return Err(format!("{key} must be within {min}..={max}"));
            }
            Ok(())
        }
        QueryParamBound::Enum(allowed) => {
            if allowed.contains(&value) {
                Ok(())
            } else {
                Err(format!("{key} must be one of {}", allowed.join(", ")))
            }
        }
        QueryParamBound::Hex64 => {
            let valid = value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
            if valid {
                Ok(())
            } else {
                Err(format!("{key} must be a 64-character lowercase hex value"))
            }
        }
        QueryParamBound::CommaSet(allowed) => {
            if value.is_empty() {
                return Err(format!("{key} must not be empty"));
            }
            let mut seen = std::collections::BTreeSet::new();
            for token in value.split(',') {
                if !allowed.contains(&token) {
                    return Err(format!(
                        "{key} accepts only values in {}",
                        allowed.join(", ")
                    ));
                }
                if !seen.insert(token) {
                    return Err(format!("duplicate {key} token: {token}"));
                }
            }
            Ok(())
        }
        QueryParamBound::CommaU64List => {
            for token in value.split(',').filter(|part| !part.is_empty()) {
                token
                    .parse::<u64>()
                    .map_err(|_| format!("{key} must be comma-separated integers"))?;
            }
            Ok(())
        }
        QueryParamBound::NonEmptyText { max_bytes } => {
            if value.is_empty()
                || value.len() > max_bytes
                || value.bytes().any(|byte| byte.is_ascii_control())
            {
                return Err(format!(
                    "{key} must be non-empty single-line text within {max_bytes} bytes"
                ));
            }
            Ok(())
        }
        QueryParamBound::RepoSlug => {
            let decoded = value.replace("%2F", "/").replace("%2f", "/");
            if decoded.contains('%') {
                return Err(format!("{key} contains unsupported percent encoding"));
            }
            validate_repo_name(&decoded).map(|_| ())
        }
        QueryParamBound::ChangeId => {
            if value.len() > MAX_CAIRN_CHANGE_ID_BYTES {
                return Err(format!("{key} exceeds {MAX_CAIRN_CHANGE_ID_BYTES} bytes"));
            }
            validate_change_id(value).map(|_| ())
        }
        QueryParamBound::TenantId => TenantId::parse(value).map(|_| ()),
        QueryParamBound::MachineLabel => MachineLabel::parse(value).map(|_| ()),
        QueryParamBound::HcConnectionId => HcConnectionId::parse(value).map(|_| ()),
    }
}

// r[impl kiln.fleet.rpc_registry.query_bounds]
// r[impl kiln.fleet.rpc_registry.query_bounds.rejected]
/// Match a Fleet `/v1/*` request against `FLEET_RPC_REGISTRY` and enforce
/// declarative query parameter bounds before handler dispatch.
///
/// # Errors
/// Returns `(400, "fleet_query", diagnostic)` when query validation fails.
pub fn match_rpc_endpoint(
    method: &str,
    path: &str,
    query: Option<&str>,
) -> Result<Option<&'static FleetRpcSpec>, (u16, &'static str, String)> {
    let Some(spec) = lookup_rpc_route(method, path) else {
        return Ok(None);
    };
    validate_rpc_query(spec, query).map_err(|message| (400, "fleet_query", message))?;
    Ok(Some(spec))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    use kiln_impl_core::{
        AcceptanceObligation, AttemptLedger, Enrollment, IMPLEMENTATION_WORK_SCHEMA,
        INTERACTIVE_AGENT_EFFECT, ImplementationWork, SourceRef, TerminalPolicy, WorkBudget,
        WorkLedger, WorkSourceKind,
    };
    use kiln_types::{ContentId, ExternalRef};
    use serde_json::json;

    use super::{MAX_LISTED_WORK, Service};
    use crate::config::FleetConfig;
    use crate::controls::{DeferredItem, TickSummary};

    fn test_content(ch: char) -> Result<ContentId, String> {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).map_err(|e| e.message)
    }

    fn test_work(
        title: &str,
        priority: u8,
        interactive: bool,
        budget_attempts: u8,
        source_seed: char,
    ) -> Result<ImplementationWork, String> {
        let mut effects = BTreeSet::new();
        if interactive {
            effects.insert(INTERACTIVE_AGENT_EFFECT.to_owned());
        }
        Ok(ImplementationWork {
            schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor: "operator".to_owned(),
            repository: "onix/kiln".to_owned(),
            project: "kiln".to_owned(),
            base: Some(ExternalRef::new("git", "commit", &"a".repeat(40)).map_err(|e| e.message)?),
            title: title.to_owned(),
            requested_outcome: format!("{title} done"),
            acceptance: vec![AcceptanceObligation {
                id: "case".to_owned(),
                statement: format!("{title} passes"),
            }],
            dependencies: Vec::new(),
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            permitted_effects: effects,
            verification_profile: test_content('b')?,
            budget: WorkBudget {
                attempts: budget_attempts,
                minutes_per_attempt: 15,
            },
            terminal_policy: TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![SourceRef {
                kind: WorkSourceKind::CairnTask,
                source: ExternalRef::new("cairn", "task", title).map_err(|e| e.message)?,
                native_id: title.to_owned(),
                version: test_content(source_seed)?,
            }],
        })
    }

    fn test_service(root: &std::path::Path) -> Result<Service, String> {
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let doc = json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = FleetConfig::from_json(&serde_json::to_vec(&doc).map_err(|e| e.to_string())?)?;
        Service::new(config)
    }

    #[test]
    fn max_listed_work_is_five_hundred() {
        assert_eq!(MAX_LISTED_WORK, 500);
    }

    #[test]
    fn build_work_payload_reports_exhausted_lattice_deferrals_and_totals() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service = test_service(dir.path())?;

        let fleet_ready = test_work("fleet-ready", 30, true, 2, '1')?;
        let exhausted_work = test_work("greet-by-name", 20, true, 2, '2')?;
        let lattice_work = test_work("lattice-task", 10, false, 2, '3')?;
        let mut blocked_work = test_work("blocked-task", 5, true, 2, '4')?;
        blocked_work.dependencies = vec![test_content('c')?];

        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let mut work_ledger = WorkLedger::default();
        for w in [&fleet_ready, &exhausted_work, &lattice_work, &blocked_work] {
            work_ledger
                .admit(w, None, &enrollment)
                .map_err(|e| e.message)?;
        }

        let mut attempts = AttemptLedger::default();
        for n in 0..2 {
            let claimed = attempts
                .claim(&exhausted_work, 1_000 + n * 100, 50)
                .map_err(|e| e.message)?;
            attempts
                .block(&claimed.identity, claimed.fence, 1_010 + n * 100, "failed")
                .map_err(|e| e.message)?;
        }

        let fleet_ready_id = fleet_ready.identity().map_err(|e| e.message)?;
        service.record_tick_summary(TickSummary {
            ticked_at_ms: 2_000,
            free_slots: 0,
            planned_count: 0,
            performed_count: 0,
            deferred_count: 1,
            deferred: vec![DeferredItem {
                work: Some(fleet_ready_id.as_str().to_owned()),
                reason: "all available machines are draining".to_owned(),
            }],
            deferral_counts: BTreeMap::from([(
                "all available machines are draining".to_owned(),
                1,
            )]),
        });

        let payload = service.build_work_payload(&work_ledger, &attempts, 1, 2_000);
        assert_eq!(payload.get("ready_unclaimed"), Some(&json!(1)));
        assert_eq!(payload.get("total_ranked"), Some(&json!(3)));
        assert_eq!(payload.get("total_blocked"), Some(&json!(1)));
        assert_eq!(payload.get("truncated"), Some(&json!(false)));

        let ranked = payload
            .get("ranked")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "ranked array missing".to_owned())?;
        assert_eq!(ranked.len(), 3);

        let first = ranked
            .first()
            .ok_or_else(|| "missing ranked[0]".to_owned())?;
        assert_eq!(first.get("title"), Some(&json!("fleet-ready")));
        assert_eq!(first.get("exhausted"), Some(&json!(false)));
        assert_eq!(first.get("attempt_count"), Some(&json!(0)));
        assert_eq!(first.get("dispatch_target"), Some(&json!("fleet")));
        assert_eq!(
            first.get("deferral_reason"),
            Some(&json!("all available machines are draining"))
        );

        let second = ranked
            .get(1)
            .ok_or_else(|| "missing ranked[1]".to_owned())?;
        assert_eq!(second.get("title"), Some(&json!("greet-by-name")));
        assert_eq!(second.get("exhausted"), Some(&json!(true)));
        assert_eq!(second.get("attempt_count"), Some(&json!(2)));
        assert_eq!(second.get("budget_attempts"), Some(&json!(2)));
        assert_eq!(second.get("dispatch_target"), Some(&json!("fleet")));
        assert_eq!(
            second.get("deferral_reason"),
            Some(&json!("attempt budget exhausted"))
        );

        let third = ranked
            .get(2)
            .ok_or_else(|| "missing ranked[2]".to_owned())?;
        assert_eq!(third.get("title"), Some(&json!("lattice-task")));
        assert_eq!(third.get("exhausted"), Some(&json!(false)));
        assert_eq!(third.get("attempt_count"), Some(&json!(0)));
        assert_eq!(third.get("dispatch_target"), Some(&json!("lattice")));
        assert_eq!(
            third.get("deferral_reason"),
            Some(&json!(
                "work does not permit interactive_agent; left for Lattice"
            ))
        );

        Ok(())
    }

    #[test]
    fn active_claim_at_budget_cap_is_not_reported_exhausted() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service = test_service(dir.path())?;
        let active_work = test_work("active-work", 10, true, 1, '5')?;

        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let mut work_ledger = WorkLedger::default();
        work_ledger
            .admit(&active_work, None, &enrollment)
            .map_err(|e| e.message)?;

        let mut attempts = AttemptLedger::default();
        let _claimed = attempts
            .claim(&active_work, 1_000, 60_000)
            .map_err(|e| e.message)?;

        let payload = service.build_work_payload(&work_ledger, &attempts, 0, 2_000);
        let first = payload
            .pointer("/ranked/0")
            .ok_or_else(|| "missing ranked/0".to_owned())?;
        assert_eq!(first.get("attempt_count"), Some(&json!(1)));
        assert_eq!(first.get("exhausted"), Some(&json!(false)));
        assert_eq!(first.get("deferral_reason"), Some(&json!(null)));
        Ok(())
    }

    #[test]
    fn machine_pause_state_is_consistent_across_machines_and_snapshot() -> Result<(), String> {
        use super::{CairnError, Request, Value, cairn_error_response};

        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service = test_service(dir.path())?;
        let get = |path: &str| Request {
            method: "GET".to_owned(),
            path: path.to_owned(),
            query: None,
            body: Vec::new(),
            authorization: None,
            if_none_match: None,
        };
        let post = |path: &str, body: Value| Request {
            method: "POST".to_owned(),
            path: path.to_owned(),
            query: None,
            body: body.to_string().into_bytes(),
            authorization: None,
            if_none_match: None,
        };

        // Initially active: /v1/machines omits `pause` (active), while /v1/snapshot
        // exposes explicit `scheduling.pauses.<machine> == "Active"`.
        let m_active = service.route("britton-desktop", &get("/v1/machines"), 1_000);
        assert_eq!(m_active.status, 200);
        let s_active = service.route("britton-desktop", &get("/v1/snapshot"), 1_000);
        assert_eq!(s_active.status, 200);
        assert_eq!(m_active.body.pointer("/machines/0/pause"), None);
        assert_eq!(s_active.body.pointer("/machines/machines/0/pause"), None);
        assert_eq!(
            s_active.body.pointer("/scheduling/pauses/britton-desktop"),
            Some(&json!("Active"))
        );

        // Pause britton-desktop: both /v1/machines and /v1/snapshot report Paused with matching reason.
        let paused = service.route(
            "britton-desktop",
            &post(
                "/v1/machines/britton-desktop/pause",
                json!({ "reason": "kernel upgrade" }),
            ),
            2_000,
        );
        assert_eq!(paused.status, 200, "{}", paused.body);
        let m_paused = service.route("britton-desktop", &get("/v1/machines"), 2_100);
        let s_paused = service.route("britton-desktop", &get("/v1/snapshot"), 2_100);
        assert_eq!(
            m_paused.body.pointer("/machines/0/pause/Paused/reason"),
            Some(&json!("kernel upgrade"))
        );
        assert_eq!(
            m_paused.body.pointer("/machines/0/pause"),
            s_paused.body.pointer("/scheduling/pauses/britton-desktop")
        );
        assert_eq!(
            s_paused.body.pointer("/machines/machines/0/pause"),
            s_paused.body.pointer("/scheduling/pauses/britton-desktop")
        );
        assert_eq!(
            m_paused.body.pointer("/machines/0/draining"),
            Some(&json!(true))
        );

        // Resume britton-desktop: /v1/machines clears `pause`, /v1/snapshot reports "Active".
        let resumed = service.route(
            "britton-desktop",
            &post("/v1/machines/britton-desktop/resume", json!({})),
            3_000,
        );
        assert_eq!(resumed.status, 200, "{}", resumed.body);
        let m_resumed = service.route("britton-desktop", &get("/v1/machines"), 3_100);
        let s_resumed = service.route("britton-desktop", &get("/v1/snapshot"), 3_100);
        assert_eq!(m_resumed.body.pointer("/machines/0/pause"), None);
        assert_eq!(
            s_resumed.body.pointer("/scheduling/pauses/britton-desktop"),
            Some(&json!("Active"))
        );
        assert_eq!(
            m_resumed.body.pointer("/machines/0/draining"),
            Some(&json!(false))
        );

        // Negative: CairnError::Forbidden maps to HTTP 403 JSON with code and error.
        let forbidden = cairn_error_response(CairnError::Forbidden {
            code: "cairn_checkout_readonly",
            message: "checkout is read-only".to_owned(),
        });
        assert_eq!(forbidden.status, 403);
        assert_eq!(
            forbidden.body.get("code"),
            Some(&json!("cairn_checkout_readonly"))
        );
        assert_eq!(
            forbidden.body.get("error"),
            Some(&json!("checkout is read-only"))
        );
        Ok(())
    }
}
