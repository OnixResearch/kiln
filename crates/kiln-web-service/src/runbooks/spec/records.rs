//! Core registry, runbook definition, grant, notification, and stored binding types.

const DEFAULT_MAX_CONCURRENCY: u16 = 1;
const DEFAULT_MAX_CONCURRENCY_LIMIT: u16 = 8;
const DEFAULT_BUDGET_CAP: u64 = 16;
const DEFAULT_MAX_BUDGET_CAP: u64 = 256;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookRegistry {
    pub schema: String,
    pub runbooks: Vec<RunbookDefinition>,
    #[serde(default = "Vec::new")]
    pub grants: Vec<RunbookGrant>,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<RunbookNotificationProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookNotificationProfile {
    pub id: String,
    pub enabled: bool,
    #[serde(default = "Vec::new")]
    pub runbooks: Vec<String>,
    pub on_success: bool,
    pub on_failure: bool,
    #[serde(default = "default_true")]
    pub on_unknown: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub addresses: Vec<std::net::IpAddr>,
    pub bearer_secret_file: Option<std::path::PathBuf>,
    pub ca_certificate_file: Option<std::path::PathBuf>,
    pub allow_loopback: bool,
    pub allow_private: bool,
    pub timeout_ms: u64,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_resolver_candidates: usize,
}

impl RunbookNotificationProfile {
    #[must_use]
    pub fn applies_to(&self, runbook_id: &str) -> bool {
        self.runbooks.is_empty() || self.runbooks.iter().any(|id| id == runbook_id)
    }

    #[must_use]
    pub fn to_automation_profile(&self) -> crate::automation::NotificationProfile {
        crate::automation::NotificationProfile {
            id: self.id.clone(),
            project_id: "runbooks".to_owned(),
            enabled: self.enabled,
            on_success: self.on_success,
            on_failure: self.on_failure,
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            addresses: self.addresses.clone(),
            bearer_secret_file: self.bearer_secret_file.clone(),
            ca_certificate_file: self.ca_certificate_file.clone(),
            allow_loopback: self.allow_loopback,
            allow_private: self.allow_private,
            timeout_ms: self.timeout_ms,
            max_request_bytes: self.max_request_bytes,
            max_response_bytes: self.max_response_bytes,
            max_resolver_candidates: self.max_resolver_candidates,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookFanoutConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_one_u16")]
    pub default_max_concurrency: u16,
    #[serde(default = "default_max_concurrency_limit")]
    pub max_concurrency_limit: u16,
    #[serde(default = "default_budget_cap")]
    pub default_budget_cap: u64,
    #[serde(default = "default_max_budget_cap")]
    pub max_budget_cap: u64,
    #[serde(default = "default_max_targets")]
    pub max_targets: usize,
    #[serde(default = "Vec::new")]
    pub write_scopes: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_one_u16() -> u16 {
    DEFAULT_MAX_CONCURRENCY
}

fn default_max_concurrency_limit() -> u16 {
    DEFAULT_MAX_CONCURRENCY_LIMIT
}

fn default_budget_cap() -> u64 {
    DEFAULT_BUDGET_CAP
}

fn default_max_budget_cap() -> u64 {
    DEFAULT_MAX_BUDGET_CAP
}

fn default_max_targets() -> usize {
    kiln_core::implementation::MAX_FANOUT_TARGETS
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookDefinition {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub mode: super::super::RunbookMode,
    #[serde(default = "super::default_approval_gate")]
    pub approval_gate: super::ApprovalGate,
    pub lattice: RunbookLattice,
    #[serde(default = "Vec::new")]
    pub params: Vec<super::ParamDeclaration>,
    pub allowed_targets: Vec<RunbookTarget>,
    #[serde(
        default = "super::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fanout: Option<RunbookFanoutConfig>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookLattice {
    #[serde(
        default = "super::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub bundle_id: Option<String>,
    pub bundle_identity: String,
    pub workflow_name: String,
    pub workflow_revision: String,
    pub nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    #[serde(default = "Vec::new")]
    pub edges: Vec<kiln_adapter_github::profile::ConfigEdge>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookTarget {
    pub repository: String,
    pub project_id: String,
    pub references: Vec<String>,
    pub allow_commit_sha: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookGrant {
    pub principal: String,
    pub runbooks: Vec<String>,
    #[serde(
        default = "super::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub not_after_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookRunBinding {
    pub runbook_id: String,
    pub mode: super::super::RunbookMode,
    #[serde(default = "super::default_approval_gate")]
    pub approval_gate: super::ApprovalGate,
    pub target: String,
    #[serde(
        default = "super::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub lattice_bundle_id: Option<String>,
    pub lattice_bundle_identity: String,
    pub lattice_workflow_name: String,
    pub lattice_workflow_revision: String,
    pub params_identity: String,
    pub params: std::collections::BTreeMap<String, super::ParamValue>,
    pub env_bindings:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub source_env: std::collections::BTreeMap<String, String>,
}
