//! Window control, multi-user identity, bulk windows, pane floor control, and presence DTOs.

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/send`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSendTextRequest {
    pub text: alloc::string::String,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/keys`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSendKeysRequest {
    pub keys: alloc::vec::Vec<alloc::string::String>,
}

/// Effective caller identity and capability flags returned by `GET /v1/whoami`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CallerWhoamiDto {
    pub principal: alloc::string::String,
    pub machine: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub user_login: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_id: Option<alloc::string::String>,
    pub role: crate::tokens::TokenRole,
    #[serde(default = "crate::support::vec")]
    pub allowed_repos: alloc::vec::Vec<alloc::string::String>,
    pub can_mutate_work: bool,
    pub can_write_cairn: bool,
    pub can_manage_projects: bool,
    pub can_control_panes: bool,
    pub is_admin: bool,
}

/// Cached terminal window listing for one fleet host inside [`BulkWindowsResponse`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BulkWindowsHostDto {
    pub machine: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub windows: alloc::vec::Vec<crate::surface::frames::WireHerdrPane>,
    #[serde(default = "crate::support::zero_u64")]
    pub cached_at_ms: u64,
    #[serde(default = "crate::support::false_flag")]
    pub stale: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub error: Option<alloc::string::String>,
}

/// Multi-host terminal window snapshot returned by `GET /v1/windows`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BulkWindowsResponse {
    #[serde(default = "crate::support::zero_u64")]
    pub rv: u64,
    #[serde(default = "crate::support::zero_u64")]
    pub cached_at_ms: u64,
    #[serde(default = "crate::support::vec")]
    pub hosts: alloc::vec::Vec<BulkWindowsHostDto>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub connection: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner: Option<alloc::string::String>,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/control/acquire`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneControlAcquireRequest {
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub ttl_ms: Option<u64>,
    #[serde(default = "crate::support::false_flag")]
    pub force: bool,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/control/release`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneControlReleaseRequest {
    #[serde(default = "crate::support::false_flag")]
    pub force: bool,
}

/// Live pane floor-control state returned by pane control GET/acquire/release endpoints.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneControlStateDto {
    pub machine: alloc::string::String,
    pub pane_id: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub controller: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub controller_machine: Option<alloc::string::String>,
    #[serde(default = "crate::support::zero_u64")]
    pub fence: u64,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_ms: Option<u64>,
    #[serde(default = "crate::support::vec")]
    pub observers: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::surface::frames::zero_usize")]
    pub observer_count: usize,
}

/// Request payload for `POST /v1/presence`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceHeartbeatRequest {
    pub view: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub pane_id: Option<alloc::string::String>,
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

/// Active multi-user presence entry returned by `GET /v1/presence` and `POST /v1/presence`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PresenceEntryDto {
    pub principal: alloc::string::String,
    pub machine_of_caller: alloc::string::String,
    pub view: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_machine: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub pane_id: Option<alloc::string::String>,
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
    pub expires_ms: u64,
}
