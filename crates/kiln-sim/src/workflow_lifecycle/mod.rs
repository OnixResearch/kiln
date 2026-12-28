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

mod batch;
mod finalizers;
mod invariants;
mod model;
mod runner;
#[cfg(test)]
mod tests;
mod transitions;

pub use invariants::check_workflow_invariants;
pub use model::{
    ALLOWED_MERGE_TARGET_BRANCH, ActiveMergeBatch, CairnGateStage, DEFAULT_MAX_BATCH_SIZE,
    DEFAULT_MAX_FIFO_SKIPS, DEFAULT_PIPELINE_REV, DEFAULT_TENANT_ACTIVE_CAP,
    DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS, DEFAULT_WORKFLOW_REPO, DEFAULT_WORKFLOW_SIM_SEED,
    DEFAULT_WORKFLOW_SIM_STEPS, EjectionReason, ExecutionBackend, GREEN_FRESHNESS_WINDOW_MS,
    GateVerdict, LandingReceipt, MECHANICAL_REGEN_ALLOWLIST, PlannedTerminalOutcome,
    TerminalSnapshot, WorkflowAction, WorkflowAuditRecord, WorkflowEvent, WorkflowFaultConfig,
    WorkflowInvariantKind, WorkflowInvariantViolation, WorkflowItem, WorkflowMetrics,
    WorkflowPhase, WorkflowSimConfig, WorkflowSimReport, WorkflowSimWorld, WorkflowTraceEntry,
    compute_candidate_set_id, compute_candidate_sha, compute_head_sha, is_forbidden_merge_target,
    is_mechanical_regen_path,
};
pub use runner::{
    compute_workflow_trace_digest_hex, compute_workflow_world_digest_hex,
    run_workflow_lifecycle_sim, run_workflow_lifecycle_sim_with_faults,
    verify_deterministic_replay,
};
pub use transitions::apply_workflow_event;
