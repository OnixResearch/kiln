pub(super) const MAX_STEPS: usize = 128;
pub(super) const MAX_DECLARATIONS: usize = 4096;
pub(super) const MAX_TEXT_BYTES: usize = 65_536;
pub(super) const MAX_SNAPSHOT_BYTES: usize = 1_073_741_824;
pub(super) const MAX_OUTPUT_BYTES: usize = 16_777_216;
pub(super) const MAX_ARTIFACT_BYTES: usize = 67_108_864;
pub(super) const MAX_TIMEOUT_MS: u64 = 86_400_000;

fn default_none<T>() -> Option<T> {
    None
}

fn default_false() -> bool {
    false
}

/// Compatibility API for fixed-profile web worker declarations.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerProfile {
    pub schema: String,
    pub project_id: String,
    pub source_repository: String,
    pub repository_path: std::path::PathBuf,
    pub service_origin: String,
    pub token_file: std::path::PathBuf,
    pub tls_ca_path: std::path::PathBuf,
    pub work_root: std::path::PathBuf,
    #[serde(deserialize_with = "snapshot_limits")]
    pub snapshot_limits: kiln_core::source::GitSnapshotLimits,
    pub command_timeout_ms: u64,
    pub maximum_output_bytes: usize,
    pub teardown_timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub http_timeout_ms: u64,
    pub lookup_timeout_ms: u64,
    pub maximum_response_bytes: usize,
    pub maximum_artifact_bytes: usize,
    pub maximum_total_artifact_bytes: usize,
    pub maximum_artifacts: usize,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub execution: Option<crate::execution::IsolationPolicy>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<crate::jobrunner::rpc::beat::HeartbeatProfile>,
    /// Operator declaration that this worker runs inside a per-job microVM
    /// without credentials or cache; only then may it execute untrusted runs.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_capable: bool,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub node_id: String,
    pub program: std::path::PathBuf,
    pub argv: Vec<String>,
    pub environment: std::collections::BTreeMap<String, String>,
    pub artifacts: Vec<std::path::PathBuf>,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub reports: Vec<crate::reports::ReportDeclaration>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub cache: Option<crate::cache::WorkerCacheProfile>,
}

fn snapshot_limits<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<kiln_core::source::GitSnapshotLimits, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawBounds {
        max_entries: usize,
        max_path_bytes: usize,
        max_file_bytes: usize,
        max_total_bytes: usize,
    }
    let value = <RawBounds as serde::Deserialize>::deserialize(deserializer)?;
    Ok(kiln_core::source::GitSnapshotLimits {
        max_entries: value.max_entries,
        max_path_bytes: value.max_path_bytes,
        max_file_bytes: value.max_file_bytes,
        max_total_bytes: value.max_total_bytes,
    })
}
