#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRecord {
    pub id: String,
    pub ordinal: u64,
    pub project_id: String,
    pub pipeline_identity: kiln_types::ContentId,
    pub source: kiln_ci_core::source::SourceResolution,
    /// Requested symbolic reference for automation supersession, if supplied.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_reference: Option<String>,
    /// Pull-request number retained for supersession scoping.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_pull_request: Option<u64>,
    /// Source registration retained for supersession scoping.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_trigger: Option<String>,
    pub plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub events: Vec<kiln_ci_core::domain::Event>,
    #[serde(default = "super::alpha::empty_vec")]
    pub event_recorded_at_ms: Vec<Option<u64>>,
    pub phase: String,
    pub observation: Option<kiln_ci_core::workflow::WorkflowObservation>,
    pub error_code: Option<String>,
    /// Newer run that caused an automatic supersede, if any.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub superseded_by: Option<String>,
    /// Exact newer revision that caused the supersede.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub superseded_revision: Option<String>,
    pub artifacts: Vec<super::alpha::ArtifactView>,
    #[serde(default = "super::alpha::empty_vec")]
    pub logs: Vec<super::alpha::LogChunk>,
    #[serde(default = "super::alpha::none")]
    pub created_at_ms: Option<u64>,
    #[serde(default = "super::alpha::none")]
    pub started_at_ms: Option<u64>,
    #[serde(default = "super::alpha::none")]
    pub completed_at_ms: Option<u64>,
    #[serde(default = "super::alpha::none")]
    pub parent_run_id: Option<String>,
    /// Automatic failed-node retry ordinal for this run, absent for the first
    /// attempt and for manual reruns.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_retry: Option<u32>,
    #[serde(default = "super::alpha::empty_vec")]
    pub selected_nodes: Vec<String>,
    #[serde(default = "super::alpha::empty_map")]
    pub node_timing: std::collections::BTreeMap<String, super::alpha::NodeTiming>,
    #[serde(default = "super::alpha::empty_vec")]
    pub reports: Vec<super::alpha::ReportRecord>,
    #[serde(
        default = "super::alpha::empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub step_telemetry: Vec<crate::telemetry::TelemetryRecord>,
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
    /// Why an automation run ran (affected-set identity, reasons, changes).
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub affected: Option<crate::monorepo::RunAffected>,
    /// Scope identity and root bound into a scoped project's run identity.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<crate::monorepo::RunScope>,
    /// Untrusted pull-request gate bound to this run's exact source commit.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
    /// Trusted controller-created provenance for exact independent verification.
    /// Historical/ordinary runs have no such mapping.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub implementation_verification: Option<crate::engine::verify::proof::Provenance>,
    /// Actual admitted local Nix product build attached to this exact workflow run.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub preview_build: Option<crate::engine::PreviewBuildEvidence>,
    /// Reviewed runbook metadata and parameter bindings for runbook-dispatched runs.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub runbook: Option<crate::runbooks::RunbookRunBinding>,
    /// Parent fan-out run ID when this run was admitted by a fan-out parent.
    #[serde(
        default = "super::alpha::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fanout_run_id: Option<String>,
    #[serde(skip, default = "super::alpha::empty_state")]
    pub state: kiln_ci_core::domain::State,
}

#[derive(Debug, serde::Serialize)]
pub struct NodeView {
    pub id: String,
    pub state: kiln_ci_core::workflow::WorkflowNodeState,
    pub kind: String,
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, serde::Serialize)]
pub struct RunView {
    pub id: String,
    pub project_id: String,
    pub source_revision: String,
    pub canonical_tree: kiln_types::ContentId,
    pub repository: kiln_types::ExternalRef,
    pub revision: u64,
    pub attempt_id: kiln_types::AttemptId,
    pub outcome: kiln_ci_core::domain::Outcome,
    pub phase: String,
    pub execution: Option<kiln_types::ExternalRef>,
    pub sequence: u64,
    pub nodes: Vec<NodeView>,
    pub controls: kiln_ci_core::workflow::WorkflowControls,
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_revision: Option<String>,
    pub log_bounds: super::alpha::LogBounds,
    pub ordinal: u64,
    pub parent_run_id: Option<String>,
    /// Automatic failed-node retry ordinal; omitted for first attempts and
    /// manual reruns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_retry: Option<u32>,
    pub selected_nodes: Vec<String>,
    pub edges: Vec<kiln_ci_core::workflow::WorkflowEdge>,
    pub created_at_ms: Option<u64>,
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub report_summary: serde_json::Value,
    pub step_telemetry: Vec<crate::telemetry::TelemetryRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected: Option<crate::monorepo::RunAffected>,
    /// Repository-relative directory jobs start in; absent for unscoped projects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<kiln_ci_core::untrusted::UntrustedSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runbook: Option<crate::runbooks::RunbookRunBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fanout_run_id: Option<String>,
}

impl RunRecord {
    pub(crate) fn is_active_execution_node(
        &self,
        attempt_id: &kiln_types::AttemptId,
        source_revision: &str,
        execution: &kiln_types::ExternalRef,
        node_id: &str,
    ) -> bool {
        self.plan.attempt_id == *attempt_id
            && self.source.exact_revision.native_id.as_str() == source_revision
            && self.phase == "active"
            && self.error_code.is_none()
            && self.observation.as_ref().is_some_and(|obs| {
                obs.execution == *execution
                    && !obs.terminal
                    && obs.state != kiln_ci_core::workflow::WorkflowState::Unknown
            })
            && self
                .plan
                .nodes
                .iter()
                .any(|node| node.id.as_str() == node_id)
    }
}
