pub(super) const MAX_STEPS: usize = 128;
pub(super) const MAX_DECLARATIONS: usize = 4096;
pub(super) const MAX_TEXT_BYTES: usize = 65_536;
pub(super) const MAX_SNAPSHOT_BYTES: usize = 1_073_741_824;
pub(super) const MAX_OUTPUT_BYTES: usize = 16_777_216;
pub(super) const MAX_ARTIFACT_BYTES: usize = 67_108_864;
pub(super) const MAX_TIMEOUT_MS: u64 = 86_400_000;
pub(crate) const DEFAULT_STEP_CONCURRENCY: usize = 4;
pub(crate) const MAX_STEP_CONCURRENCY: usize = 32;

fn default_none<T>() -> Option<T> {
    None
}

fn default_false() -> bool {
    false
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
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
    pub snapshot_limits: kiln_ci_core::source::GitSnapshotLimits,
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
    /// Optional explicit monorepo build graph for affected-slice narrowing.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub build_graph: Option<kiln_ci_core::monorepo::BuildGraph>,
    /// Optional repository-relative changed paths for affected-slice planning.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub changed_paths: Vec<String>,
    /// Optional base Git revision used to derive changed paths when `changed_paths` is empty.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<String>,
    /// Maximum concurrent step workers within an admitted DAG wave.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub max_step_concurrency: Option<usize>,
    /// Optional durable state directory for `RetryHistory` and repair handoffs.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<std::path::PathBuf>,
    /// Optional Kiln Fleet coordinator origin for repair-work submission (`POST /v1/work/admit`).
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub fleet_origin: Option<String>,
    /// Optional Mneme repair memory precedents supplied for failure-triage enrichment.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub mneme_memories: Vec<kiln_ci_core::mneme_recall::MnemeRepairMemoryEntry>,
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
    /// Upstream `Step::node_id` prerequisites that must succeed before this step runs.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Optional `BuildGraph` package/target identifier mapped to this step.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// Optional capability effect class admitted against `CapabilityTier`.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub effect: Option<kiln_ci_core::ci_scheduler::StepEffectKind>,
    /// Maximum automatic retry attempts permitted on transient step failure.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub retry_limit: u8,
}

fn snapshot_limits<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<kiln_ci_core::source::GitSnapshotLimits, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawBounds {
        max_entries: usize,
        max_path_bytes: usize,
        max_file_bytes: usize,
        max_total_bytes: usize,
    }
    let value = <RawBounds as serde::Deserialize>::deserialize(deserializer)?;
    Ok(kiln_ci_core::source::GitSnapshotLimits {
        max_entries: value.max_entries,
        max_path_bytes: value.max_path_bytes,
        max_file_bytes: value.max_file_bytes,
        max_total_bytes: value.max_total_bytes,
    })
}
