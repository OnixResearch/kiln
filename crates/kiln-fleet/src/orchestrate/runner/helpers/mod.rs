//! Pure helpers and constants for the dispatch runner.

pub(crate) mod blueprint;
pub(crate) mod constants;
pub(crate) mod fairness;
pub(crate) mod format;
pub(crate) mod routing;

pub use self::blueprint::{
    BranchFsAttemptWorkspaceInput, BranchFsAttemptWorkspaceSpec, WorkerBootEnvironment,
    WorkspaceIdentityInput, append_boot_environment_prompt, append_branchfs_workspace_prompt,
    branchfs_attempt_workspace_spec, git_base, interactive_plan, planned_machine, work_scopes,
    worker_boot_environment, worker_boot_environment_with_mantle, workspace_identity,
    worktree_cargo_target_dir, worktree_path,
};
pub use self::constants::gres::{
    GresChoiceInput, HotplugRepoReconcileInput, choose_machine_with_gres,
    reconcile_hotplug_for_repository, summarize_observed_fleet_gres,
};
pub use self::constants::{
    BRANCHFS_CARGO_TARGET_CACHE_KIND, BRANCHFS_FUSE_PROGRAM, BRANCHFS_STATE_SUBDIR,
    CARGO_INCREMENTAL_DISABLED, CARGO_INCREMENTAL_ENV, CARGO_TARGET_DIR_ENV,
    DECISION_SUBJECT_PREFIX, EXPECTED_OUTPUT_SCHEMA, INTERACTIVE_INVOCATION_BUDGET,
    INTERACTIVE_TOKEN_BUDGET, KILN_HOLDER_TOOL, MAX_INTERACTIVE_DEADLINE_MINUTES,
    MAX_INVENTORY_BYTES, MAX_MIRROR_POSTS_PER_TICK, MAX_REASON_CHARS,
    MAX_WORKTREE_CARGO_TARGET_DIR_BYTES, RUSTC_WRAPPER_ENV, SESSION_REFERENCE_KIND,
    SESSION_REFERENCE_NAMESPACE, SHORT_IDENTITY_CHARS, STOP_NOTE, WORKSPACE_CLOSED_KIND,
    WORKSPACE_IDENTITY_SCHEMA, WORKTREE_CARGO_TARGET_SUBDIR,
};
pub use self::format::{bounded_deferred_log_fields, core_observation};
pub use self::routing::{
    MachineChoiceInput, choose_machine, choose_machine_with_policy, free_slots,
    free_slots_with_overrides,
};
