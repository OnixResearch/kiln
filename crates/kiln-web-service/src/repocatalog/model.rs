pub(super) const STORE_SCHEMA: &str = "kiln.repository-catalog-store.v1";

const fn default_vec<T>() -> Vec<T> {
    Vec::new()
}

const fn default_none<T>() -> Option<T> {
    None
}

const fn default_zero() -> usize {
    0
}

const fn default_false() -> bool {
    false
}

const fn default_empty_string() -> String {
    String::new()
}

/// Configured `sources.json` entry projected into the catalog observer.
#[derive(Clone, Debug)]
pub struct ConfiguredSource {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub path: std::path::PathBuf,
    pub executable: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug)]
pub(super) struct ConfiguredProject {
    pub(super) repository_path: std::path::PathBuf,
}

impl From<&crate::profile::ProjectProfile> for ConfiguredProject {
    fn from(project: &crate::profile::ProjectProfile) -> Self {
        Self {
            repository_path: project.repository_path.clone(),
        }
    }
}

/// Per-host census summary in `GET /api/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HostCensusSummary {
    pub machine: String,
    pub health: kiln_ci_core::repository_catalog::CopyHealth,
    pub copy_count: usize,
    pub dirty_count: usize,
    pub cairn_count: u32,
    pub error: Option<String>,
    pub observed_at_ms: Option<u64>,
}

/// Aggregated summary counts across reconciled repositories.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatalogSummary {
    pub total: usize,
    pub synced: usize,
    pub diverged: usize,
    pub dirty: usize,
    pub unknown: usize,
    pub local_only: usize,
    pub total_local_copies: usize,
    pub total_cairns: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceHealthStatus {
    pub configured: bool,
    pub available: bool,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<String>>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatalogSourcesStatus {
    pub catalog: SourceHealthStatus,
    pub local_scan: SourceHealthStatus,
    pub fleet: SourceHealthStatus,
}

/// Full response body for `GET /api/repositories` and `POST /api/repositories/refresh`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RepositoriesResponse {
    pub schema: &'static str,
    pub generated_at_ms: u64,
    pub repositories: Vec<kiln_ci_core::repository_catalog::RepositoryRecord>,
    pub hosts: Vec<HostCensusSummary>,
    pub summary: CatalogSummary,
    pub sources: CatalogSourcesStatus,
    pub bounded: bool,
    pub truncated: bool,
    pub non_claims: Vec<String>,
}

/// Response body for catalog mutations (`import`, `mirrors`, `remove`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MutationResponse {
    pub schema: String,
    pub action: String,
    pub repository: kiln_ci_core::repository_catalog::RepositoryRecord,
    pub already_recorded: bool,
    pub request_id: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordedRequestEntry {
    pub(super) request_id: String,
    pub(super) fingerprint: String,
    pub(super) status: u16,
    pub(super) response: MutationResponse,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogStore {
    pub(super) schema: String,
    pub(super) records: Vec<kiln_ci_core::repository_catalog::RepositoryRecord>,
    #[serde(default = "default_vec")]
    pub(super) requests: Vec<RecordedRequestEntry>,
}

impl Default for CatalogStore {
    fn default() -> Self {
        Self {
            schema: STORE_SCHEMA.to_owned(),
            records: Vec::new(),
            requests: Vec::new(),
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportRequest {
    pub(super) provider: kiln_ci_core::repository_catalog::RemoteProvider,
    pub(super) role: kiln_ci_core::repository_catalog::RemoteRole,
    pub(super) url: String,
    #[serde(default = "default_none")]
    pub(super) label: Option<String>,
    #[serde(default = "default_none")]
    pub(super) default_ref: Option<String>,
    #[serde(default = "default_none")]
    pub(super) attach_to: Option<String>,
    pub(super) request_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AttachMirrorRequest {
    pub(super) provider: kiln_ci_core::repository_catalog::RemoteProvider,
    pub(super) role: kiln_ci_core::repository_catalog::RemoteRole,
    pub(super) url: String,
    #[serde(default = "default_none")]
    pub(super) default_ref: Option<String>,
    pub(super) request_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RemoveRequest {
    pub(super) reason: String,
    pub(super) request_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RefreshRequest {}

#[derive(Clone, Debug, serde::Deserialize)]
pub(super) struct FleetHostPayload {
    pub(super) machine: String,
    pub(super) health: kiln_ci_core::repository_catalog::CopyHealth,
    #[serde(default = "default_none")]
    pub(super) error: Option<String>,
    #[serde(default = "default_zero")]
    pub(super) copy_count: usize,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub(super) struct FleetRepositoriesPayload {
    #[serde(default = "default_empty_string")]
    pub(super) schema: String,
    #[serde(default = "default_none")]
    pub(super) observed_at_ms: Option<u64>,
    #[serde(default = "default_vec")]
    pub(super) hosts: Vec<FleetHostPayload>,
    #[serde(default = "default_vec")]
    pub(super) copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    #[serde(default = "default_false")]
    pub(super) truncated: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalObservation {
    pub(super) copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub(super) ci_paths: std::collections::BTreeSet<String>,
    pub(super) source_paths: std::collections::BTreeSet<String>,
    pub(super) truncated: bool,
    pub(super) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct FleetObservation {
    pub(super) configured: bool,
    pub(super) available: bool,
    pub(super) hosts: Vec<FleetHostPayload>,
    pub(super) copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub(super) observed_at_ms: Option<u64>,
    pub(super) truncated: bool,
    pub(super) error: Option<String>,
}

pub(super) struct CombinedObservation {
    pub(super) local: LocalObservation,
    pub(super) fleet: FleetObservation,
    pub(super) all_copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub(super) fleet_keys: std::collections::BTreeSet<(String, String)>,
}
