//! herdr execution adapter for Kiln's interactive agent fleet.
//!
//! Kiln owns which attempt runs next; this adapter owns where it runs. It
//! reads an operator inventory of machines and agent slots, chooses a
//! placement with the pure [`place`], and drives the pinned `herdr` CLI as
//! bounded child processes with a cleared environment: worktree creation,
//! agent start, prompt, status, transcript reads, interrupt and workspace
//! close. Every failure is classified as unavailable, rejected or unknown;
//! an unknown mutation must be reconciled by listing before any retry.
//! Agent output is untrusted data.

pub mod client;
pub mod hc;
pub mod inventory;
pub mod placement;
pub mod worktree;

pub use client::{
    AgentObservation, AgentStatus, CreatedWorktree, FailureClass, HerdrAgent, HerdrClient,
    HerdrFailure, HerdrPane, PaneScroll, PaneSize, StartedAgent, WorktreeEntry,
};
pub use hc::hc_run_args_with_dev_shell;
pub use inventory::{
    AgentKind, AgentSlots, HerdrBackend, HerdrEnvironment, HerdrInventory, HerdrMachine,
    INVENTORY_SCHEMA, detect_backend_from_executable,
};
pub use placement::{
    AGENT_NAME_PREFIX, DEFAULT_MAX_CPU_PERMILLE, DEFAULT_MAX_GPU_PERMILLE,
    DEFAULT_MAX_MEMORY_PERMILLE, DEFAULT_PRESSURE_TTL_MS, DEFAULT_REBALANCE_SCORE_MARGIN,
    HostPressure, KindCounts, MAX_PRESSURE_PERMILLE, MachineLoad, Occupancy, Placement,
    PressurePolicy, RebalanceDecision, RebalanceReason, agent_name, attempt_short, count_occupancy,
    evaluate_queued_rebalance, kiln_agent_name, parse_linux_proc_pressure, place,
    place_with_policy, valid_agent_name,
};
pub use worktree::{
    DEFAULT_NIX_PROGRAM, DEFAULT_WORKTREE_STATE_SUBDIR, DevShellConfig, MAX_DEV_SHELL_FLAGS,
    MAX_JJ_REVISION_BYTES, MAX_WORKTREE_SLUG_BYTES, WorktreeCommand, WorktreeProvisionSpec,
    WorktreeVcsKind, build_worktree_create_command, build_worktree_forget_command,
    canonical_worktree_path, git_worktree_add_args, git_worktree_remove_args,
    herdr_git_worktree_create_args, jj_workspace_add_args, jj_workspace_forget_args,
    valid_worktree_slug, validate_worktree_path, worktree_path_under_root, wrap_dev_shell_command,
};
