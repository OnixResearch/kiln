pub(super) const ATTEMPTS_HANDOFF_TAG: u8 =
    super::super::super::codes::FleetRpcId::AttemptsHandoff as u8;
pub(super) const ATTEMPTS_HANDOFF: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.handoff",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/attempts/{id}/handoff",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("handoff"),
        mcp_tool: Some("kiln_handoff"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/attempts/{id}/handoff",
    };

pub(super) const ATTEMPTS_CANCEL_TAG: u8 =
    super::super::super::codes::FleetRpcId::AttemptsCancel as u8;
pub(super) const ATTEMPTS_CANCEL: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.attempts.cancel",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/attempts/{id}/cancel",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("cancel"),
        mcp_tool: Some("kiln_attempt_cancel"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/attempts/{id}/cancel",
    };

pub(super) const DECISIONS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::DecisionsList as u8;
pub(super) const DECISIONS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.decisions.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/decisions",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("decisions"),
        mcp_tool: Some("kiln_decisions"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/decisions",
    };

pub(super) const METRICS_TAG: u8 = super::super::super::codes::FleetRpcId::Metrics as u8;
pub(super) const METRICS: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.metrics",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/metrics",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: None,
    mcp_tool: Some("kiln_metrics"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/metrics",
};

pub(super) const DECISIONS_ANSWER_TAG: u8 =
    super::super::super::codes::FleetRpcId::DecisionsAnswer as u8;
pub(super) const DECISIONS_ANSWER: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.decisions.answer",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/decisions/{id}/answer",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("answer"),
        mcp_tool: Some("kiln_decision_answer"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/decisions/{id}/answer",
    };

pub(super) const DISPATCH_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::DispatchStatus as u8;
pub(super) const DISPATCH_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.dispatch.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/dispatch/status",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_dispatch_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/dispatch/status",
    };

pub(super) const DISPATCH_PAUSE_TAG: u8 =
    super::super::super::codes::FleetRpcId::DispatchPause as u8;
pub(super) const DISPATCH_PAUSE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.dispatch.pause",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/dispatch/pause",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_dispatch_pause"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/dispatch/pause",
    };

pub(super) const DISPATCH_RESUME_TAG: u8 =
    super::super::super::codes::FleetRpcId::DispatchResume as u8;
pub(super) const DISPATCH_RESUME: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.dispatch.resume",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/dispatch/resume",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_dispatch_resume"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/dispatch/resume",
    };

pub(super) const PLACEMENT_CAPABILITIES_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementCapabilities as u8;
pub(super) const PLACEMENT_CAPABILITIES: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.capabilities",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/placement/capabilities",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_capabilities"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/placement/capabilities",
    };

pub(super) const PLACEMENT_SPLIT_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementSplitPlan as u8;
pub(super) const PLACEMENT_SPLIT_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.split.plan",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/split/plan",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_split_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/split/plan",
    };

pub(super) const PLACEMENT_SPLIT_SUBMIT_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementSplitSubmit as u8;
pub(super) const PLACEMENT_SPLIT_SUBMIT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.split.submit",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/split",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_split_submit"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/split",
    };

pub(super) const PLACEMENT_SPLIT_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementSplitStatus as u8;
pub(super) const PLACEMENT_SPLIT_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.split.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/placement/split/{id}",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_split_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/placement/split/{id}",
    };

pub(super) const PLACEMENT_MOVE_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementMovePlan as u8;
pub(super) const PLACEMENT_MOVE_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.move.plan",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/move/plan",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_move_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/move/plan",
    };

pub(super) const PLACEMENT_MOVE_SUBMIT_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementMoveSubmit as u8;
pub(super) const PLACEMENT_MOVE_SUBMIT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.move.submit",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/move",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_move_submit"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/move",
    };

pub(super) const PLACEMENT_MOVE_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementMoveStatus as u8;
pub(super) const PLACEMENT_MOVE_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.move.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/placement/move/{id}",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_move_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/placement/move/{id}",
    };

pub(super) const PLACEMENT_GUEST_MOVE_OVERVIEW_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementGuestMoveOverview as u8;
pub(super) const PLACEMENT_GUEST_MOVE_OVERVIEW: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.guest_move.overview",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/placement/guest-move",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_guest_move_overview"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/placement/guest-move",
    };

pub(super) const PLACEMENT_GUEST_MOVE_PLAN_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementGuestMovePlan as u8;
pub(super) const PLACEMENT_GUEST_MOVE_PLAN: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.guest_move.plan",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/guest-move/plan",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_guest_move_plan"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/guest-move/plan",
    };

pub(super) const PLACEMENT_GUEST_MOVE_SUBMIT_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementGuestMoveSubmit as u8;
pub(super) const PLACEMENT_GUEST_MOVE_SUBMIT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.guest_move.submit",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/placement/guest-move",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_guest_move_submit"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/placement/guest-move",
    };

pub(super) const PLACEMENT_GUEST_MOVE_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::PlacementGuestMoveStatus as u8;
pub(super) const PLACEMENT_GUEST_MOVE_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.placement.guest_move.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/placement/guest-move/{id}",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_placement_guest_move_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/placement/guest-move/{id}",
    };

pub(super) const SWARMS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::SwarmsList as u8;
pub(super) const SWARMS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.swarms.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/swarms",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("swarm list"),
        mcp_tool: Some("kiln_swarms"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/swarms",
    };
