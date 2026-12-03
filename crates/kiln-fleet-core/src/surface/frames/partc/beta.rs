//! Fairness, session claim renewal, and Slurm cluster observation DTOs.

/// Per-tenant active usage, quota, queue depth, and dominant share percentage.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TenantUsageDto {
    pub tenant: alloc::string::String,
    pub weight: u32,
    pub active_attempts: usize,
    pub max_active_attempts: usize,
    pub active_gpu_slots: usize,
    pub max_gpu_slots: usize,
    pub queued_work: usize,
    pub dominant_share_pct: u8,
}

/// Fleet-wide DRF fairness status snapshot returned by `GET /v1/fairness`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FairnessStatusDto {
    pub total_attempt_slots: usize,
    pub active_attempts: usize,
    pub total_gpu_slots: usize,
    pub active_gpu_slots: usize,
    #[serde(default = "crate::support::vec")]
    pub tenants: alloc::vec::Vec<TenantUsageDto>,
}

/// Request payload for `POST /v1/claims/renew-session`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewSessionRequest {
    pub session: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub lease_minutes: Option<u64>,
}

/// Summary of one renewed claim returned inside [`RenewSessionResponse`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RenewedClaimSummaryDto {
    pub identity: crate::surface::frames::HexIdentity,
    pub scope: alloc::string::String,
    pub previous_fence: u64,
    pub fence: u64,
    pub expires_ms: u64,
    pub next_renew_after_ms: u64,
}

/// Response payload for `POST /v1/claims/renew-session`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RenewSessionResponse {
    pub session: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub renewed: alloc::vec::Vec<RenewedClaimSummaryDto>,
    #[serde(default = "crate::support::vec")]
    pub skipped: alloc::vec::Vec<alloc::string::String>,
}

/// Observed capacity and state of one Slurm partition returned inside [`SlurmClusterStatusDto`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmPartitionDto {
    pub name: alloc::string::String,
    pub state: alloc::string::String,
    pub nodes_idle: u32,
    pub nodes_allocated: u32,
    pub nodes_total: u32,
    pub cpus_idle: u32,
    pub cpus_total: u32,
    pub gpus_idle: u32,
    pub gpus_total: u32,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_time_minutes: Option<u32>,
}

/// Summary of one Slurm job observed by Kiln.
///
/// Kiln's BLAKE3 `correlation_id` is the primary identity; the provider-native
/// Slurm job identifier is carried strictly as `external_ref`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmJobSummaryDto {
    pub correlation_id: alloc::string::String,
    pub external_ref: alloc::string::String,
    pub name: alloc::string::String,
    pub partition: alloc::string::String,
    pub state: alloc::string::String,
    pub phase: alloc::string::String,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(default = "crate::support::zero_u32")]
    pub gpus: u32,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub tenant: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub work_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub elapsed_secs: Option<u64>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub time_limit_minutes: Option<u32>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_list: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit_code: Option<i32>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
}

/// Cluster-wide Slurm capacity, partition, and active-job snapshot returned by `GET /v1/slurm/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SlurmClusterStatusDto {
    pub configured: bool,
    pub enabled: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cluster: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_partition: Option<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub allowed_partitions: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub active_jobs: usize,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub max_in_flight: usize,
    #[serde(default = "crate::support::zero_u64")]
    pub cached_at_ms: u64,
    #[serde(default = "crate::support::vec")]
    pub partitions: alloc::vec::Vec<SlurmPartitionDto>,
    #[serde(default = "crate::support::vec")]
    pub jobs: alloc::vec::Vec<SlurmJobSummaryDto>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub error: Option<alloc::string::String>,
}
