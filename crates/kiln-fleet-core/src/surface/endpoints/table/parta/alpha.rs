pub(super) const HEALTH_TAG: u8 = super::super::super::codes::FleetRpcId::Health as u8;
pub(super) const HEALTH: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.health",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/health",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: None,
    mcp_tool: Some("kiln_health"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/health",
};

pub(super) const SNAPSHOT_TAG: u8 = super::super::super::codes::FleetRpcId::Snapshot as u8;
pub(super) const SNAPSHOT: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.snapshot",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/snapshot",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: Some("snapshot"),
    mcp_tool: Some("kiln_snapshot"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/snapshot",
};

pub(super) const WATCH_TAG: u8 = super::super::super::codes::FleetRpcId::Watch as u8;
pub(super) const WATCH: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.watch",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/watch",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: Some("events"),
    mcp_tool: Some("kiln_watch"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/watch",
};

pub(super) const MACHINES_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::MachinesList as u8;
pub(super) const MACHINES_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/machines",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_machines"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/machines",
    };

pub(super) const MACHINES_DRIFT_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesDrift as u8;
pub(super) const MACHINES_DRIFT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.drift",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/machines/drift",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("drift"),
        mcp_tool: Some("kiln_drift"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/machines/drift",
    };

pub(super) const MACHINES_SPEC_TAG: u8 = super::super::super::codes::FleetRpcId::MachinesSpec as u8;
pub(super) const MACHINES_SPEC: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.spec",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/spec",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_spec"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/spec",
    };

pub(super) const MACHINES_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesStatus as u8;
pub(super) const MACHINES_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.status",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/status",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/status",
    };

pub(super) const MACHINES_PAUSE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesPause as u8;
pub(super) const MACHINES_PAUSE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.pause",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/pause",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("pause"),
        mcp_tool: Some("kiln_machine_pause"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/pause",
    };

pub(super) const MACHINES_RESUME_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesResume as u8;
pub(super) const MACHINES_RESUME: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.resume",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/resume",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("resume"),
        mcp_tool: Some("kiln_machine_resume"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/resume",
    };

pub(super) const MACHINES_TAINTS_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesTaints as u8;
pub(super) const MACHINES_TAINTS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.taints",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/taints",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_taints"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/taints",
    };

pub(super) const DISRUPTION_BUDGETS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::DisruptionBudgetsList as u8;
pub(super) const DISRUPTION_BUDGETS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.disruption_budgets.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/disruption-budgets",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("budgets"),
        mcp_tool: Some("kiln_disruption_budgets"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/disruption-budgets",
    };

pub(super) const DISRUPTION_BUDGETS_SET_TAG: u8 =
    super::super::super::codes::FleetRpcId::DisruptionBudgetsSet as u8;
pub(super) const DISRUPTION_BUDGETS_SET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.disruption_budgets.set",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/disruption-budgets",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_disruption_budgets_set"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/disruption-budgets",
    };

pub(super) const FINALIZERS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::FinalizersList as u8;
pub(super) const FINALIZERS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.finalizers.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/finalizers",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("finalizers"),
        mcp_tool: Some("kiln_finalizers"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/finalizers",
    };

pub(super) const FINALIZERS_CONFIRM_TAG: u8 =
    super::super::super::codes::FleetRpcId::FinalizersConfirm as u8;
pub(super) const FINALIZERS_CONFIRM: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.finalizers.confirm",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/finalizers/{id}/confirm",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_finalizer_confirm"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/finalizers/{id}/confirm",
    };

pub(super) const FINALIZERS_FORCE_CLEAR_TAG: u8 =
    super::super::super::codes::FleetRpcId::FinalizersForceClear as u8;
pub(super) const FINALIZERS_FORCE_CLEAR: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.finalizers.force_clear",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/finalizers/{id}/force-clear",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("force-clear"),
        mcp_tool: Some("kiln_finalizer_force_clear"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/finalizers/{id}/force-clear",
    };

pub(super) const MACHINES_WINDOWS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsList as u8;
pub(super) const MACHINES_WINDOWS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/machines/{name}/windows",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_machine_windows"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/machines/{name}/windows",
    };

pub(super) const MACHINES_WINDOWS_CAPTURE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsCapture as u8;
pub(super) const MACHINES_WINDOWS_CAPTURE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.capture",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/capture",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_capture"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/capture",
    };

pub(super) const MACHINES_WINDOWS_SEND_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsSend as u8;
pub(super) const MACHINES_WINDOWS_SEND: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.send",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/send",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_send"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/send",
    };

pub(super) const MACHINES_WINDOWS_KEYS_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsKeys as u8;
pub(super) const MACHINES_WINDOWS_KEYS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.keys",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/keys",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_keys"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/keys",
    };

pub(super) const MACHINES_WINDOWS_INTERRUPT_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsInterrupt as u8;
pub(super) const MACHINES_WINDOWS_INTERRUPT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.interrupt",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/interrupt",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_interrupt"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/interrupt",
    };
