//! Work-ledger promotion and idempotent Cairn auto-import operations.

mod elevate;
mod ingest;
mod paths;

pub use self::elevate::{
    admit_promoted_cairn_work, plan_promoted_cairn_work, promote_cairn_change_work,
};
pub use self::ingest::{
    PlannedCairnSync, admit_planned_cairn_sync, plan_project_cairn_sync, sync_all_enrolled_cairns,
    sync_project_cairns,
};
pub use self::paths::{
    CairnTasksStatus, classify_tasks_markdown, infer_cairn_permitted_paths,
    infer_permitted_paths_from_docs, is_cairn_tasks_ready_to_archive,
};
pub(super) use self::paths::sanitize_permitted_paths;

/// Input parameters for [`promote_cairn_change_work`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromoteCairnChangeRequest<'a> {
    pub change_id: &'a str,
    pub summary: &'a str,
    pub priority: u8,
    pub permitted_paths: Vec<String>,
    pub interactive: bool,
    pub budget_attempts: u8,
    pub caller_actor: &'a str,
    pub verification_profile: Option<kiln_types::ContentId>,
}

/// Shared execution options for [`sync_project_cairns`] and [`sync_all_enrolled_cairns`].
#[derive(Clone, Copy, Debug)]
pub struct CairnSyncOptions<'a> {
    pub enrolled_actors: &'a std::collections::BTreeSet<String>,
    pub caller_actor: &'a str,
    pub include_incomplete: bool,
    pub now_ms: u64,
    pub capture: Option<&'a crate::config::CaptureConfig>,
}
