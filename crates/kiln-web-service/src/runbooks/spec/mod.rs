//! Runbook registry data types, constants, and API payloads.

mod fields;
mod payloads;
mod records;

pub const RUNBOOK_REGISTRY_SCHEMA: &str = "kiln.runbook-registry.v1";
pub const RUNBOOKS_VIEW_SCHEMA: &str = "kiln.web-runbooks-view.v1";
pub const RUNBOOK_DISPATCH_RESULT_SCHEMA: &str = "kiln.runbook-dispatch-result.v1";
pub const RUNBOOK_PREVIEW_SCHEMA: &str = "kiln.runbook-preview.v1";
pub const PARAM_ENV_PREFIX: &str = "LATTICE_PARAM_";

pub const MAX_PROFILE_BYTES: usize = 1_048_576;
pub const MAX_RUNBOOKS: usize = 64;
pub const MAX_PARAMS: usize = 16;
pub const MAX_PARAM_BINDINGS: usize = 8;
pub const MAX_ENUM_VALUES: usize = 32;
pub const MAX_TARGETS: usize = 64;
pub const MAX_TARGET_REFS: usize = 64;
pub const MAX_GRANTS: usize = 128;
pub const MAX_GRANT_RUNBOOKS: usize = 64;
pub const MAX_NOTIFICATIONS: usize = 32;
pub const MAX_RELATIVE_PATH_BYTES: usize = 256;
pub const MAX_NODES: usize = 32;
pub const MAX_EDGES: usize = 64;
pub const MAX_PARAM_ENV_VALUE_BYTES: usize = 256;

pub use self::fields::{
    ParamBinding, ParamDeclaration, ParamError, ParamType, ParamValue, ResolvedParams,
};
pub use self::payloads::{
    DispatchRunbookRequest, RunbookDispatchResponse, RunbookListResponse, RunbookParamView,
    RunbookPreviewBudget, RunbookPreviewEdge, RunbookPreviewNode, RunbookPreviewRequest,
    RunbookPreviewResponse, RunbookPreviewTarget, RunbookSummaryView, RunbookTargetView,
};
pub use self::records::{
    RunbookDefinition, RunbookFanoutConfig, RunbookGrant, RunbookLattice,
    RunbookNotificationProfile, RunbookRegistry, RunbookRunBinding, RunbookTarget,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalGate {
    #[default]
    None,
    KilnPublication,
}

pub(super) fn default_none<T>() -> Option<T> {
    None
}

pub(super) fn default_approval_gate() -> ApprovalGate {
    ApprovalGate::None
}
