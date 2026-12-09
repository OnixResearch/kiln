//! Pure functional core + thin shell for enrolled-project Cairn auto-import
//! and Slurm coding-agent DAG wave launching.
//!
//! Pure functions own DAG topological planning (`plan_cairn_dag_order`),
//! allowlisted coding-agent command construction (`build_cairn_agent_command`),
//! and deterministic BLAKE3 work/wave identities. Thin shell functions perform
//! project/filesystem inspection, idempotent `Implementer` work-ledger
//! admission (`sync_project_cairns`, `sync_all_enrolled_cairns`), and Slurm
//! batch wave submission (`launch_slurm_cairn_dag`).

mod batch;
mod consts;
mod draft;
mod fault;
mod intake;
mod shell;
#[cfg(test)]
mod suite;
mod topo;

pub use self::batch::launch_slurm_cairn_dag;
pub use self::consts::{
    ALLOWED_CAIRN_AGENT_KINDS, CAIRN_AUTO_IMPORT_DOMAIN, DEFAULT_CAIRN_DAG_AGENT_KIND,
    DEFAULT_CAIRN_DAG_CPUS, DEFAULT_CAIRN_DAG_MEMORY_MB, DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES,
    DEFAULT_CAIRN_IMPORT_ATTEMPTS, DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT,
    DEFAULT_CAIRN_IMPORT_PRIORITY, DEFAULT_CAIRN_PROMOTE_MINUTES_PER_ATTEMPT,
    DEFAULT_DRY_RUN_PARTITION, GIT_HEAD_MAX_OUTPUT_BYTES, GIT_HEAD_RESOLVE_TIMEOUT_MS,
    MAX_GIT_COMMIT_HEX_BYTES, MAX_WORK_PATHS, MIN_GIT_COMMIT_HEX_BYTES, SLURM_CAIRN_WAVE_DOMAIN,
};
pub use self::draft::{
    AutoImportWorkOptions, CairnPromoteWorkParams, build_cairn_auto_import_work,
    build_cairn_auto_import_work_with_base, build_promoted_cairn_work,
};
pub use self::fault::CairnDagError;
pub use self::intake::{
    CairnSyncOptions, CairnTasksStatus, PlannedCairnSync, PromoteCairnChangeRequest,
    admit_planned_cairn_sync, admit_promoted_cairn_work, classify_tasks_markdown,
    infer_cairn_permitted_paths, infer_permitted_paths_from_docs, is_cairn_tasks_ready_to_archive,
    plan_project_cairn_sync, plan_promoted_cairn_work, promote_cairn_change_work,
    sync_all_enrolled_cairns, sync_project_cairns,
};
pub use self::shell::{
    build_cairn_agent_command, cairn_stage_str, git_base_ref, is_cairn_change_eligible,
    parse_git_head_commit, resolve_checkout_git_head, select_canonical_checkout_rev,
};
pub use self::topo::{
    deterministic_cairn_auto_import_id, deterministic_cairn_wave_id, plan_cairn_dag_order,
    validate_cairn_agent_kind,
};
