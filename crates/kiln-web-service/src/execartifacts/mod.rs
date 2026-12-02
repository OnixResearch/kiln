//! Read-only observed implementation-provider graph and bounded logs from an
//! explicitly admitted exact-execution artifact route.
//!
//! No URL or query parameter supplies a filesystem path or provider route.
//! Canonical attempt, fence, work, and provider execution identity come from
//! the `--implementation-work` database; artifact roots and capabilities come
//! from the startup-admitted `--execution-artifacts` profile.
// r[impl kiln.fleet.operator_plane.scenario.stuck]

mod build;
mod fs;
mod gate;
mod model;
mod scrub;
mod shell;
#[cfg(test)]
mod tests;

pub use self::build::project_artifact;
pub use self::gate::{admit_profile, admit_request, parse_query, select_admitted_route};
pub use self::model::{
    AdmissionError, AdmittedArtifactRoute, ArtifactBounds, ArtifactQuery, ExecutionArtifactRecord,
    ExecutionArtifactsProfile, ExecutionArtifactsView, GraphProjection, LogsProjection,
    ObservedGraphEdge, ObservedGraphEdgeInput, ObservedGraphInput, ObservedGraphNode,
    ObservedGraphNodeInput, ObservedLogEntry, ObservedLogEntryInput, ObservedLogsInput,
    ProjectionError, RouteSelection,
};
pub use self::scrub::redact_log_text;
pub use self::shell::{ArtifactHttpRequest, handle};

pub const ROUTE: &str = "/api/implementation/execution-artifacts";
pub const PROFILE_SCHEMA: &str = "kiln.execution-artifacts-profile.v1";
pub const OBSERVATION_SCHEMA: &str = "kiln.execution-artifacts-observation.v1";
pub const ARTIFACT_SCHEMA: &str = "kiln.execution-artifact-record.v1";

pub const MAX_PROFILE_BYTES: u64 = 16 * 1024;
pub const MAX_ADMITTED_ROUTES: usize = 16;
pub const MAX_ARTIFACT_FILE_BYTES_CAP: u64 = 2 * 1024 * 1024;
pub const DEFAULT_MAX_ARTIFACT_FILE_BYTES: u64 = 512 * 1024;
pub const MAX_GRAPH_NODES_CAP: usize = 256;
pub const DEFAULT_MAX_GRAPH_NODES: usize = 128;
pub const MAX_GRAPH_EDGES_CAP: usize = 1024;
pub const DEFAULT_MAX_GRAPH_EDGES: usize = 512;
pub const MAX_LOG_ENTRIES_CAP: usize = 512;
pub const DEFAULT_MAX_LOG_ENTRIES: usize = 128;
pub const MAX_LOG_BYTES_CAP: usize = 64 * 1024;
pub const DEFAULT_MAX_LOG_BYTES: usize = 16 * 1024;
pub const MAX_FRESHNESS_WINDOW_MS_CAP: u64 = 24 * 60 * 60 * 1000;
pub const DEFAULT_FRESHNESS_WINDOW_MS: u64 = 5 * 60 * 1000;
pub const MAX_RESPONSE_BYTES: usize = 128 * 1024;

pub(super) const MAX_PROVIDER_TOKEN_BYTES: usize = 64;
pub(super) const MAX_EXECUTION_ID_BYTES: usize = 128;
pub(super) const MAX_LABEL_BYTES: usize = 128;
pub(super) const MAX_DETAIL_BYTES: usize = 256;

pub(super) const NON_CLAIMS: [&str; 2] = [
    "observed implementation-provider graph and logs are provider artifacts, not Kiln verification or completion authority",
    "retained execution artifacts do not prove physical host liveness or release readiness",
];
