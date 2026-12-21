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
pub mod gres;
pub mod hc;
pub mod inventory;
pub mod placement;
pub mod worktree;

pub use client::{
    AgentObservation, AgentStatus, CreatedWorktree, FailureClass, HerdrAgent, HerdrClient,
    HerdrFailure, HerdrPane, PaneScroll, PaneSize, StartedAgent, WorktreeEntry,
};
pub use gres::{
    AcceleratorGresDescriptor, AcceleratorKind, ActiveAcceleratorLease, COMPUTE_OFFER_V1_SCHEMA,
    ComputeOfferV1, FleetGresSummary, GresPlacementDecision, GresPlacementInput,
    HotplugEvictionReason, HotplugReconcileInput, HotplugState, HotplugTransition,
    InterconnectKind, InterconnectLink, MAX_ACCELERATORS_PER_HOST, MAX_EXACT_VRAM_MIB,
    MAX_GRES_TOKEN_BYTES, MAX_KV_CACHE_PREFIXES, MAX_PEER_LINKS, MAX_SPILLOVER_PEERS,
    MAX_WARM_MODEL_DIGESTS, MIN_SPILLOVER_BANDWIDTH_GBPS, MIN_SPILLOVER_MTU_BYTES,
    WorkloadGresRequirement, WorkloadProfile, is_valid_bao_digest, normalize_bao_digest,
    place_with_gres, reconcile_hotplug_offers, summarize_fleet_gres,
};
pub use hc::{HC_DEFAULT_WORKSPACE_ID, hc_run_args_with_dev_shell};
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
    BRANCHFS_DENIED_PREFIXES, BranchFsMountSpec, BranchFsWorkspaceLayout,
    DEFAULT_BRANCHFS_CARGO_CACHE_KIND, DEFAULT_BRANCHFS_FUSE_PROGRAM,
    DEFAULT_BRANCHFS_STATE_SUBDIR, DEFAULT_NIX_PROGRAM, DEFAULT_WORKTREE_STATE_SUBDIR,
    DevShellConfig, MAX_BRANCHFS_ALLOW_PREFIX_BYTES, MAX_BRANCHFS_ALLOW_PREFIXES,
    MAX_BRANCHFS_CHANGE_HASH_BYTES, MAX_BRANCHFS_CHANNEL_BYTES, MAX_BRANCHFS_COMPOSE_CHANGES,
    MAX_BRANCHFS_MESSAGE_BYTES, MAX_DEV_SHELL_FLAGS, MAX_JJ_REVISION_BYTES,
    MAX_WORKTREE_SLUG_BYTES, WorktreeCommand, WorktreeProvisionSpec, WorktreeVcsKind,
    branchfs_abort_args, branchfs_compose_args, branchfs_export_delta_args,
    branchfs_layout_under_root, branchfs_mount_args, build_branchfs_abort_command,
    build_branchfs_mount_command, build_worktree_create_command, build_worktree_forget_command,
    canonical_branchfs_layout, canonical_worktree_path, git_worktree_add_args,
    git_worktree_remove_args, herdr_git_worktree_create_args, jj_workspace_add_args,
    jj_workspace_forget_args, valid_worktree_slug, validate_branchfs_allow_prefix,
    validate_worktree_path, worktree_path_under_root, wrap_dev_shell_command,
};
