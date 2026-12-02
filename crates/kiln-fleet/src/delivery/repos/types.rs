//! Public response types, constants, and internal context bundles for repository census.

pub const REPOSITORIES_SCHEMA: &str = "kiln.fleet-repositories.v1";
pub const MAX_LOCAL_COPIES_PER_HOST: usize = 128;
pub const MAX_SCAN_DEPTH: usize = 2;
pub const MAX_SCAN_ENTRIES_PER_DIR: usize = 256;
pub const MAX_REMOTES_PER_COPY: usize = 16;
pub const MAX_CAIRN_CHANGES: usize = 256;
pub const MAX_GIT_CONFIG_BYTES: u64 = 256 * 1_024;
pub const MAX_INVENTORY_BYTES: u64 = 1_024 * 1_024;
pub const MAX_ERROR_BYTES: usize = 240;
pub const MAX_VCS_OUTPUT_BYTES: usize = 256 * 1_024;
pub const VCS_INSPECT_TIMEOUT_MS: u64 = 5_000;
pub const COMMIT_HEX_LENGTHS: [usize; 2] = [40, 64];

pub(super) const MAX_OPERATION_HEADS_SCAN: usize = 64;
pub(super) const OPERATION_ID_HEX: usize = 128;
pub(super) const MAX_MACHINES_SCAN: usize = 256;
pub(super) const MAX_TOOL_ENV_ENTRIES: usize = 256;
pub(super) const MAX_TOOL_SEARCH_PATHS: usize = 256;

/// Reachability status of one fleet host during repository census.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum HostHealth {
    Available,
    Unavailable,
}

/// Per-host census summary in `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HostCensus {
    pub machine: String,
    pub health: HostHealth,
    pub error: Option<String>,
    pub copy_count: usize,
}

/// Bounded response payload for `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FleetRepositoriesResponse {
    pub schema: String,
    pub observed_at_ms: u64,
    pub hosts: Vec<HostCensus>,
    pub copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    #[serde(rename = "bounded")]
    pub is_bounded: bool,
    #[serde(rename = "truncated")]
    pub is_truncated: bool,
}

/// Projected census data for one remote fleet host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteHostProjection {
    pub machine: String,
    pub error: String,
    pub copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub is_truncated: bool,
}

/// Input bundle for pure census assembly.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CensusAssemblyInput {
    pub coordinator_machine: String,
    pub all_machines: std::collections::BTreeSet<String>,
    pub local_copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub local_error: Option<String>,
    pub is_truncated: bool,
    pub remote_hosts: Vec<RemoteHostProjection>,
    pub now_ms: u64,
}

#[derive(Clone, Debug)]
pub(super) struct VcsTools {
    pub(super) git: Option<std::path::PathBuf>,
    pub(super) jj: Option<std::path::PathBuf>,
    pub(super) pijul: Option<std::path::PathBuf>,
    pub(super) environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

pub(super) struct CheckoutContext<'a> {
    pub(super) machine: &'a str,
    pub(super) path: &'a std::path::Path,
    pub(super) path_string: String,
    pub(super) cairn_count: Option<u32>,
    pub(super) tools: &'a VcsTools,
    pub(super) now_ms: u64,
}

pub(super) struct UnavailableSpec<'a> {
    pub(super) machine: &'a str,
    pub(super) path: String,
    pub(super) vcs: Option<kiln_ci_core::repository_catalog::LocalVcs>,
    pub(super) cairn_count: Option<u32>,
    pub(super) now_ms: u64,
}
