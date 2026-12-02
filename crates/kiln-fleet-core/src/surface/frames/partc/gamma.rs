//! Slurm job submission, Cairn DAG launch, and `hc` connection DTOs.

/// Request payload for `POST /v1/slurm/submit`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmSubmitRequest {
    pub partition: alloc::string::String,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(default = "crate::support::zero_u32")]
    pub gpus: u32,
    pub time_limit_minutes: u32,
    pub command: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub work_id: Option<crate::surface::frames::HexIdentity>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub tenant: Option<crate::surface::frames::TenantId>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub job_label: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
    #[serde(
        default = "crate::support::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub depends_on_job_ids: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub working_dir: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub change_id: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/slurm/jobs/{id}/cancel`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmCancelRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
}

/// Detailed Slurm job inspection payload returned by `GET /v1/slurm/jobs/{id}`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmJobDetailDto {
    pub job: super::beta::SlurmJobSummaryDto,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub stdout_tail: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub stderr_tail: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/slurm/cairn-dag/launch`.
///
/// Launches a coding-agent Slurm DAG wave for one repository's Cairn changes.
/// When `root_change_id` is `None`, all eligible non-archived Cairn changes
/// are planned and launched in topological DAG order.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmCairnDagLaunchRequest {
    pub repository: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub root_change_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_kind: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub partition: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cpus: Option<u32>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub memory_mb: Option<u64>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub time_limit_minutes: Option<u32>,
    #[serde(default = "crate::support::false_flag")]
    pub dry_run: bool,
}

/// Per-node launch outcome in [`SlurmCairnDagLaunchResponse`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmCairnDagNodeDto {
    pub change_id: alloc::string::String,
    pub stage: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub depends_on: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub slurm_job_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub correlation_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub dependency_expr: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub skipped_reason: Option<alloc::string::String>,
}

/// Response payload for `POST /v1/slurm/cairn-dag/launch`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmCairnDagLaunchResponse {
    pub wave_id: alloc::string::String,
    pub repository: alloc::string::String,
    pub agent_kind: alloc::string::String,
    pub partition: alloc::string::String,
    pub dry_run: bool,
    pub submitted_count: usize,
    pub skipped_count: usize,
    pub nodes: alloc::vec::Vec<SlurmCairnDagNodeDto>,
}

/// Ownership scope of an `hc` terminal connection profile.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum HcConnectionScope {
    All,
    User,
}

/// Configured `hc` connection profile returned by `GET /v1/hc/connections`
/// and mutation endpoints.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HcConnectionProfileDto {
    pub id: alloc::string::String,
    pub owner: alloc::string::String,
    pub label: alloc::string::String,
    pub scope: HcConnectionScope,
    pub backend: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub socket_path: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub herdr_machine: Option<alloc::string::String>,
    #[serde(default = "crate::support::false_flag")]
    pub active: bool,
    pub source: alloc::string::String,
    #[serde(default = "crate::support::zero_u64")]
    pub created_at_ms: u64,
}

/// Request payload for `POST /v1/hc/connections/register`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionRegisterRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<crate::surface::frames::HcConnectionId>,
    pub label: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner: Option<crate::surface::frames::TenantId>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<crate::surface::frames::MachineLabel>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub socket_path: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub herdr_machine: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/hc/connections/remove`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionRemoveRequest {
    pub id: crate::surface::frames::HcConnectionId,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
}

/// Response payload for `GET /v1/hc/connections`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HcConnectionsListResponse {
    #[serde(default = "crate::support::zero_u64")]
    pub rv: u64,
    #[serde(default = "crate::support::empty_string")]
    pub active_principal: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub connections: alloc::vec::Vec<HcConnectionProfileDto>,
}
