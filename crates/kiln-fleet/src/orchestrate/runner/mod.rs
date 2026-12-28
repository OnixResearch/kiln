//! The dispatch thread: one tick every `policy.tick_ms`.
//!
//! Each tick recovers expired attempts, sweeps claims, reconciles and
//! performs swarm mirror posts, observes live herdr sessions, asks the pure
//! core for effects (`fleet_plan`), performs them and records what it
//! performed (`fleet_record_issued`). Every decision is the core's; this
//! shell only performs effects and reports observations. Herdr outcomes that
//! are unknown are reconciled by listing before any retry.

pub mod placement {
    pub use crate::orchestrate::capacity::scheduler::*;
}

pub(crate) mod cycle;
pub(crate) mod effects;
pub(crate) mod helpers;
#[cfg(test)]
mod tests;

pub use self::cycle::{Dispatcher, ReconcileDriverMode, TickReport};
pub use self::helpers::{
    BRANCHFS_CARGO_TARGET_CACHE_KIND, BRANCHFS_FUSE_PROGRAM, BRANCHFS_STATE_SUBDIR,
    BranchFsAttemptWorkspaceInput, BranchFsAttemptWorkspaceSpec, CARGO_INCREMENTAL_DISABLED,
    CARGO_INCREMENTAL_ENV, CARGO_TARGET_DIR_ENV, DECISION_SUBJECT_PREFIX, EXPECTED_OUTPUT_SCHEMA,
    GresChoiceInput, HotplugRepoReconcileInput, INTERACTIVE_INVOCATION_BUDGET,
    INTERACTIVE_TOKEN_BUDGET, KILN_HOLDER_TOOL, MAX_INTERACTIVE_DEADLINE_MINUTES,
    MAX_INVENTORY_BYTES, MAX_MIRROR_POSTS_PER_TICK, MAX_REASON_CHARS,
    MAX_WORKTREE_CARGO_TARGET_DIR_BYTES, MachineChoiceInput, RUSTC_WRAPPER_ENV,
    SESSION_REFERENCE_KIND, SESSION_REFERENCE_NAMESPACE, SHORT_IDENTITY_CHARS, STOP_NOTE,
    WORKSPACE_CLOSED_KIND, WORKSPACE_IDENTITY_SCHEMA, WORKTREE_CARGO_TARGET_SUBDIR,
    WorkerBootEnvironment, WorkspaceIdentityInput, append_boot_environment_prompt,
    append_branchfs_workspace_prompt, bounded_deferred_log_fields, branchfs_attempt_workspace_spec,
    choose_machine, choose_machine_with_gres, choose_machine_with_policy, core_observation,
    free_slots, free_slots_with_overrides, git_base, interactive_plan, planned_machine,
    reconcile_hotplug_for_repository, summarize_observed_fleet_gres, work_scopes,
    worker_boot_environment, worker_boot_environment_with_mantle, workspace_identity,
    worktree_cargo_target_dir, worktree_path,
};
