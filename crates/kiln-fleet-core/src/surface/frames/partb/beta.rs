//! Dynamic project registry DTOs and Cairn lifecycle enums.

/// Operational mode of an enrolled project in `kiln-fleet`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Observed,
    Dispatchable,
}

/// Origin of a project entry in the merged registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSource {
    Static,
    Dynamic,
}

/// Effective project record returned by `GET /v1/projects` and `POST /v1/projects/enroll`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectRecordDto {
    pub repository: alloc::string::String,
    pub project: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub checkout: Option<alloc::string::String>,
    pub mode: ProjectMode,
    pub source: ProjectSource,
    #[serde(default = "crate::support::false_flag")]
    pub enabled: bool,
    #[serde(default = "crate::support::false_flag")]
    pub cairn_detected: bool,
    #[serde(default = "crate::support::zero_u64")]
    pub added_at_ms: u64,
}

/// Request payload for `POST /v1/projects/enroll`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectEnrollRequest {
    pub repository: crate::surface::frames::RepoSlug,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub project: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub checkout: Option<alloc::string::String>,
    pub mode: ProjectMode,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/projects/remove`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRemoveRequest {
    pub repository: crate::surface::frames::RepoSlug,
    #[serde(default = "crate::support::false_flag")]
    pub cancel_queued_work: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
}

/// Per-repository summary of Cairn auto-import results returned by
/// `POST /v1/projects/sync-cairns`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnAutoImportSummaryDto {
    pub repository: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub imported: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub skipped: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub failed: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub total_scanned: usize,
    #[serde(default = "crate::support::zero_u64")]
    pub imported_at_ms: u64,
}

/// Request payload for `POST /v1/projects/sync-cairns`.
///
/// When `repository` is `None`, all enrolled projects are scanned and synced.
/// When `include_incomplete` is `false`, only `Ready` changes are imported;
/// when `true`, `Tasks` and `Design` changes are also imported so DAG
/// parents and children are visible.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsSyncCairnsRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository: Option<alloc::string::String>,
    #[serde(default = "crate::support::false_flag")]
    pub include_incomplete: bool,
}

/// Aggregated response payload for `POST /v1/projects/sync-cairns`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectsSyncCairnsResponse {
    pub summaries: alloc::vec::Vec<CairnAutoImportSummaryDto>,
    pub total_imported: usize,
    pub total_skipped: usize,
    pub total_failed: usize,
}

/// Editable markdown artifact inside a Cairn change directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnArtifactKind {
    Proposal,
    Design,
    Tasks,
}

impl CairnArtifactKind {
    /// Canonical relative filename inside `.cairn/changes/<change_id>/`.
    #[must_use]
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Proposal => "proposal.md",
            Self::Design => "design.md",
            Self::Tasks => "tasks.md",
        }
    }
}

/// Dependency mutation operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnDependAction {
    Add,
    Remove,
}

/// Lifecycle stage of a Cairn change package.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnStage {
    Proposal,
    Design,
    Tasks,
    Ready,
    Archived,
}

/// One parsed markdown checklist item from `tasks.md`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnTaskItemDto {
    pub index: usize,
    pub done: bool,
    pub text: alloc::string::String,
}
