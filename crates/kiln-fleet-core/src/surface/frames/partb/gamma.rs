//! Cairn change inspection, validation, and mutation DTOs.

/// Summary row returned by `GET /v1/cairn/changes` and mutation endpoints.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnChangeSummaryDto {
    pub repository: alloc::string::String,
    pub change_id: alloc::string::String,
    pub stage: super::beta::CairnStage,
    #[serde(default = "crate::support::false_flag")]
    pub archived: bool,
    #[serde(default = "crate::support::false_flag")]
    pub has_proposal: bool,
    #[serde(default = "crate::support::false_flag")]
    pub has_design: bool,
    #[serde(default = "crate::support::false_flag")]
    pub has_tasks: bool,
    #[serde(default = "crate::support::zero_u32")]
    pub task_done: u32,
    #[serde(default = "crate::support::zero_u32")]
    pub task_total: u32,
    #[serde(default = "crate::support::false_flag")]
    pub tasks_complete: bool,
    #[serde(default = "crate::support::false_flag")]
    pub launchable: bool,
    #[serde(default = "crate::support::false_flag")]
    pub root_ready: bool,
    #[serde(default = "crate::support::zero_u32")]
    pub incomplete_ancestors: u32,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub launch_block_reason: Option<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub depends_on: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::empty_string")]
    pub summary: alloc::string::String,
    #[serde(default = "crate::support::zero_u64")]
    pub updated_ms: u64,
}

/// Full change inspection payload returned by `GET /v1/cairn/detail`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnChangeDetailDto {
    pub repository: alloc::string::String,
    pub change_id: alloc::string::String,
    pub stage: super::beta::CairnStage,
    #[serde(default = "crate::support::false_flag")]
    pub archived: bool,
    #[serde(default = "crate::support::false_flag")]
    pub tasks_complete: bool,
    #[serde(default = "crate::support::empty_string")]
    pub proposal: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub design: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub tasks: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub task_items: alloc::vec::Vec<super::beta::CairnTaskItemDto>,
    #[serde(default = "crate::support::vec")]
    pub depends_on: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub specs: alloc::vec::Vec<alloc::string::String>,
}

/// Gate validation result returned by `POST /v1/cairn/validate`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CairnValidationResultDto {
    pub repository: alloc::string::String,
    pub change_id: alloc::string::String,
    pub passed: bool,
    pub stage: super::beta::CairnStage,
    #[serde(default = "crate::support::vec")]
    pub errors: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub warnings: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::zero_u32")]
    pub task_done: u32,
    #[serde(default = "crate::support::zero_u32")]
    pub task_total: u32,
    #[serde(default = "crate::support::false_flag")]
    pub tasks_complete: bool,
}

/// Request payload for `POST /v1/cairn/create`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnCreateRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
    pub request: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub domain: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/cairn/artifact`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnArtifactRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
    pub artifact: super::beta::CairnArtifactKind,
    pub content: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_blake3: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/cairn/validate`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnValidateRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
}

/// Request payload for `POST /v1/cairn/depend`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnDependRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
    pub dependency: crate::surface::frames::CairnChangeId,
    pub action: super::beta::CairnDependAction,
}

/// Request payload for `POST /v1/cairn/promote`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnPromoteRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
    #[serde(default = "crate::surface::frames::WorkPriority::default_operator")]
    pub priority: crate::surface::frames::WorkPriority,
    #[serde(default = "crate::support::true_flag")]
    pub interactive: bool,
    #[serde(default = "crate::support::vec")]
    pub permitted_paths: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::surface::frames::AttemptBudget::default_operator")]
    pub budget_attempts: crate::surface::frames::AttemptBudget,
}

/// Request payload for `POST /v1/cairn/archive`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnArchiveRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub change_id: crate::surface::frames::CairnChangeId,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
}
