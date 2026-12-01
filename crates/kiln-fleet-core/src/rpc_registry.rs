//! Declarative single-source-of-truth Fleet `/v1/*` RPC registry (`no_std + alloc`).
//!
//! Captures every HTTP route served by `kiln-fleet`, its access tier, CLI
//! subcommand, MCP tool name, web-proxy admission policy, and authority-table
//! route string so shells and conformance tests share one pure catalog.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;

/// Maximum number of endpoints permitted in one registry slice.
pub const MAX_FLEET_RPCS: usize = 256;
/// Maximum byte length of an endpoint identifier slug.
pub const MAX_RPC_ID_BYTES: usize = 96;
/// Maximum byte length of a `/v1/*` path template or concrete request path.
pub const MAX_RPC_PATH_BYTES: usize = 128;
/// Maximum byte length of a CLI command label.
pub const MAX_CLI_COMMAND_BYTES: usize = 64;
/// Maximum byte length of an MCP tool name.
pub const MAX_MCP_TOOL_BYTES: usize = 64;

/// HTTP method supported by Fleet `/v1/*` RPC endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    /// Canonical uppercase HTTP method token.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Caller authorization tier enforced on a Fleet endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessTier {
    PublicRead,
    PeerWrite,
    OperatorWrite,
}

/// Whether and how `/api/fleet/*` in `kiln-web-service` may proxy the route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WebProxyPolicy {
    Denied,
    ExactPath,
    Parameterized,
}

/// Declarative specification for one Fleet `/v1/*` endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FleetRpcSpec {
    pub id: &'static str,
    pub method: HttpMethod,
    pub path: &'static str,
    pub access: AccessTier,
    pub cli_command: Option<&'static str>,
    pub mcp_tool: Option<&'static str>,
    pub web_proxy: WebProxyPolicy,
    pub authority_route: &'static str,
}

#[allow(clippy::too_many_arguments)]
const fn rpc(
    id: &'static str,
    method: HttpMethod,
    path: &'static str,
    access: AccessTier,
    cli_command: Option<&'static str>,
    mcp_tool: Option<&'static str>,
    web_proxy: WebProxyPolicy,
    authority_route: &'static str,
) -> FleetRpcSpec {
    FleetRpcSpec {
        id,
        method,
        path,
        access,
        cli_command,
        mcp_tool,
        web_proxy,
        authority_route,
    }
}

/// Canonical catalog of every `/v1/*` Fleet control-plane RPC endpoint.
pub const FLEET_RPC_REGISTRY: &[FleetRpcSpec] = &[
    rpc(
        "fleet.health",
        HttpMethod::Get,
        "/v1/health",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/health",
    ),
    rpc(
        "fleet.snapshot",
        HttpMethod::Get,
        "/v1/snapshot",
        AccessTier::PublicRead,
        Some("snapshot"),
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/snapshot",
    ),
    rpc(
        "fleet.watch",
        HttpMethod::Get,
        "/v1/watch",
        AccessTier::PublicRead,
        Some("events"),
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/watch",
    ),
    rpc(
        "fleet.machines.list",
        HttpMethod::Get,
        "/v1/machines",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/machines",
    ),
    rpc(
        "fleet.machines.drift",
        HttpMethod::Get,
        "/v1/machines/drift",
        AccessTier::PublicRead,
        Some("drift"),
        Some("kiln_drift"),
        WebProxyPolicy::ExactPath,
        "GET /v1/machines/drift",
    ),
    rpc(
        "fleet.machines.spec",
        HttpMethod::Post,
        "/v1/machines/{name}/spec",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/spec",
    ),
    rpc(
        "fleet.machines.status",
        HttpMethod::Post,
        "/v1/machines/{name}/status",
        AccessTier::PeerWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/status",
    ),
    rpc(
        "fleet.machines.cordon",
        HttpMethod::Post,
        "/v1/machines/{name}/cordon",
        AccessTier::OperatorWrite,
        Some("cordon"),
        Some("kiln_cordon"),
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/cordon",
    ),
    rpc(
        "fleet.machines.uncordon",
        HttpMethod::Post,
        "/v1/machines/{name}/uncordon",
        AccessTier::OperatorWrite,
        Some("uncordon"),
        Some("kiln_uncordon"),
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/uncordon",
    ),
    rpc(
        "fleet.machines.taints",
        HttpMethod::Post,
        "/v1/machines/{name}/taints",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/taints",
    ),
    rpc(
        "fleet.disruption_budgets.list",
        HttpMethod::Get,
        "/v1/disruption-budgets",
        AccessTier::PublicRead,
        Some("budgets"),
        Some("kiln_disruption_budgets"),
        WebProxyPolicy::ExactPath,
        "GET /v1/disruption-budgets",
    ),
    rpc(
        "fleet.disruption_budgets.set",
        HttpMethod::Post,
        "/v1/disruption-budgets",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/disruption-budgets",
    ),
    rpc(
        "fleet.finalizers.list",
        HttpMethod::Get,
        "/v1/finalizers",
        AccessTier::PublicRead,
        Some("finalizers"),
        Some("kiln_finalizers"),
        WebProxyPolicy::ExactPath,
        "GET /v1/finalizers",
    ),
    rpc(
        "fleet.finalizers.confirm",
        HttpMethod::Post,
        "/v1/finalizers/{id}/confirm",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/finalizers/{id}/confirm",
    ),
    rpc(
        "fleet.finalizers.force_clear",
        HttpMethod::Post,
        "/v1/finalizers/{id}/force-clear",
        AccessTier::OperatorWrite,
        Some("force-clear"),
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/finalizers/{id}/force-clear",
    ),
    rpc(
        "fleet.machines.windows.list",
        HttpMethod::Get,
        "/v1/machines/{name}/windows",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/machines/{name}/windows",
    ),
    rpc(
        "fleet.machines.windows.capture",
        HttpMethod::Post,
        "/v1/machines/{name}/windows/{pane}/capture",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/windows/{pane}/capture",
    ),
    rpc(
        "fleet.machines.windows.send",
        HttpMethod::Post,
        "/v1/machines/{name}/windows/{pane}/send",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/windows/{pane}/send",
    ),
    rpc(
        "fleet.machines.windows.keys",
        HttpMethod::Post,
        "/v1/machines/{name}/windows/{pane}/keys",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/windows/{pane}/keys",
    ),
    rpc(
        "fleet.machines.windows.interrupt",
        HttpMethod::Post,
        "/v1/machines/{name}/windows/{pane}/interrupt",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/windows/{pane}/interrupt",
    ),
    rpc(
        "fleet.repositories.list",
        HttpMethod::Get,
        "/v1/repositories",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/repositories",
    ),
    rpc(
        "fleet.machines.drain",
        HttpMethod::Post,
        "/v1/machines/{name}/drain",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/machines/{name}/drain",
    ),
    rpc(
        "fleet.version",
        HttpMethod::Get,
        "/v1/version",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/version",
    ),
    rpc(
        "fleet.claims.list",
        HttpMethod::Get,
        "/v1/claims",
        AccessTier::PublicRead,
        Some("claims"),
        Some("kiln_claims"),
        WebProxyPolicy::ExactPath,
        "GET /v1/claims",
    ),
    rpc(
        "fleet.claims.acquire",
        HttpMethod::Post,
        "/v1/claims",
        AccessTier::PeerWrite,
        Some("claim"),
        Some("kiln_claim"),
        WebProxyPolicy::ExactPath,
        "POST /v1/claims",
    ),
    rpc(
        "fleet.claims.renew",
        HttpMethod::Post,
        "/v1/claims/{id}/renew",
        AccessTier::PeerWrite,
        Some("renew"),
        Some("kiln_renew"),
        WebProxyPolicy::Parameterized,
        "POST /v1/claims/{id}/renew",
    ),
    rpc(
        "fleet.claims.release",
        HttpMethod::Post,
        "/v1/claims/{id}/release",
        AccessTier::PeerWrite,
        Some("release"),
        Some("kiln_release"),
        WebProxyPolicy::Parameterized,
        "POST /v1/claims/{id}/release",
    ),
    rpc(
        "fleet.claims.widen",
        HttpMethod::Post,
        "/v1/claims/{id}/widen",
        AccessTier::PeerWrite,
        None,
        None,
        WebProxyPolicy::Denied,
        "POST /v1/claims/{id}/widen",
    ),
    rpc(
        "fleet.claims.narrow",
        HttpMethod::Post,
        "/v1/claims/{id}/narrow",
        AccessTier::PeerWrite,
        None,
        None,
        WebProxyPolicy::Denied,
        "POST /v1/claims/{id}/narrow",
    ),
    rpc(
        "fleet.work.list",
        HttpMethod::Get,
        "/v1/work",
        AccessTier::PublicRead,
        Some("work"),
        Some("kiln_work"),
        WebProxyPolicy::ExactPath,
        "GET /v1/work",
    ),
    rpc(
        "fleet.work.admit",
        HttpMethod::Post,
        "/v1/work/admit",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/work/admit",
    ),
    rpc(
        "fleet.work.priority",
        HttpMethod::Post,
        "/v1/work/{id}/priority",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/work/{id}/priority",
    ),
    rpc(
        "fleet.work.reset_budget",
        HttpMethod::Post,
        "/v1/work/{id}/reset-budget",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/work/{id}/reset-budget",
    ),
    rpc(
        "fleet.work.promote_fleet",
        HttpMethod::Post,
        "/v1/work/{id}/promote-fleet",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/work/{id}/promote-fleet",
    ),
    rpc(
        "fleet.work.cancel",
        HttpMethod::Post,
        "/v1/work/{id}/cancel",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/work/{id}/cancel",
    ),
    rpc(
        "fleet.attempts.list",
        HttpMethod::Get,
        "/v1/attempts",
        AccessTier::PublicRead,
        Some("attempts"),
        Some("kiln_attempts"),
        WebProxyPolicy::ExactPath,
        "GET /v1/attempts",
    ),
    rpc(
        "fleet.attempts.pane",
        HttpMethod::Get,
        "/v1/attempts/{id}/pane",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/attempts/{id}/pane",
    ),
    rpc(
        "fleet.attempts.prompt",
        HttpMethod::Post,
        "/v1/attempts/{id}/prompt",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/attempts/{id}/prompt",
    ),
    rpc(
        "fleet.attempts.interrupt",
        HttpMethod::Post,
        "/v1/attempts/{id}/interrupt",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/attempts/{id}/interrupt",
    ),
    rpc(
        "fleet.attempts.handoff",
        HttpMethod::Post,
        "/v1/attempts/{id}/handoff",
        AccessTier::PeerWrite,
        Some("handoff"),
        Some("kiln_handoff"),
        WebProxyPolicy::Denied,
        "POST /v1/attempts/{id}/handoff",
    ),
    rpc(
        "fleet.attempts.cancel",
        HttpMethod::Post,
        "/v1/attempts/{id}/cancel",
        AccessTier::OperatorWrite,
        Some("cancel"),
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/attempts/{id}/cancel",
    ),
    rpc(
        "fleet.decisions.list",
        HttpMethod::Get,
        "/v1/decisions",
        AccessTier::PublicRead,
        Some("decisions"),
        Some("kiln_decisions"),
        WebProxyPolicy::ExactPath,
        "GET /v1/decisions",
    ),
    rpc(
        "fleet.metrics",
        HttpMethod::Get,
        "/v1/metrics",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/metrics",
    ),
    rpc(
        "fleet.decisions.answer",
        HttpMethod::Post,
        "/v1/decisions/{id}/answer",
        AccessTier::OperatorWrite,
        Some("answer"),
        None,
        WebProxyPolicy::Parameterized,
        "POST /v1/decisions/{id}/answer",
    ),
    rpc(
        "fleet.dispatch.status",
        HttpMethod::Get,
        "/v1/dispatch/status",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/dispatch/status",
    ),
    rpc(
        "fleet.dispatch.pause",
        HttpMethod::Post,
        "/v1/dispatch/pause",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/dispatch/pause",
    ),
    rpc(
        "fleet.dispatch.resume",
        HttpMethod::Post,
        "/v1/dispatch/resume",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/dispatch/resume",
    ),
    rpc(
        "fleet.placement.capabilities",
        HttpMethod::Get,
        "/v1/placement/capabilities",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/placement/capabilities",
    ),
    rpc(
        "fleet.placement.split.plan",
        HttpMethod::Post,
        "/v1/placement/split/plan",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/split/plan",
    ),
    rpc(
        "fleet.placement.split.submit",
        HttpMethod::Post,
        "/v1/placement/split",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/split",
    ),
    rpc(
        "fleet.placement.split.status",
        HttpMethod::Get,
        "/v1/placement/split/{id}",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/placement/split/{id}",
    ),
    rpc(
        "fleet.placement.move.plan",
        HttpMethod::Post,
        "/v1/placement/move/plan",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/move/plan",
    ),
    rpc(
        "fleet.placement.move.submit",
        HttpMethod::Post,
        "/v1/placement/move",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/move",
    ),
    rpc(
        "fleet.placement.move.status",
        HttpMethod::Get,
        "/v1/placement/move/{id}",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/placement/move/{id}",
    ),
    rpc(
        "fleet.placement.guest_move.overview",
        HttpMethod::Get,
        "/v1/placement/guest-move",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/placement/guest-move",
    ),
    rpc(
        "fleet.placement.guest_move.plan",
        HttpMethod::Post,
        "/v1/placement/guest-move/plan",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/guest-move/plan",
    ),
    rpc(
        "fleet.placement.guest_move.submit",
        HttpMethod::Post,
        "/v1/placement/guest-move",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/placement/guest-move",
    ),
    rpc(
        "fleet.placement.guest_move.status",
        HttpMethod::Get,
        "/v1/placement/guest-move/{id}",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/placement/guest-move/{id}",
    ),
    rpc(
        "fleet.swarms.list",
        HttpMethod::Get,
        "/v1/swarms",
        AccessTier::PublicRead,
        Some("swarm list"),
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/swarms",
    ),
    rpc(
        "fleet.swarms.create",
        HttpMethod::Post,
        "/v1/swarms",
        AccessTier::OperatorWrite,
        Some("swarm create"),
        Some("kiln_swarm_create"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms",
    ),
    rpc(
        "fleet.swarms.get",
        HttpMethod::Get,
        "/v1/swarms/{id}",
        AccessTier::PublicRead,
        Some("swarm status"),
        Some("kiln_swarm_status"),
        WebProxyPolicy::Parameterized,
        "GET /v1/swarms/{id}",
    ),
    rpc(
        "fleet.swarms.members",
        HttpMethod::Post,
        "/v1/swarms/{id}/members",
        AccessTier::PeerWrite,
        Some("swarm spawn"),
        Some("kiln_swarm_spawn"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms/{id}/members",
    ),
    rpc(
        "fleet.swarms.board.read",
        HttpMethod::Get,
        "/v1/swarms/{id}/board",
        AccessTier::PublicRead,
        Some("swarm read"),
        Some("kiln_swarm_read"),
        WebProxyPolicy::Parameterized,
        "GET /v1/swarms/{id}/board",
    ),
    rpc(
        "fleet.swarms.board.post",
        HttpMethod::Post,
        "/v1/swarms/{id}/board",
        AccessTier::PeerWrite,
        Some("swarm post"),
        Some("kiln_swarm_post"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms/{id}/board",
    ),
    rpc(
        "fleet.swarms.verdicts",
        HttpMethod::Post,
        "/v1/swarms/{id}/verdicts",
        AccessTier::PeerWrite,
        Some("swarm verdict"),
        Some("kiln_swarm_verdict"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms/{id}/verdicts",
    ),
    rpc(
        "fleet.swarms.watchdog",
        HttpMethod::Post,
        "/v1/swarms/{id}/watchdog",
        AccessTier::PeerWrite,
        Some("swarm watchdog"),
        Some("kiln_swarm_watchdog"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms/{id}/watchdog",
    ),
    rpc(
        "fleet.swarms.failover",
        HttpMethod::Post,
        "/v1/swarms/{id}/failover",
        AccessTier::OperatorWrite,
        Some("swarm failover"),
        Some("kiln_swarm_failover"),
        WebProxyPolicy::Denied,
        "POST /v1/swarms/{id}/failover",
    ),
    rpc(
        "fleet.swarms.graph",
        HttpMethod::Get,
        "/v1/swarms/{id}/graph",
        AccessTier::PublicRead,
        Some("swarm graph"),
        None,
        WebProxyPolicy::Parameterized,
        "GET /v1/swarms/{id}/graph",
    ),
    rpc(
        "fleet.reconcile.plan",
        HttpMethod::Get,
        "/v1/reconcile/plan",
        AccessTier::PublicRead,
        Some("reconcile-plan"),
        Some("kiln_reconcile_plan"),
        WebProxyPolicy::ExactPath,
        "GET /v1/reconcile/plan",
    ),
    rpc(
        "fleet.workload_identity.token",
        HttpMethod::Post,
        "/v1/workload-identity/token",
        AccessTier::PeerWrite,
        Some("id-token"),
        Some("kiln_id_token"),
        WebProxyPolicy::ExactPath,
        "POST /v1/workload-identity/token",
    ),
    rpc(
        "fleet.tokens.list",
        HttpMethod::Get,
        "/v1/tokens",
        AccessTier::PublicRead,
        Some("tokens"),
        Some("kiln_tokens"),
        WebProxyPolicy::ExactPath,
        "GET /v1/tokens",
    ),
    rpc(
        "fleet.tokens.create",
        HttpMethod::Post,
        "/v1/tokens",
        AccessTier::OperatorWrite,
        Some("token-create"),
        Some("kiln_token_create"),
        WebProxyPolicy::ExactPath,
        "POST /v1/tokens",
    ),
    rpc(
        "fleet.tokens.revoke",
        HttpMethod::Post,
        "/v1/tokens/{id}/revoke",
        AccessTier::OperatorWrite,
        Some("token-revoke"),
        Some("kiln_token_revoke"),
        WebProxyPolicy::Parameterized,
        "POST /v1/tokens/{id}/revoke",
    ),
    rpc(
        "fleet.approvals.list",
        HttpMethod::Get,
        "/v1/approvals",
        AccessTier::PublicRead,
        Some("approvals"),
        Some("kiln_approvals"),
        WebProxyPolicy::ExactPath,
        "GET /v1/approvals",
    ),
    rpc(
        "fleet.approvals.approve",
        HttpMethod::Post,
        "/v1/approvals/{id}/approve",
        AccessTier::OperatorWrite,
        Some("approve"),
        Some("kiln_approve_pr"),
        WebProxyPolicy::Parameterized,
        "POST /v1/approvals/{id}/approve",
    ),
    rpc(
        "fleet.remediate.plan",
        HttpMethod::Post,
        "/v1/remediate/plan",
        AccessTier::PublicRead,
        Some("remediate-plan"),
        Some("kiln_remediate_plan"),
        WebProxyPolicy::ExactPath,
        "POST /v1/remediate/plan",
    ),
    rpc(
        "fleet.config.reload",
        HttpMethod::Post,
        "/v1/config/reload",
        AccessTier::OperatorWrite,
        Some("config-reload"),
        Some("kiln_config_reload"),
        WebProxyPolicy::ExactPath,
        "POST /v1/config/reload",
    ),
    rpc(
        "fleet.remediate.apply",
        HttpMethod::Post,
        "/v1/remediate/apply",
        AccessTier::OperatorWrite,
        Some("remediate-apply"),
        Some("kiln_remediate_apply"),
        WebProxyPolicy::ExactPath,
        "POST /v1/remediate/apply",
    ),
    rpc(
        "fleet.compute.scale_plan",
        HttpMethod::Post,
        "/v1/compute/scale/plan",
        AccessTier::PublicRead,
        Some("scale-plan"),
        Some("kiln_scale_plan"),
        WebProxyPolicy::ExactPath,
        "POST /v1/compute/scale/plan",
    ),
    rpc(
        "fleet.compute.scale_apply",
        HttpMethod::Post,
        "/v1/compute/scale/apply",
        AccessTier::OperatorWrite,
        Some("scale-apply"),
        Some("kiln_scale_apply"),
        WebProxyPolicy::ExactPath,
        "POST /v1/compute/scale/apply",
    ),
    rpc(
        "fleet.merge_train.status",
        HttpMethod::Get,
        "/v1/merge-train/status",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/merge-train/status",
    ),
    rpc(
        "fleet.merge_train.enqueue",
        HttpMethod::Post,
        "/v1/merge-train/enqueue",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/merge-train/enqueue",
    ),
    rpc(
        "fleet.merge_train.dequeue",
        HttpMethod::Post,
        "/v1/merge-train/dequeue",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/merge-train/dequeue",
    ),
    rpc(
        "fleet.merge_train.pause",
        HttpMethod::Post,
        "/v1/merge-train/pause",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/merge-train/pause",
    ),
    rpc(
        "fleet.merge_train.resume",
        HttpMethod::Post,
        "/v1/merge-train/resume",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/merge-train/resume",
    ),
    rpc(
        "fleet.merge_train.reorder",
        HttpMethod::Post,
        "/v1/merge-train/reorder",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/merge-train/reorder",
    ),
    rpc(
        "fleet.projects.list",
        HttpMethod::Get,
        "/v1/projects",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/projects",
    ),
    rpc(
        "fleet.projects.enroll",
        HttpMethod::Post,
        "/v1/projects/enroll",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/projects/enroll",
    ),
    rpc(
        "fleet.projects.remove",
        HttpMethod::Post,
        "/v1/projects/remove",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/projects/remove",
    ),
    rpc(
        "fleet.cairn.changes",
        HttpMethod::Get,
        "/v1/cairn/changes",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/cairn/changes",
    ),
    rpc(
        "fleet.cairn.detail",
        HttpMethod::Get,
        "/v1/cairn/detail",
        AccessTier::PublicRead,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "GET /v1/cairn/detail",
    ),
    rpc(
        "fleet.cairn.create",
        HttpMethod::Post,
        "/v1/cairn/create",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/create",
    ),
    rpc(
        "fleet.cairn.artifact",
        HttpMethod::Post,
        "/v1/cairn/artifact",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/artifact",
    ),
    rpc(
        "fleet.cairn.validate",
        HttpMethod::Post,
        "/v1/cairn/validate",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/validate",
    ),
    rpc(
        "fleet.cairn.depend",
        HttpMethod::Post,
        "/v1/cairn/depend",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/depend",
    ),
    rpc(
        "fleet.cairn.promote",
        HttpMethod::Post,
        "/v1/cairn/promote",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/promote",
    ),
    rpc(
        "fleet.cairn.archive",
        HttpMethod::Post,
        "/v1/cairn/archive",
        AccessTier::OperatorWrite,
        None,
        None,
        WebProxyPolicy::ExactPath,
        "POST /v1/cairn/archive",
    ),
];

/// Validate a slice of [`FleetRpcSpec`] entries for structural integrity and uniqueness.
pub fn validate_rpc_registry(specs: &[FleetRpcSpec]) -> Result<(), String> {
    if specs.len() > MAX_FLEET_RPCS {
        return Err(format!(
            "registry length {} exceeds maximum {MAX_FLEET_RPCS}",
            specs.len()
        ));
    }

    let mut seen_ids = BTreeSet::new();
    let mut seen_routes = BTreeSet::new();
    let mut seen_mcp_tools = BTreeSet::new();

    for spec in specs {
        validate_id(spec.id)?;
        if !seen_ids.insert(spec.id) {
            return Err(format!("duplicate rpc id `{}`", spec.id));
        }

        let has_params = validate_template_path(spec.path, spec.id)?;
        if !seen_routes.insert((spec.method.as_str(), spec.path)) {
            return Err(format!(
                "duplicate rpc route `{} {}`",
                spec.method.as_str(),
                spec.path
            ));
        }

        let expected_authority = format!("{} {}", spec.method.as_str(), spec.path);
        if spec.authority_route != expected_authority {
            return Err(format!(
                "rpc `{}` authority_route `{}` does not match `{expected_authority}`",
                spec.id, spec.authority_route
            ));
        }

        if spec.method == HttpMethod::Get {
            match spec.access {
                AccessTier::PublicRead => {}
                AccessTier::OperatorWrite if spec.path.starts_with("/v1/placement/") => {}
                AccessTier::PeerWrite | AccessTier::OperatorWrite => {
                    return Err(format!(
                        "GET rpc `{}` cannot use write access tier {:?}",
                        spec.id, spec.access
                    ));
                }
            }
        }

        match (spec.web_proxy, has_params) {
            (WebProxyPolicy::Denied, _) => {}
            (WebProxyPolicy::ExactPath, false) => {}
            (WebProxyPolicy::Parameterized, true) => {}
            (WebProxyPolicy::ExactPath, true) => {
                return Err(format!(
                    "rpc `{}` uses ExactPath proxy policy on parameterized path `{}`",
                    spec.id, spec.path
                ));
            }
            (WebProxyPolicy::Parameterized, false) => {
                return Err(format!(
                    "rpc `{}` uses Parameterized proxy policy on exact path `{}`",
                    spec.id, spec.path
                ));
            }
        }

        if let Some(cli) = spec.cli_command {
            validate_cli_command(cli, spec.id)?;
        }

        if let Some(tool) = spec.mcp_tool {
            validate_mcp_tool(tool, spec.id)?;
            if !seen_mcp_tools.insert(tool) {
                return Err(format!("duplicate mcp_tool `{tool}`"));
            }
        }
    }

    Ok(())
}

/// Match a concrete `(method, path)` against `FLEET_RPC_REGISTRY`, preferring exact matches.
#[must_use]
pub fn lookup_rpc(method: HttpMethod, path: &str) -> Option<&'static FleetRpcSpec> {
    if !is_valid_concrete_v1_path(path) {
        return None;
    }
    if let Some(exact) = FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && spec.path == path)
    {
        return Some(exact);
    }
    FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && template_matches(spec.path, path))
}

/// Resolve an MCP tool name to its registered [`FleetRpcSpec`].
#[must_use]
pub fn lookup_mcp_tool(tool_name: &str) -> Option<&'static FleetRpcSpec> {
    if !is_valid_mcp_tool_chars(tool_name) {
        return None;
    }
    FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.mcp_tool == Some(tool_name))
}

/// Return whether `/api/fleet/*` is permitted to forward `(method, v1_path)`.
#[must_use]
pub fn is_web_proxy_admitted(method: HttpMethod, v1_path: &str) -> bool {
    match lookup_rpc(method, v1_path) {
        Some(spec) => matches!(
            spec.web_proxy,
            WebProxyPolicy::ExactPath | WebProxyPolicy::Parameterized
        ),
        None => false,
    }
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_RPC_ID_BYTES {
        return Err(format!("invalid rpc id length for `{id}`"));
    }
    let valid = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(format!("invalid characters in rpc id `{id}`"));
    }
    Ok(())
}

fn validate_template_path(path: &str, id: &str) -> Result<bool, String> {
    if path.len() > MAX_RPC_PATH_BYTES {
        return Err(format!("rpc `{id}` path `{path}` exceeds max length"));
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return Err(format!("rpc `{id}` path `{path}` must start with /v1/"));
    };
    if rest.is_empty() || rest.ends_with('/') {
        return Err(format!("rpc `{id}` path `{path}` has empty edge segment"));
    }
    if path.contains('?') || path.contains('#') || path.contains('\\') {
        return Err(format!(
            "rpc `{id}` path `{path}` contains forbidden punctuation"
        ));
    }
    let mut has_params = false;
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains("..") {
            return Err(format!(
                "rpc `{id}` path `{path}` contains invalid segment `{segment}`"
            ));
        }
        if segment.contains('{') || segment.contains('}') {
            let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                return Err(format!(
                    "rpc `{id}` path `{path}` has malformed parameter segment `{segment}`"
                ));
            };
            if inner.is_empty()
                || !inner
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(format!(
                    "rpc `{id}` path `{path}` has invalid parameter name `{segment}`"
                ));
            }
            has_params = true;
        } else if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(format!(
                "rpc `{id}` path `{path}` has invalid literal segment `{segment}`"
            ));
        }
    }
    Ok(has_params)
}

fn validate_cli_command(command: &str, id: &str) -> Result<(), String> {
    if command.is_empty() || command.len() > MAX_CLI_COMMAND_BYTES || command.trim() != command {
        return Err(format!("rpc `{id}` has invalid cli_command `{command}`"));
    }
    if !command
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b' ' | b'-'))
    {
        return Err(format!(
            "rpc `{id}` cli_command `{command}` contains invalid characters"
        ));
    }
    Ok(())
}

fn is_valid_mcp_tool_chars(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= MAX_MCP_TOOL_BYTES
        && tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn validate_mcp_tool(tool: &str, id: &str) -> Result<(), String> {
    if !is_valid_mcp_tool_chars(tool) {
        return Err(format!("rpc `{id}` has invalid mcp_tool `{tool}`"));
    }
    Ok(())
}

fn is_valid_concrete_v1_path(path: &str) -> bool {
    if path.len() > MAX_RPC_PATH_BYTES {
        return false;
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return false;
    };
    if rest.is_empty() || rest.ends_with('/') {
        return false;
    }
    if path.contains('?')
        || path.contains('#')
        || path.contains('\\')
        || path.contains('%')
        || path.contains('{')
        || path.contains('}')
    {
        return false;
    }
    rest.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && !segment.contains("..")
            && segment.bytes().all(|b| b.is_ascii_graphic())
    })
}

fn is_param_segment(segment: &str) -> bool {
    segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2
}

fn template_matches(template: &str, concrete: &str) -> bool {
    let Some(t_rest) = template.strip_prefix("/v1/") else {
        return false;
    };
    let Some(c_rest) = concrete.strip_prefix("/v1/") else {
        return false;
    };
    let mut t_segs = t_rest.split('/');
    let mut c_segs = c_rest.split('/');
    loop {
        match (t_segs.next(), c_segs.next()) {
            (Some(t), Some(c)) => {
                if is_param_segment(t) {
                    if c.is_empty() {
                        return false;
                    }
                } else if t != c {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
#[path = "rpc_registry_tests.rs"]
mod tests;
