pub mod admit;
mod core;
pub mod nodes;

pub(crate) fn default_none<T>() -> Option<T> {
    None
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRequest {
    pub project_id: String,
    pub request_id: String,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub source_registration: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

pub(crate) struct CandidateSource {
    pub(crate) resolution: kiln_ci_core::source::SourceResolution,
    pub(crate) dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
}

pub(crate) struct RunSubmission<'a> {
    pub(crate) project: &'a crate::profile::ProjectProfile,
    pub(crate) request_id: &'a str,
    pub(crate) fingerprint: kiln_types::ContentId,
    pub(crate) candidate: CandidateSource,
    pub(crate) parent: Option<String>,
    pub(crate) selected: Vec<String>,
    pub(crate) affected: Option<crate::monorepo::RunAffected>,
    pub(crate) requested_reference: Option<String>,
    pub(crate) requested_pull_request: Option<u64>,
    pub(crate) requested_trigger: Option<String>,
    pub(crate) auto_retry: Option<u32>,
    pub(crate) runbook: Option<crate::runbooks::RunbookRunBinding>,
    pub(crate) request_kind: crate::engine::model::RequestKind,
}

pub(crate) fn resolve_source(
    project: &crate::profile::ProjectProfile,
    reference: &str,
    exact: Option<&str>,
) -> Result<kiln_ci_core::source::SourceResolution, String> {
    core::git::resolve_source(project, reference, exact)
}
