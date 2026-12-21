pub(super) const WHOAMI_TAG: u8 = super::super::super::codes::FleetRpcId::Whoami as u8;
pub(super) const WHOAMI: crate::rpc_registry::FleetRpcSpec = crate::rpc_registry::FleetRpcSpec {
    id: "fleet.whoami",
    method: crate::rpc_registry::HttpMethod::Get,
    path: "/v1/whoami",
    access: crate::rpc_registry::AccessTier::PublicRead,
    cli_command: None,
    mcp_tool: Some("kiln_whoami"),
    web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
    authority_route: "GET /v1/whoami",
};

pub(super) const WINDOWS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::WindowsList as u8;
pub(super) const WINDOWS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.windows.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/windows",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_windows"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/windows",
    };

pub(super) const MACHINES_WINDOWS_CONTROL_GET_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsControlGet as u8;
pub(super) const MACHINES_WINDOWS_CONTROL_GET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.control.get",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/machines/{name}/windows/{pane}/control",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_control_get"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/machines/{name}/windows/{pane}/control",
    };

pub(super) const MACHINES_WINDOWS_CONTROL_ACQUIRE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsControlAcquire as u8;
pub(super) const MACHINES_WINDOWS_CONTROL_ACQUIRE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.control.acquire",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/control/acquire",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_control_acquire"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/control/acquire",
    };

pub(super) const MACHINES_WINDOWS_CONTROL_RELEASE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsControlRelease as u8;
pub(super) const MACHINES_WINDOWS_CONTROL_RELEASE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.control.release",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/windows/{pane}/control/release",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_control_release"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/windows/{pane}/control/release",
    };

pub(super) const MACHINES_WINDOWS_STREAM_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesWindowsStream as u8;
pub(super) const MACHINES_WINDOWS_STREAM: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.windows.stream",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/machines/{name}/windows/{pane}/stream",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_machine_window_stream"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/machines/{name}/windows/{pane}/stream",
    };

pub(super) const PRESENCE_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::PresenceList as u8;
pub(super) const PRESENCE_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.presence.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/presence",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_presence"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/presence",
    };

pub(super) const PRESENCE_HEARTBEAT_TAG: u8 =
    super::super::super::codes::FleetRpcId::PresenceHeartbeat as u8;
pub(super) const PRESENCE_HEARTBEAT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.presence.heartbeat",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/presence",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_presence_heartbeat"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/presence",
    };

pub(super) const FAIRNESS_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::FairnessStatus as u8;
pub(super) const FAIRNESS_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.fairness.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/fairness",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_fairness"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/fairness",
    };

pub(super) const SLURM_STATUS_TAG: u8 = super::super::super::codes::FleetRpcId::SlurmStatus as u8;
pub(super) const SLURM_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.slurm.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/slurm/status",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_slurm_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/slurm/status",
    };

pub(super) const SLURM_SUBMIT_TAG: u8 = super::super::super::codes::FleetRpcId::SlurmSubmit as u8;
pub(super) const SLURM_SUBMIT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.slurm.submit",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/slurm/submit",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_slurm_submit"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/slurm/submit",
    };

pub(super) const SLURM_JOB_GET_TAG: u8 = super::super::super::codes::FleetRpcId::SlurmJobGet as u8;
pub(super) const SLURM_JOB_GET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.slurm.jobs.get",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/slurm/jobs/{id}",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_slurm_job_get"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "GET /v1/slurm/jobs/{id}",
    };

pub(super) const SLURM_JOB_CANCEL_TAG: u8 =
    super::super::super::codes::FleetRpcId::SlurmJobCancel as u8;
pub(super) const SLURM_JOB_CANCEL: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.slurm.jobs.cancel",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/slurm/jobs/{id}/cancel",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_slurm_job_cancel"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/slurm/jobs/{id}/cancel",
    };

pub(super) const SLURM_CAIRN_DAG_LAUNCH_TAG: u8 =
    super::super::super::codes::FleetRpcId::SlurmCairnDagLaunch as u8;
pub(super) const SLURM_CAIRN_DAG_LAUNCH: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.slurm.cairn_dag_launch",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/slurm/cairn-dag/launch",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_slurm_cairn_dag_launch"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/slurm/cairn-dag/launch",
    };

pub(super) const HC_CONNECTIONS_LIST_TAG: u8 =
    super::super::super::codes::FleetRpcId::HcConnectionsList as u8;
pub(super) const HC_CONNECTIONS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.hc.connections.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/hc/connections",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_hc_connections"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/hc/connections",
    };

pub(super) const HC_CONNECTIONS_REGISTER_TAG: u8 =
    super::super::super::codes::FleetRpcId::HcConnectionsRegister as u8;
pub(super) const HC_CONNECTIONS_REGISTER: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.hc.connections.register",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/hc/connections/register",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_hc_connection_register"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/hc/connections/register",
    };

pub(super) const HC_CONNECTIONS_REMOVE_TAG: u8 =
    super::super::super::codes::FleetRpcId::HcConnectionsRemove as u8;
pub(super) const HC_CONNECTIONS_REMOVE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.hc.connections.remove",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/hc/connections/remove",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_hc_connection_remove"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/hc/connections/remove",
    };

pub(super) const CLAIMS_TOUCHED_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsTouched as u8;
pub(super) const CLAIMS_TOUCHED: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.touched",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/{id}/touched",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("touched"),
        mcp_tool: Some("kiln_touched"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/claims/{id}/touched",
    };

pub(super) const CLAIMS_UNITS_TAG: u8 = super::super::super::codes::FleetRpcId::ClaimsUnits as u8;
pub(super) const CLAIMS_UNITS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.units",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/claims/units",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_claim_units"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/claims/units",
    };

pub(super) const CLAIMS_RELEASE_SESSION_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsReleaseSession as u8;
pub(super) const CLAIMS_RELEASE_SESSION: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.release_session",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/release-session",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_release_session"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/claims/release-session",
    };

pub(super) const CLAIMS_LIVENESS_TAG: u8 =
    super::super::super::codes::FleetRpcId::ClaimsLiveness as u8;
pub(super) const CLAIMS_LIVENESS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.claims.liveness",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/claims/liveness",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: None,
        mcp_tool: Some("kiln_claims_liveness"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/claims/liveness",
    };

pub(super) const MACHINES_FORGET_TAG: u8 =
    super::super::super::codes::FleetRpcId::MachinesForget as u8;
pub(super) const MACHINES_FORGET: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.machines.forget",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/machines/{name}/forget",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("forget-machine"),
        mcp_tool: Some("kiln_machine_forget"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Parameterized,
        authority_route: "POST /v1/machines/{name}/forget",
    };

pub(super) const ROLLOUT_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::RolloutStatus as u8;
pub(super) const ROLLOUT_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.rollout.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/fleet/rollout/status",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: Some("rollout-status"),
        mcp_tool: Some("kiln_rollout_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/fleet/rollout/status",
    };

pub(super) const WATCHDOG_PROBE_TAG: u8 =
    super::super::super::codes::FleetRpcId::WatchdogProbe as u8;
pub(super) const WATCHDOG_PROBE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.watchdog.probe",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/fleet/watchdog-probe",
        access: crate::rpc_registry::AccessTier::PeerWrite,
        cli_command: Some("report-watchdog-probe"),
        mcp_tool: Some("kiln_watchdog_probe"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::Denied,
        authority_route: "POST /v1/fleet/watchdog-probe",
    };
