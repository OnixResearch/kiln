const fn default_true() -> bool {
    true
}

const fn default_false() -> bool {
    false
}

const fn default_none<T>() -> Option<T> {
    None
}

fn default_bounds() -> ArtifactBounds {
    ArtifactBounds::default()
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactBounds {
    pub max_artifact_bytes: u64,
    pub max_graph_nodes: usize,
    pub max_graph_edges: usize,
    pub max_log_entries: usize,
    pub max_log_bytes: usize,
    pub freshness_window_ms: u64,
}

impl Default for ArtifactBounds {
    fn default() -> Self {
        Self {
            max_artifact_bytes: super::DEFAULT_MAX_ARTIFACT_FILE_BYTES,
            max_graph_nodes: super::DEFAULT_MAX_GRAPH_NODES,
            max_graph_edges: super::DEFAULT_MAX_GRAPH_EDGES,
            max_log_entries: super::DEFAULT_MAX_LOG_ENTRIES,
            max_log_bytes: super::DEFAULT_MAX_LOG_BYTES,
            freshness_window_ms: super::DEFAULT_FRESHNESS_WINDOW_MS,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedArtifactRoute {
    pub provider_namespace: String,
    pub native_kind: String,
    pub artifact_directory: std::path::PathBuf,
    #[serde(default = "default_true")]
    pub supported: bool,
    #[serde(default = "default_true")]
    pub supports_graph: bool,
    #[serde(default = "default_true")]
    pub supports_logs: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionArtifactsProfile {
    pub schema: String,
    pub implementation_database: std::path::PathBuf,
    pub routes: Vec<AdmittedArtifactRoute>,
    #[serde(default = "default_bounds")]
    pub bounds: ArtifactBounds,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArtifactQuery {
    pub attempt: kiln_core::types::ContentId,
    pub fence: u64,
    pub work: kiln_core::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissionError {
    pub status: u16,
    pub code: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RouteSelection<'a> {
    Unavailable {
        reason: &'static str,
    },
    Unsupported {
        execution: kiln_core::types::ExternalRef,
        reason: &'static str,
    },
    UnsafeIdentity,
    Admitted {
        route: &'a AdmittedArtifactRoute,
        execution: kiln_core::types::ExternalRef,
        filename: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionArtifactRecord {
    pub schema: String,
    pub work_identity: kiln_core::types::ContentId,
    pub attempt_identity: kiln_core::types::ContentId,
    pub fence: u64,
    pub execution: kiln_core::types::ExternalRef,
    pub observed_at_ms: u64,
    #[serde(default = "default_none")]
    pub execution_state: Option<String>,
    #[serde(default = "default_none")]
    pub graph: Option<ObservedGraphInput>,
    #[serde(default = "default_none")]
    pub logs: Option<ObservedLogsInput>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedGraphInput {
    #[serde(default = "default_none")]
    pub graph_identity: Option<String>,
    pub nodes: Vec<ObservedGraphNodeInput>,
    pub edges: Vec<ObservedGraphEdgeInput>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedGraphNodeInput {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub terminal: bool,
    pub successful: bool,
    #[serde(default = "default_none")]
    pub adapter: Option<String>,
    #[serde(default = "default_none")]
    pub receipt: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedGraphEdgeInput {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedLogsInput {
    #[serde(default = "default_false")]
    pub redacted: bool,
    #[serde(default = "default_false")]
    pub truncated: bool,
    #[serde(default = "default_none")]
    pub total_bytes: Option<u64>,
    pub entries: Vec<ObservedLogEntryInput>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedLogEntryInput {
    pub node_id: String,
    pub stream: String,
    pub cursor: u64,
    pub text: String,
    #[serde(default = "default_false")]
    pub redacted: bool,
    #[serde(default = "default_false")]
    pub truncated: bool,
    #[serde(default = "default_none")]
    pub observed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ObservedGraphNode {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub terminal: bool,
    pub successful: bool,
    pub adapter: Option<String>,
    pub receipt: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ObservedGraphEdge {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GraphProjection {
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub graph_identity: Option<String>,
    pub nodes: Vec<ObservedGraphNode>,
    pub edges: Vec<ObservedGraphEdge>,
}

impl GraphProjection {
    pub(super) fn unavailable(reason: &'static str) -> Self {
        Self {
            status: "unavailable",
            reason: Some(reason),
            graph_identity: None,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    pub(super) fn unsupported(reason: &'static str) -> Self {
        Self {
            status: "unsupported",
            reason: Some(reason),
            graph_identity: None,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ObservedLogEntry {
    pub node_id: String,
    pub stream: String,
    pub cursor: u64,
    pub text: String,
    pub redacted: bool,
    pub truncated: bool,
    pub observed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct LogsProjection {
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub redacted: bool,
    pub truncated: bool,
    pub retained_entries: usize,
    pub omitted_entries: usize,
    pub retained_bytes: usize,
    pub total_bytes: u64,
    pub entries: Vec<ObservedLogEntry>,
}

impl LogsProjection {
    pub(super) fn unavailable(reason: &'static str) -> Self {
        Self {
            status: "unavailable",
            reason: Some(reason),
            redacted: false,
            truncated: false,
            retained_entries: 0,
            omitted_entries: 0,
            retained_bytes: 0,
            total_bytes: 0,
            entries: Vec::new(),
        }
    }

    pub(super) fn unsupported(reason: &'static str) -> Self {
        Self {
            status: "unsupported",
            reason: Some(reason),
            redacted: false,
            truncated: false,
            retained_entries: 0,
            omitted_entries: 0,
            retained_bytes: 0,
            total_bytes: 0,
            entries: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ExecutionArtifactsView {
    pub schema: &'static str,
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub attempt: kiln_core::types::ContentId,
    pub fence: u64,
    pub work_identity: kiln_core::types::ContentId,
    pub execution: Option<kiln_core::types::ExternalRef>,
    pub execution_state: Option<String>,
    pub observed_at_ms: Option<u64>,
    pub evaluated_at_ms: u64,
    pub freshness: &'static str,
    pub age_ms: Option<u64>,
    pub freshness_window_ms: u64,
    pub source: &'static str,
    pub graph: GraphProjection,
    pub logs: LogsProjection,
    pub non_claims: [&'static str; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionError {
    IdentityMismatch,
    Malformed,
    Oversized,
}
