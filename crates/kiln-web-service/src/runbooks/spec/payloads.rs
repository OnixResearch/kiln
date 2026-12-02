//! Request, list, dispatch, and preview wire payloads.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchRunbookRequest {
    pub request_id: String,
    pub target: String,
    #[serde(default = "std::collections::BTreeMap::new")]
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookListResponse {
    pub schema: &'static str,
    pub configured: bool,
    pub principal: String,
    pub runbooks: Vec<RunbookSummaryView>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookSummaryView {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub mode: super::super::RunbookMode,
    pub approval_gate: super::ApprovalGate,
    pub lattice_bundle_id: Option<String>,
    pub lattice_bundle_identity: String,
    pub lattice_workflow_name: String,
    pub lattice_workflow_revision: String,
    pub params: Vec<RunbookParamView>,
    pub allowed_targets: Vec<RunbookTargetView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fanout: Option<super::RunbookFanoutConfig>,
    pub can_dispatch: bool,
    pub dispatch_refusal: Option<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookParamView {
    pub name: String,
    pub kind: &'static str,
    pub required: bool,
    pub default: Option<super::ParamValue>,
    pub enum_values: Option<Vec<String>>,
    pub integer_min: Option<i64>,
    pub integer_max: Option<i64>,
    pub relative_path_max_bytes: Option<usize>,
    pub bindings: Vec<super::ParamBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookTargetView {
    pub repository: String,
    pub project_id: String,
    pub references: Vec<String>,
    pub allow_commit_sha: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct RunbookDispatchResponse {
    pub schema: &'static str,
    pub request_id: String,
    pub replayed: bool,
    pub runbook_id: String,
    pub mode: super::super::RunbookMode,
    pub approval_gate: super::ApprovalGate,
    pub target: String,
    pub project_id: String,
    pub source_revision: String,
    pub lattice_bundle_id: Option<String>,
    pub lattice_bundle_identity: String,
    pub lattice_workflow_name: String,
    pub lattice_workflow_revision: String,
    pub params_identity: String,
    pub params: std::collections::BTreeMap<String, super::ParamValue>,
    pub env_bindings:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub source_env: std::collections::BTreeMap<String, String>,
    pub run_id: String,
    pub run: crate::engine::model::RunView,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookPreviewRequest {
    #[serde(default = "super::default_none")]
    pub target: Option<String>,
    #[serde(default = "Vec::new")]
    pub targets: Vec<String>,
    #[serde(default = "Vec::new")]
    pub target_globs: Vec<String>,
    #[serde(default = "std::collections::BTreeMap::new")]
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default = "super::default_none")]
    pub max_concurrency: Option<u16>,
    #[serde(default = "super::default_none")]
    pub budget_cap: Option<u64>,
    #[serde(default = "super::default_none")]
    pub claim_policy: Option<kiln_core::implementation::FanoutClaimPolicy>,
    #[serde(default = "super::default_none")]
    pub scope_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookPreviewNode {
    pub id: String,
    pub kind: String,
    pub effect_class: String,
    pub adapter_kind: String,
    pub operation_identity: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookPreviewEdge {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookPreviewTarget {
    pub project_id: String,
    pub repository: String,
    pub target: String,
    pub resolved_reference: String,
    pub source_revision: String,
    pub write_scopes: Vec<String>,
    pub claim_conflict: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookPreviewBudget {
    pub max_concurrency: u16,
    pub budget_cap: u64,
    pub unit_cost: u64,
    pub estimated_units: u64,
    pub within_budget: bool,
    pub max_runs_available: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RunbookPreviewResponse {
    pub schema: &'static str,
    pub dry_run: bool,
    pub grants_authority: bool,
    pub runbook_id: String,
    pub mode: super::super::RunbookMode,
    pub approval_gate: super::ApprovalGate,
    pub can_dispatch: bool,
    pub dispatch_refusal: Option<&'static str>,
    pub bundle_pin_verified: bool,
    pub bundle_id: Option<String>,
    pub bundle_identity: String,
    pub workflow_name: String,
    pub workflow_revision: String,
    pub nodes: Vec<RunbookPreviewNode>,
    pub edges: Vec<RunbookPreviewEdge>,
    pub params_identity: String,
    pub params: std::collections::BTreeMap<String, super::ParamValue>,
    pub env_bindings:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub targets: Vec<RunbookPreviewTarget>,
    pub budget: RunbookPreviewBudget,
    pub non_claims: Vec<&'static str>,
}
