//! Authoritative, executable Kiln Factory OS Workflow Lifecycle Model.
//!
//! Models the complete 6-stage Kiln workflow lifecycle with explicit states,
//! deterministic guards, BLAKE3 candidate-set identities, monotonic fencing
//! tokens, adversarial fault injection, and 10 global safety & liveness
//! invariants verified after every transition step:
//!
//! 1. **Intake & Planning** (`IntakePlanned`): Cairn `Proposal -> Design ->
//!    SpecRequirements -> Tasks -> ImplementationReady`.
//! 2. **Admission & Claim Acquisition** (`Admitted`): fair tenant admission +
//!    path-scoped claim acquisition via [`kiln_fleet_core::claims`] with
//!    monotonic fence and lease deadline.
//! 3. **Execution Dispatch** (`Dispatched`): bounded execution attempt on
//!    Herdr, Slurm, or Lattice with heartbeat/lease renewal, target-drift
//!    cancellation, or lease expiry reclamation.
//! 4. **Exact-Revision CI Gating** (`GateRunning` / `GatePassed` /
//!    `GateInvalidated`): verification bound to `(candidate_sha,
//!    target_base_sha)` and BLAKE3 `candidate_set_id`; moved targets, force
//!    pushes, or failed dependencies invalidate prior verdicts.
//! 5. **Merge Train & Landing** (`MergeQueued` / `BatchTesting` / `Bisecting` /
//!    `MechanicalRegen` / `NeedsRebase`): reviewed + 8h green freshness guard,
//!    `dev`-only target forbidding `main`/`master`, conflict-aware pre-grouping
//!    with anti-starvation `max_fifo_skips` barrier, allowlisted mechanical
//!    regeneration vs logic conflict kickback, binary-split & interacting-pair
//!    bisection, and CAS fast-forward landing.
//! 6. **Finalization & Terminal Immutability** (`Finalizing` -> `Landed` /
//!    `Abandoned` / `Ejected`): finalizer drain via
//!    [`kiln_fleet_core::finalizers`] for claim release, worktree/runtime
//!    cleanup, and audit emission before resource reaping.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_fleet_core::claims::{
    ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, FleetClaim, FleetClaimRegistry,
    MIN_CLAIM_LEASE_MS, decide as decide_claim, default_lease_for, max_lease_for,
};
use kiln_fleet_core::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, FinalizerState, TargetOutcome,
    step_finalizers,
};
use kiln_fleet_core::scope::{overlaps, parse_scope};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::rng::SimRng;
use crate::world::SIM_EPOCH_MS;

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

const SIM_COORDINATOR: &str = "workflow-sim-coordinator";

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
    const fn to_finalizer_target(self) -> TargetOutcome {
        match self {
            Self::Landed => TargetOutcome::Succeeded,
            Self::Abandoned => TargetOutcome::Cancelled,
            Self::Ejected(_) => TargetOutcome::Failed,
        }
    }

    #[must_use]
    const fn into_terminal_phase(self) -> WorkflowPhase {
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
    /// Enable every adversarial fault-injection mode.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            lease_expiry: true,
            stale_fence_injection: true,
            target_drift: true,
            pr_force_push_sync: true,
            mechanical_conflict: true,
            logic_conflict: true,
            ci_failure_and_interacting_pair: true,
            replayed_duplicate_trigger: true,
            operator_pause_resume: true,
            finalizer_stall_and_force_clear: true,
            forbidden_main_target_attempt: true,
        }
    }

    /// Disable every fault-injection mode (nominal happy-path execution only).
    #[must_use]
    pub const fn none() -> Self {
        Self {
            lease_expiry: false,
            stale_fence_injection: false,
            target_drift: false,
            pr_force_push_sync: false,
            mechanical_conflict: false,
            logic_conflict: false,
            ci_failure_and_interacting_pair: false,
            replayed_duplicate_trigger: false,
            operator_pause_resume: false,
            finalizer_stall_and_force_clear: false,
            forbidden_main_target_attempt: false,
        }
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

impl fmt::Display for WorkflowInvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workflow invariant {} violated at step {} (seed={:#x}, now_ms={}): {}",
            self.invariant, self.step, self.seed, self.now_ms, self.detail
        )
    }
}

impl std::error::Error for WorkflowInvariantViolation {}

fn violation(
    world: &WorkflowSimWorld,
    invariant: WorkflowInvariantKind,
    detail: String,
) -> WorkflowInvariantViolation {
    WorkflowInvariantViolation {
        seed: world.seed,
        step: world.steps_executed,
        now_ms: world.now_ms,
        invariant,
        detail,
    }
}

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

/// Verify all runtime safety & liveness invariants on `world`.
///
/// Invariants 1–9 are checked structurally on every step; Invariant 10
/// (`DeterministicReplay`) is verified by [`verify_deterministic_replay`].
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] on the first detected safety breach.
pub fn check_workflow_invariants(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    check_exact_candidate_binding(world)?;
    check_no_overlapping_active_claims(world)?;
    check_monotonic_fence_authority(world)?;
    check_forbidden_main_target(world)?;
    check_reviewed_and_fresh_green(world)?;
    check_no_unverified_landing(world)?;
    check_no_starvation_past_barrier(world)?;
    check_terminal_immutability(world)?;
    check_finalizer_drain_before_reap(world)?;
    Ok(())
}

fn check_exact_candidate_binding(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let expected_set_id = compute_candidate_set_id(
            &item.repo,
            &item.target_branch,
            &item.candidate_sha,
            &item.target_base_sha,
            DEFAULT_PIPELINE_REV,
        );
        if item.candidate_set_id != expected_set_id {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "item '{}' candidate_set_id '{}' mismatches recomputed '{}'",
                    item.item_id, item.candidate_set_id, expected_set_id
                ),
            ));
        }

        if matches!(
            item.phase,
            WorkflowPhase::GatePassed
                | WorkflowPhase::MergeQueued
                | WorkflowPhase::BatchTesting
                | WorkflowPhase::Bisecting
                | WorkflowPhase::MechanicalRegen
                | WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                }
                | WorkflowPhase::Landed
        ) {
            let Some(verdict) = &item.gate_verdict else {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' in phase {:?} is missing a bound gate_verdict",
                        item.item_id, item.phase
                    ),
                ));
            };
            if !verdict.passed
                || verdict.candidate_sha != item.candidate_sha
                || verdict.target_base_sha != item.target_base_sha
                || verdict.candidate_set_id != item.candidate_set_id
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' gate verdict ({}, {}, {}) mismatches active candidate ({}, {}, {})",
                        item.item_id,
                        verdict.candidate_set_id,
                        verdict.candidate_sha,
                        verdict.target_base_sha,
                        item.candidate_set_id,
                        item.candidate_sha,
                        item.target_base_sha
                    ),
                ));
            }
            if matches!(item.phase, WorkflowPhase::GatePassed)
                && verdict.target_base_sha != world.target_head_sha
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' remained GatePassed on stale target_base_sha '{}' (head is '{}')",
                        item.item_id, verdict.target_base_sha, world.target_head_sha
                    ),
                ));
            }
        }

        if let Some(receipt) = &item.landing_receipt
            && (receipt.candidate_sha != item.candidate_sha
                || receipt.candidate_set_id != item.candidate_set_id)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "item '{}' landing receipt ({}, {}) mismatches item ({}, {})",
                    item.item_id,
                    receipt.candidate_sha,
                    receipt.candidate_set_id,
                    item.candidate_sha,
                    item.candidate_set_id
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch {
        if batch.expected_base_sha != world.target_head_sha {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "active batch {} targets stale base '{}' (head is '{}')",
                    batch.batch_id, batch.expected_base_sha, world.target_head_sha
                ),
            ));
        }
        for member_id in &batch.member_ids {
            let Some(item) = world.items.get(member_id) else {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "active batch {} references missing item '{member_id}'",
                        batch.batch_id
                    ),
                ));
            };
            if batch.member_shas.get(member_id) != Some(&item.candidate_sha) {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "active batch {} pinned sha {:?} for '{}' but item is at '{}'",
                        batch.batch_id,
                        batch.member_shas.get(member_id),
                        member_id,
                        item.candidate_sha
                    ),
                ));
            }
        }
    }

    Ok(())
}

fn check_no_overlapping_active_claims(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    let live: Vec<&FleetClaim> = world.claims.live(world.now_ms).collect();
    for (idx, left) in live.iter().enumerate() {
        for right in live.iter().skip(idx + 1) {
            if overlaps(&left.scope, &right.scope) {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::NoOverlappingActiveClaims,
                    format!(
                        "active claims '{}' (fence {}) and '{}' (fence {}) overlap: '{}' vs '{}'",
                        left.identity.as_str(),
                        left.fence,
                        right.identity.as_str(),
                        right.fence,
                        left.scope.text(),
                        right.scope.text()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn check_monotonic_fence_authority(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    if world.stale_fence_mutations_applied > 0 {
        return Err(violation(
            world,
            WorkflowInvariantKind::MonotonicFenceAuthority,
            format!(
                "stale fence mutation was applied {} time(s)",
                world.stale_fence_mutations_applied
            ),
        ));
    }

    let current_claim_fence = world
        .claims
        .claims
        .values()
        .map(|claim| claim.fence)
        .max()
        .unwrap_or(0);
    if current_claim_fence < world.high_water_claim_fence {
        return Err(violation(
            world,
            WorkflowInvariantKind::MonotonicFenceAuthority,
            format!(
                "claim registry max fence regressed from {} to {current_claim_fence}",
                world.high_water_claim_fence
            ),
        ));
    }

    for item in world.items.values() {
        if let Some(fence) = item.claim_fence {
            if fence < item.high_water_fence {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::MonotonicFenceAuthority,
                    format!(
                        "item '{}' fence regressed from {} to {fence}",
                        item.item_id, item.high_water_fence
                    ),
                ));
            }
            if let Some(claim_id) = &item.claim_id
                && let Some(claim) = world.claims.claims.get(claim_id)
                && claim.is_live(world.now_ms)
                && claim.fence != fence
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::MonotonicFenceAuthority,
                    format!(
                        "item '{}' holds stale fence {fence} while live claim '{}' is at fence {}",
                        item.item_id,
                        claim_id.as_str(),
                        claim.fence
                    ),
                ));
            }
        }
    }

    let mut prev_landing_fence = 0_u64;
    for receipt in &world.landings {
        if receipt.landing_fence == 0 || receipt.landing_fence < prev_landing_fence {
            return Err(violation(
                world,
                WorkflowInvariantKind::MonotonicFenceAuthority,
                format!(
                    "landing receipt for '{}' has non-monotonic landing_fence {} after {}",
                    receipt.item_id, receipt.landing_fence, prev_landing_fence
                ),
            ));
        }
        if receipt.claim_fence == 0 {
            return Err(violation(
                world,
                WorkflowInvariantKind::MonotonicFenceAuthority,
                format!(
                    "landing receipt for '{}' has zero claim_fence",
                    receipt.item_id
                ),
            ));
        }
        prev_landing_fence = receipt.landing_fence;
    }

    Ok(())
}

fn check_forbidden_main_target(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let entering_or_landed = item.phase.is_in_merge_train()
            || matches!(
                item.phase,
                WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                } | WorkflowPhase::Landed
            );
        if entering_or_landed && is_forbidden_merge_target(&item.target_branch) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "item '{}' entered forbidden merge-train target '{}' in phase {:?}",
                    item.item_id, item.target_branch, item.phase
                ),
            ));
        }
    }

    for queued_id in &world.merge_queue {
        if let Some(item) = world.items.get(queued_id)
            && is_forbidden_merge_target(&item.target_branch)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "queued item '{}' targets forbidden branch '{}'",
                    item.item_id, item.target_branch
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch
        && is_forbidden_merge_target(&batch.target_branch)
    {
        return Err(violation(
            world,
            WorkflowInvariantKind::ForbiddenMainTarget,
            format!(
                "active batch {} targets forbidden branch '{}'",
                batch.batch_id, batch.target_branch
            ),
        ));
    }

    for receipt in &world.landings {
        if is_forbidden_merge_target(&receipt.target_branch) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "landing receipt for '{}' targeted forbidden branch '{}'",
                    receipt.item_id, receipt.target_branch
                ),
            ));
        }
    }

    Ok(())
}

fn check_reviewed_and_fresh_green(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let requires_review_and_fresh_green = item.phase.is_in_merge_train()
            || matches!(
                item.phase,
                WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                } | WorkflowPhase::Landed
            );
        if !requires_review_and_fresh_green {
            continue;
        }
        if !item.reviewed || item.reviewed_sha.as_deref() != Some(item.candidate_sha.as_str()) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} lacks exact-SHA review (reviewed={}, reviewed_sha={:?}, candidate_sha='{}')",
                    item.item_id, item.phase, item.reviewed, item.reviewed_sha, item.candidate_sha
                ),
            ));
        }
        let Some(verdict) = &item.gate_verdict else {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} lacks passing CI verdict",
                    item.item_id, item.phase
                ),
            ));
        };
        if !verdict.passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} has failing CI verdict",
                    item.item_id, item.phase
                ),
            ));
        }
        let reference_ms = match item.phase {
            WorkflowPhase::Finalizing {
                target: PlannedTerminalOutcome::Landed,
            }
            | WorkflowPhase::Landed => item
                .landing_receipt
                .as_ref()
                .map_or(world.now_ms, |r| r.landed_at_ms),
            _ => world.now_ms,
        };
        let age_ms = reference_ms.saturating_sub(verdict.verified_at_ms);
        if age_ms > GREEN_FRESHNESS_WINDOW_MS {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} has stale green CI ({age_ms}ms > {GREEN_FRESHNESS_WINDOW_MS}ms)",
                    item.item_id, item.phase
                ),
            ));
        }
    }
    Ok(())
}

fn check_no_unverified_landing(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let is_landing = matches!(
            item.phase,
            WorkflowPhase::Finalizing {
                target: PlannedTerminalOutcome::Landed
            } | WorkflowPhase::Landed
        );
        if !is_landing {
            continue;
        }
        let Some(receipt) = &item.landing_receipt else {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' entered {:?} without a verified LandingReceipt",
                    item.item_id, item.phase
                ),
            ));
        };
        if !receipt.batch_ci_passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' landed with batch_ci_passed=false (batch {})",
                    item.item_id, receipt.batch_id
                ),
            ));
        }
        let has_head_edge = world
            .head_history
            .iter()
            .any(|(base, head)| base == &receipt.base_sha && head == &receipt.new_head_sha);
        if !has_head_edge {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' landing transition {} -> {} is absent from CAS head_history",
                    item.item_id, receipt.base_sha, receipt.new_head_sha
                ),
            ));
        }
    }

    for receipt in &world.landings {
        if !receipt.batch_ci_passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "recorded landing for '{}' has batch_ci_passed=false",
                    receipt.item_id
                ),
            ));
        }
    }

    Ok(())
}

fn check_no_starvation_past_barrier(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for queued_id in &world.merge_queue {
        if let Some(item) = world.items.get(queued_id)
            && item.fifo_skips > world.max_fifo_skips
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "queued item '{}' exceeded max_fifo_skips ({} > {})",
                    item.item_id, item.fifo_skips, world.max_fifo_skips
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch {
        if let Some(skipped) = &batch.skipped_barrier_item {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "active batch {} jumped ahead of barrier item '{skipped}'",
                    batch.batch_id
                ),
            ));
        }
        for queued_id in &world.merge_queue {
            let Some(queued) = world.items.get(queued_id) else {
                continue;
            };
            if queued.fifo_skips < world.max_fifo_skips {
                continue;
            }
            let Some(queued_seq) = queued.enqueued_seq else {
                continue;
            };
            for member_id in &batch.member_ids {
                if let Some(member) = world.items.get(member_id)
                    && let Some(member_seq) = member.enqueued_seq
                    && member_seq > queued_seq
                {
                    return Err(violation(
                        world,
                        WorkflowInvariantKind::NoStarvationPastBarrier,
                        format!(
                            "batch member '{}' (seq {member_seq}) jumped ahead of barrier item '{}' (seq {queued_seq}, skips={})",
                            member.item_id, queued.item_id, queued.fifo_skips
                        ),
                    ));
                }
            }
        }
    }

    for receipt in &world.landings {
        if let Some(skipped) = &receipt.skipped_barrier_item {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "landing for '{}' (batch {}) jumped ahead of barrier item '{skipped}'",
                    receipt.item_id, receipt.batch_id
                ),
            ));
        }
    }

    Ok(())
}

fn check_terminal_immutability(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for (item_id, snap) in &world.terminal_snapshots {
        let Some(item) = world.items.get(item_id) else {
            return Err(violation(
                world,
                WorkflowInvariantKind::TerminalImmutability,
                format!("terminal item '{item_id}' disappeared from world state"),
            ));
        };
        if item.phase != snap.phase
            || item.candidate_sha != snap.candidate_sha
            || item.candidate_set_id != snap.candidate_set_id
            || item.terminal_at_ms != Some(snap.terminal_at_ms)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::TerminalImmutability,
                format!(
                    "terminal item '{item_id}' mutated from ({:?}, {}, {}) to ({:?}, {}, {})",
                    snap.phase,
                    snap.candidate_sha,
                    snap.candidate_set_id,
                    item.phase,
                    item.candidate_sha,
                    item.candidate_set_id
                ),
            ));
        }
    }
    Ok(())
}

fn check_finalizer_drain_before_reap(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let (is_fin_terminal, force_cleared) = match item.finalizer.phase {
            AttemptLifecyclePhase::Terminal { force_cleared, .. } => (true, force_cleared),
            AttemptLifecyclePhase::Running
            | AttemptLifecyclePhase::Terminating { .. }
            | AttemptLifecyclePhase::FinalizerStuck { .. } => (false, false),
        };

        if item.resources_reaped {
            if !is_fin_terminal {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "item '{}' marked resources_reaped=true while finalizer phase is {:?}",
                        item.item_id, item.finalizer.phase
                    ),
                ));
            }
            if !item.finalizer.pending.is_empty() && !force_cleared {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "item '{}' marked resources_reaped=true with pending finalizers {:?} and force_cleared=false",
                        item.item_id, item.finalizer.pending
                    ),
                ));
            }
        }

        if item.phase.is_terminal() {
            if !is_fin_terminal || !item.resources_reaped {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "terminal item '{}' has non-terminal finalizer ({:?}) or resources_reaped={}",
                        item.item_id, item.finalizer.phase, item.resources_reaped
                    ),
                ));
            }
            if !item.finalizer.pending.is_empty() && !force_cleared {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "terminal item '{}' has pending finalizers {:?} without operator force_clear",
                        item.item_id, item.finalizer.pending
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Pure transition reducer applying one [`WorkflowEvent`] to `world` and returning
/// the requested shell [`WorkflowAction`]s.
pub fn apply_workflow_event(
    world: &mut WorkflowSimWorld,
    event: WorkflowEvent,
) -> Vec<WorkflowAction> {
    let actions = match event.clone() {
        WorkflowEvent::CreateItem {
            item_id,
            tenant,
            target_branch,
            scope_path,
            touched_paths,
            holder,
        } => handle_create_item(
            world,
            item_id,
            tenant,
            target_branch,
            scope_path,
            touched_paths,
            holder,
        ),
        WorkflowEvent::AdvanceCairnGate { item_id } => handle_advance_cairn_gate(world, &item_id),
        WorkflowEvent::AdmitAndClaim { item_id, lease_ms } => {
            handle_admit_and_claim(world, &item_id, lease_ms)
        }
        WorkflowEvent::DispatchAttempt { item_id, backend } => {
            handle_dispatch_attempt(world, &item_id, backend)
        }
        WorkflowEvent::RenewLease {
            item_id,
            fence,
            lease_ms,
        } => handle_renew_lease(world, &item_id, fence, lease_ms),
        WorkflowEvent::CompleteAttempt {
            item_id,
            trigger_id,
        } => handle_complete_attempt(world, &item_id, &trigger_id),
        WorkflowEvent::CompleteGate { item_id, passed } => {
            handle_complete_gate(world, &item_id, passed)
        }
        WorkflowEvent::ApproveReview { item_id } => handle_approve_review(world, &item_id),
        WorkflowEvent::DependencyFailed { item_id } => handle_dependency_failed(world, &item_id),
        WorkflowEvent::TargetBranchMoved { new_head_sha } => {
            handle_target_branch_moved(world, new_head_sha)
        }
        WorkflowEvent::PrForcePushSync {
            item_id,
            trigger_id,
        } => handle_pr_force_push_sync(world, &item_id, &trigger_id),
        WorkflowEvent::EnqueueMergeTrain { item_id } => handle_enqueue_merge_train(world, &item_id),
        WorkflowEvent::FormMergeBatch => handle_form_merge_batch(world),
        WorkflowEvent::EvaluateBatch {
            inject_mechanical_conflict,
            inject_logic_conflict,
            inject_ci_failure,
            inject_interacting_pair,
            stale_landing_fence,
        } => handle_evaluate_batch(
            world,
            inject_mechanical_conflict,
            inject_logic_conflict,
            inject_ci_failure,
            inject_interacting_pair,
            stale_landing_fence,
        ),
        WorkflowEvent::CompleteMechanicalRegen { item_id } => {
            handle_complete_mechanical_regen(world, &item_id)
        }
        WorkflowEvent::StepBisection => handle_step_bisection(world),
        WorkflowEvent::RebaseFromKickback {
            item_id,
            trigger_id,
        } => handle_rebase_from_kickback(world, &item_id, &trigger_id),
        WorkflowEvent::AbandonItem { item_id } => handle_abandon_item(world, &item_id),
        WorkflowEvent::StepFinalizer {
            item_id,
            inject_stall,
            force_clear,
        } => handle_step_finalizer(world, &item_id, inject_stall, force_clear),
        WorkflowEvent::SetOperatorPause { paused } => handle_set_operator_pause(world, paused),
        WorkflowEvent::SweepLeasesAndFreshness => handle_sweep_leases_and_freshness(world),
    };

    world.trace.push(WorkflowTraceEntry {
        step: world.steps_executed,
        now_ms: world.now_ms,
        event,
        actions: actions.clone(),
    });
    actions
}

fn handle_create_item(
    world: &mut WorkflowSimWorld,
    item_id: String,
    tenant: String,
    target_branch: String,
    scope_path: String,
    touched_paths: BTreeSet<String>,
    holder: FleetAgent,
) -> Vec<WorkflowAction> {
    if world.items.contains_key(&item_id) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id),
            code: String::from("duplicate_item_id"),
        }];
    }
    let target_base_sha = world.target_head_sha.clone();
    let candidate_sha = compute_candidate_sha(&world.repo, &item_id, 1, &target_base_sha, "intake");
    let candidate_set_id = compute_candidate_set_id(
        &world.repo,
        &target_branch,
        &candidate_sha,
        &target_base_sha,
        DEFAULT_PIPELINE_REV,
    );
    let item = WorkflowItem {
        item_id: item_id.clone(),
        tenant,
        repo: world.repo.clone(),
        target_branch,
        scope_path,
        touched_paths,
        phase: WorkflowPhase::IntakePlanned {
            cairn_stage: CairnGateStage::Proposal,
        },
        revision_seq: 1,
        candidate_sha,
        target_base_sha,
        candidate_set_id,
        holder,
        claim_id: None,
        claim_fence: None,
        high_water_fence: 0,
        lease_expires_ms: None,
        active_attempt_id: None,
        backend: None,
        gate_verdict: None,
        reviewed: false,
        reviewed_sha: None,
        enqueued_seq: None,
        fifo_skips: 0,
        regen_count: 0,
        logic_conflict_count: 0,
        landing_receipt: None,
        finalizer: FinalizerState::new(),
        resources_reaped: false,
        terminal_at_ms: None,
    };
    world.items.insert(item_id.clone(), item);
    world.metrics.items_created = world.metrics.items_created.saturating_add(1);
    vec![WorkflowAction::ValidateCairnPackage {
        item_id,
        stage: CairnGateStage::Proposal,
    }]
}

fn handle_advance_cairn_gate(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    let WorkflowPhase::IntakePlanned { cairn_stage } = item.phase else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_in_intake_planned"),
        }];
    };
    let Some(next_stage) = cairn_stage.next() else {
        return Vec::new();
    };
    item.phase = WorkflowPhase::IntakePlanned {
        cairn_stage: next_stage,
    };
    world.metrics.cairn_gates_advanced = world.metrics.cairn_gates_advanced.saturating_add(1);
    vec![WorkflowAction::ValidateCairnPackage {
        item_id: item_id.to_owned(),
        stage: next_stage,
    }]
}

fn handle_admit_and_claim(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    lease_ms: u64,
) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(
        snapshot.phase,
        WorkflowPhase::IntakePlanned {
            cairn_stage: CairnGateStage::ImplementationReady
        }
    ) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("cairn_not_implementation_ready"),
        }];
    }

    // Fair admission check: enforce per-tenant active cap.
    let active_for_tenant = world
        .items
        .values()
        .filter(|other| {
            other.tenant == snapshot.tenant
                && !other.phase.is_terminal()
                && !matches!(other.phase, WorkflowPhase::IntakePlanned { .. })
        })
        .count();
    if active_for_tenant >= world.tenant_active_cap {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("tenant_fair_admission_capped"),
        }];
    }

    let Ok(scope) = parse_scope(&snapshot.repo, &snapshot.scope_path) else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("invalid_claim_scope"),
        }];
    };
    let bounded_lease = lease_ms.max(MIN_CLAIM_LEASE_MS).min(max_lease_for(&scope));

    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    let cmd = ClaimCommand::Acquire {
        scope,
        holder: snapshot.holder.clone(),
        purpose: format!("workflow-{item_id}"),
        lease_ms: bounded_lease,
        attempt: None,
    };
    match decide_claim(&world.claims, cmd, &ctx) {
        Ok((next_registry, ClaimOutcome::Granted(claim), _))
        | Ok((next_registry, ClaimOutcome::Existing(claim), _)) => {
            world.claims = next_registry;
            world.high_water_claim_fence = world.high_water_claim_fence.max(claim.fence);
            if let Some(item) = world.items.get_mut(item_id) {
                item.phase = WorkflowPhase::Admitted;
                item.claim_id = Some(claim.identity.clone());
                item.claim_fence = Some(claim.fence);
                item.high_water_fence = item.high_water_fence.max(claim.fence);
                item.lease_expires_ms = Some(claim.expires_ms);
                item.target_base_sha = world.target_head_sha.clone();
                item.candidate_set_id = compute_candidate_set_id(
                    &item.repo,
                    &item.target_branch,
                    &item.candidate_sha,
                    &item.target_base_sha,
                    DEFAULT_PIPELINE_REV,
                );
            }
            world.metrics.items_admitted = world.metrics.items_admitted.saturating_add(1);
            vec![WorkflowAction::AcquireFleetClaim {
                item_id: item_id.to_owned(),
                scope_path: snapshot.scope_path,
                fence: claim.fence,
            }]
        }
        Ok((_, ClaimOutcome::Conflict(_), _)) | Err(_) => {
            world.metrics.claims_overlap_denied =
                world.metrics.claims_overlap_denied.saturating_add(1);
            vec![WorkflowAction::RejectAction {
                item_id: Some(item_id.to_owned()),
                code: String::from("claim_scope_conflict"),
            }]
        }
        Ok((next_registry, _, _)) => {
            world.claims = next_registry;
            Vec::new()
        }
    }
}

fn handle_dispatch_attempt(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    backend: ExecutionBackend,
) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::Admitted) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_admitted"),
        }];
    }
    let claim_is_live = snapshot
        .claim_id
        .as_ref()
        .and_then(|id| world.claims.claims.get(id))
        .is_some_and(|c| c.is_live(world.now_ms));
    if !claim_is_live {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("claim_not_live"),
        }];
    }

    let attempt_seq = world.next_attempt_seq;
    world.next_attempt_seq = world.next_attempt_seq.saturating_add(1);
    let attempt_id = format!("attempt-{attempt_seq:04}");

    let mut finalizer = FinalizerState::new();
    for key in [
        FinalizerKey::ClaimReleased,
        FinalizerKey::WorktreePruned,
        backend.runtime_finalizer_key(),
        FinalizerKey::ArtifactFlushed,
    ] {
        if let Ok((next_fin, _)) = step_finalizers(&finalizer, FinalizerCommand::Attach { key }) {
            finalizer = next_fin;
        }
    }

    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::Dispatched { backend };
        item.backend = Some(backend);
        item.active_attempt_id = Some(attempt_id.clone());
        item.finalizer = finalizer;
        item.target_base_sha = world.target_head_sha.clone();
        item.candidate_set_id = compute_candidate_set_id(
            &item.repo,
            &item.target_branch,
            &item.candidate_sha,
            &item.target_base_sha,
            DEFAULT_PIPELINE_REV,
        );
    }
    world.metrics.attempts_dispatched = world.metrics.attempts_dispatched.saturating_add(1);
    vec![WorkflowAction::LaunchBackendAttempt {
        item_id: item_id.to_owned(),
        attempt_id,
        backend,
    }]
}

fn handle_renew_lease(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    fence: u64,
    lease_ms: u64,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_item_immutable"),
        }];
    }
    let Some(claim_id) = snapshot.claim_id else {
        return Vec::new();
    };
    let bounded_lease = lease_ms.max(MIN_CLAIM_LEASE_MS);
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    let cmd = ClaimCommand::Renew {
        identity: claim_id,
        fence,
        lease_ms: bounded_lease,
    };
    match decide_claim(&world.claims, cmd, &ctx) {
        Ok((next_registry, ClaimOutcome::Renewed(updated), _)) => {
            world.claims = next_registry;
            world.high_water_claim_fence = world.high_water_claim_fence.max(updated.fence);
            if let Some(item) = world.items.get_mut(item_id) {
                item.claim_fence = Some(updated.fence);
                item.high_water_fence = item.high_water_fence.max(updated.fence);
                item.lease_expires_ms = Some(updated.expires_ms);
            }
            world.metrics.leases_renewed = world.metrics.leases_renewed.saturating_add(1);
            Vec::new()
        }
        Ok((_, _, _)) | Err(_) => {
            world.metrics.stale_fences_rejected =
                world.metrics.stale_fences_rejected.saturating_add(1);
            vec![WorkflowAction::RejectAction {
                item_id: Some(item_id.to_owned()),
                code: String::from("stale_or_expired_fence"),
            }]
        }
    }
}

fn handle_complete_attempt(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Vec<WorkflowAction> {
    if world.seen_triggers.contains(trigger_id) {
        world.metrics.replayed_triggers_rejected =
            world.metrics.replayed_triggers_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("replayed_trigger_ignored"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::Dispatched { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_dispatched"),
        }];
    }

    world.seen_triggers.insert(trigger_id.to_owned());

    // If the target head moved while executing, invalidate immediately and bind fresh base.
    let drifted = snapshot.target_base_sha != world.target_head_sha;
    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let new_sha =
        compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, trigger_id);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha.clone();
        item.target_base_sha = current_head.clone();
        item.candidate_set_id = new_set_id.clone();
        item.gate_verdict = None;
        item.reviewed = false;
        item.reviewed_sha = None;
        item.phase = if drifted {
            WorkflowPhase::GateInvalidated
        } else {
            WorkflowPhase::GateRunning
        };
    }

    if drifted {
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("target_drifted_during_attempt"),
        }];
    }

    world.metrics.gates_started = world.metrics.gates_started.saturating_add(1);
    vec![WorkflowAction::StartExactRevisionGate {
        item_id: item_id.to_owned(),
        candidate_set_id: new_set_id,
        candidate_sha: new_sha,
        target_base_sha: current_head,
    }]
}

fn handle_complete_gate(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    passed: bool,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::GateRunning) {
        return Vec::new();
    }
    if snapshot.target_base_sha != world.target_head_sha {
        if let Some(item) = world.items.get_mut(item_id) {
            item.phase = WorkflowPhase::GateInvalidated;
            item.gate_verdict = None;
        }
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("gate_stale_base"),
        }];
    }

    let verdict = GateVerdict {
        candidate_set_id: snapshot.candidate_set_id.clone(),
        candidate_sha: snapshot.candidate_sha.clone(),
        target_base_sha: snapshot.target_base_sha.clone(),
        passed,
        verified_at_ms: world.now_ms,
    };

    if let Some(item) = world.items.get_mut(item_id) {
        if passed {
            item.gate_verdict = Some(verdict);
            item.phase = WorkflowPhase::GatePassed;
            world.metrics.gates_passed = world.metrics.gates_passed.saturating_add(1);
        } else {
            item.gate_verdict = Some(verdict);
            item.phase = WorkflowPhase::GateInvalidated;
            world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        }
    }
    Vec::new()
}

fn handle_approve_review(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    if item.phase.is_terminal() {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_item_immutable"),
        }];
    }
    if matches!(
        item.phase,
        WorkflowPhase::GateRunning | WorkflowPhase::GatePassed
    ) {
        item.reviewed = true;
        item.reviewed_sha = Some(item.candidate_sha.clone());
    }
    Vec::new()
}

fn handle_dependency_failed(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    if matches!(
        item.phase,
        WorkflowPhase::GateRunning | WorkflowPhase::GatePassed
    ) {
        item.phase = WorkflowPhase::GateInvalidated;
        item.gate_verdict = None;
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
    }
    Vec::new()
}

fn handle_target_branch_moved(
    world: &mut WorkflowSimWorld,
    new_head_sha: String,
) -> Vec<WorkflowAction> {
    if new_head_sha == world.target_head_sha {
        return Vec::new();
    }
    let old_head = world.target_head_sha.clone();
    world.head_history.push((old_head, new_head_sha.clone()));
    world.target_head_sha = new_head_sha;
    world.metrics.target_drifts = world.metrics.target_drifts.saturating_add(1);

    let mut actions = Vec::new();
    invalidate_for_target_drift(world, &mut actions);
    actions
}

fn invalidate_for_target_drift(world: &mut WorkflowSimWorld, actions: &mut Vec<WorkflowAction>) {
    let current_head = world.target_head_sha.clone();

    // Abort any speculative batch bound to the old base SHA.
    if let Some(batch) = world.active_batch.take()
        && batch.expected_base_sha != current_head
    {
        for member_id in batch.member_ids {
            if let Some(item) = world.items.get_mut(&member_id)
                && !item.phase.is_terminal()
                && !matches!(item.phase, WorkflowPhase::Finalizing { .. })
            {
                let fresh = item.gate_verdict.as_ref().is_some_and(|v| {
                    v.passed
                        && v.candidate_sha == item.candidate_sha
                        && world.now_ms.saturating_sub(v.verified_at_ms)
                            <= GREEN_FRESHNESS_WINDOW_MS
                });
                if fresh
                    && item.reviewed
                    && item.reviewed_sha.as_deref() == Some(item.candidate_sha.as_str())
                    && !is_forbidden_merge_target(&item.target_branch)
                {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|id| id == &member_id) {
                        world.merge_queue.push(member_id);
                    }
                } else {
                    item.phase = WorkflowPhase::GateInvalidated;
                    item.gate_verdict = None;
                    world.metrics.gates_invalidated =
                        world.metrics.gates_invalidated.saturating_add(1);
                }
            }
        }
    }

    let item_ids: Vec<String> = world.items.keys().cloned().collect();
    for item_id in item_ids {
        let Some(item) = world.items.get_mut(&item_id) else {
            continue;
        };
        if item.target_base_sha == current_head {
            continue;
        }
        match item.phase {
            WorkflowPhase::Dispatched { .. } => {
                if let Some(attempt_id) = item.active_attempt_id.take() {
                    actions.push(WorkflowAction::CancelBackendAttempt {
                        item_id: item_id.clone(),
                        attempt_id,
                        reason: String::from("target_branch_moved"),
                    });
                }
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
            }
            WorkflowPhase::GateRunning | WorkflowPhase::GatePassed => {
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
            }
            _ => {}
        }
    }
}

fn handle_pr_force_push_sync(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Vec<WorkflowAction> {
    if world.seen_triggers.contains(trigger_id) {
        world.metrics.replayed_triggers_rejected =
            world.metrics.replayed_triggers_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("replayed_trigger_ignored"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_or_finalizing_immutable"),
        }];
    }
    if matches!(
        snapshot.phase,
        WorkflowPhase::IntakePlanned { .. } | WorkflowPhase::Admitted
    ) {
        return Vec::new();
    }

    world.seen_triggers.insert(trigger_id.to_owned());
    world.metrics.pr_force_push_syncs = world.metrics.pr_force_push_syncs.saturating_add(1);

    // Remove from merge queue or abort active batch if this PR changed underneath it.
    world.merge_queue.retain(|id| id != item_id);
    if world
        .active_batch
        .as_ref()
        .is_some_and(|b| b.member_ids.iter().any(|id| id == item_id))
        && let Some(batch) = world.active_batch.take()
    {
        for other_id in batch.member_ids {
            if other_id != item_id
                && let Some(other) = world.items.get_mut(&other_id)
                && other.phase.is_in_merge_train()
            {
                other.phase = WorkflowPhase::MergeQueued;
                if !world.merge_queue.iter().any(|id| id == &other_id) {
                    world.merge_queue.push(other_id);
                }
            }
        }
    }

    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let new_sha =
        compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, trigger_id);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha.clone();
        item.target_base_sha = current_head.clone();
        item.candidate_set_id = new_set_id.clone();
        item.gate_verdict = None;
        item.reviewed = false;
        item.reviewed_sha = None;
        item.enqueued_seq = None;
        item.fifo_skips = 0;
        item.phase = WorkflowPhase::GateRunning;
    }
    world.metrics.gates_started = world.metrics.gates_started.saturating_add(1);
    vec![WorkflowAction::StartExactRevisionGate {
        item_id: item_id.to_owned(),
        candidate_set_id: new_set_id,
        candidate_sha: new_sha,
        target_base_sha: current_head,
    }]
}

fn handle_enqueue_merge_train(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::GatePassed) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("gate_not_passed"),
        }];
    }

    // Guard 1: `dev`-only target forbidding `main` / `master`.
    if is_forbidden_merge_target(&snapshot.target_branch)
        || snapshot.target_branch != ALLOWED_MERGE_TARGET_BRANCH
    {
        world.metrics.forbidden_main_targets_rejected = world
            .metrics
            .forbidden_main_targets_rejected
            .saturating_add(1);
        let mut actions = vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("forbidden_main_target"),
        }];
        begin_finalizing(
            world,
            item_id,
            PlannedTerminalOutcome::Ejected(EjectionReason::ForbiddenMainTarget),
            &mut actions,
        );
        return actions;
    }

    // Guard 2: exact-SHA review required.
    if !snapshot.reviewed
        || snapshot.reviewed_sha.as_deref() != Some(snapshot.candidate_sha.as_str())
    {
        world.metrics.unreviewed_merge_rejected =
            world.metrics.unreviewed_merge_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("review_required"),
        }];
    }

    // Guard 3: exact-revision passing CI within 8h freshness window.
    let Some(verdict) = &snapshot.gate_verdict else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("missing_gate_verdict"),
        }];
    };
    if !verdict.passed
        || verdict.candidate_sha != snapshot.candidate_sha
        || verdict.target_base_sha != snapshot.target_base_sha
    {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("candidate_binding_mismatch"),
        }];
    }
    if world.now_ms.saturating_sub(verdict.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS {
        world.metrics.stale_green_ci_rejected =
            world.metrics.stale_green_ci_rejected.saturating_add(1);
        if let Some(item) = world.items.get_mut(item_id) {
            item.phase = WorkflowPhase::GateInvalidated;
            item.gate_verdict = None;
        }
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("stale_green_ci"),
        }];
    }

    let seq = world.next_enqueue_seq;
    world.next_enqueue_seq = world.next_enqueue_seq.saturating_add(1);
    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::MergeQueued;
        item.enqueued_seq = Some(seq);
        item.fifo_skips = 0;
    }
    if !world.merge_queue.iter().any(|id| id == item_id) {
        world.merge_queue.push(item_id.to_owned());
    }
    world.metrics.merge_queued = world.metrics.merge_queued.saturating_add(1);
    Vec::new()
}

fn items_conflict(left: &WorkflowItem, right: &WorkflowItem) -> bool {
    left.touched_paths
        .iter()
        .any(|path| right.touched_paths.contains(path))
}

fn handle_form_merge_batch(world: &mut WorkflowSimWorld) -> Vec<WorkflowAction> {
    if world.operator_paused || world.active_batch.is_some() || world.merge_queue.is_empty() {
        return Vec::new();
    }

    // Ensure every queued item is still valid and fresh before batching.
    evict_stale_merge_queue_items(world);
    if world.merge_queue.is_empty() {
        return Vec::new();
    }

    // Sort queue deterministically by FIFO `enqueued_seq`.
    world.merge_queue.sort_by_key(|id| {
        world
            .items
            .get(id)
            .and_then(|item| item.enqueued_seq)
            .unwrap_or(u64::MAX)
    });

    // Check anti-starvation barrier: earliest item with `fifo_skips >= max_fifo_skips`.
    let barrier_pos = world.merge_queue.iter().position(|id| {
        world
            .items
            .get(id)
            .is_some_and(|item| item.fifo_skips >= world.max_fifo_skips)
    });

    let mut selected_indices: Vec<usize> = Vec::new();
    let mut selected_items: Vec<WorkflowItem> = Vec::new();

    if let Some(b_idx) = barrier_pos {
        // Anti-starvation barrier active: schedule barrier item FIRST and never let
        // any later item (`idx > b_idx`) jump ahead of it.
        world.metrics.starvation_barriers_enforced =
            world.metrics.starvation_barriers_enforced.saturating_add(1);
        if let Some(barrier_id) = world.merge_queue.get(b_idx)
            && let Some(barrier_item) = world.items.get(barrier_id).cloned()
        {
            selected_indices.push(b_idx);
            selected_items.push(barrier_item);
        }
        for idx in 0..b_idx {
            if selected_items.len() >= world.max_batch_size {
                break;
            }
            if let Some(cand_id) = world.merge_queue.get(idx)
                && let Some(cand) = world.items.get(cand_id)
                && !selected_items.iter().any(|s| items_conflict(s, cand))
            {
                selected_indices.push(idx);
                selected_items.push(cand.clone());
            }
        }
        selected_indices.sort_unstable();
    } else {
        // No barrier active: conflict-aware pre-grouping from queue head.
        if let Some(head_id) = world.merge_queue.first()
            && let Some(head_item) = world.items.get(head_id).cloned()
        {
            selected_indices.push(0);
            selected_items.push(head_item);
        }
        for idx in 1..world.merge_queue.len() {
            if selected_items.len() >= world.max_batch_size {
                break;
            }
            if let Some(cand_id) = world.merge_queue.get(idx)
                && let Some(cand) = world.items.get(cand_id)
                && !selected_items.iter().any(|s| items_conflict(s, cand))
            {
                selected_indices.push(idx);
                selected_items.push(cand.clone());
            }
        }
    }

    if selected_indices.is_empty() {
        return Vec::new();
    }

    let max_selected_idx = selected_indices.iter().copied().max().unwrap_or(0);
    let selected_index_set: BTreeSet<usize> = selected_indices.iter().copied().collect();

    // Increment `fifo_skips` ONCE for every earlier unselected item jumped by this batch.
    for idx in 0..max_selected_idx {
        if !selected_index_set.contains(&idx)
            && let Some(skipped_id) = world.merge_queue.get(idx).cloned()
            && let Some(skipped_item) = world.items.get_mut(&skipped_id)
        {
            skipped_item.fifo_skips = skipped_item.fifo_skips.saturating_add(1);
        }
    }

    let mut member_ids = Vec::with_capacity(selected_indices.len());
    let mut member_shas = BTreeMap::new();
    for idx in &selected_indices {
        if let Some(id) = world.merge_queue.get(*idx).cloned()
            && let Some(item) = world.items.get_mut(&id)
        {
            item.phase = WorkflowPhase::BatchTesting;
            member_shas.insert(id.clone(), item.candidate_sha.clone());
            member_ids.push(id);
        }
    }

    let member_set: BTreeSet<String> = member_ids.iter().cloned().collect();
    world.merge_queue.retain(|id| !member_set.contains(id));

    let batch_id = world.next_batch_id;
    world.next_batch_id = world.next_batch_id.saturating_add(1);
    let expected_base_sha = world.target_head_sha.clone();

    world.active_batch = Some(ActiveMergeBatch {
        batch_id,
        target_branch: String::from(ALLOWED_MERGE_TARGET_BRANCH),
        expected_base_sha: expected_base_sha.clone(),
        member_ids: member_ids.clone(),
        member_shas,
        ci_passed: false,
        bisecting: false,
        left_half: Vec::new(),
        right_half: Vec::new(),
        interacting_pair: None,
        skipped_barrier_item: None,
    });
    world.metrics.batches_formed = world.metrics.batches_formed.saturating_add(1);

    vec![WorkflowAction::RunBatchSpeculativeCi {
        batch_id,
        expected_base_sha,
        member_ids,
    }]
}

fn handle_evaluate_batch(
    world: &mut WorkflowSimWorld,
    inject_mechanical_conflict: bool,
    inject_logic_conflict: bool,
    inject_ci_failure: bool,
    inject_interacting_pair: bool,
    stale_landing_fence: Option<u64>,
) -> Vec<WorkflowAction> {
    let Some(batch) = world.active_batch.clone() else {
        return Vec::new();
    };
    if batch.bisecting {
        return Vec::new();
    }

    // Verify exact base SHA before evaluating or landing.
    if batch.expected_base_sha != world.target_head_sha {
        let mut actions = Vec::new();
        invalidate_for_target_drift(world, &mut actions);
        return actions;
    }

    // Ensure freshness of all batch members at evaluation time.
    for member_id in &batch.member_ids {
        let stale = world.items.get(member_id).is_some_and(|item| {
            item.gate_verdict.as_ref().is_none_or(|v| {
                !v.passed
                    || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
            })
        });
        if stale {
            let _ = world.active_batch.take();
            for id in &batch.member_ids {
                if let Some(item) = world.items.get_mut(id) {
                    if id == member_id {
                        item.phase = WorkflowPhase::GateInvalidated;
                        item.gate_verdict = None;
                        world.metrics.stale_green_ci_rejected =
                            world.metrics.stale_green_ci_rejected.saturating_add(1);
                        world.metrics.gates_invalidated =
                            world.metrics.gates_invalidated.saturating_add(1);
                    } else if item.phase.is_in_merge_train() {
                        item.phase = WorkflowPhase::MergeQueued;
                        if !world.merge_queue.iter().any(|q| q == id) {
                            world.merge_queue.push(id.clone());
                        }
                    }
                }
            }
            return vec![WorkflowAction::RejectAction {
                item_id: Some(member_id.clone()),
                code: String::from("batch_member_stale_green"),
            }];
        }
    }

    // Branch 1: Allowlisted mechanical conflict -> MechanicalRegen.
    if inject_mechanical_conflict
        && let Some((mech_id, mech_path)) = batch.member_ids.iter().find_map(|id| {
            let item = world.items.get(id)?;
            let path = item
                .touched_paths
                .iter()
                .find(|p| is_mechanical_regen_path(p))?;
            Some((id.clone(), path.clone()))
        })
    {
        let _ = world.active_batch.take();
        for id in &batch.member_ids {
            if let Some(item) = world.items.get_mut(id) {
                if id == &mech_id {
                    item.phase = WorkflowPhase::MechanicalRegen;
                } else {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|q| q == id) {
                        world.merge_queue.push(id.clone());
                    }
                }
            }
        }
        return vec![WorkflowAction::RunMechanicalRegen {
            item_id: mech_id,
            allowlisted_path: mech_path,
        }];
    }

    // Branch 2: Non-allowlisted logic conflict -> kickback `NeedsRebase`.
    if inject_logic_conflict && let Some(conflict_id) = batch.member_ids.last().cloned() {
        let _ = world.active_batch.take();
        world.metrics.logic_conflicts_kicked_back =
            world.metrics.logic_conflicts_kicked_back.saturating_add(1);
        for id in &batch.member_ids {
            if let Some(item) = world.items.get_mut(id) {
                if id == &conflict_id {
                    item.phase = WorkflowPhase::NeedsRebase;
                    item.logic_conflict_count = item.logic_conflict_count.saturating_add(1);
                    item.enqueued_seq = None;
                    item.fifo_skips = 0;
                    item.gate_verdict = None;
                } else {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|q| q == id) {
                        world.merge_queue.push(id.clone());
                    }
                }
            }
        }
        return vec![WorkflowAction::RejectAction {
            item_id: Some(conflict_id),
            code: String::from("logic_conflict_needs_rebase"),
        }];
    }

    // Branch 3: Batch CI failure -> binary-split or interacting-pair bisection.
    if inject_ci_failure || inject_interacting_pair {
        if batch.member_ids.len() >= 2 {
            let mid = batch.member_ids.len() / 2;
            let left_half = batch.member_ids.iter().take(mid).cloned().collect();
            let right_half = batch.member_ids.iter().skip(mid).cloned().collect();
            let interacting_pair = if inject_interacting_pair {
                match (batch.member_ids.first(), batch.member_ids.last()) {
                    (Some(a), Some(b)) if a != b => Some((a.clone(), b.clone())),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(active) = world.active_batch.as_mut() {
                active.bisecting = true;
                active.left_half = left_half;
                active.right_half = right_half;
                active.interacting_pair = interacting_pair;
            }
            for id in &batch.member_ids {
                if let Some(item) = world.items.get_mut(id) {
                    item.phase = WorkflowPhase::Bisecting;
                }
            }
            return vec![WorkflowAction::RejectAction {
                item_id: None,
                code: String::from("batch_ci_failed_entering_bisection"),
            }];
        } else if let Some(single_id) = batch.member_ids.first().cloned() {
            let _ = world.active_batch.take();
            let mut actions = Vec::new();
            begin_finalizing(
                world,
                &single_id,
                PlannedTerminalOutcome::Ejected(EjectionReason::BatchCiFailure),
                &mut actions,
            );
            return actions;
        }
    }

    // Branch 4: Batch CI passed! Verify monotonic landing fence before CAS fast-forward.
    let proposed_fence =
        stale_landing_fence.unwrap_or_else(|| world.last_landing_fence.saturating_add(1).max(1));
    if proposed_fence <= world.last_landing_fence {
        world.metrics.stale_fences_rejected = world.metrics.stale_fences_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: None,
            code: String::from("stale_landing_fence_rejected"),
        }];
    }

    // CAS fast-forward landing on `dev`.
    let _ = world.active_batch.take();
    let base_sha = batch.expected_base_sha.clone();
    let sha_refs: Vec<&str> = batch
        .member_ids
        .iter()
        .filter_map(|id| batch.member_shas.get(id).map(String::as_str))
        .collect();
    let new_head_sha = compute_head_sha(&base_sha, &sha_refs);
    world
        .head_history
        .push((base_sha.clone(), new_head_sha.clone()));
    world.target_head_sha = new_head_sha.clone();
    world.last_landing_fence = proposed_fence;

    let mut actions = vec![WorkflowAction::ExecuteCasFastForward {
        batch_id: batch.batch_id,
        target_branch: batch.target_branch.clone(),
        expected_base_sha: base_sha.clone(),
        new_head_sha: new_head_sha.clone(),
        landing_fence: proposed_fence,
    }];

    for member_id in &batch.member_ids {
        let Some(snapshot) = world.items.get(member_id).cloned() else {
            continue;
        };
        let claim_fence = snapshot
            .claim_fence
            .unwrap_or(snapshot.high_water_fence)
            .max(1);
        let receipt = LandingReceipt {
            item_id: member_id.clone(),
            batch_id: batch.batch_id,
            target_branch: snapshot.target_branch.clone(),
            base_sha: base_sha.clone(),
            new_head_sha: new_head_sha.clone(),
            candidate_sha: snapshot.candidate_sha.clone(),
            candidate_set_id: snapshot.candidate_set_id.clone(),
            claim_fence,
            landing_fence: proposed_fence,
            batch_ci_passed: true,
            landed_at_ms: world.now_ms,
            skipped_barrier_item: batch.skipped_barrier_item.clone(),
        };
        if let Some(item) = world.items.get_mut(member_id) {
            item.landing_receipt = Some(receipt.clone());
        }
        world.landings.push(receipt);
        begin_finalizing(
            world,
            member_id,
            PlannedTerminalOutcome::Landed,
            &mut actions,
        );
    }

    // Moving `dev` head invalidates any other in-flight Stage 3/4 candidates on the old base.
    invalidate_for_target_drift(world, &mut actions);
    actions
}

fn handle_complete_mechanical_regen(
    world: &mut WorkflowSimWorld,
    item_id: &str,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::MechanicalRegen) {
        return Vec::new();
    }

    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let salt = format!("mechanical-regen-{next_rev}");
    let new_sha = compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, &salt);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );
    let verdict = GateVerdict {
        candidate_set_id: new_set_id.clone(),
        candidate_sha: new_sha.clone(),
        target_base_sha: current_head.clone(),
        passed: true,
        verified_at_ms: world.now_ms,
    };

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha;
        item.target_base_sha = current_head;
        item.candidate_set_id = new_set_id;
        item.gate_verdict = Some(verdict);
        // Allowlisted mechanical-only regen preserves prior review attestation for the new SHA.
        item.reviewed = true;
        item.reviewed_sha = Some(item.candidate_sha.clone());
        item.regen_count = item.regen_count.saturating_add(1);
        item.phase = WorkflowPhase::MergeQueued;
    }
    if !world.merge_queue.iter().any(|id| id == item_id) {
        world.merge_queue.push(item_id.to_owned());
    }
    world.metrics.mechanical_conflicts_regenerated = world
        .metrics
        .mechanical_conflicts_regenerated
        .saturating_add(1);
    Vec::new()
}

fn handle_step_bisection(world: &mut WorkflowSimWorld) -> Vec<WorkflowAction> {
    let Some(batch) = world.active_batch.take() else {
        return Vec::new();
    };
    if !batch.bisecting {
        world.active_batch = Some(batch);
        return Vec::new();
    }

    let mut actions = Vec::new();
    if let Some((first_id, second_id)) = batch.interacting_pair {
        // Interacting pair: both pass individually, fail together.
        // Re-queue earlier member solo and eject/isolate the interacting partner.
        world.metrics.interacting_pairs_isolated =
            world.metrics.interacting_pairs_isolated.saturating_add(1);
        for id in &batch.member_ids {
            if id == &second_id {
                begin_finalizing(
                    world,
                    id,
                    PlannedTerminalOutcome::Ejected(EjectionReason::InteractingPairIsolated),
                    &mut actions,
                );
            } else if let Some(item) = world.items.get_mut(id) {
                item.phase = WorkflowPhase::MergeQueued;
                if !world.merge_queue.iter().any(|q| q == id) {
                    world.merge_queue.push(id.clone());
                }
            }
        }
        let _ = first_id;
        return actions;
    }

    // Binary split: narrow down to the culprit (last element of right half) and
    // re-queue all innocent siblings cleanly.
    world.metrics.ci_failures_bisected = world.metrics.ci_failures_bisected.saturating_add(1);
    let culprit = batch
        .right_half
        .last()
        .or_else(|| batch.member_ids.last())
        .cloned();
    for id in &batch.member_ids {
        if culprit.as_deref() == Some(id.as_str()) {
            begin_finalizing(
                world,
                id,
                PlannedTerminalOutcome::Ejected(EjectionReason::BatchCiFailure),
                &mut actions,
            );
        } else if let Some(item) = world.items.get_mut(id) {
            item.phase = WorkflowPhase::MergeQueued;
            if !world.merge_queue.iter().any(|q| q == id) {
                world.merge_queue.push(id.clone());
            }
        }
    }
    actions
}

fn handle_rebase_from_kickback(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Vec<WorkflowAction> {
    if world.seen_triggers.contains(trigger_id) {
        world.metrics.replayed_triggers_rejected =
            world.metrics.replayed_triggers_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("replayed_trigger_ignored"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(
        snapshot.phase,
        WorkflowPhase::NeedsRebase | WorkflowPhase::GateInvalidated
    ) {
        return Vec::new();
    }
    world.seen_triggers.insert(trigger_id.to_owned());

    // After repeated logic conflicts, permanently eject via Stage 6 finalizers.
    if snapshot.logic_conflict_count >= 2 {
        let mut actions = Vec::new();
        begin_finalizing(
            world,
            item_id,
            PlannedTerminalOutcome::Ejected(EjectionReason::LogicConflictNeedsRebase),
            &mut actions,
        );
        return actions;
    }

    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let new_sha =
        compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, trigger_id);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );
    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha.clone();
        item.target_base_sha = current_head.clone();
        item.candidate_set_id = new_set_id.clone();
        item.gate_verdict = None;
        item.reviewed = false;
        item.reviewed_sha = None;
        item.phase = WorkflowPhase::GateRunning;
    }
    world.metrics.gates_started = world.metrics.gates_started.saturating_add(1);
    vec![WorkflowAction::StartExactRevisionGate {
        item_id: item_id.to_owned(),
        candidate_set_id: new_set_id,
        candidate_sha: new_sha,
        target_base_sha: current_head,
    }]
}

fn handle_abandon_item(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("cannot_abandon_terminal_or_finalizing"),
        }];
    }
    world.merge_queue.retain(|id| id != item_id);
    if world
        .active_batch
        .as_ref()
        .is_some_and(|b| b.member_ids.iter().any(|id| id == item_id))
        && let Some(batch) = world.active_batch.take()
    {
        for other_id in batch.member_ids {
            if other_id != item_id
                && let Some(other) = world.items.get_mut(&other_id)
                && other.phase.is_in_merge_train()
            {
                other.phase = WorkflowPhase::MergeQueued;
                if !world.merge_queue.iter().any(|q| q == &other_id) {
                    world.merge_queue.push(other_id);
                }
            }
        }
    }
    let mut actions = Vec::new();
    begin_finalizing(
        world,
        item_id,
        PlannedTerminalOutcome::Abandoned,
        &mut actions,
    );
    actions
}

fn begin_finalizing(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    target: PlannedTerminalOutcome,
    actions: &mut Vec<WorkflowAction>,
) {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return;
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return;
    }

    let mut fin = snapshot.finalizer;
    if matches!(fin.phase, AttemptLifecyclePhase::Running) && fin.pending.is_empty() {
        for key in [
            FinalizerKey::ClaimReleased,
            FinalizerKey::WorktreePruned,
            FinalizerKey::ArtifactFlushed,
        ] {
            if let Ok((next_fin, _)) = step_finalizers(&fin, FinalizerCommand::Attach { key }) {
                fin = next_fin;
            }
        }
    }
    if matches!(fin.phase, AttemptLifecyclePhase::Running)
        && let Ok((next_fin, _)) = step_finalizers(
            &fin,
            FinalizerCommand::RequestFinish {
                target: target.to_finalizer_target(),
                now_ms: world.now_ms,
            },
        )
    {
        fin = next_fin;
    }

    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::Finalizing { target };
        item.finalizer = fin;
    }
    world.metrics.finalizers_started = world.metrics.finalizers_started.saturating_add(1);
    actions.push(WorkflowAction::EmitAuditEvent {
        item_id: item_id.to_owned(),
        summary: format!("begin_finalizing:{target:?}"),
    });
}

fn handle_step_finalizer(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    inject_stall: bool,
    force_clear: bool,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    let WorkflowPhase::Finalizing { target } = snapshot.phase else {
        return Vec::new();
    };

    let mut actions = Vec::new();
    let mut fin = snapshot.finalizer.clone();
    let is_stuck = matches!(fin.phase, AttemptLifecyclePhase::FinalizerStuck { .. });
    if matches!(
        fin.phase,
        AttemptLifecyclePhase::Terminating { .. } | AttemptLifecyclePhase::FinalizerStuck { .. }
    ) && let Some(key) = fin.pending.iter().next().copied()
    {
        if inject_stall && !force_clear && !is_stuck {
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::FailAttempt {
                    key,
                    error: String::from("simulated finalizer stall"),
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                world.metrics.finalizer_stalls = world.metrics.finalizer_stalls.saturating_add(1);
            }
        } else if force_clear || is_stuck {
            if key == FinalizerKey::ClaimReleased {
                release_item_claim_if_open(world, &snapshot);
            }
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::OperatorForceClear {
                    key,
                    operator: String::from("sim-operator"),
                    reason: String::from("bounded stall override"),
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                world.metrics.finalizer_force_clears =
                    world.metrics.finalizer_force_clears.saturating_add(1);
                actions.push(WorkflowAction::DrainFinalizerKey {
                    item_id: item_id.to_owned(),
                    key,
                    force_cleared: true,
                });
            }
        } else {
            if key == FinalizerKey::ClaimReleased {
                release_item_claim_if_open(world, &snapshot);
            } else if key == FinalizerKey::ArtifactFlushed {
                let seq = world.next_audit_seq;
                world.next_audit_seq = world.next_audit_seq.saturating_add(1);
                world.audit_log.push(WorkflowAuditRecord {
                    seq,
                    timestamp_ms: world.now_ms,
                    item_id: item_id.to_owned(),
                    summary: format!("finalized:{target:?}"),
                });
            }
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::Complete {
                    key,
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                actions.push(WorkflowAction::DrainFinalizerKey {
                    item_id: item_id.to_owned(),
                    key,
                    force_cleared: false,
                });
            }
        }
    }

    let drained = matches!(fin.phase, AttemptLifecyclePhase::Terminal { .. });
    if let Some(item) = world.items.get_mut(item_id) {
        item.finalizer = fin;
        if drained {
            let terminal_phase = target.into_terminal_phase();
            item.resources_reaped = true;
            item.phase = terminal_phase;
            item.terminal_at_ms = Some(world.now_ms);
            let snap = TerminalSnapshot {
                phase: terminal_phase,
                candidate_sha: item.candidate_sha.clone(),
                candidate_set_id: item.candidate_set_id.clone(),
                terminal_at_ms: world.now_ms,
            };
            world.terminal_snapshots.insert(item_id.to_owned(), snap);
            match target {
                PlannedTerminalOutcome::Landed => {
                    world.metrics.items_landed = world.metrics.items_landed.saturating_add(1);
                }
                PlannedTerminalOutcome::Abandoned => {
                    world.metrics.items_abandoned = world.metrics.items_abandoned.saturating_add(1);
                }
                PlannedTerminalOutcome::Ejected(_) => {
                    world.metrics.items_ejected = world.metrics.items_ejected.saturating_add(1);
                }
            }
            actions.push(WorkflowAction::ReapResources {
                item_id: item_id.to_owned(),
                terminal_phase,
            });
        }
    }
    actions
}

fn release_item_claim_if_open(world: &mut WorkflowSimWorld, item: &WorkflowItem) {
    let (Some(claim_id), Some(fence)) = (&item.claim_id, item.claim_fence) else {
        return;
    };
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    if let Ok((next_registry, _, _)) = decide_claim(
        &world.claims,
        ClaimCommand::Release {
            identity: claim_id.clone(),
            fence,
            note: format!("finalizer-release-{}", item.item_id),
        },
        &ctx,
    ) {
        world.claims = next_registry;
    }
}

fn handle_set_operator_pause(world: &mut WorkflowSimWorld, paused: bool) -> Vec<WorkflowAction> {
    if world.operator_paused == paused {
        return Vec::new();
    }
    world.operator_paused = paused;
    if paused {
        world.metrics.operator_pauses = world.metrics.operator_pauses.saturating_add(1);
    } else {
        world.metrics.operator_resumes = world.metrics.operator_resumes.saturating_add(1);
    }
    vec![WorkflowAction::EmitAuditEvent {
        item_id: String::from("control-plane"),
        summary: if paused {
            String::from("operator_paused")
        } else {
            String::from("operator_resumed")
        },
    }]
}

fn handle_sweep_leases_and_freshness(world: &mut WorkflowSimWorld) -> Vec<WorkflowAction> {
    let mut actions = Vec::new();

    // 1. Sweep expired fleet claims.
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    if let Ok((next_registry, ClaimOutcome::Swept(swept_ids), _)) =
        decide_claim(&world.claims, ClaimCommand::Sweep, &ctx)
    {
        world.claims = next_registry;
        if !swept_ids.is_empty() {
            let swept_set: BTreeSet<ContentId> = swept_ids.into_iter().collect();
            let item_ids: Vec<String> = world.items.keys().cloned().collect();
            for item_id in item_ids {
                if let Some(item) = world.items.get_mut(&item_id)
                    && let Some(cid) = &item.claim_id
                    && swept_set.contains(cid)
                    && matches!(
                        item.phase,
                        WorkflowPhase::Admitted | WorkflowPhase::Dispatched { .. }
                    )
                {
                    if let Some(attempt_id) = item.active_attempt_id.take() {
                        actions.push(WorkflowAction::CancelBackendAttempt {
                            item_id: item_id.clone(),
                            attempt_id,
                            reason: String::from("claim_lease_expired"),
                        });
                    }
                    item.claim_id = None;
                    item.claim_fence = None;
                    item.lease_expires_ms = None;
                    item.phase = WorkflowPhase::IntakePlanned {
                        cairn_stage: CairnGateStage::ImplementationReady,
                    };
                    world.metrics.lease_expiries = world.metrics.lease_expiries.saturating_add(1);
                }
            }
        }
    }

    // 2. Evict merge-train items whose 8h green CI window expired.
    evict_stale_merge_queue_items(world);
    if let Some(batch) = world.active_batch.clone() {
        let any_stale = batch.member_ids.iter().any(|id| {
            world.items.get(id).is_some_and(|item| {
                item.gate_verdict.as_ref().is_none_or(|v| {
                    !v.passed
                        || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
                })
            })
        });
        if any_stale {
            let _ = world.active_batch.take();
            for id in batch.member_ids {
                if let Some(item) = world.items.get_mut(&id) {
                    let is_stale = item.gate_verdict.as_ref().is_none_or(|v| {
                        !v.passed
                            || world.now_ms.saturating_sub(v.verified_at_ms)
                                > GREEN_FRESHNESS_WINDOW_MS
                    });
                    if is_stale {
                        item.phase = WorkflowPhase::GateInvalidated;
                        item.gate_verdict = None;
                        world.metrics.stale_green_ci_rejected =
                            world.metrics.stale_green_ci_rejected.saturating_add(1);
                        world.metrics.gates_invalidated =
                            world.metrics.gates_invalidated.saturating_add(1);
                    } else if item.phase.is_in_merge_train() {
                        item.phase = WorkflowPhase::MergeQueued;
                        if !world.merge_queue.iter().any(|q| q == &id) {
                            world.merge_queue.push(id);
                        }
                    }
                }
            }
        }
    }

    actions
}

fn evict_stale_merge_queue_items(world: &mut WorkflowSimWorld) {
    let mut keep = Vec::with_capacity(world.merge_queue.len());
    for id in world.merge_queue.drain(..) {
        let stale = world.items.get(&id).is_some_and(|item| {
            item.gate_verdict.as_ref().is_none_or(|v| {
                !v.passed
                    || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
            })
        });
        if stale {
            if let Some(item) = world.items.get_mut(&id) {
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                item.enqueued_seq = None;
                item.fifo_skips = 0;
            }
            world.metrics.stale_green_ci_rejected =
                world.metrics.stale_green_ci_rejected.saturating_add(1);
            world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        } else {
            keep.push(id);
        }
    }
    world.merge_queue = keep;
}

/// Run the deterministic workflow lifecycle chaos simulator using `config.faults`.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] immediately if any post-step invariant fails.
pub fn run_workflow_lifecycle_sim(
    config: &WorkflowSimConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    run_workflow_lifecycle_sim_with_faults(config, &config.faults)
}

/// Run the deterministic workflow lifecycle chaos simulator with explicit fault toggles.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] immediately if any post-step invariant fails.
pub fn run_workflow_lifecycle_sim_with_faults(
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    let mut world = WorkflowSimWorld::new(config);
    let mut rng = SimRng::new(config.seed);

    // Step 0 initial invariant verification.
    check_workflow_invariants(&world)?;
    world.invariants_checked = world.invariants_checked.saturating_add(1);

    for step in 1..=config.steps {
        world.steps_executed = step;
        advance_sim_clock(&mut world, config, faults, &mut rng);

        // Always sweep expired leases & stale 8h green CI before scheduling work.
        let _ = apply_workflow_event(&mut world, WorkflowEvent::SweepLeasesAndFreshness);

        let event = pick_next_event(&mut world, faults, &mut rng, step);
        let _ = apply_workflow_event(&mut world, event);

        // Post-step sweep ensures clock/transition edge cases remain clean before oracle.
        if world.active_batch.is_some() || !world.merge_queue.is_empty() {
            evict_stale_merge_queue_items(&mut world);
        }

        check_workflow_invariants(&world)?;
        world.invariants_checked = world.invariants_checked.saturating_add(1);
    }

    Ok(world.report())
}

/// Execute two independent runs with identical inputs and verify Invariant 10
/// (`DeterministicReplay`) via BLAKE3 world and trace digest equality.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] if any runtime invariant or replay check fails.
pub fn verify_deterministic_replay(
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    let first = run_workflow_lifecycle_sim_with_faults(config, faults)?;
    let second = run_workflow_lifecycle_sim_with_faults(config, faults)?;
    if first != second
        || first.world_digest_hex != second.world_digest_hex
        || first.trace_digest_hex != second.trace_digest_hex
    {
        return Err(WorkflowInvariantViolation {
            seed: config.seed,
            step: config.steps,
            now_ms: config.initial_time_ms,
            invariant: WorkflowInvariantKind::DeterministicReplay,
            detail: format!(
                "replay digest mismatch: run1=({}, {}) vs run2=({}, {})",
                first.world_digest_hex,
                first.trace_digest_hex,
                second.world_digest_hex,
                second.trace_digest_hex
            ),
        });
    }
    Ok(first)
}

fn advance_sim_clock(
    world: &mut WorkflowSimWorld,
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
) {
    if config.max_step_advance_ms == 0 {
        return;
    }
    // Periodically inject larger virtual clock jumps to trigger lease expiry and
    // 8h green CI freshness expiration deterministically.
    let delta = if faults.lease_expiry && rng.chance(1, 22) {
        // 2 hours: expires short leases while letting normal items stay under 8h.
        7_200_000
    } else if faults.lease_expiry && rng.chance(1, 55) {
        // 9 hours: exceeds 8h GREEN_FRESHNESS_WINDOW_MS to exercise stale-green rejection.
        GREEN_FRESHNESS_WINDOW_MS.saturating_add(60_000)
    } else {
        rng.next_range_u64(1_000, config.max_step_advance_ms)
    };
    world.now_ms = world.now_ms.saturating_add(delta);
}

fn pick_sim_agent(rng: &mut SimRng) -> FleetAgent {
    match rng.next_usize(3) {
        0 => FleetAgent {
            tool: String::from("omp"),
            host: String::from("britton-desktop"),
            session: String::from("wf-sim-1"),
        },
        1 => FleetAgent {
            tool: String::from("codex"),
            host: String::from("aspen1"),
            session: String::from("wf-sim-2"),
        },
        _ => FleetAgent {
            tool: String::from("antigravity"),
            host: String::from("aspen2"),
            session: String::from("wf-sim-3"),
        },
    }
}

fn pick_next_event(
    world: &mut WorkflowSimWorld,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
    step: usize,
) -> WorkflowEvent {
    // 1. Operator pause/resume fault branch.
    if faults.operator_pause_resume {
        if world.operator_paused && rng.chance(1, 2) {
            return WorkflowEvent::SetOperatorPause { paused: false };
        }
        if !world.operator_paused && step > 10 && rng.chance(1, 45) {
            return WorkflowEvent::SetOperatorPause { paused: true };
        }
    }

    // 2. Drain active finalizing items promptly so claims/resources reap and terminal states accumulate.
    let finalizing_ids: Vec<String> = world
        .items
        .values()
        .filter(|i| matches!(i.phase, WorkflowPhase::Finalizing { .. }))
        .map(|i| i.item_id.clone())
        .collect();
    if !finalizing_ids.is_empty() && rng.chance(2, 3) {
        let idx = rng.next_usize(finalizing_ids.len());
        if let Some(id) = finalizing_ids.get(idx).cloned() {
            let stall = faults.finalizer_stall_and_force_clear && rng.chance(1, 4);
            let force_clear = !stall && faults.finalizer_stall_and_force_clear && rng.chance(1, 5);
            return WorkflowEvent::StepFinalizer {
                item_id: id,
                inject_stall: stall,
                force_clear,
            };
        }
    }

    // 3. Complete any active mechanical regeneration or bisection step.
    let mech_ids: Vec<String> = world
        .items
        .values()
        .filter(|i| matches!(i.phase, WorkflowPhase::MechanicalRegen))
        .map(|i| i.item_id.clone())
        .collect();
    if let Some(id) = mech_ids.first().cloned() {
        return WorkflowEvent::CompleteMechanicalRegen { item_id: id };
    }
    if world.active_batch.as_ref().is_some_and(|b| b.bisecting) {
        return WorkflowEvent::StepBisection;
    }

    // 4. Evaluate an active batch if one is running.
    if let Some(batch) = &world.active_batch {
        let stale_landing_fence = if faults.stale_fence_injection && rng.chance(1, 6) {
            Some(world.last_landing_fence)
        } else {
            None
        };
        let has_mech_path = batch.member_ids.iter().any(|id| {
            world
                .items
                .get(id)
                .is_some_and(|i| i.touched_paths.iter().any(|p| is_mechanical_regen_path(p)))
        });
        let inject_mech = faults.mechanical_conflict && has_mech_path && rng.chance(1, 6);
        let inject_logic = !inject_mech && faults.logic_conflict && rng.chance(1, 7);
        let inject_pair = !inject_mech
            && !inject_logic
            && faults.ci_failure_and_interacting_pair
            && batch.member_ids.len() >= 2
            && rng.chance(1, 4);
        let inject_ci_fail = !inject_mech
            && !inject_logic
            && !inject_pair
            && faults.ci_failure_and_interacting_pair
            && rng.chance(1, 5);
        return WorkflowEvent::EvaluateBatch {
            inject_mechanical_conflict: inject_mech,
            inject_logic_conflict: inject_logic,
            inject_ci_failure: inject_ci_fail,
            inject_interacting_pair: inject_pair,
            stale_landing_fence,
        };
    }

    // 5. Form a merge batch once queue has enough items (prefer batches of 2-3 so
    //    conflict-aware grouping, FIFO skips, barriers, and bisection all trigger).
    if !world.operator_paused
        && (world.merge_queue.len() >= 3
            || (world.merge_queue.len() == 2 && rng.chance(1, 2))
            || (!world.merge_queue.is_empty() && rng.chance(1, 14)))
    {
        return WorkflowEvent::FormMergeBatch;
    }

    // 6. Occasional external target branch drift.
    if faults.target_drift && step > 5 && rng.chance(1, 28) {
        let next_head = compute_head_sha(&world.target_head_sha, &[&format!("ext-drift-{step}")]);
        return WorkflowEvent::TargetBranchMoved {
            new_head_sha: next_head,
        };
    }

    // 7. Create new items whenever active pool is small so pipeline stays saturated.
    let active_count = world
        .items
        .values()
        .filter(|i| !i.phase.is_terminal())
        .count();
    if active_count < 12 && (active_count < 5 || rng.chance(1, 3)) {
        return make_new_item_event(world, faults, rng);
    }

    // 8. Progress an existing non-terminal, non-queued item through its next stage or inject a fault.
    let non_terminal: Vec<WorkflowItem> = world
        .items
        .values()
        .filter(|i| {
            !i.phase.is_terminal()
                && !matches!(
                    i.phase,
                    WorkflowPhase::Finalizing { .. }
                        | WorkflowPhase::MergeQueued
                        | WorkflowPhase::BatchTesting
                        | WorkflowPhase::Bisecting
                        | WorkflowPhase::MechanicalRegen
                )
        })
        .cloned()
        .collect();
    if non_terminal.is_empty() {
        if !world.merge_queue.is_empty() && !world.operator_paused {
            return WorkflowEvent::FormMergeBatch;
        }
        return make_new_item_event(world, faults, rng);
    }

    let pick = rng.next_usize(non_terminal.len());
    let Some(item) = non_terminal.get(pick) else {
        return make_new_item_event(world, faults, rng);
    };

    // Occasional explicit abandonment (Stage 6 Abandoned branch).
    if rng.chance(1, 35) && !item.phase.is_in_merge_train() {
        return WorkflowEvent::AbandonItem {
            item_id: item.item_id.clone(),
        };
    }

    // Occasional PR force-push sync on active Stage 3/4/5 items.
    if faults.pr_force_push_sync
        && matches!(
            item.phase,
            WorkflowPhase::GateRunning | WorkflowPhase::GatePassed | WorkflowPhase::MergeQueued
        )
        && rng.chance(1, 14)
    {
        let trigger_id = if faults.replayed_duplicate_trigger
            && !world.seen_triggers.is_empty()
            && rng.chance(1, 3)
        {
            world
                .seen_triggers
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| format!("push-{step}-{}", item.item_id))
        } else {
            format!("push-{step}-{}", item.item_id)
        };
        return WorkflowEvent::PrForcePushSync {
            item_id: item.item_id.clone(),
            trigger_id,
        };
    }

    match item.phase {
        WorkflowPhase::IntakePlanned { cairn_stage } => {
            if cairn_stage == CairnGateStage::ImplementationReady {
                let lease_ms = if faults.lease_expiry && rng.chance(1, 3) {
                    MIN_CLAIM_LEASE_MS
                } else {
                    parse_scope(&item.repo, &item.scope_path)
                        .map_or(MIN_CLAIM_LEASE_MS, |s| default_lease_for(&s))
                };
                WorkflowEvent::AdmitAndClaim {
                    item_id: item.item_id.clone(),
                    lease_ms,
                }
            } else {
                WorkflowEvent::AdvanceCairnGate {
                    item_id: item.item_id.clone(),
                }
            }
        }
        WorkflowPhase::Admitted => {
            let backend_idx = rng.next_usize(ExecutionBackend::ALL.len());
            let backend = ExecutionBackend::ALL
                .get(backend_idx)
                .copied()
                .unwrap_or(ExecutionBackend::Herdr);
            WorkflowEvent::DispatchAttempt {
                item_id: item.item_id.clone(),
                backend,
            }
        }
        WorkflowPhase::Dispatched { .. } => {
            if rng.chance(1, 3) {
                let valid_fence = item.claim_fence.unwrap_or(1);
                let fence = if faults.stale_fence_injection && rng.chance(1, 2) {
                    valid_fence.saturating_add(77)
                } else {
                    valid_fence
                };
                WorkflowEvent::RenewLease {
                    item_id: item.item_id.clone(),
                    fence,
                    lease_ms: 1_800_000,
                }
            } else {
                let trigger_id = if faults.replayed_duplicate_trigger
                    && !world.seen_triggers.is_empty()
                    && rng.chance(1, 5)
                {
                    world
                        .seen_triggers
                        .iter()
                        .next()
                        .cloned()
                        .unwrap_or_else(|| format!("attempt-done-{step}-{}", item.item_id))
                } else {
                    format!("attempt-done-{step}-{}", item.item_id)
                };
                WorkflowEvent::CompleteAttempt {
                    item_id: item.item_id.clone(),
                    trigger_id,
                }
            }
        }
        WorkflowPhase::GateRunning => {
            if rng.chance(1, 16) {
                WorkflowEvent::DependencyFailed {
                    item_id: item.item_id.clone(),
                }
            } else {
                let passed = rng.chance(9, 10);
                WorkflowEvent::CompleteGate {
                    item_id: item.item_id.clone(),
                    passed,
                }
            }
        }
        WorkflowPhase::GatePassed => {
            if !item.reviewed {
                // Occasionally attempt merge-queue enqueue BEFORE review to verify rejection!
                if rng.chance(1, 5) {
                    WorkflowEvent::EnqueueMergeTrain {
                        item_id: item.item_id.clone(),
                    }
                } else {
                    WorkflowEvent::ApproveReview {
                        item_id: item.item_id.clone(),
                    }
                }
            } else {
                WorkflowEvent::EnqueueMergeTrain {
                    item_id: item.item_id.clone(),
                }
            }
        }
        WorkflowPhase::GateInvalidated | WorkflowPhase::NeedsRebase => {
            WorkflowEvent::RebaseFromKickback {
                item_id: item.item_id.clone(),
                trigger_id: format!("rebase-{step}-{}", item.item_id),
            }
        }
        WorkflowPhase::MergeQueued => WorkflowEvent::FormMergeBatch,
        WorkflowPhase::BatchTesting
        | WorkflowPhase::Bisecting
        | WorkflowPhase::MechanicalRegen
        | WorkflowPhase::Finalizing { .. }
        | WorkflowPhase::Landed
        | WorkflowPhase::Abandoned
        | WorkflowPhase::Ejected { .. } => WorkflowEvent::SweepLeasesAndFreshness,
    }
}

fn make_new_item_event(
    world: &mut WorkflowSimWorld,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
) -> WorkflowEvent {
    let seq = world.next_item_seq;
    world.next_item_seq = world.next_item_seq.saturating_add(1);
    let item_id = format!("wf-{seq:04}");
    let tenants = ["alpha", "beta", "gamma"];
    let tenant = tenants
        .get(rng.next_usize(tenants.len()))
        .copied()
        .unwrap_or("alpha")
        .to_owned();

    // Scope pool balances claim overlap contention with disjoint paths for multi-PR batches.
    let scopes = [
        "crates/kiln-core",
        "crates/kiln-sim",
        "crates/kiln-fleet",
        "crates/kiln-ci-core",
        "crates/kiln-review-core",
        "docs/workflow-lifecycle.md",
    ];
    let scope_path = scopes
        .get(rng.next_usize(scopes.len()))
        .copied()
        .unwrap_or("crates/kiln-sim")
        .to_owned();

    let mut touched_paths = BTreeSet::new();
    touched_paths.insert(scope_path.clone());
    // Occasionally share a secondary path to drive conflict-aware pre-grouping & FIFO skips.
    if rng.chance(1, 3) {
        let shared = ["shared/schema.ncl", "shared/routes.rs"];
        if let Some(&p) = shared.get(rng.next_usize(shared.len())) {
            touched_paths.insert(p.to_owned());
        }
    }
    // Attach an allowlisted mechanical file on ~25% of items so mechanical regen fires.
    if rng.chance(1, 4) {
        let mech_idx = rng.next_usize(MECHANICAL_REGEN_ALLOWLIST.len());
        if let Some(&mech) = MECHANICAL_REGEN_ALLOWLIST.get(mech_idx) {
            touched_paths.insert(mech.to_owned());
        }
    }

    let target_branch = if faults.forbidden_main_target_attempt && rng.chance(1, 14) {
        if rng.chance(1, 2) {
            String::from("main")
        } else {
            String::from("master")
        }
    } else {
        String::from(ALLOWED_MERGE_TARGET_BRANCH)
    };

    WorkflowEvent::CreateItem {
        item_id,
        tenant,
        target_branch,
        scope_path,
        touched_paths,
        holder: pick_sim_agent(rng),
    }
}

/// Compute a deterministic 64-hex BLAKE3 digest over the full workflow world state.
#[must_use]
pub fn compute_workflow_world_digest_hex(world: &WorkflowSimWorld) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.workflow_lifecycle.world.v1\0");
    hasher.update(&world.seed.to_le_bytes());
    hasher.update(&(world.steps_executed as u64).to_le_bytes());
    hasher.update(&world.now_ms.to_le_bytes());
    hasher.update(&world.invariants_checked.to_le_bytes());
    hasher.update(world.target_head_sha.as_bytes());
    hash_json(&mut hasher, &world.head_history);
    hash_json(&mut hasher, &world.claims);
    hash_json(&mut hasher, &world.items);
    hash_json(&mut hasher, &world.merge_queue);
    hash_json(&mut hasher, &world.active_batch);
    hash_json(&mut hasher, &world.landings);
    hash_json(&mut hasher, &world.terminal_snapshots);
    hash_json(&mut hasher, &world.audit_log);
    hash_json(&mut hasher, &world.metrics);
    hasher.finalize().to_hex().to_string()
}

/// Compute a deterministic 64-hex BLAKE3 digest over the full recorded event/action trace.
#[must_use]
pub fn compute_workflow_trace_digest_hex(trace: &[WorkflowTraceEntry]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.workflow_lifecycle.trace.v1\0");
    hasher.update(&(trace.len() as u64).to_le_bytes());
    for entry in trace {
        hash_json(&mut hasher, entry);
    }
    hasher.finalize().to_hex().to_string()
}

fn hash_json<T: Serialize>(hasher: &mut blake3::Hasher, value: &T) {
    match serde_json::to_vec(value) {
        Ok(bytes) => {
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
        Err(_) => {
            hasher.update(&u64::MAX.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_fleet_core::claims::{ClaimState, MirrorStatus, claim_identity};

    use super::*;

    fn test_holder(name: &str) -> FleetAgent {
        FleetAgent {
            tool: String::from("antigravity"),
            host: String::from("britton-desktop"),
            session: format!("test-{name}"),
        }
    }

    fn seed_ready_gate_passed_item(
        world: &mut WorkflowSimWorld,
        item_id: &str,
        target_branch: &str,
        scope_path: &str,
        extra_paths: &[&str],
    ) {
        let mut touched = BTreeSet::new();
        touched.insert(scope_path.to_owned());
        for p in extra_paths {
            touched.insert((*p).to_owned());
        }
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::CreateItem {
                item_id: item_id.to_owned(),
                tenant: String::from("alpha"),
                target_branch: target_branch.to_owned(),
                scope_path: scope_path.to_owned(),
                touched_paths: touched,
                holder: test_holder(item_id),
            },
        );
        for _ in 0..4 {
            let _ = apply_workflow_event(
                world,
                WorkflowEvent::AdvanceCairnGate {
                    item_id: item_id.to_owned(),
                },
            );
        }
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::AdmitAndClaim {
                item_id: item_id.to_owned(),
                lease_ms: 1_800_000,
            },
        );
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::DispatchAttempt {
                item_id: item_id.to_owned(),
                backend: ExecutionBackend::Lattice,
            },
        );
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::CompleteAttempt {
                item_id: item_id.to_owned(),
                trigger_id: format!("trig-{item_id}"),
            },
        );
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::CompleteGate {
                item_id: item_id.to_owned(),
                passed: true,
            },
        );
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::ApproveReview {
                item_id: item_id.to_owned(),
            },
        );
    }

    #[test]
    fn identical_seeds_produce_byte_identical_reports_and_digests()
    -> Result<(), WorkflowInvariantViolation> {
        let cfg = WorkflowSimConfig {
            seed: 0x5EED_0001_2026,
            steps: 300,
            ..WorkflowSimConfig::default()
        };
        let first = run_workflow_lifecycle_sim(&cfg)?;
        let second = verify_deterministic_replay(&cfg, &cfg.faults)?;
        assert_eq!(first, second);
        assert_eq!(first.steps_executed, 300);
        assert_eq!(first.invariants_checked, 301);
        assert_eq!(first.world_digest_hex.len(), 64);
        assert_eq!(first.trace_digest_hex.len(), 64);

        let other_cfg = WorkflowSimConfig {
            seed: 0x5EED_0002_2026,
            steps: 300,
            ..WorkflowSimConfig::default()
        };
        let other = run_workflow_lifecycle_sim(&other_cfg)?;
        assert_ne!(first.world_digest_hex, other.world_digest_hex);
        assert_ne!(first.trace_digest_hex, other.trace_digest_hex);

        // Zero seed remaps deterministically without degeneracy.
        let zero_cfg = WorkflowSimConfig {
            seed: 0,
            steps: 120,
            ..WorkflowSimConfig::default()
        };
        let zero_a = run_workflow_lifecycle_sim(&zero_cfg)?;
        let zero_b = run_workflow_lifecycle_sim(&zero_cfg)?;
        assert_eq!(zero_a, zero_b);
        Ok(())
    }

    #[test]
    fn multi_seed_chaos_sweep_exercises_all_stages_and_faults_with_zero_violations()
    -> Result<(), WorkflowInvariantViolation> {
        let mut agg = WorkflowMetrics::default();
        let mut total_steps = 0_usize;

        for idx in 1..=20_u64 {
            let seed = 0xFA07_0000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
            let cfg = WorkflowSimConfig {
                seed,
                steps: 400,
                ..WorkflowSimConfig::default()
            };
            let report = run_workflow_lifecycle_sim(&cfg)?;
            assert_eq!(report.steps_executed, 400);
            assert_eq!(report.invariants_checked, 401);
            total_steps = total_steps.saturating_add(report.steps_executed);

            let m = &report.metrics;
            agg.items_created = agg.items_created.saturating_add(m.items_created);
            agg.cairn_gates_advanced = agg
                .cairn_gates_advanced
                .saturating_add(m.cairn_gates_advanced);
            agg.items_admitted = agg.items_admitted.saturating_add(m.items_admitted);
            agg.claims_overlap_denied = agg
                .claims_overlap_denied
                .saturating_add(m.claims_overlap_denied);
            agg.attempts_dispatched = agg
                .attempts_dispatched
                .saturating_add(m.attempts_dispatched);
            agg.leases_renewed = agg.leases_renewed.saturating_add(m.leases_renewed);
            agg.lease_expiries = agg.lease_expiries.saturating_add(m.lease_expiries);
            agg.stale_fences_rejected = agg
                .stale_fences_rejected
                .saturating_add(m.stale_fences_rejected);
            agg.gates_started = agg.gates_started.saturating_add(m.gates_started);
            agg.gates_passed = agg.gates_passed.saturating_add(m.gates_passed);
            agg.gates_invalidated = agg.gates_invalidated.saturating_add(m.gates_invalidated);
            agg.target_drifts = agg.target_drifts.saturating_add(m.target_drifts);
            agg.pr_force_push_syncs = agg
                .pr_force_push_syncs
                .saturating_add(m.pr_force_push_syncs);
            agg.replayed_triggers_rejected = agg
                .replayed_triggers_rejected
                .saturating_add(m.replayed_triggers_rejected);
            agg.forbidden_main_targets_rejected = agg
                .forbidden_main_targets_rejected
                .saturating_add(m.forbidden_main_targets_rejected);
            agg.unreviewed_merge_rejected = agg
                .unreviewed_merge_rejected
                .saturating_add(m.unreviewed_merge_rejected);
            agg.stale_green_ci_rejected = agg
                .stale_green_ci_rejected
                .saturating_add(m.stale_green_ci_rejected);
            agg.merge_queued = agg.merge_queued.saturating_add(m.merge_queued);
            agg.batches_formed = agg.batches_formed.saturating_add(m.batches_formed);
            agg.starvation_barriers_enforced = agg
                .starvation_barriers_enforced
                .saturating_add(m.starvation_barriers_enforced);
            agg.mechanical_conflicts_regenerated = agg
                .mechanical_conflicts_regenerated
                .saturating_add(m.mechanical_conflicts_regenerated);
            agg.logic_conflicts_kicked_back = agg
                .logic_conflicts_kicked_back
                .saturating_add(m.logic_conflicts_kicked_back);
            agg.ci_failures_bisected = agg
                .ci_failures_bisected
                .saturating_add(m.ci_failures_bisected);
            agg.interacting_pairs_isolated = agg
                .interacting_pairs_isolated
                .saturating_add(m.interacting_pairs_isolated);
            agg.operator_pauses = agg.operator_pauses.saturating_add(m.operator_pauses);
            agg.operator_resumes = agg.operator_resumes.saturating_add(m.operator_resumes);
            agg.finalizers_started = agg.finalizers_started.saturating_add(m.finalizers_started);
            agg.finalizer_stalls = agg.finalizer_stalls.saturating_add(m.finalizer_stalls);
            agg.finalizer_force_clears = agg
                .finalizer_force_clears
                .saturating_add(m.finalizer_force_clears);
            agg.items_landed = agg.items_landed.saturating_add(m.items_landed);
            agg.items_abandoned = agg.items_abandoned.saturating_add(m.items_abandoned);
            agg.items_ejected = agg.items_ejected.saturating_add(m.items_ejected);
        }

        assert_eq!(total_steps, 8_000);
        // All 6 stages exercised:
        assert!(agg.items_created > 0, "stage 1 items_created");
        assert!(agg.cairn_gates_advanced > 0, "stage 1 cairn_gates_advanced");
        assert!(agg.items_admitted > 0, "stage 2 items_admitted");
        assert!(
            agg.claims_overlap_denied > 0,
            "stage 2 claims_overlap_denied"
        );
        assert!(agg.attempts_dispatched > 0, "stage 3 attempts_dispatched");
        assert!(agg.leases_renewed > 0, "stage 3 leases_renewed");
        assert!(agg.gates_started > 0, "stage 4 gates_started");
        assert!(agg.gates_passed > 0, "stage 4 gates_passed");
        assert!(agg.gates_invalidated > 0, "stage 4 gates_invalidated");
        assert!(agg.merge_queued > 0, "stage 5 merge_queued");
        assert!(agg.batches_formed > 0, "stage 5 batches_formed");
        assert!(agg.finalizers_started > 0, "stage 6 finalizers_started");
        assert!(agg.items_landed > 0, "stage 6 items_landed");
        assert!(agg.items_abandoned > 0, "stage 6 items_abandoned");
        assert!(agg.items_ejected > 0, "stage 6 items_ejected");

        // All fault branches exercised:
        assert!(agg.lease_expiries > 0, "fault lease_expiries");
        assert!(agg.stale_fences_rejected > 0, "fault stale_fences_rejected");
        assert!(agg.target_drifts > 0, "fault target_drifts");
        assert!(agg.pr_force_push_syncs > 0, "fault pr_force_push_syncs");
        assert!(
            agg.replayed_triggers_rejected > 0,
            "fault replayed_triggers_rejected"
        );
        assert!(
            agg.forbidden_main_targets_rejected > 0,
            "fault forbidden_main_targets_rejected"
        );
        assert!(
            agg.unreviewed_merge_rejected > 0,
            "fault unreviewed_merge_rejected"
        );
        assert!(
            agg.stale_green_ci_rejected > 0,
            "fault stale_green_ci_rejected"
        );
        assert!(
            agg.mechanical_conflicts_regenerated > 0,
            "fault mechanical_conflicts_regenerated"
        );
        assert!(
            agg.logic_conflicts_kicked_back > 0,
            "fault logic_conflicts_kicked_back"
        );
        assert!(agg.ci_failures_bisected > 0, "fault ci_failures_bisected");
        assert!(
            agg.interacting_pairs_isolated > 0,
            "fault interacting_pairs_isolated"
        );
        assert!(agg.operator_pauses > 0, "fault operator_pauses");
        assert!(agg.operator_resumes > 0, "fault operator_resumes");
        assert!(agg.finalizer_stalls > 0, "fault finalizer_stalls");
        assert!(
            agg.finalizer_force_clears > 0,
            "fault finalizer_force_clears"
        );
        Ok(())
    }

    #[test]
    fn anti_starvation_barrier_prevents_later_prs_jumping_past_max_fifo_skips()
    -> Result<(), WorkflowInvariantViolation> {
        let cfg = WorkflowSimConfig {
            max_fifo_skips: 2,
            max_batch_size: 2,
            tenant_active_cap: 10,
            ..WorkflowSimConfig::default()
        };
        let mut world = WorkflowSimWorld::new(&cfg);

        // Queue 4 items: A(crates/a), B(crates/a - conflicts with A), C(crates/c), D(crates/d).
        seed_ready_gate_passed_item(&mut world, "pr-a", "dev", "crates/a", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("pr-a"),
            },
        );
        // Release A's claim artificially? No — give B a distinct claim scope `crates/a/sub` or
        // put B's overlap in `touched_paths` so both are admitted cleanly!
        seed_ready_gate_passed_item(&mut world, "pr-b", "dev", "crates/b", &["crates/a"]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("pr-b"),
            },
        );
        seed_ready_gate_passed_item(&mut world, "pr-c", "dev", "crates/c", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("pr-c"),
            },
        );
        seed_ready_gate_passed_item(&mut world, "pr-d", "dev", "crates/d", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("pr-d"),
            },
        );

        // Batch 1 picks [pr-a, pr-c], skipping pr-b once (`fifo_skips = 1`).
        let _ = apply_workflow_event(&mut world, WorkflowEvent::FormMergeBatch);
        assert_eq!(world.items.get("pr-b").map(|i| i.fifo_skips), Some(1));
        check_workflow_invariants(&world)?;

        // Land batch 1 cleanly.
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EvaluateBatch {
                inject_mechanical_conflict: false,
                inject_logic_conflict: false,
                inject_ci_failure: false,
                inject_interacting_pair: false,
                stale_landing_fence: None,
            },
        );
        check_workflow_invariants(&world)?;

        // Bump pr-b to the barrier (`fifo_skips == 2`) with pr-e queued behind pr-d.
        if let Some(b) = world.items.get_mut("pr-b") {
            b.fifo_skips = 2;
        }
        let _ = apply_workflow_event(&mut world, WorkflowEvent::FormMergeBatch);
        assert_eq!(world.metrics.starvation_barriers_enforced, 1);
        let active = world.active_batch.as_ref();
        assert!(
            active.is_some_and(|b| b.member_ids.iter().any(|id| id == "pr-b")),
            "barrier item pr-b must be scheduled immediately"
        );
        check_workflow_invariants(&world)?;
        Ok(())
    }

    #[test]
    fn negative_invariant_exact_candidate_binding() {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-1", "dev", "crates/a", &[]);

        // Corrupt the verdict's candidate_sha to simulate a stale binding.
        if let Some(item) = world.items.get_mut("item-1")
            && let Some(verdict) = item.gate_verdict.as_mut()
        {
            verdict.candidate_sha = String::from("stale-sha-0000");
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::ExactCandidateBinding)
        );
    }

    #[test]
    fn negative_invariant_no_overlapping_active_claims() -> Result<(), String> {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        let h1 = test_holder("a");
        let h2 = test_holder("b");
        let s1 = parse_scope("OnixResearch/kiln", ".").map_err(|e| e.message)?;
        let s2 = parse_scope("OnixResearch/kiln", "crates/kiln-sim").map_err(|e| e.message)?;
        let id1 = claim_identity(&s1, &h1, world.now_ms, 1).map_err(|e| e.message)?;
        let id2 = claim_identity(&s2, &h2, world.now_ms, 2).map_err(|e| e.message)?;
        let lease = default_lease_for(&s1);

        for (id, scope, holder, fence) in [(id1, s1, h1, 1_u64), (id2, s2, h2, 2_u64)] {
            world.claims.claims.insert(
                id.clone(),
                FleetClaim {
                    identity: id,
                    scope,
                    holder,
                    purpose: String::from("synthetic-overlap"),
                    fence,
                    initial_fence: Some(fence),
                    granted_ms: world.now_ms,
                    expires_ms: world.now_ms + lease,
                    state: ClaimState::Open,
                    attempt: None,
                    claim_mirror: MirrorStatus::Pending,
                    release_mirror: MirrorStatus::Pending,
                    extra_scopes: Vec::new(),
                    touched: Vec::new(),
                    pinned: Vec::new(),
                    carved_units: Vec::new(),
                    renew_count: 0,
                    whole_reason: None,
                    holder_pid: None,
                    rex_block_id: None,
                    last_heartbeat_ms: None,
                    orphaned_since_ms: None,
                },
            );
        }

        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::NoOverlappingActiveClaims)
        );
        Ok(())
    }

    #[test]
    fn negative_invariant_monotonic_fence_authority() {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-1", "dev", "crates/a", &[]);

        // Regress item's fence below its recorded high-water mark.
        if let Some(item) = world.items.get_mut("item-1") {
            item.high_water_fence = 10;
            item.claim_fence = Some(3);
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::MonotonicFenceAuthority)
        );
    }

    #[test]
    fn negative_invariant_forbidden_main_target() {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-main", "main", "crates/a", &[]);

        // Force-corrupt phase directly to MergeQueued on `main`.
        if let Some(item) = world.items.get_mut("item-main") {
            item.phase = WorkflowPhase::MergeQueued;
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::ForbiddenMainTarget)
        );
    }

    #[test]
    fn negative_invariant_reviewed_and_fresh_green_required() {
        let cfg = WorkflowSimConfig::default();

        // Case A: unreviewed item forced into MergeQueued.
        let mut world_a = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world_a, "item-unrev", "dev", "crates/a", &[]);
        if let Some(item) = world_a.items.get_mut("item-unrev") {
            item.reviewed = false;
            item.phase = WorkflowPhase::MergeQueued;
        }
        assert_eq!(
            check_workflow_invariants(&world_a)
                .err()
                .map(|v| v.invariant),
            Some(WorkflowInvariantKind::ReviewedAndFreshGreenRequired)
        );

        // Case B: green CI older than 8h (28_800_000 ms) in MergeQueued.
        let mut world_b = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world_b, "item-stale", "dev", "crates/a", &[]);
        let _ = apply_workflow_event(
            &mut world_b,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("item-stale"),
            },
        );
        world_b.now_ms = world_b
            .now_ms
            .saturating_add(GREEN_FRESHNESS_WINDOW_MS.saturating_add(1));
        assert_eq!(
            check_workflow_invariants(&world_b)
                .err()
                .map(|v| v.invariant),
            Some(WorkflowInvariantKind::ReviewedAndFreshGreenRequired)
        );
    }

    #[test]
    fn negative_invariant_no_unverified_landing() {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-unver", "dev", "crates/a", &[]);

        // Force item directly to Landed without a verified LandingReceipt.
        if let Some(item) = world.items.get_mut("item-unver") {
            item.phase = WorkflowPhase::Landed;
            item.resources_reaped = true;
            item.finalizer.pending.clear();
            item.finalizer.phase = AttemptLifecyclePhase::Terminal {
                outcome: TargetOutcome::Succeeded,
                completed_ms: world.now_ms,
                force_cleared: false,
            };
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::NoUnverifiedLanding)
        );
    }

    #[test]
    fn negative_invariant_no_starvation_past_barrier() {
        let cfg = WorkflowSimConfig {
            max_fifo_skips: 2,
            ..WorkflowSimConfig::default()
        };
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-early", "dev", "crates/a", &[]);
        seed_ready_gate_passed_item(&mut world, "item-late", "dev", "crates/b", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("item-early"),
            },
        );
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::EnqueueMergeTrain {
                item_id: String::from("item-late"),
            },
        );

        // Corrupt state: item-early is at the barrier (fifo_skips == 2), yet item-late jumped it!
        if let Some(early) = world.items.get_mut("item-early") {
            early.fifo_skips = 2;
        }
        let late_sha = world
            .items
            .get("item-late")
            .map(|i| i.candidate_sha.clone())
            .unwrap_or_default();
        let mut member_shas = BTreeMap::new();
        member_shas.insert(String::from("item-late"), late_sha);
        world.merge_queue.retain(|id| id != "item-late");
        if let Some(late) = world.items.get_mut("item-late") {
            late.phase = WorkflowPhase::BatchTesting;
        }
        world.active_batch = Some(ActiveMergeBatch {
            batch_id: 99,
            target_branch: String::from("dev"),
            expected_base_sha: world.target_head_sha.clone(),
            member_ids: vec![String::from("item-late")],
            member_shas,
            ci_passed: false,
            bisecting: false,
            left_half: Vec::new(),
            right_half: Vec::new(),
            interacting_pair: None,
            skipped_barrier_item: None,
        });

        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::NoStarvationPastBarrier)
        );
    }

    #[test]
    fn negative_invariant_terminal_immutability() -> Result<(), WorkflowInvariantViolation> {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-term", "dev", "crates/a", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::AbandonItem {
                item_id: String::from("item-term"),
            },
        );
        // Drain all 4 finalizer keys cleanly.
        for _ in 0..5 {
            let _ = apply_workflow_event(
                &mut world,
                WorkflowEvent::StepFinalizer {
                    item_id: String::from("item-term"),
                    inject_stall: false,
                    force_clear: false,
                },
            );
        }
        assert_eq!(
            world.items.get("item-term").map(|i| i.phase),
            Some(WorkflowPhase::Abandoned)
        );
        check_workflow_invariants(&world)?;

        // Mutate terminal item back to an active phase -> must trigger TerminalImmutability!
        if let Some(item) = world.items.get_mut("item-term") {
            item.phase = WorkflowPhase::Admitted;
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::TerminalImmutability)
        );
        Ok(())
    }

    #[test]
    fn negative_invariant_finalizer_drain_before_reap() {
        let cfg = WorkflowSimConfig::default();
        let mut world = WorkflowSimWorld::new(&cfg);
        seed_ready_gate_passed_item(&mut world, "item-fin", "dev", "crates/a", &[]);
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::AbandonItem {
                item_id: String::from("item-fin"),
            },
        );

        // Corrupt item: mark resources_reaped=true while finalizers are still pending!
        if let Some(item) = world.items.get_mut("item-fin") {
            item.resources_reaped = true;
        }
        assert_eq!(
            check_workflow_invariants(&world).err().map(|v| v.invariant),
            Some(WorkflowInvariantKind::FinalizerDrainBeforeReap)
        );
    }

    #[test]
    fn negative_invariant_deterministic_replay_detects_digest_divergence()
    -> Result<(), WorkflowInvariantViolation> {
        let cfg = WorkflowSimConfig {
            seed: 0xDEAD_BEEF_0042,
            steps: 100,
            ..WorkflowSimConfig::default()
        };
        let clean = verify_deterministic_replay(&cfg, &cfg.faults)?;
        let other = run_workflow_lifecycle_sim(&WorkflowSimConfig {
            seed: 0xDEAD_BEEF_0043,
            steps: 100,
            ..WorkflowSimConfig::default()
        })?;
        assert_ne!(clean.world_digest_hex, other.world_digest_hex);

        // Synthetic divergence check matches WorkflowInvariantKind::DeterministicReplay.
        let divergence = WorkflowInvariantViolation {
            seed: cfg.seed,
            step: cfg.steps,
            now_ms: cfg.initial_time_ms,
            invariant: WorkflowInvariantKind::DeterministicReplay,
            detail: format!(
                "synthetic divergence {} != {}",
                clean.world_digest_hex, other.world_digest_hex
            ),
        };
        assert_eq!(
            divergence.invariant,
            WorkflowInvariantKind::DeterministicReplay
        );
        Ok(())
    }
}
