//! Reviewed runbook registry, parameter validation, target resolution, and RBAC grants.

#[cfg(test)]
mod fixtures;
mod inputs;
mod package;
mod policy;
mod screen;
mod spec;
#[cfg(test)]
mod tests;

pub mod bundle {
    pub use super::package::*;
}

pub use kiln_review_service::rollups::RunbookMode;

pub use self::inputs::resolve_params;
pub use self::policy::syntax::{
    is_hex40, is_hex64, match_project, parse_target, resolve_target_rule, valid_param_env_key,
    valid_param_name, valid_relative_path, valid_runbook_id, valid_write_scope_path,
    validate_stored_binding,
};
pub use self::spec::{
    ApprovalGate, DispatchRunbookRequest, MAX_EDGES, MAX_ENUM_VALUES, MAX_GRANT_RUNBOOKS,
    MAX_GRANTS, MAX_NODES, MAX_NOTIFICATIONS, MAX_PARAM_BINDINGS, MAX_PARAM_ENV_VALUE_BYTES,
    MAX_PARAMS, MAX_PROFILE_BYTES, MAX_RELATIVE_PATH_BYTES, MAX_RUNBOOKS, MAX_TARGET_REFS,
    MAX_TARGETS, PARAM_ENV_PREFIX, ParamBinding, ParamDeclaration, ParamError, ParamType,
    ParamValue, RUNBOOK_DISPATCH_RESULT_SCHEMA, RUNBOOK_PREVIEW_SCHEMA, RUNBOOK_REGISTRY_SCHEMA,
    RUNBOOKS_VIEW_SCHEMA, ResolvedParams, RunbookDefinition, RunbookDispatchResponse,
    RunbookFanoutConfig, RunbookGrant, RunbookLattice, RunbookListResponse,
    RunbookNotificationProfile, RunbookParamView, RunbookPreviewBudget, RunbookPreviewEdge,
    RunbookPreviewNode, RunbookPreviewRequest, RunbookPreviewResponse, RunbookPreviewTarget,
    RunbookRegistry, RunbookRunBinding, RunbookSummaryView, RunbookTarget, RunbookTargetView,
};
