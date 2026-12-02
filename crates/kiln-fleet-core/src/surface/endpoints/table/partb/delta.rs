pub(super) const SWARMS_CREATE_TAG: u8 = super::super::super::codes::FleetRpcId::SwarmsCreate as u8;
pub(super) const SWARMS_CREATE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.create",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("swarm create"),
        mcp_tool: Some("kiln_swarm_create"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms",
    };

pub(super) const SWARMS_GET_TAG: u8 = super::super::super::codes::FleetRpcId::SwarmsGet as u8;
pub(super) const SWARMS_GET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.get",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/swarms/{id}",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("swarm status"),
        mcp_tool: Some("kiln_swarm_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/swarms/{id}",
    };

pub(super) const SWARMS_MEMBERS_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsMembers as u8;
pub(super) const SWARMS_MEMBERS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.members",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms/{id}/members",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("swarm spawn"),
        mcp_tool: Some("kiln_swarm_spawn"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms/{id}/members",
    };

pub(super) const SWARMS_BOARD_READ_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsBoardRead as u8;
pub(super) const SWARMS_BOARD_READ: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.board.read",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/swarms/{id}/board",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("swarm read"),
        mcp_tool: Some("kiln_swarm_read"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/swarms/{id}/board",
    };

pub(super) const SWARMS_BOARD_POST_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsBoardPost as u8;
pub(super) const SWARMS_BOARD_POST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.board.post",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms/{id}/board",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("swarm post"),
        mcp_tool: Some("kiln_swarm_post"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms/{id}/board",
    };

pub(super) const SWARMS_VERDICTS_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsVerdicts as u8;
pub(super) const SWARMS_VERDICTS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.verdicts",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms/{id}/verdicts",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("swarm verdict"),
        mcp_tool: Some("kiln_swarm_verdict"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms/{id}/verdicts",
    };

pub(super) const SWARMS_WATCHDOG_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsWatchdog as u8;
pub(super) const SWARMS_WATCHDOG: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.watchdog",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms/{id}/watchdog",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("swarm watchdog"),
        mcp_tool: Some("kiln_swarm_watchdog"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms/{id}/watchdog",
    };

pub(super) const SWARMS_FAILOVER_TAG: u8 =
    super::super::super::codes::FleetRpcId::SwarmsFailover as u8;
pub(super) const SWARMS_FAILOVER: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.failover",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/swarms/{id}/failover",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("swarm failover"),
        mcp_tool: Some("kiln_swarm_failover"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/swarms/{id}/failover",
    };

pub(super) const SWARMS_GRAPH_TAG: u8 = super::super::super::codes::FleetRpcId::SwarmsGraph as u8;
pub(super) const SWARMS_GRAPH: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.graph",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/swarms/{id}/graph",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("swarm graph"),
        mcp_tool: Some("kiln_swarm_graph"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/swarms/{id}/graph",
    };

pub(super) const RECONCILE_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::ReconcilePlan as u8;
pub(super) const RECONCILE_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.reconcile.plan",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/reconcile/plan",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("reconcile-plan"),
        mcp_tool: Some("kiln_reconcile_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/reconcile/plan",
    };

pub(super) const WORKLOAD_IDENTITY_TOKEN_TAG: u8 =
    super::super::super::codes::FleetRpcId::WorkloadIdentityToken as u8;
pub(super) const WORKLOAD_IDENTITY_TOKEN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.workload_identity.token",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/workload-identity/token",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("id-token"),
        mcp_tool: Some("kiln_id_token"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/workload-identity/token",
    };

pub(super) const TOKENS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::TokensList as u8;
pub(super) const TOKENS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.tokens.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/tokens",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("tokens"),
        mcp_tool: Some("kiln_tokens"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/tokens",
    };

pub(super) const TOKENS_CREATE_TAG: u8 = super::super::super::codes::FleetRpcId::TokensCreate as u8;
pub(super) const TOKENS_CREATE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.tokens.create",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/tokens",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("token-create"),
        mcp_tool: Some("kiln_token_create"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/tokens",
    };

pub(super) const TOKENS_REVOKE_TAG: u8 = super::super::super::codes::FleetRpcId::TokensRevoke as u8;
pub(super) const TOKENS_REVOKE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.tokens.revoke",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/tokens/{id}/revoke",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("token-revoke"),
        mcp_tool: Some("kiln_token_revoke"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/tokens/{id}/revoke",
    };

pub(super) const APPROVALS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::ApprovalsList as u8;
pub(super) const APPROVALS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.approvals.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/approvals",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("approvals"),
        mcp_tool: Some("kiln_approvals"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/approvals",
    };

pub(super) const APPROVALS_APPROVE_TAG: u8 =
    super::super::super::codes::FleetRpcId::ApprovalsApprove as u8;
pub(super) const APPROVALS_APPROVE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.approvals.approve",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/approvals/{id}/approve",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("approve"),
        mcp_tool: Some("kiln_approve_pr"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/approvals/{id}/approve",
    };

pub(super) const REMEDIATE_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::RemediatePlan as u8;
pub(super) const REMEDIATE_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.remediate.plan",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/remediate/plan",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("remediate-plan"),
        mcp_tool: Some("kiln_remediate_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/remediate/plan",
    };

pub(super) const CONFIG_RELOAD_TAG: u8 = super::super::super::codes::FleetRpcId::ConfigReload as u8;
pub(super) const CONFIG_RELOAD: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.config.reload",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/config/reload",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("config-reload"),
        mcp_tool: Some("kiln_config_reload"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/config/reload",
    };

pub(super) const REMEDIATE_APPLY_TAG: u8 =
    super::super::super::codes::FleetRpcId::RemediateApply as u8;
pub(super) const REMEDIATE_APPLY: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.remediate.apply",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/remediate/apply",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("remediate-apply"),
        mcp_tool: Some("kiln_remediate_apply"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/remediate/apply",
    };

pub(super) const COMPUTE_SCALE_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::ComputeScalePlan as u8;
pub(super) const COMPUTE_SCALE_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.compute.scale_plan",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/compute/scale/plan",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("scale-plan"),
        mcp_tool: Some("kiln_scale_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/compute/scale/plan",
    };
