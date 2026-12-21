//! Named constants and explicit default constructors for dispatch.

#[path = "gres.rs"]
pub(crate) mod gres;

/// Holder tool of the claims Kiln takes for its own attempts.
pub const KILN_HOLDER_TOOL: &str = "kiln";
/// Interactive agents are not token-metered by Kiln; the plan declares the
/// admitted maximum explicitly.
pub const INTERACTIVE_TOKEN_BUDGET: u64 = kiln_impl_core::MAX_DISPATCH_TOKENS;
/// One interactive session is one invocation.
pub const INTERACTIVE_INVOCATION_BUDGET: u32 = 1;
/// Upper bound of an interactive plan's deadline; the work budget may be lower.
pub const MAX_INTERACTIVE_DEADLINE_MINUTES: u32 = 24 * 60;
pub const WORKSPACE_IDENTITY_SCHEMA: &str = "kiln.fleet-dispatch-workspace.v1";
pub const EXPECTED_OUTPUT_SCHEMA: &str =
    kiln_implementer::verification::HERDR_CANDIDATE_RECEIPT_SCHEMA;
/// External reference recorded as the attempt's execution.
pub const SESSION_REFERENCE_NAMESPACE: &str = "herdr";
pub const SESSION_REFERENCE_KIND: &str = "fleet-session";
pub const WORKSPACE_CLOSED_KIND: &str = "workspace-closed";
pub const MAX_MIRROR_POSTS_PER_TICK: usize = 16;
pub const MAX_INVENTORY_BYTES: u64 = 1_024 * 1_024;
pub const STOP_NOTE: &str = "attempt ended";
pub const DECISION_SUBJECT_PREFIX: &str = "DECISION";
/// Characters of an identity used in human-facing labels.
pub const SHORT_IDENTITY_CHARS: usize = 12;
/// Characters of a stored failure reason.
pub const MAX_REASON_CHARS: usize = 400;
/// Subdirectory inside each Kiln-managed worktree for its isolated Cargo target directory.
pub const WORKTREE_CARGO_TARGET_SUBDIR: &str = ".kiln-target";
/// Canonical off-FUSE cache kind for BranchFS + Pijul `CARGO_TARGET_DIR`
/// (`<cache_root>/<branch_id>/cargo-target`).
pub const BRANCHFS_CARGO_TARGET_CACHE_KIND: &str =
    kiln_adapter_herdr::DEFAULT_BRANCHFS_CARGO_CACHE_KIND;
/// Canonical relative state directory under `$HOME` for BranchFS + Pijul state.
pub const BRANCHFS_STATE_SUBDIR: &str = kiln_adapter_herdr::DEFAULT_BRANCHFS_STATE_SUBDIR;
/// Default CLI executable name for BranchFS + Pijul mounts and control operations.
pub const BRANCHFS_FUSE_PROGRAM: &str = kiln_adapter_herdr::DEFAULT_BRANCHFS_FUSE_PROGRAM;
/// Environment variable controlling Cargo's build output directory.
pub const CARGO_TARGET_DIR_ENV: &str = "CARGO_TARGET_DIR";
/// Environment variable controlling Cargo's incremental compilation mode.
pub const CARGO_INCREMENTAL_ENV: &str = "CARGO_INCREMENTAL";
/// Disabled value for `CARGO_INCREMENTAL` to prevent concurrent incremental races.
pub const CARGO_INCREMENTAL_DISABLED: &str = "0";
/// Environment variable for shared rustc compilation caching (`kache`/`sccache`).
pub const RUSTC_WRAPPER_ENV: &str = "RUSTC_WRAPPER";
/// Maximum byte length of a validated worktree Cargo target directory path.
pub const MAX_WORKTREE_CARGO_TARGET_DIR_BYTES: usize =
    kiln_adapter_herdr::inventory::MAX_PATH_BYTES;
/// Bounded number of planned reconcile actions included per structured telemetry log.
pub(crate) const MAX_RECONCILE_LOG_ACTIONS: usize = 16;
/// Maximum number of deferred items sampled into one `dispatch.deferred` log line.
pub(crate) const MAX_LOGGED_DEFERRED_ITEMS: usize = 8;
/// Maximum number of distinct deferral reasons included in `dispatch.deferred` summary counts.
pub(crate) const MAX_LOGGED_DEFERRED_REASONS: usize = 8;
/// Maximum byte length of a single deferral reason emitted in structured logs.
pub(crate) const MAX_LOGGED_REASON_BYTES: usize = 128;
/// Maximum number of items sampled into `dispatch.tick` / `dispatch.expired` / `claims.swept`.
pub(crate) const MAX_LOGGED_TICK_ITEMS: usize = 8;
/// Explicit upper tick bound for the long-running dispatch loop.
pub(crate) const MAX_DISPATCH_TICKS: u64 = 100_000_000_000_000;

/// Construct the canonical Herdr resource pressure policy explicitly.
#[must_use]
pub(crate) const fn default_pressure_policy() -> kiln_adapter_herdr::PressurePolicy {
    kiln_adapter_herdr::PressurePolicy {
        max_cpu_permille: kiln_adapter_herdr::DEFAULT_MAX_CPU_PERMILLE,
        max_memory_permille: kiln_adapter_herdr::DEFAULT_MAX_MEMORY_PERMILLE,
        max_gpu_permille: kiln_adapter_herdr::DEFAULT_MAX_GPU_PERMILLE,
        stale_after_ms: kiln_adapter_herdr::DEFAULT_PRESSURE_TTL_MS,
        rebalance_margin: kiln_adapter_herdr::DEFAULT_REBALANCE_SCORE_MARGIN,
        require_fresh_pressure: false,
    }
}

/// Construct the canonical handoff instructions explicitly.
#[must_use]
pub(crate) fn default_handoff_instructions() -> kiln_fleet_core::HandoffInstructions {
    kiln_fleet_core::HandoffInstructions {
        mcp_tool: kiln_fleet_core::DEFAULT_HANDOFF_MCP_TOOL.to_owned(),
        cli: kiln_fleet_core::DEFAULT_HANDOFF_CLI.to_owned(),
    }
}
