//! Named constants, defaults, and compile-time invariant assertions for
//! Cairn auto-import and Slurm coding-agent DAG execution.

/// Allowlisted coding-agent kinds accepted for Slurm Cairn DAG execution (re-exported from `kiln-fleet-core`).
pub use kiln_fleet_core::action_witnesses::{
    ALLOWED_CAIRN_AGENT_KINDS, DEFAULT_CAIRN_DAG_AGENT_KIND,
};
/// Default CPU count per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_CPUS: u32 = 4;
/// Default memory (MiB) per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_MEMORY_MB: u64 = 8_192;
/// Default wall-clock limit (minutes) per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES: u32 = 60;
/// Default fallback partition label used only for dry-run planning when Slurm is unconfigured.
pub const DEFAULT_DRY_RUN_PARTITION: &str = "default";
/// Default attempt budget for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_ATTEMPTS: u8 = 3;
/// Default per-attempt wall-clock minutes for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT: u32 = 30;
/// Default work priority (`1..=255`) for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_PRIORITY: u8 = 50;
/// Domain tag for deterministic Cairn auto-import BLAKE3 work identities.
pub const CAIRN_AUTO_IMPORT_DOMAIN: &str = "kiln.cairn-auto-import.v1";
/// Domain tag for deterministic Slurm Cairn DAG wave BLAKE3 identifiers.
pub const SLURM_CAIRN_WAVE_DOMAIN: &str = "kiln.slurm.cairn-dag-wave.v1";
/// Minimum hex length of an exact git commit SHA (SHA-1).
pub const MIN_GIT_COMMIT_HEX_BYTES: usize = 40;
/// Maximum hex length of an exact git commit SHA (SHA-256).
pub const MAX_GIT_COMMIT_HEX_BYTES: usize = 64;
/// Bounded timeout for read-only `git rev-parse --verify HEAD`.
pub const GIT_HEAD_RESOLVE_TIMEOUT_MS: u64 = 5_000;
/// Maximum output bytes accepted from `git rev-parse --verify HEAD`.
pub const GIT_HEAD_MAX_OUTPUT_BYTES: usize = 4_096;
/// Default per-attempt wall-clock minutes for promoted Cairn work items.
pub const DEFAULT_CAIRN_PROMOTE_MINUTES_PER_ATTEMPT: u32 = 30;
/// Maximum number of inferred or admitted `permitted_paths` per work item.
pub const MAX_WORK_PATHS: usize = kiln_impl_core::MAX_PATHS;

pub(super) const MAX_DAG_NODES: usize = 1_024;
pub(super) const MAX_SYNC_PROJECTS: usize = 1_024;
pub(super) const MAX_SYNC_CHANGES: usize = 1_024;
pub(super) const MAX_PROJECT_SLUG_CHARS: usize = 100;
pub(super) const WAVE_ID_HEX_CHARS: usize = 16;
pub(super) const MAX_CAIRN_INFER_DOC_BYTES: u64 = 256 * 1_024;
pub(super) const MAX_CAIRN_INFER_DOC_LIMIT: usize = 256 * 1_024;
pub(super) const MAX_CAIRN_INFER_CANDIDATES: usize = 4_096;

const _: () = {
    assert!(DEFAULT_CAIRN_DAG_CPUS > 0);
    assert!(DEFAULT_CAIRN_DAG_MEMORY_MB >= crate::config::MIN_SLURM_MEMORY_MB);
    assert!(DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES > 0);
    assert!(DEFAULT_CAIRN_IMPORT_ATTEMPTS > 0);
    assert!(DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT > 0);
    assert!(DEFAULT_CAIRN_IMPORT_PRIORITY > 0);
    assert!(MIN_GIT_COMMIT_HEX_BYTES == 40);
    assert!(MAX_GIT_COMMIT_HEX_BYTES == 64);
    assert!(GIT_HEAD_RESOLVE_TIMEOUT_MS > 0);
    assert!(MAX_WORK_PATHS > 0);
    assert!(MAX_WORK_PATHS <= kiln_impl_core::MAX_PATHS);
    assert!(MAX_DAG_NODES > 0);
    assert!(MAX_SYNC_PROJECTS > 0);
    assert!(MAX_SYNC_CHANGES > 0);
};
