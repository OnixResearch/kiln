//! Pure workflow lifecycle state model, configuration, events, actions, and deterministic identity helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_fleet_core::claims::{FleetAgent, FleetClaimRegistry};
use kiln_fleet_core::finalizers::{FinalizerKey, FinalizerState, TargetOutcome};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::world::SIM_EPOCH_MS;

use super::runner::{compute_workflow_trace_digest_hex, compute_workflow_world_digest_hex};

/// Default repository name used by [`WorkflowSimConfig::default`].
pub const DEFAULT_WORKFLOW_REPO: &str = "OnixResearch/kiln";
/// Allowed merge-train target branch (never `main` or `master`).
pub const ALLOWED_MERGE_TARGET_BRANCH: &str = "dev";
/// Pipeline revision pinned for candidate-set identity hashing.
pub const DEFAULT_PIPELINE_REV: &str = "pipe-factory-v1";
/// Maximum age of a green CI verdict accepted by the merge queue (8 hours).
pub const GREEN_FRESHNESS_WINDOW_MS: u64 = 28_800_000;
/// Default anti-starvation cap on FIFO skips under conflict-aware pre-grouping.
pub const DEFAULT_MAX_FIFO_SKIPS: u32 = 2;
/// Default maximum batch size for speculative merge-train batch testing.
pub const DEFAULT_MAX_BATCH_SIZE: usize = 3;
/// Default maximum active items per tenant for fair admission.
pub const DEFAULT_TENANT_ACTIVE_CAP: usize = 4;
/// Default simulation steps for [`WorkflowSimConfig::default`].
pub const DEFAULT_WORKFLOW_SIM_STEPS: usize = 400;
/// Default virtual clock advance ceiling per step (5 minutes).
pub const DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS: u64 = 300_000;
/// Default seed for [`WorkflowSimConfig::default`].
pub const DEFAULT_WORKFLOW_SIM_SEED: u64 = 0x4B11_0001_CAFE_0001;
/// Allowlisted mechanical lock/manifest paths eligible for deterministic regen.
pub const MECHANICAL_REGEN_ALLOWLIST: [&str; 3] =
    ["Cargo.lock", "flake.lock", "docs/generated-manifest.json"];

pub(super) const SIM_COORDINATOR: &str = "workflow-sim-coordinator";

/// Stage 1 Cairn lifecycle readiness progression.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnGateStage {
    Proposal,
    Design,
    SpecRequirements,
    Tasks,
    ImplementationReady,
}

impl CairnGateStage {
    /// Advance one step through the Cairn planning gates.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Proposal => Some(Self::Design),
            Self::Design => Some(Self::SpecRequirements),
            Self::SpecRequirements => Some(Self::Tasks),
            Self::Tasks => Some(Self::ImplementationReady),
            Self::ImplementationReady => None,
        }
    }
}

/// Bounded execution backend selected in Stage 3 (`Dispatched`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBackend {
    Herdr,
    Slurm,
    Lattice,
}

impl ExecutionBackend {
    /// Deterministic backend catalog.
    pub const ALL: [Self; 3] = [Self::Herdr, Self::Slurm, Self::Lattice];

    /// Backend-specific runtime finalizer key required before reaping.
    #[must_use]
    pub const fn runtime_finalizer_key(self) -> FinalizerKey {
        match self {
            Self::Herdr => FinalizerKey::HerdrPaneClosed,
            Self::Slurm | Self::Lattice => FinalizerKey::GuestStopped,
        }
    }
}

/// Reason a candidate instance was permanently ejected from the workflow.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EjectionReason {
    LogicConflictNeedsRebase,
    BatchCiFailure,
    InteractingPairIsolated,
    ForbiddenMainTarget,
    RetryBudgetExhausted,
}

/// Terminal outcome planned while draining finalizers in Stage 6.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedTerminalOutcome {
    Landed,
    Abandoned,
    Ejected(EjectionReason),
}

impl PlannedTerminalOutcome {
    #[must_use]
    pub(super) const fn to_finalizer_target(self) -> TargetOutcome {
        match self {
            Self::Landed => TargetOutcome::Succeeded,
            Self::Abandoned => TargetOutcome::Cancelled,
            Self::Ejected(_) => TargetOutcome::Failed,
        }
    }

    #[must_use]
    pub(super) const fn into_terminal_phase(self) -> WorkflowPhase {
        match self {
            Self::Landed => WorkflowPhase::Landed,
            Self::Abandoned => WorkflowPhase::Abandoned,
            Self::Ejected(reason) => WorkflowPhase::Ejected { reason },
        }
    }
}

/// Explicit 6-stage Kiln Factory OS workflow lifecycle phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowPhase {
    /// Stage 1: Cairn planning gates up to `ImplementationReady`.
    IntakePlanned { cairn_stage: CairnGateStage },
    /// Stage 2: Admitted by fair-admission check and holding a fenced path claim.
    Admitted,
    /// Stage 3: Bounded execution running on Herdr, Slurm, or Lattice.
    Dispatched { backend: ExecutionBackend },
    /// Stage 4a: Exact-revision CI verification currently executing.
    GateRunning,
    /// Stage 4b: Exact-revision CI passed against `(candidate_sha, target_base_sha)`.
    GatePassed,
    /// Stage 4c: Prior CI gate invalidated by target drift, force-push, dep failure, or expiry.
    GateInvalidated,
    /// Stage 5a: Queued in the `dev`-only merge train with review + fresh green CI.
    MergeQueued,
    /// Stage 5b: Speculative conflict-free batch currently running merge-train CI.
    BatchTesting,
    /// Stage 5c: Batch failed CI and is undergoing binary-split / interacting-pair bisection.
    Bisecting,
    /// Stage 5d: Allowlisted mechanical conflict undergoing deterministic regeneration.
    MechanicalRegen,
    /// Stage 5e: Non-allowlisted logic conflict kickback awaiting author rebase or ejection.
    NeedsRebase,
    /// Stage 6a: Draining required finalizers (claim release, worktree/runtime cleanup, audit).
    Finalizing { target: PlannedTerminalOutcome },
    /// Stage 6b (terminal): Fast-forward CAS landed on target branch and finalized.
    Landed,
    /// Stage 6c (terminal): Cancelled/abandoned by author or operator and finalized.
    Abandoned,
    /// Stage 6d (terminal): Ejected due to conflict, CI failure, or policy violation and finalized.
    Ejected { reason: EjectionReason },
}

impl WorkflowPhase {
    /// Returns `true` iff this phase is immutable and terminal.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Landed | Self::Abandoned | Self::Ejected { .. })
    }

    /// Returns `true` iff this phase belongs to the active merge train (Stage 5).
    #[must_use]
    pub const fn is_in_merge_train(self) -> bool {
        matches!(
            self,
            Self::MergeQueued | Self::BatchTesting | Self::Bisecting | Self::MechanicalRegen
        )
    }

    /// Stage number (`1..=6`) for observability and reporting.
    #[must_use]
    pub const fn stage_number(self) -> u8 {
        match self {
            Self::IntakePlanned { .. } => 1,
            Self::Admitted => 2,
            Self::Dispatched { .. } => 3,
            Self::GateRunning | Self::GatePassed | Self::GateInvalidated => 4,
            Self::MergeQueued
            | Self::BatchTesting
            | Self::Bisecting
            | Self::MechanicalRegen
            | Self::NeedsRebase => 5,
            Self::Finalizing { .. } | Self::Landed | Self::Abandoned | Self::Ejected { .. } => 6,
        }
    }
}

/// Exact-revision CI gate verdict bound to `(candidate_set_id, candidate_sha, target_base_sha)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GateVerdict {
    pub candidate_set_id: String,
    pub candidate_sha: String,
    pub target_base_sha: String,
    pub passed: bool,
    pub verified_at_ms: u64,
}

/// Authoritative CAS fast-forward landing receipt bound to exact revisions and monotonic fence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LandingReceipt {
    pub item_id: String,
    pub batch_id: u64,
    pub target_branch: String,
    pub base_sha: String,
    pub new_head_sha: String,
    pub candidate_sha: String,
    pub candidate_set_id: String,
    pub claim_fence: u64,
    pub landing_fence: u64,
    pub batch_ci_passed: bool,
    pub landed_at_ms: u64,
    pub skipped_barrier_item: Option<String>,
}

/// Immutable terminal snapshot captured the moment an item completes Stage 6.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalSnapshot {
    pub phase: WorkflowPhase,
    pub candidate_sha: String,
    pub candidate_set_id: String,
    pub terminal_at_ms: u64,
}

/// Audit event appended during Stage 6 finalization and critical policy rejections.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowAuditRecord {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub item_id: String,
    pub summary: String,
}

/// Complete state of one tracked workflow candidate item.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowItem {
    pub item_id: String,
    pub tenant: String,
    pub repo: String,
    pub target_branch: String,
    pub scope_path: String,
    pub touched_paths: BTreeSet<String>,
    pub phase: WorkflowPhase,
    pub revision_seq: u64,
    pub candidate_sha: String,
    pub target_base_sha: String,
    pub candidate_set_id: String,
    pub holder: FleetAgent,
    pub claim_id: Option<ContentId>,
    pub claim_fence: Option<u64>,
    pub high_water_fence: u64,
    pub lease_expires_ms: Option<u64>,
    pub active_attempt_id: Option<String>,
    pub backend: Option<ExecutionBackend>,
    pub gate_verdict: Option<GateVerdict>,
    pub reviewed: bool,
    pub reviewed_sha: Option<String>,
    pub enqueued_seq: Option<u64>,
    pub fifo_skips: u32,
    pub regen_count: u32,
    pub logic_conflict_count: u32,
    pub landing_receipt: Option<LandingReceipt>,
    pub finalizer: FinalizerState,
    pub resources_reaped: bool,
    pub terminal_at_ms: Option<u64>,
}

/// Active speculative batch in Stage 5 (`BatchTesting`, `MechanicalRegen`, or `Bisecting`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActiveMergeBatch {
    pub batch_id: u64,
    pub target_branch: String,
    pub expected_base_sha: String,
    pub member_ids: Vec<String>,
    pub member_shas: BTreeMap<String, String>,
    pub ci_passed: bool,
    pub bisecting: bool,
    pub left_half: Vec<String>,
    pub right_half: Vec<String>,
    pub interacting_pair: Option<(String, String)>,
    pub skipped_barrier_item: Option<String>,
}

/// Explicit input events driving the pure workflow lifecycle state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowEvent {
    CreateItem {
        item_id: String,
        tenant: String,
        target_branch: String,
        scope_path: String,
        touched_paths: BTreeSet<String>,
        holder: FleetAgent,
    },
    AdvanceCairnGate {
        item_id: String,
    },
    AdmitAndClaim {
        item_id: String,
        lease_ms: u64,
    },
    DispatchAttempt {
        item_id: String,
        backend: ExecutionBackend,
    },
    RenewLease {
        item_id: String,
        fence: u64,
        lease_ms: u64,
    },
    CompleteAttempt {
        item_id: String,
        trigger_id: String,
    },
    CompleteGate {
        item_id: String,
        passed: bool,
    },
    ApproveReview {
        item_id: String,
    },
    DependencyFailed {
        item_id: String,
    },
    TargetBranchMoved {
        new_head_sha: String,
    },
    PrForcePushSync {
        item_id: String,
        trigger_id: String,
    },
    EnqueueMergeTrain {
        item_id: String,
    },
    FormMergeBatch,
    EvaluateBatch {
        inject_mechanical_conflict: bool,
        inject_logic_conflict: bool,
        inject_ci_failure: bool,
        inject_interacting_pair: bool,
        stale_landing_fence: Option<u64>,
    },
    CompleteMechanicalRegen {
        item_id: String,
    },
    StepBisection,
    RebaseFromKickback {
        item_id: String,
        trigger_id: String,
    },
    AbandonItem {
        item_id: String,
    },
    StepFinalizer {
        item_id: String,
        inject_stall: bool,
        force_clear: bool,
    },
    SetOperatorPause {
        paused: bool,
    },
    SweepLeasesAndFreshness,
}

/// Requested side-effect action returned by the pure transition engine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowAction {
    ValidateCairnPackage {
        item_id: String,
        stage: CairnGateStage,
    },
    AcquireFleetClaim {
        item_id: String,
        scope_path: String,
        fence: u64,
    },
    LaunchBackendAttempt {
        item_id: String,
        attempt_id: String,
        backend: ExecutionBackend,
    },
    CancelBackendAttempt {
        item_id: String,
        attempt_id: String,
        reason: String,
    },
    StartExactRevisionGate {
        item_id: String,
        candidate_set_id: String,
        candidate_sha: String,
        target_base_sha: String,
    },
    RunMechanicalRegen {
        item_id: String,
        allowlisted_path: String,
    },
    RunBatchSpeculativeCi {
        batch_id: u64,
        expected_base_sha: String,
        member_ids: Vec<String>,
    },
    ExecuteCasFastForward {
        batch_id: u64,
        target_branch: String,
        expected_base_sha: String,
        new_head_sha: String,
        landing_fence: u64,
    },
    DrainFinalizerKey {
        item_id: String,
        key: FinalizerKey,
        force_cleared: bool,
    },
    ReapResources {
        item_id: String,
        terminal_phase: WorkflowPhase,
    },
    EmitAuditEvent {
        item_id: String,
        summary: String,
    },
    RejectAction {
        item_id: Option<String>,
        code: String,
    },
}

/// Deterministic trace record captured for every applied event.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowTraceEntry {
    pub step: usize,
    pub now_ms: u64,
    pub event: WorkflowEvent,
    pub actions: Vec<WorkflowAction>,
}

/// Adversarial fault-injection toggles for the workflow lifecycle simulator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowFaultConfig {
    pub lease_expiry: bool,
    pub stale_fence_injection: bool,
    pub target_drift: bool,
    pub pr_force_push_sync: bool,
    pub mechanical_conflict: bool,
    pub logic_conflict: bool,
    pub ci_failure_and_interacting_pair: bool,
    pub replayed_duplicate_trigger: bool,
    pub operator_pause_resume: bool,
    pub finalizer_stall_and_force_clear: bool,
    pub forbidden_main_target_attempt: bool,
}

impl Default for WorkflowFaultConfig {
    fn default() -> Self {
        Self::all()
    }
}

impl WorkflowFaultConfig {
    const fn uniform(enabled: bool) -> Self {
        Self {
            lease_expiry: enabled,
            stale_fence_injection: enabled,
            target_drift: enabled,
            pr_force_push_sync: enabled,
            mechanical_conflict: enabled,
            logic_conflict: enabled,
            ci_failure_and_interacting_pair: enabled,
            replayed_duplicate_trigger: enabled,
            operator_pause_resume: enabled,
            finalizer_stall_and_force_clear: enabled,
            forbidden_main_target_attempt: enabled,
        }
    }

    /// Enable every adversarial fault-injection mode.
    #[must_use]
    pub const fn all() -> Self {
        Self::uniform(true)
    }

    /// Disable every fault-injection mode (nominal happy-path execution only).
    #[must_use]
    pub const fn none() -> Self {
        Self::uniform(false)
    }
}

/// Configuration for [`run_workflow_lifecycle_sim`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSimConfig {
    pub seed: u64,
    pub steps: usize,
    pub repo: String,
    pub initial_time_ms: u64,
    pub max_step_advance_ms: u64,
    pub max_fifo_skips: u32,
    pub max_batch_size: usize,
    pub tenant_active_cap: usize,
    pub faults: WorkflowFaultConfig,
}

impl Default for WorkflowSimConfig {
    fn default() -> Self {
        Self {
            seed: DEFAULT_WORKFLOW_SIM_SEED,
            steps: DEFAULT_WORKFLOW_SIM_STEPS,
            repo: String::from(DEFAULT_WORKFLOW_REPO),
            initial_time_ms: SIM_EPOCH_MS,
            max_step_advance_ms: DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS,
            max_fifo_skips: DEFAULT_MAX_FIFO_SKIPS,
            max_batch_size: DEFAULT_MAX_BATCH_SIZE,
            tenant_active_cap: DEFAULT_TENANT_ACTIVE_CAP,
            faults: WorkflowFaultConfig::all(),
        }
    }
}

/// Counters tracking every reached stage and every exercised fault branch.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowMetrics {
    pub items_created: u64,
    pub cairn_gates_advanced: u64,
    pub items_admitted: u64,
    pub claims_overlap_denied: u64,
    pub attempts_dispatched: u64,
    pub leases_renewed: u64,
    pub lease_expiries: u64,
    pub stale_fences_rejected: u64,
    pub gates_started: u64,
    pub gates_passed: u64,
    pub gates_invalidated: u64,
    pub target_drifts: u64,
    pub pr_force_push_syncs: u64,
    pub replayed_triggers_rejected: u64,
    pub forbidden_main_targets_rejected: u64,
    pub unreviewed_merge_rejected: u64,
    pub stale_green_ci_rejected: u64,
    pub merge_queued: u64,
    pub batches_formed: u64,
    pub starvation_barriers_enforced: u64,
    pub mechanical_conflicts_regenerated: u64,
    pub logic_conflicts_kicked_back: u64,
    pub ci_failures_bisected: u64,
    pub interacting_pairs_isolated: u64,
    pub operator_pauses: u64,
    pub operator_resumes: u64,
    pub finalizers_started: u64,
    pub finalizer_stalls: u64,
    pub finalizer_force_clears: u64,
    pub items_landed: u64,
    pub items_abandoned: u64,
    pub items_ejected: u64,
}

/// Complete deterministic in-memory world state of the Kiln workflow lifecycle.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSimWorld {
    pub seed: u64,
    pub repo: String,
    pub now_ms: u64,
    pub steps_executed: usize,
    pub invariants_checked: u64,
    pub max_fifo_skips: u32,
    pub max_batch_size: usize,
    pub tenant_active_cap: usize,
    pub operator_paused: bool,
    pub target_head_sha: String,
    pub head_history: Vec<(String, String)>,
    pub claims: FleetClaimRegistry,
    pub high_water_claim_fence: u64,
    pub last_landing_fence: u64,
    pub stale_fence_mutations_applied: u64,
    pub items: BTreeMap<String, WorkflowItem>,
    pub merge_queue: Vec<String>,
    pub active_batch: Option<ActiveMergeBatch>,
    pub landings: Vec<LandingReceipt>,
    pub terminal_snapshots: BTreeMap<String, TerminalSnapshot>,
    pub seen_triggers: BTreeSet<String>,
    pub audit_log: Vec<WorkflowAuditRecord>,
    pub trace: Vec<WorkflowTraceEntry>,
    pub next_item_seq: u64,
    pub next_attempt_seq: u64,
    pub next_enqueue_seq: u64,
    pub next_batch_id: u64,
    pub next_audit_seq: u64,
    pub metrics: WorkflowMetrics,
}

impl WorkflowSimWorld {
    /// Construct a fresh deterministic workflow lifecycle world from `config`.
    #[must_use]
    pub fn new(config: &WorkflowSimConfig) -> Self {
        let initial_head = compute_head_sha("genesis", &["init"]);
        Self {
            seed: config.seed,
            repo: config.repo.clone(),
            now_ms: config.initial_time_ms,
            steps_executed: 0,
            invariants_checked: 0,
            max_fifo_skips: config.max_fifo_skips.max(1),
            max_batch_size: config.max_batch_size.max(1),
            tenant_active_cap: config.tenant_active_cap.max(1),
            operator_paused: false,
            target_head_sha: initial_head,
            head_history: Vec::new(),
            claims: FleetClaimRegistry::default(),
            high_water_claim_fence: 0,
            last_landing_fence: 0,
            stale_fence_mutations_applied: 0,
            items: BTreeMap::new(),
            merge_queue: Vec::new(),
            active_batch: None,
            landings: Vec::new(),
            terminal_snapshots: BTreeMap::new(),
            seen_triggers: BTreeSet::new(),
            audit_log: Vec::new(),
            trace: Vec::new(),
            next_item_seq: 1,
            next_attempt_seq: 1,
            next_enqueue_seq: 1,
            next_batch_id: 1,
            next_audit_seq: 1,
            metrics: WorkflowMetrics::default(),
        }
    }

    /// Snapshot the deterministic simulation summary report and BLAKE3 digests.
    #[must_use]
    pub fn report(&self) -> WorkflowSimReport {
        WorkflowSimReport {
            seed: self.seed,
            steps_executed: self.steps_executed,
            invariants_checked: self.invariants_checked,
            trace_events_recorded: self.trace.len(),
            metrics: self.metrics.clone(),
            world_digest_hex: compute_workflow_world_digest_hex(self),
            trace_digest_hex: compute_workflow_trace_digest_hex(&self.trace),
        }
    }
}

/// Deterministic summary emitted when a workflow simulation completes cleanly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSimReport {
    pub seed: u64,
    pub steps_executed: usize,
    pub invariants_checked: u64,
    pub trace_events_recorded: usize,
    pub metrics: WorkflowMetrics,
    pub world_digest_hex: String,
    pub trace_digest_hex: String,
}

/// The 10 global safety & liveness invariants verified after every transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowInvariantKind {
    ExactCandidateBinding,
    NoOverlappingActiveClaims,
    MonotonicFenceAuthority,
    ForbiddenMainTarget,
    ReviewedAndFreshGreenRequired,
    NoUnverifiedLanding,
    NoStarvationPastBarrier,
    TerminalImmutability,
    FinalizerDrainBeforeReap,
    DeterministicReplay,
}

impl fmt::Display for WorkflowInvariantKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::ExactCandidateBinding => "exact_candidate_binding",
            Self::NoOverlappingActiveClaims => "no_overlapping_active_claims",
            Self::MonotonicFenceAuthority => "monotonic_fence_authority",
            Self::ForbiddenMainTarget => "forbidden_main_target",
            Self::ReviewedAndFreshGreenRequired => "reviewed_and_fresh_green_required",
            Self::NoUnverifiedLanding => "no_unverified_landing",
            Self::NoStarvationPastBarrier => "no_starvation_past_barrier",
            Self::TerminalImmutability => "terminal_immutability",
            Self::FinalizerDrainBeforeReap => "finalizer_drain_before_reap",
            Self::DeterministicReplay => "deterministic_replay",
        };
        f.write_str(label)
    }
}

/// Structured safety breach reported by [`check_workflow_invariants`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowInvariantViolation {
    pub seed: u64,
    pub step: usize,
    pub now_ms: u64,
    pub invariant: WorkflowInvariantKind,
    pub detail: String,
}

impl WorkflowInvariantViolation {
    /// Return the canonical [`crate::rng::ReproSeed`] for replaying this failure.
    #[must_use]
    pub const fn repro_seed(&self) -> crate::rng::ReproSeed {
        crate::rng::ReproSeed::new(self.seed)
    }

    /// Return the one-line `REPRO_SEED=0x...` token for this failure.
    #[must_use]
    pub fn replay_token(&self) -> String {
        self.repro_seed().format_replay_token()
    }
}

crate::fixture::impl_invariant_violation_display!(WorkflowInvariantViolation, "workflow invariant");

impl std::error::Error for WorkflowInvariantViolation {}

/// Returns `true` iff `branch` is a forbidden direct merge-train target (`main` or `master`).
#[must_use]
pub fn is_forbidden_merge_target(branch: &str) -> bool {
    let normalized = branch.trim();
    normalized.eq_ignore_ascii_case("main") || normalized.eq_ignore_ascii_case("master")
}

/// Returns `true` iff `path` is allowlisted for deterministic mechanical regeneration.
#[must_use]
pub fn is_mechanical_regen_path(path: &str) -> bool {
    MECHANICAL_REGEN_ALLOWLIST.contains(&path)
}

/// Compute a deterministic 64-hex BLAKE3 candidate revision SHA.
#[must_use]
pub fn compute_candidate_sha(
    repo: &str,
    item_id: &str,
    revision_seq: u64,
    target_base_sha: &str,
    salt: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.workflow.candidate_sha.v1\0");
    hasher.update(repo.as_bytes());
    hasher.update(b"\0");
    hasher.update(item_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(&revision_seq.to_le_bytes());
    hasher.update(target_base_sha.as_bytes());
    hasher.update(b"\0");
    hasher.update(salt.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Compute a deterministic `b3:<hex>` BLAKE3 candidate-set identity.
#[must_use]
pub fn compute_candidate_set_id(
    repo: &str,
    target_branch: &str,
    candidate_sha: &str,
    target_base_sha: &str,
    pipeline_rev: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.workflow.candidate_set.v1\0");
    hasher.update(repo.as_bytes());
    hasher.update(b"\0");
    hasher.update(target_branch.as_bytes());
    hasher.update(b"\0");
    hasher.update(candidate_sha.as_bytes());
    hasher.update(b"\0");
    hasher.update(target_base_sha.as_bytes());
    hasher.update(b"\0");
    hasher.update(pipeline_rev.as_bytes());
    format!("b3:{}", hasher.finalize().to_hex())
}

/// Compute a deterministic 64-hex BLAKE3 target branch head SHA.
#[must_use]
pub fn compute_head_sha(prev_head_sha: &str, member_shas: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.workflow.target_head.v1\0");
    hasher.update(prev_head_sha.as_bytes());
    for sha in member_shas {
        hasher.update(b"\0");
        hasher.update(sha.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}
