pub(super) const REPOSITORIES_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::RepositoriesList as u8;
pub(super) const REPOSITORIES_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.repositories.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/repositories",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_repositories"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/repositories",
    };

pub(super) const MACHINES_DRAIN_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesDrain as u8;
pub(super) const MACHINES_DRAIN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.drain",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/drain",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_drain"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/drain",
    };

pub(super) const VERSION_TAG: u8 = super::super::super::codes::FleetRpcId::Version as u8;
pub(super) const VERSION: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.version",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/version",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: None,
    mcp_tool: Some("kiln_version"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/version",
};

pub(super) const CLAIMS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::ClaimsList as u8;
pub(super) const CLAIMS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/claims",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("claims"),
        mcp_tool: Some("kiln_claims"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/claims",
    };

pub(super) const CLAIMS_ACQUIRE_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsAcquire as u8;
pub(super) const CLAIMS_ACQUIRE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.acquire",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("claim"),
        mcp_tool: Some("kiln_claim"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/claims",
    };

pub(super) const CLAIMS_RENEW_TAG: u8 = super::super::super::codes::FleetRpcId::ClaimsRenew as u8;
pub(super) const CLAIMS_RENEW: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.renew",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/{id}/renew",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("renew"),
        mcp_tool: Some("kiln_renew"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/claims/{id}/renew",
    };

pub(super) const CLAIMS_RELEASE_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsRelease as u8;
pub(super) const CLAIMS_RELEASE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.release",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/{id}/release",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("release"),
        mcp_tool: Some("kiln_release"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/claims/{id}/release",
    };

pub(super) const CLAIMS_WIDEN_TAG: u8 = super::super::super::codes::FleetRpcId::ClaimsWiden as u8;
pub(super) const CLAIMS_WIDEN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.widen",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/{id}/widen",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_claim_widen"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/claims/{id}/widen",
    };

pub(super) const CLAIMS_NARROW_TAG: u8 = super::super::super::codes::FleetRpcId::ClaimsNarrow as u8;
pub(super) const CLAIMS_NARROW: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.narrow",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/{id}/narrow",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_claim_narrow"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/claims/{id}/narrow",
    };

pub(super) const CLAIMS_RENEW_SESSION_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsRenewSession as u8;
pub(super) const CLAIMS_RENEW_SESSION: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.renew_session",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/renew-session",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("renew-session"),
        mcp_tool: Some("kiln_renew_session"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/claims/renew-session",
    };

pub(super) const WORK_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::WorkList as u8;
pub(super) const WORK_LIST: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.work.list",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/work",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: Some("work"),
    mcp_tool: Some("kiln_work"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/work",
};

pub(super) const WORK_ADMIT_TAG: u8 = super::super::super::codes::FleetRpcId::WorkAdmit as u8;
pub(super) const WORK_ADMIT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.work.admit",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/work/admit",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_work_admit"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/work/admit",
    };

pub(super) const WORK_PRIORITY_TAG: u8 = super::super::super::codes::FleetRpcId::WorkPriority as u8;
pub(super) const WORK_PRIORITY: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.work.priority",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/work/{id}/priority",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_work_priority"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/work/{id}/priority",
    };

pub(super) const WORK_RESET_BUDGET_TAG: u8 =
    super::super::super::codes::FleetRpcId::WorkResetBudget as u8;
pub(super) const WORK_RESET_BUDGET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.work.reset_budget",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/work/{id}/reset-budget",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_work_reset_budget"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/work/{id}/reset-budget",
    };

pub(super) const WORK_PROMOTE_FLEET_TAG: u8 =
    super::super::super::codes::FleetRpcId::WorkPromoteFleet as u8;
pub(super) const WORK_PROMOTE_FLEET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.work.promote_fleet",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/work/{id}/promote-fleet",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_work_promote_fleet"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/work/{id}/promote-fleet",
    };

pub(super) const WORK_CANCEL_TAG: u8 = super::super::super::codes::FleetRpcId::WorkCancel as u8;
pub(super) const WORK_CANCEL: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.work.cancel",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/work/{id}/cancel",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_work_cancel"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/work/{id}/cancel",
    };

pub(super) const ATTEMPTS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::AttemptsList as u8;
pub(super) const ATTEMPTS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/attempts",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("attempts"),
        mcp_tool: Some("kiln_attempts"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/attempts",
    };

pub(super) const ATTEMPTS_PANE_TAG: u8 = super::super::super::codes::FleetRpcId::AttemptsPane as u8;
pub(super) const ATTEMPTS_PANE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.pane",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/attempts/{id}/pane",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_attempt_pane"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/attempts/{id}/pane",
    };

pub(super) const ATTEMPTS_PROMPT_TAG: u8 =
    super::super::super::codes::FleetRpcId::AttemptsPrompt as u8;
pub(super) const ATTEMPTS_PROMPT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.prompt",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/attempts/{id}/prompt",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_attempt_prompt"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/attempts/{id}/prompt",
    };

pub(super) const ATTEMPTS_INTERRUPT_TAG: u8 =
    super::super::super::codes::FleetRpcId::AttemptsInterrupt as u8;
pub(super) const ATTEMPTS_INTERRUPT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.interrupt",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/attempts/{id}/interrupt",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_attempt_interrupt"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/attempts/{id}/interrupt",
    };
