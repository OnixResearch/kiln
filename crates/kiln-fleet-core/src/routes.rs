//! Exhaustive compile-time Fleet `/v1/*` route catalog (`#![no_std]` + `alloc`).
//!
//! Every Fleet RPC endpoint is a variant of [`FleetRpcId`]. Adding a new route
//! without classifying its [`FleetRpcSpec`], [`IdParamKind`], and [`QueryKind`]
//! is a compile-time error rather than a runtime registry drift failure.

use crate::rpc_registry::{AccessTier, FleetRpcSpec, HttpMethod, WebProxyPolicy, lookup_rpc};
use crate::wire_types::{HexIdentity, MachineLabel, PaneHandle};

/// Maximum byte length of a finalizer / token / approval path identifier.
pub const MAX_FINALIZER_OR_TOKEN_ID_BYTES: usize = 128;

/// Validation rule for a `{id}` path segment on a Fleet RPC route.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IdParamKind {
    /// Exact 64-character lowercase hexadecimal BLAKE3 identity.
    HexIdentity,
    /// Bounded ASCII token/finalizer/approval identifier (`[A-Za-z0-9_-]{1,128}`).
    FinalizerOrTokenId,
    /// Route has no `{id}` path parameter.
    None,
}

impl IdParamKind {
    /// Validate a concrete `{id}` path segment against this parameter kind.
    #[must_use]
    pub fn validate(self, value: &str) -> bool {
        match self {
            Self::HexIdentity => HexIdentity::parse(value).is_ok(),
            Self::FinalizerOrTokenId => is_finalizer_or_token_id(value),
            Self::None => false,
        }
    }
}

/// Validate a finalizer, API token, or approval path identifier.
#[must_use]
pub fn is_finalizer_or_token_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FINALIZER_OR_TOKEN_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Typed path-segment validator selected for a `{param}` segment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ParamValidator {
    MachineLabel,
    PaneHandle,
    Id(IdParamKind),
}

impl ParamValidator {
    /// Resolve the validator for a template parameter name on `route`.
    #[must_use]
    pub const fn for_param(route: FleetRpcId, param_name: &str) -> Option<Self> {
        if bytes_eq(param_name.as_bytes(), b"name") {
            Some(Self::MachineLabel)
        } else if bytes_eq(param_name.as_bytes(), b"pane") {
            Some(Self::PaneHandle)
        } else if bytes_eq(param_name.as_bytes(), b"id") {
            Some(Self::Id(route.id_param_kind()))
        } else {
            None
        }
    }

    /// Validate a concrete path segment against this validator.
    #[must_use]
    pub fn validate(self, value: &str) -> bool {
        match self {
            Self::MachineLabel => MachineLabel::parse(value).is_ok(),
            Self::PaneHandle => PaneHandle::parse(value).is_ok(),
            Self::Id(kind) => kind.validate(value),
        }
    }
}

/// Exhaustive classification of query string grammar accepted by a Fleet route.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QueryKind {
    None,
    /// Optional `since`, `format`, `wait_ms`, `repo`.
    Watch,
    /// Optional `after`, `wait_ms`.
    Version,
    /// Optional `include`.
    ClaimsList,
    /// Optional `repo`, `owner`, `tenant`, `mine`.
    WorkList,
    /// Optional `lines`.
    AttemptPane,
    /// Optional `lines`, `format`, `source`, `connection`.
    WindowCapture,
    /// Optional `connection`.
    WindowsConnection,
    /// Optional `machine`, `connection`, `owner`.
    WindowsList,
    /// Optional `history`, `observe`, `connection`.
    WindowsStream,
    /// Optional `since`, `limit`, `seqs`, `member`.
    SwarmBoard,
    /// Optional `up_to_seq`.
    SwarmGraph,
    /// Optional `repository`, `include_archived`.
    CairnChanges,
    /// Optional `repository`, `change`, `archived`.
    CairnDetail,
}

impl QueryKind {
    /// Canonical list of accepted query parameter keys for this route grammar.
    #[must_use]
    pub const fn allowed_keys(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Watch => &["since", "format", "wait_ms", "repo"],
            Self::Version => &["after", "wait_ms"],
            Self::ClaimsList => &["include"],
            Self::WorkList => &["repo", "owner", "tenant", "mine"],
            Self::AttemptPane => &["lines"],
            Self::WindowCapture => &["lines", "format", "source", "connection"],
            Self::WindowsConnection => &["connection"],
            Self::WindowsList => &["machine", "connection", "owner"],
            Self::WindowsStream => &["history", "observe", "connection"],
            Self::SwarmBoard => &["since", "limit", "seqs", "member"],
            Self::SwarmGraph => &["up_to_seq"],
            Self::CairnChanges => &["repository", "include_archived"],
            Self::CairnDetail => &["repository", "change", "archived"],
        }
    }
}

/// Exhaustive compile-time identity for every registered Fleet `/v1/*` RPC.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum FleetRpcId {
    Health,
    Snapshot,
    Watch,
    MachinesList,
    MachinesDrift,
    MachinesSpec,
    MachinesStatus,
    MachinesCordon,
    MachinesUncordon,
    MachinesTaints,
    DisruptionBudgetsList,
    DisruptionBudgetsSet,
    FinalizersList,
    FinalizersConfirm,
    FinalizersForceClear,
    MachinesWindowsList,
    MachinesWindowsCapture,
    MachinesWindowsSend,
    MachinesWindowsKeys,
    MachinesWindowsInterrupt,
    RepositoriesList,
    MachinesDrain,
    Version,
    ClaimsList,
    ClaimsAcquire,
    ClaimsRenew,
    ClaimsRelease,
    ClaimsWiden,
    ClaimsNarrow,
    ClaimsRenewSession,
    WorkList,
    WorkAdmit,
    WorkPriority,
    WorkResetBudget,
    WorkPromoteFleet,
    WorkCancel,
    AttemptsList,
    AttemptsPane,
    AttemptsPrompt,
    AttemptsInterrupt,
    AttemptsHandoff,
    AttemptsCancel,
    DecisionsList,
    Metrics,
    DecisionsAnswer,
    DispatchStatus,
    DispatchPause,
    DispatchResume,
    PlacementCapabilities,
    PlacementSplitPlan,
    PlacementSplitSubmit,
    PlacementSplitStatus,
    PlacementMovePlan,
    PlacementMoveSubmit,
    PlacementMoveStatus,
    PlacementGuestMoveOverview,
    PlacementGuestMovePlan,
    PlacementGuestMoveSubmit,
    PlacementGuestMoveStatus,
    SwarmsList,
    SwarmsCreate,
    SwarmsGet,
    SwarmsMembers,
    SwarmsBoardRead,
    SwarmsBoardPost,
    SwarmsVerdicts,
    SwarmsWatchdog,
    SwarmsFailover,
    SwarmsGraph,
    ReconcilePlan,
    WorkloadIdentityToken,
    TokensList,
    TokensCreate,
    TokensRevoke,
    ApprovalsList,
    ApprovalsApprove,
    RemediatePlan,
    ConfigReload,
    RemediateApply,
    ComputeScalePlan,
    ComputeScaleApply,
    MergeTrainStatus,
    MergeTrainEnqueue,
    MergeTrainDequeue,
    MergeTrainPause,
    MergeTrainResume,
    MergeTrainReorder,
    MergeTrainFlush,
    ProjectsList,
    ProjectsEnroll,
    ProjectsRemove,
    ProjectsSyncCairns,
    CairnChanges,
    CairnDetail,
    CairnCreate,
    CairnArtifact,
    CairnValidate,
    CairnDepend,
    CairnPromote,
    CairnArchive,
    Whoami,
    WindowsList,
    MachinesWindowsControlGet,
    MachinesWindowsControlAcquire,
    MachinesWindowsControlRelease,
    MachinesWindowsStream,
    PresenceList,
    PresenceHeartbeat,
    FairnessStatus,
    SlurmStatus,
    SlurmSubmit,
    SlurmJobGet,
    SlurmJobCancel,
    SlurmCairnDagLaunch,
    HcConnectionsList,
    HcConnectionsRegister,
    HcConnectionsRemove,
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

impl FleetRpcId {
    /// Total number of registered Fleet `/v1/*` RPC routes.
    pub const COUNT: usize = 117;

    /// Canonical ordered list of every [`FleetRpcId`] variant.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Health,
        Self::Snapshot,
        Self::Watch,
        Self::MachinesList,
        Self::MachinesDrift,
        Self::MachinesSpec,
        Self::MachinesStatus,
        Self::MachinesCordon,
        Self::MachinesUncordon,
        Self::MachinesTaints,
        Self::DisruptionBudgetsList,
        Self::DisruptionBudgetsSet,
        Self::FinalizersList,
        Self::FinalizersConfirm,
        Self::FinalizersForceClear,
        Self::MachinesWindowsList,
        Self::MachinesWindowsCapture,
        Self::MachinesWindowsSend,
        Self::MachinesWindowsKeys,
        Self::MachinesWindowsInterrupt,
        Self::RepositoriesList,
        Self::MachinesDrain,
        Self::Version,
        Self::ClaimsList,
        Self::ClaimsAcquire,
        Self::ClaimsRenew,
        Self::ClaimsRelease,
        Self::ClaimsWiden,
        Self::ClaimsNarrow,
        Self::ClaimsRenewSession,
        Self::WorkList,
        Self::WorkAdmit,
        Self::WorkPriority,
        Self::WorkResetBudget,
        Self::WorkPromoteFleet,
        Self::WorkCancel,
        Self::AttemptsList,
        Self::AttemptsPane,
        Self::AttemptsPrompt,
        Self::AttemptsInterrupt,
        Self::AttemptsHandoff,
        Self::AttemptsCancel,
        Self::DecisionsList,
        Self::Metrics,
        Self::DecisionsAnswer,
        Self::DispatchStatus,
        Self::DispatchPause,
        Self::DispatchResume,
        Self::PlacementCapabilities,
        Self::PlacementSplitPlan,
        Self::PlacementSplitSubmit,
        Self::PlacementSplitStatus,
        Self::PlacementMovePlan,
        Self::PlacementMoveSubmit,
        Self::PlacementMoveStatus,
        Self::PlacementGuestMoveOverview,
        Self::PlacementGuestMovePlan,
        Self::PlacementGuestMoveSubmit,
        Self::PlacementGuestMoveStatus,
        Self::SwarmsList,
        Self::SwarmsCreate,
        Self::SwarmsGet,
        Self::SwarmsMembers,
        Self::SwarmsBoardRead,
        Self::SwarmsBoardPost,
        Self::SwarmsVerdicts,
        Self::SwarmsWatchdog,
        Self::SwarmsFailover,
        Self::SwarmsGraph,
        Self::ReconcilePlan,
        Self::WorkloadIdentityToken,
        Self::TokensList,
        Self::TokensCreate,
        Self::TokensRevoke,
        Self::ApprovalsList,
        Self::ApprovalsApprove,
        Self::RemediatePlan,
        Self::ConfigReload,
        Self::RemediateApply,
        Self::ComputeScalePlan,
        Self::ComputeScaleApply,
        Self::MergeTrainStatus,
        Self::MergeTrainEnqueue,
        Self::MergeTrainDequeue,
        Self::MergeTrainPause,
        Self::MergeTrainResume,
        Self::MergeTrainReorder,
        Self::MergeTrainFlush,
        Self::ProjectsList,
        Self::ProjectsEnroll,
        Self::ProjectsRemove,
        Self::ProjectsSyncCairns,
        Self::CairnChanges,
        Self::CairnDetail,
        Self::CairnCreate,
        Self::CairnArtifact,
        Self::CairnValidate,
        Self::CairnDepend,
        Self::CairnPromote,
        Self::CairnArchive,
        Self::Whoami,
        Self::WindowsList,
        Self::MachinesWindowsControlGet,
        Self::MachinesWindowsControlAcquire,
        Self::MachinesWindowsControlRelease,
        Self::MachinesWindowsStream,
        Self::PresenceList,
        Self::PresenceHeartbeat,
        Self::FairnessStatus,
        Self::SlurmStatus,
        Self::SlurmSubmit,
        Self::SlurmJobGet,
        Self::SlurmJobCancel,
        Self::SlurmCairnDagLaunch,
        Self::HcConnectionsList,
        Self::HcConnectionsRegister,
        Self::HcConnectionsRemove,
    ];

    /// Exhaustive declarative specification for this route.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub const fn spec(self) -> FleetRpcSpec {
        match self {
            Self::Health => rpc(
                "fleet.health",
                HttpMethod::Get,
                "/v1/health",
                AccessTier::PublicRead,
                None,
                Some("kiln_health"),
                WebProxyPolicy::ExactPath,
                "GET /v1/health",
            ),
            Self::Snapshot => rpc(
                "fleet.snapshot",
                HttpMethod::Get,
                "/v1/snapshot",
                AccessTier::PublicRead,
                Some("snapshot"),
                Some("kiln_snapshot"),
                WebProxyPolicy::ExactPath,
                "GET /v1/snapshot",
            ),
            Self::Watch => rpc(
                "fleet.watch",
                HttpMethod::Get,
                "/v1/watch",
                AccessTier::PublicRead,
                Some("events"),
                Some("kiln_watch"),
                WebProxyPolicy::ExactPath,
                "GET /v1/watch",
            ),
            Self::MachinesList => rpc(
                "fleet.machines.list",
                HttpMethod::Get,
                "/v1/machines",
                AccessTier::PublicRead,
                None,
                Some("kiln_machines"),
                WebProxyPolicy::ExactPath,
                "GET /v1/machines",
            ),
            Self::MachinesDrift => rpc(
                "fleet.machines.drift",
                HttpMethod::Get,
                "/v1/machines/drift",
                AccessTier::PublicRead,
                Some("drift"),
                Some("kiln_drift"),
                WebProxyPolicy::ExactPath,
                "GET /v1/machines/drift",
            ),
            Self::MachinesSpec => rpc(
                "fleet.machines.spec",
                HttpMethod::Post,
                "/v1/machines/{name}/spec",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_spec"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/spec",
            ),
            Self::MachinesStatus => rpc(
                "fleet.machines.status",
                HttpMethod::Post,
                "/v1/machines/{name}/status",
                AccessTier::PeerWrite,
                None,
                Some("kiln_machine_status"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/status",
            ),
            Self::MachinesCordon => rpc(
                "fleet.machines.cordon",
                HttpMethod::Post,
                "/v1/machines/{name}/cordon",
                AccessTier::OperatorWrite,
                Some("cordon"),
                Some("kiln_cordon"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/cordon",
            ),
            Self::MachinesUncordon => rpc(
                "fleet.machines.uncordon",
                HttpMethod::Post,
                "/v1/machines/{name}/uncordon",
                AccessTier::OperatorWrite,
                Some("uncordon"),
                Some("kiln_uncordon"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/uncordon",
            ),
            Self::MachinesTaints => rpc(
                "fleet.machines.taints",
                HttpMethod::Post,
                "/v1/machines/{name}/taints",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_taints"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/taints",
            ),
            Self::DisruptionBudgetsList => rpc(
                "fleet.disruption_budgets.list",
                HttpMethod::Get,
                "/v1/disruption-budgets",
                AccessTier::PublicRead,
                Some("budgets"),
                Some("kiln_disruption_budgets"),
                WebProxyPolicy::ExactPath,
                "GET /v1/disruption-budgets",
            ),
            Self::DisruptionBudgetsSet => rpc(
                "fleet.disruption_budgets.set",
                HttpMethod::Post,
                "/v1/disruption-budgets",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_disruption_budgets_set"),
                WebProxyPolicy::ExactPath,
                "POST /v1/disruption-budgets",
            ),
            Self::FinalizersList => rpc(
                "fleet.finalizers.list",
                HttpMethod::Get,
                "/v1/finalizers",
                AccessTier::PublicRead,
                Some("finalizers"),
                Some("kiln_finalizers"),
                WebProxyPolicy::ExactPath,
                "GET /v1/finalizers",
            ),
            Self::FinalizersConfirm => rpc(
                "fleet.finalizers.confirm",
                HttpMethod::Post,
                "/v1/finalizers/{id}/confirm",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_finalizer_confirm"),
                WebProxyPolicy::Parameterized,
                "POST /v1/finalizers/{id}/confirm",
            ),
            Self::FinalizersForceClear => rpc(
                "fleet.finalizers.force_clear",
                HttpMethod::Post,
                "/v1/finalizers/{id}/force-clear",
                AccessTier::OperatorWrite,
                Some("force-clear"),
                Some("kiln_finalizer_force_clear"),
                WebProxyPolicy::Parameterized,
                "POST /v1/finalizers/{id}/force-clear",
            ),
            Self::MachinesWindowsList => rpc(
                "fleet.machines.windows.list",
                HttpMethod::Get,
                "/v1/machines/{name}/windows",
                AccessTier::PublicRead,
                None,
                Some("kiln_machine_windows"),
                WebProxyPolicy::Parameterized,
                "GET /v1/machines/{name}/windows",
            ),
            Self::MachinesWindowsCapture => rpc(
                "fleet.machines.windows.capture",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/capture",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_capture"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/capture",
            ),
            Self::MachinesWindowsSend => rpc(
                "fleet.machines.windows.send",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/send",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_send"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/send",
            ),
            Self::MachinesWindowsKeys => rpc(
                "fleet.machines.windows.keys",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/keys",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_keys"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/keys",
            ),
            Self::MachinesWindowsInterrupt => rpc(
                "fleet.machines.windows.interrupt",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/interrupt",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_interrupt"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/interrupt",
            ),
            Self::RepositoriesList => rpc(
                "fleet.repositories.list",
                HttpMethod::Get,
                "/v1/repositories",
                AccessTier::PublicRead,
                None,
                Some("kiln_repositories"),
                WebProxyPolicy::ExactPath,
                "GET /v1/repositories",
            ),
            Self::MachinesDrain => rpc(
                "fleet.machines.drain",
                HttpMethod::Post,
                "/v1/machines/{name}/drain",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_drain"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/drain",
            ),
            Self::Version => rpc(
                "fleet.version",
                HttpMethod::Get,
                "/v1/version",
                AccessTier::PublicRead,
                None,
                Some("kiln_version"),
                WebProxyPolicy::ExactPath,
                "GET /v1/version",
            ),
            Self::ClaimsList => rpc(
                "fleet.claims.list",
                HttpMethod::Get,
                "/v1/claims",
                AccessTier::PublicRead,
                Some("claims"),
                Some("kiln_claims"),
                WebProxyPolicy::ExactPath,
                "GET /v1/claims",
            ),
            Self::ClaimsAcquire => rpc(
                "fleet.claims.acquire",
                HttpMethod::Post,
                "/v1/claims",
                AccessTier::PeerWrite,
                Some("claim"),
                Some("kiln_claim"),
                WebProxyPolicy::ExactPath,
                "POST /v1/claims",
            ),
            Self::ClaimsRenew => rpc(
                "fleet.claims.renew",
                HttpMethod::Post,
                "/v1/claims/{id}/renew",
                AccessTier::PeerWrite,
                Some("renew"),
                Some("kiln_renew"),
                WebProxyPolicy::Parameterized,
                "POST /v1/claims/{id}/renew",
            ),
            Self::ClaimsRelease => rpc(
                "fleet.claims.release",
                HttpMethod::Post,
                "/v1/claims/{id}/release",
                AccessTier::PeerWrite,
                Some("release"),
                Some("kiln_release"),
                WebProxyPolicy::Parameterized,
                "POST /v1/claims/{id}/release",
            ),
            Self::ClaimsWiden => rpc(
                "fleet.claims.widen",
                HttpMethod::Post,
                "/v1/claims/{id}/widen",
                AccessTier::PeerWrite,
                None,
                Some("kiln_claim_widen"),
                WebProxyPolicy::Denied,
                "POST /v1/claims/{id}/widen",
            ),
            Self::ClaimsNarrow => rpc(
                "fleet.claims.narrow",
                HttpMethod::Post,
                "/v1/claims/{id}/narrow",
                AccessTier::PeerWrite,
                None,
                Some("kiln_claim_narrow"),
                WebProxyPolicy::Denied,
                "POST /v1/claims/{id}/narrow",
            ),
            Self::ClaimsRenewSession => rpc(
                "fleet.claims.renew_session",
                HttpMethod::Post,
                "/v1/claims/renew-session",
                AccessTier::PeerWrite,
                Some("renew-session"),
                Some("kiln_renew_session"),
                WebProxyPolicy::ExactPath,
                "POST /v1/claims/renew-session",
            ),
            Self::WorkList => rpc(
                "fleet.work.list",
                HttpMethod::Get,
                "/v1/work",
                AccessTier::PublicRead,
                Some("work"),
                Some("kiln_work"),
                WebProxyPolicy::ExactPath,
                "GET /v1/work",
            ),
            Self::WorkAdmit => rpc(
                "fleet.work.admit",
                HttpMethod::Post,
                "/v1/work/admit",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_work_admit"),
                WebProxyPolicy::ExactPath,
                "POST /v1/work/admit",
            ),
            Self::WorkPriority => rpc(
                "fleet.work.priority",
                HttpMethod::Post,
                "/v1/work/{id}/priority",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_work_priority"),
                WebProxyPolicy::Parameterized,
                "POST /v1/work/{id}/priority",
            ),
            Self::WorkResetBudget => rpc(
                "fleet.work.reset_budget",
                HttpMethod::Post,
                "/v1/work/{id}/reset-budget",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_work_reset_budget"),
                WebProxyPolicy::Parameterized,
                "POST /v1/work/{id}/reset-budget",
            ),
            Self::WorkPromoteFleet => rpc(
                "fleet.work.promote_fleet",
                HttpMethod::Post,
                "/v1/work/{id}/promote-fleet",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_work_promote_fleet"),
                WebProxyPolicy::Parameterized,
                "POST /v1/work/{id}/promote-fleet",
            ),
            Self::WorkCancel => rpc(
                "fleet.work.cancel",
                HttpMethod::Post,
                "/v1/work/{id}/cancel",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_work_cancel"),
                WebProxyPolicy::Parameterized,
                "POST /v1/work/{id}/cancel",
            ),
            Self::AttemptsList => rpc(
                "fleet.attempts.list",
                HttpMethod::Get,
                "/v1/attempts",
                AccessTier::PublicRead,
                Some("attempts"),
                Some("kiln_attempts"),
                WebProxyPolicy::ExactPath,
                "GET /v1/attempts",
            ),
            Self::AttemptsPane => rpc(
                "fleet.attempts.pane",
                HttpMethod::Get,
                "/v1/attempts/{id}/pane",
                AccessTier::PublicRead,
                None,
                Some("kiln_attempt_pane"),
                WebProxyPolicy::Parameterized,
                "GET /v1/attempts/{id}/pane",
            ),
            Self::AttemptsPrompt => rpc(
                "fleet.attempts.prompt",
                HttpMethod::Post,
                "/v1/attempts/{id}/prompt",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_attempt_prompt"),
                WebProxyPolicy::Parameterized,
                "POST /v1/attempts/{id}/prompt",
            ),
            Self::AttemptsInterrupt => rpc(
                "fleet.attempts.interrupt",
                HttpMethod::Post,
                "/v1/attempts/{id}/interrupt",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_attempt_interrupt"),
                WebProxyPolicy::Parameterized,
                "POST /v1/attempts/{id}/interrupt",
            ),
            Self::AttemptsHandoff => rpc(
                "fleet.attempts.handoff",
                HttpMethod::Post,
                "/v1/attempts/{id}/handoff",
                AccessTier::PeerWrite,
                Some("handoff"),
                Some("kiln_handoff"),
                WebProxyPolicy::Denied,
                "POST /v1/attempts/{id}/handoff",
            ),
            Self::AttemptsCancel => rpc(
                "fleet.attempts.cancel",
                HttpMethod::Post,
                "/v1/attempts/{id}/cancel",
                AccessTier::OperatorWrite,
                Some("cancel"),
                Some("kiln_attempt_cancel"),
                WebProxyPolicy::Parameterized,
                "POST /v1/attempts/{id}/cancel",
            ),
            Self::DecisionsList => rpc(
                "fleet.decisions.list",
                HttpMethod::Get,
                "/v1/decisions",
                AccessTier::PublicRead,
                Some("decisions"),
                Some("kiln_decisions"),
                WebProxyPolicy::ExactPath,
                "GET /v1/decisions",
            ),
            Self::Metrics => rpc(
                "fleet.metrics",
                HttpMethod::Get,
                "/v1/metrics",
                AccessTier::PublicRead,
                None,
                Some("kiln_metrics"),
                WebProxyPolicy::ExactPath,
                "GET /v1/metrics",
            ),
            Self::DecisionsAnswer => rpc(
                "fleet.decisions.answer",
                HttpMethod::Post,
                "/v1/decisions/{id}/answer",
                AccessTier::OperatorWrite,
                Some("answer"),
                Some("kiln_decision_answer"),
                WebProxyPolicy::Parameterized,
                "POST /v1/decisions/{id}/answer",
            ),
            Self::DispatchStatus => rpc(
                "fleet.dispatch.status",
                HttpMethod::Get,
                "/v1/dispatch/status",
                AccessTier::PublicRead,
                None,
                Some("kiln_dispatch_status"),
                WebProxyPolicy::ExactPath,
                "GET /v1/dispatch/status",
            ),
            Self::DispatchPause => rpc(
                "fleet.dispatch.pause",
                HttpMethod::Post,
                "/v1/dispatch/pause",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_dispatch_pause"),
                WebProxyPolicy::ExactPath,
                "POST /v1/dispatch/pause",
            ),
            Self::DispatchResume => rpc(
                "fleet.dispatch.resume",
                HttpMethod::Post,
                "/v1/dispatch/resume",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_dispatch_resume"),
                WebProxyPolicy::ExactPath,
                "POST /v1/dispatch/resume",
            ),
            Self::PlacementCapabilities => rpc(
                "fleet.placement.capabilities",
                HttpMethod::Get,
                "/v1/placement/capabilities",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_capabilities"),
                WebProxyPolicy::ExactPath,
                "GET /v1/placement/capabilities",
            ),
            Self::PlacementSplitPlan => rpc(
                "fleet.placement.split.plan",
                HttpMethod::Post,
                "/v1/placement/split/plan",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_split_plan"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/split/plan",
            ),
            Self::PlacementSplitSubmit => rpc(
                "fleet.placement.split.submit",
                HttpMethod::Post,
                "/v1/placement/split",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_split_submit"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/split",
            ),
            Self::PlacementSplitStatus => rpc(
                "fleet.placement.split.status",
                HttpMethod::Get,
                "/v1/placement/split/{id}",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_split_status"),
                WebProxyPolicy::Parameterized,
                "GET /v1/placement/split/{id}",
            ),
            Self::PlacementMovePlan => rpc(
                "fleet.placement.move.plan",
                HttpMethod::Post,
                "/v1/placement/move/plan",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_move_plan"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/move/plan",
            ),
            Self::PlacementMoveSubmit => rpc(
                "fleet.placement.move.submit",
                HttpMethod::Post,
                "/v1/placement/move",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_move_submit"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/move",
            ),
            Self::PlacementMoveStatus => rpc(
                "fleet.placement.move.status",
                HttpMethod::Get,
                "/v1/placement/move/{id}",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_move_status"),
                WebProxyPolicy::Parameterized,
                "GET /v1/placement/move/{id}",
            ),
            Self::PlacementGuestMoveOverview => rpc(
                "fleet.placement.guest_move.overview",
                HttpMethod::Get,
                "/v1/placement/guest-move",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_guest_move_overview"),
                WebProxyPolicy::ExactPath,
                "GET /v1/placement/guest-move",
            ),
            Self::PlacementGuestMovePlan => rpc(
                "fleet.placement.guest_move.plan",
                HttpMethod::Post,
                "/v1/placement/guest-move/plan",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_guest_move_plan"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/guest-move/plan",
            ),
            Self::PlacementGuestMoveSubmit => rpc(
                "fleet.placement.guest_move.submit",
                HttpMethod::Post,
                "/v1/placement/guest-move",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_guest_move_submit"),
                WebProxyPolicy::ExactPath,
                "POST /v1/placement/guest-move",
            ),
            Self::PlacementGuestMoveStatus => rpc(
                "fleet.placement.guest_move.status",
                HttpMethod::Get,
                "/v1/placement/guest-move/{id}",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_placement_guest_move_status"),
                WebProxyPolicy::Parameterized,
                "GET /v1/placement/guest-move/{id}",
            ),
            Self::SwarmsList => rpc(
                "fleet.swarms.list",
                HttpMethod::Get,
                "/v1/swarms",
                AccessTier::PublicRead,
                Some("swarm list"),
                Some("kiln_swarms"),
                WebProxyPolicy::ExactPath,
                "GET /v1/swarms",
            ),
            Self::SwarmsCreate => rpc(
                "fleet.swarms.create",
                HttpMethod::Post,
                "/v1/swarms",
                AccessTier::OperatorWrite,
                Some("swarm create"),
                Some("kiln_swarm_create"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms",
            ),
            Self::SwarmsGet => rpc(
                "fleet.swarms.get",
                HttpMethod::Get,
                "/v1/swarms/{id}",
                AccessTier::PublicRead,
                Some("swarm status"),
                Some("kiln_swarm_status"),
                WebProxyPolicy::Parameterized,
                "GET /v1/swarms/{id}",
            ),
            Self::SwarmsMembers => rpc(
                "fleet.swarms.members",
                HttpMethod::Post,
                "/v1/swarms/{id}/members",
                AccessTier::PeerWrite,
                Some("swarm spawn"),
                Some("kiln_swarm_spawn"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms/{id}/members",
            ),
            Self::SwarmsBoardRead => rpc(
                "fleet.swarms.board.read",
                HttpMethod::Get,
                "/v1/swarms/{id}/board",
                AccessTier::PublicRead,
                Some("swarm read"),
                Some("kiln_swarm_read"),
                WebProxyPolicy::Parameterized,
                "GET /v1/swarms/{id}/board",
            ),
            Self::SwarmsBoardPost => rpc(
                "fleet.swarms.board.post",
                HttpMethod::Post,
                "/v1/swarms/{id}/board",
                AccessTier::PeerWrite,
                Some("swarm post"),
                Some("kiln_swarm_post"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms/{id}/board",
            ),
            Self::SwarmsVerdicts => rpc(
                "fleet.swarms.verdicts",
                HttpMethod::Post,
                "/v1/swarms/{id}/verdicts",
                AccessTier::PeerWrite,
                Some("swarm verdict"),
                Some("kiln_swarm_verdict"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms/{id}/verdicts",
            ),
            Self::SwarmsWatchdog => rpc(
                "fleet.swarms.watchdog",
                HttpMethod::Post,
                "/v1/swarms/{id}/watchdog",
                AccessTier::PeerWrite,
                Some("swarm watchdog"),
                Some("kiln_swarm_watchdog"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms/{id}/watchdog",
            ),
            Self::SwarmsFailover => rpc(
                "fleet.swarms.failover",
                HttpMethod::Post,
                "/v1/swarms/{id}/failover",
                AccessTier::OperatorWrite,
                Some("swarm failover"),
                Some("kiln_swarm_failover"),
                WebProxyPolicy::Denied,
                "POST /v1/swarms/{id}/failover",
            ),
            Self::SwarmsGraph => rpc(
                "fleet.swarms.graph",
                HttpMethod::Get,
                "/v1/swarms/{id}/graph",
                AccessTier::PublicRead,
                Some("swarm graph"),
                Some("kiln_swarm_graph"),
                WebProxyPolicy::Parameterized,
                "GET /v1/swarms/{id}/graph",
            ),
            Self::ReconcilePlan => rpc(
                "fleet.reconcile.plan",
                HttpMethod::Get,
                "/v1/reconcile/plan",
                AccessTier::PublicRead,
                Some("reconcile-plan"),
                Some("kiln_reconcile_plan"),
                WebProxyPolicy::ExactPath,
                "GET /v1/reconcile/plan",
            ),
            Self::WorkloadIdentityToken => rpc(
                "fleet.workload_identity.token",
                HttpMethod::Post,
                "/v1/workload-identity/token",
                AccessTier::PeerWrite,
                Some("id-token"),
                Some("kiln_id_token"),
                WebProxyPolicy::ExactPath,
                "POST /v1/workload-identity/token",
            ),
            Self::TokensList => rpc(
                "fleet.tokens.list",
                HttpMethod::Get,
                "/v1/tokens",
                AccessTier::PublicRead,
                Some("tokens"),
                Some("kiln_tokens"),
                WebProxyPolicy::ExactPath,
                "GET /v1/tokens",
            ),
            Self::TokensCreate => rpc(
                "fleet.tokens.create",
                HttpMethod::Post,
                "/v1/tokens",
                AccessTier::OperatorWrite,
                Some("token-create"),
                Some("kiln_token_create"),
                WebProxyPolicy::ExactPath,
                "POST /v1/tokens",
            ),
            Self::TokensRevoke => rpc(
                "fleet.tokens.revoke",
                HttpMethod::Post,
                "/v1/tokens/{id}/revoke",
                AccessTier::OperatorWrite,
                Some("token-revoke"),
                Some("kiln_token_revoke"),
                WebProxyPolicy::Parameterized,
                "POST /v1/tokens/{id}/revoke",
            ),
            Self::ApprovalsList => rpc(
                "fleet.approvals.list",
                HttpMethod::Get,
                "/v1/approvals",
                AccessTier::PublicRead,
                Some("approvals"),
                Some("kiln_approvals"),
                WebProxyPolicy::ExactPath,
                "GET /v1/approvals",
            ),
            Self::ApprovalsApprove => rpc(
                "fleet.approvals.approve",
                HttpMethod::Post,
                "/v1/approvals/{id}/approve",
                AccessTier::OperatorWrite,
                Some("approve"),
                Some("kiln_approve_pr"),
                WebProxyPolicy::Parameterized,
                "POST /v1/approvals/{id}/approve",
            ),
            Self::RemediatePlan => rpc(
                "fleet.remediate.plan",
                HttpMethod::Post,
                "/v1/remediate/plan",
                AccessTier::PublicRead,
                Some("remediate-plan"),
                Some("kiln_remediate_plan"),
                WebProxyPolicy::ExactPath,
                "POST /v1/remediate/plan",
            ),
            Self::ConfigReload => rpc(
                "fleet.config.reload",
                HttpMethod::Post,
                "/v1/config/reload",
                AccessTier::OperatorWrite,
                Some("config-reload"),
                Some("kiln_config_reload"),
                WebProxyPolicy::ExactPath,
                "POST /v1/config/reload",
            ),
            Self::RemediateApply => rpc(
                "fleet.remediate.apply",
                HttpMethod::Post,
                "/v1/remediate/apply",
                AccessTier::OperatorWrite,
                Some("remediate-apply"),
                Some("kiln_remediate_apply"),
                WebProxyPolicy::ExactPath,
                "POST /v1/remediate/apply",
            ),
            Self::ComputeScalePlan => rpc(
                "fleet.compute.scale_plan",
                HttpMethod::Post,
                "/v1/compute/scale/plan",
                AccessTier::PublicRead,
                Some("scale-plan"),
                Some("kiln_scale_plan"),
                WebProxyPolicy::ExactPath,
                "POST /v1/compute/scale/plan",
            ),
            Self::ComputeScaleApply => rpc(
                "fleet.compute.scale_apply",
                HttpMethod::Post,
                "/v1/compute/scale/apply",
                AccessTier::OperatorWrite,
                Some("scale-apply"),
                Some("kiln_scale_apply"),
                WebProxyPolicy::ExactPath,
                "POST /v1/compute/scale/apply",
            ),
            Self::MergeTrainStatus => rpc(
                "fleet.merge_train.status",
                HttpMethod::Get,
                "/v1/merge-train/status",
                AccessTier::PublicRead,
                None,
                Some("kiln_merge_train_status"),
                WebProxyPolicy::ExactPath,
                "GET /v1/merge-train/status",
            ),
            Self::MergeTrainEnqueue => rpc(
                "fleet.merge_train.enqueue",
                HttpMethod::Post,
                "/v1/merge-train/enqueue",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_enqueue"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/enqueue",
            ),
            Self::MergeTrainDequeue => rpc(
                "fleet.merge_train.dequeue",
                HttpMethod::Post,
                "/v1/merge-train/dequeue",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_dequeue"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/dequeue",
            ),
            Self::MergeTrainPause => rpc(
                "fleet.merge_train.pause",
                HttpMethod::Post,
                "/v1/merge-train/pause",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_pause"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/pause",
            ),
            Self::MergeTrainResume => rpc(
                "fleet.merge_train.resume",
                HttpMethod::Post,
                "/v1/merge-train/resume",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_resume"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/resume",
            ),
            Self::MergeTrainReorder => rpc(
                "fleet.merge_train.reorder",
                HttpMethod::Post,
                "/v1/merge-train/reorder",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_reorder"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/reorder",
            ),
            Self::MergeTrainFlush => rpc(
                "fleet.merge_train.flush",
                HttpMethod::Post,
                "/v1/merge-train/flush",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_merge_train_flush"),
                WebProxyPolicy::ExactPath,
                "POST /v1/merge-train/flush",
            ),
            Self::ProjectsList => rpc(
                "fleet.projects.list",
                HttpMethod::Get,
                "/v1/projects",
                AccessTier::PublicRead,
                None,
                Some("kiln_projects"),
                WebProxyPolicy::ExactPath,
                "GET /v1/projects",
            ),
            Self::ProjectsEnroll => rpc(
                "fleet.projects.enroll",
                HttpMethod::Post,
                "/v1/projects/enroll",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_project_enroll"),
                WebProxyPolicy::ExactPath,
                "POST /v1/projects/enroll",
            ),
            Self::ProjectsRemove => rpc(
                "fleet.projects.remove",
                HttpMethod::Post,
                "/v1/projects/remove",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_project_remove"),
                WebProxyPolicy::ExactPath,
                "POST /v1/projects/remove",
            ),
            Self::ProjectsSyncCairns => rpc(
                "fleet.projects.sync_cairns",
                HttpMethod::Post,
                "/v1/projects/sync-cairns",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_projects_sync_cairns"),
                WebProxyPolicy::ExactPath,
                "POST /v1/projects/sync-cairns",
            ),
            Self::CairnChanges => rpc(
                "fleet.cairn.changes",
                HttpMethod::Get,
                "/v1/cairn/changes",
                AccessTier::PublicRead,
                None,
                Some("kiln_cairn_changes"),
                WebProxyPolicy::ExactPath,
                "GET /v1/cairn/changes",
            ),
            Self::CairnDetail => rpc(
                "fleet.cairn.detail",
                HttpMethod::Get,
                "/v1/cairn/detail",
                AccessTier::PublicRead,
                None,
                Some("kiln_cairn_detail"),
                WebProxyPolicy::ExactPath,
                "GET /v1/cairn/detail",
            ),
            Self::CairnCreate => rpc(
                "fleet.cairn.create",
                HttpMethod::Post,
                "/v1/cairn/create",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_create"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/create",
            ),
            Self::CairnArtifact => rpc(
                "fleet.cairn.artifact",
                HttpMethod::Post,
                "/v1/cairn/artifact",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_artifact"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/artifact",
            ),
            Self::CairnValidate => rpc(
                "fleet.cairn.validate",
                HttpMethod::Post,
                "/v1/cairn/validate",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_validate"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/validate",
            ),
            Self::CairnDepend => rpc(
                "fleet.cairn.depend",
                HttpMethod::Post,
                "/v1/cairn/depend",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_depend"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/depend",
            ),
            Self::CairnPromote => rpc(
                "fleet.cairn.promote",
                HttpMethod::Post,
                "/v1/cairn/promote",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_promote"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/promote",
            ),
            Self::CairnArchive => rpc(
                "fleet.cairn.archive",
                HttpMethod::Post,
                "/v1/cairn/archive",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_cairn_archive"),
                WebProxyPolicy::ExactPath,
                "POST /v1/cairn/archive",
            ),
            Self::Whoami => rpc(
                "fleet.whoami",
                HttpMethod::Get,
                "/v1/whoami",
                AccessTier::PublicRead,
                None,
                Some("kiln_whoami"),
                WebProxyPolicy::ExactPath,
                "GET /v1/whoami",
            ),
            Self::WindowsList => rpc(
                "fleet.windows.list",
                HttpMethod::Get,
                "/v1/windows",
                AccessTier::PublicRead,
                None,
                Some("kiln_windows"),
                WebProxyPolicy::ExactPath,
                "GET /v1/windows",
            ),
            Self::MachinesWindowsControlGet => rpc(
                "fleet.machines.windows.control.get",
                HttpMethod::Get,
                "/v1/machines/{name}/windows/{pane}/control",
                AccessTier::PublicRead,
                None,
                Some("kiln_machine_window_control_get"),
                WebProxyPolicy::Parameterized,
                "GET /v1/machines/{name}/windows/{pane}/control",
            ),
            Self::MachinesWindowsControlAcquire => rpc(
                "fleet.machines.windows.control.acquire",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/control/acquire",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_control_acquire"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/control/acquire",
            ),
            Self::MachinesWindowsControlRelease => rpc(
                "fleet.machines.windows.control.release",
                HttpMethod::Post,
                "/v1/machines/{name}/windows/{pane}/control/release",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_machine_window_control_release"),
                WebProxyPolicy::Parameterized,
                "POST /v1/machines/{name}/windows/{pane}/control/release",
            ),
            Self::MachinesWindowsStream => rpc(
                "fleet.machines.windows.stream",
                HttpMethod::Get,
                "/v1/machines/{name}/windows/{pane}/stream",
                AccessTier::PublicRead,
                None,
                Some("kiln_machine_window_stream"),
                WebProxyPolicy::Parameterized,
                "GET /v1/machines/{name}/windows/{pane}/stream",
            ),
            Self::PresenceList => rpc(
                "fleet.presence.list",
                HttpMethod::Get,
                "/v1/presence",
                AccessTier::PublicRead,
                None,
                Some("kiln_presence"),
                WebProxyPolicy::ExactPath,
                "GET /v1/presence",
            ),
            Self::PresenceHeartbeat => rpc(
                "fleet.presence.heartbeat",
                HttpMethod::Post,
                "/v1/presence",
                AccessTier::PeerWrite,
                None,
                Some("kiln_presence_heartbeat"),
                WebProxyPolicy::ExactPath,
                "POST /v1/presence",
            ),
            Self::FairnessStatus => rpc(
                "fleet.fairness.status",
                HttpMethod::Get,
                "/v1/fairness",
                AccessTier::PublicRead,
                None,
                Some("kiln_fairness"),
                WebProxyPolicy::ExactPath,
                "GET /v1/fairness",
            ),
            Self::SlurmStatus => rpc(
                "fleet.slurm.status",
                HttpMethod::Get,
                "/v1/slurm/status",
                AccessTier::PublicRead,
                None,
                Some("kiln_slurm_status"),
                WebProxyPolicy::ExactPath,
                "GET /v1/slurm/status",
            ),
            Self::SlurmSubmit => rpc(
                "fleet.slurm.submit",
                HttpMethod::Post,
                "/v1/slurm/submit",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_slurm_submit"),
                WebProxyPolicy::ExactPath,
                "POST /v1/slurm/submit",
            ),
            Self::SlurmJobGet => rpc(
                "fleet.slurm.jobs.get",
                HttpMethod::Get,
                "/v1/slurm/jobs/{id}",
                AccessTier::PublicRead,
                None,
                Some("kiln_slurm_job_get"),
                WebProxyPolicy::Parameterized,
                "GET /v1/slurm/jobs/{id}",
            ),
            Self::SlurmJobCancel => rpc(
                "fleet.slurm.jobs.cancel",
                HttpMethod::Post,
                "/v1/slurm/jobs/{id}/cancel",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_slurm_job_cancel"),
                WebProxyPolicy::Parameterized,
                "POST /v1/slurm/jobs/{id}/cancel",
            ),
            Self::SlurmCairnDagLaunch => rpc(
                "fleet.slurm.cairn_dag_launch",
                HttpMethod::Post,
                "/v1/slurm/cairn-dag/launch",
                AccessTier::OperatorWrite,
                None,
                Some("kiln_slurm_cairn_dag_launch"),
                WebProxyPolicy::ExactPath,
                "POST /v1/slurm/cairn-dag/launch",
            ),
            Self::HcConnectionsList => rpc(
                "fleet.hc.connections.list",
                HttpMethod::Get,
                "/v1/hc/connections",
                AccessTier::PublicRead,
                None,
                Some("kiln_hc_connections"),
                WebProxyPolicy::ExactPath,
                "GET /v1/hc/connections",
            ),
            Self::HcConnectionsRegister => rpc(
                "fleet.hc.connections.register",
                HttpMethod::Post,
                "/v1/hc/connections/register",
                AccessTier::PeerWrite,
                None,
                Some("kiln_hc_connection_register"),
                WebProxyPolicy::ExactPath,
                "POST /v1/hc/connections/register",
            ),
            Self::HcConnectionsRemove => rpc(
                "fleet.hc.connections.remove",
                HttpMethod::Post,
                "/v1/hc/connections/remove",
                AccessTier::PeerWrite,
                None,
                Some("kiln_hc_connection_remove"),
                WebProxyPolicy::ExactPath,
                "POST /v1/hc/connections/remove",
            ),
        }
    }

    /// Canonical string slug for this route (e.g. `"fleet.work.priority"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.spec().id
    }

    /// Exhaustive classification of the `{id}` path parameter for this route.
    ///
    /// Adding any new [`FleetRpcId`] variant without classifying its `{id}`
    /// validator fails to compile.
    #[must_use]
    pub const fn id_param_kind(self) -> IdParamKind {
        match self {
            Self::FinalizersConfirm
            | Self::FinalizersForceClear
            | Self::TokensRevoke
            | Self::ApprovalsApprove
            | Self::SlurmJobGet
            | Self::SlurmJobCancel => IdParamKind::FinalizerOrTokenId,

            Self::ClaimsRenew
            | Self::ClaimsRelease
            | Self::ClaimsWiden
            | Self::ClaimsNarrow
            | Self::WorkPriority
            | Self::WorkResetBudget
            | Self::WorkPromoteFleet
            | Self::WorkCancel
            | Self::AttemptsPane
            | Self::AttemptsPrompt
            | Self::AttemptsInterrupt
            | Self::AttemptsHandoff
            | Self::AttemptsCancel
            | Self::DecisionsAnswer
            | Self::PlacementSplitStatus
            | Self::PlacementMoveStatus
            | Self::PlacementGuestMoveStatus
            | Self::SwarmsGet
            | Self::SwarmsMembers
            | Self::SwarmsBoardRead
            | Self::SwarmsBoardPost
            | Self::SwarmsVerdicts
            | Self::SwarmsWatchdog
            | Self::SwarmsFailover
            | Self::SwarmsGraph => IdParamKind::HexIdentity,

            Self::Health
            | Self::Snapshot
            | Self::Watch
            | Self::MachinesList
            | Self::MachinesDrift
            | Self::MachinesSpec
            | Self::MachinesStatus
            | Self::MachinesCordon
            | Self::MachinesUncordon
            | Self::MachinesTaints
            | Self::DisruptionBudgetsList
            | Self::DisruptionBudgetsSet
            | Self::FinalizersList
            | Self::MachinesWindowsList
            | Self::MachinesWindowsCapture
            | Self::MachinesWindowsSend
            | Self::MachinesWindowsKeys
            | Self::MachinesWindowsInterrupt
            | Self::RepositoriesList
            | Self::MachinesDrain
            | Self::Version
            | Self::ClaimsList
            | Self::ClaimsAcquire
            | Self::ClaimsRenewSession
            | Self::WorkList
            | Self::WorkAdmit
            | Self::AttemptsList
            | Self::DecisionsList
            | Self::Metrics
            | Self::DispatchStatus
            | Self::DispatchPause
            | Self::DispatchResume
            | Self::PlacementCapabilities
            | Self::PlacementSplitPlan
            | Self::PlacementSplitSubmit
            | Self::PlacementMovePlan
            | Self::PlacementMoveSubmit
            | Self::PlacementGuestMoveOverview
            | Self::PlacementGuestMovePlan
            | Self::PlacementGuestMoveSubmit
            | Self::SwarmsList
            | Self::SwarmsCreate
            | Self::ReconcilePlan
            | Self::WorkloadIdentityToken
            | Self::TokensList
            | Self::TokensCreate
            | Self::ApprovalsList
            | Self::RemediatePlan
            | Self::ConfigReload
            | Self::RemediateApply
            | Self::ComputeScalePlan
            | Self::ComputeScaleApply
            | Self::MergeTrainStatus
            | Self::MergeTrainEnqueue
            | Self::MergeTrainDequeue
            | Self::MergeTrainPause
            | Self::MergeTrainResume
            | Self::MergeTrainReorder
            | Self::MergeTrainFlush
            | Self::ProjectsList
            | Self::ProjectsEnroll
            | Self::ProjectsRemove
            | Self::ProjectsSyncCairns
            | Self::CairnChanges
            | Self::CairnDetail
            | Self::CairnCreate
            | Self::CairnArtifact
            | Self::CairnValidate
            | Self::CairnDepend
            | Self::CairnPromote
            | Self::CairnArchive
            | Self::Whoami
            | Self::WindowsList
            | Self::MachinesWindowsControlGet
            | Self::MachinesWindowsControlAcquire
            | Self::MachinesWindowsControlRelease
            | Self::MachinesWindowsStream
            | Self::PresenceList
            | Self::PresenceHeartbeat
            | Self::FairnessStatus
            | Self::SlurmStatus
            | Self::SlurmSubmit
            | Self::SlurmCairnDagLaunch
            | Self::HcConnectionsList
            | Self::HcConnectionsRegister
            | Self::HcConnectionsRemove => IdParamKind::None,
        }
    }

    /// Exhaustive classification of the query string grammar accepted by this route.
    ///
    /// Adding any new [`FleetRpcId`] variant without classifying its query
    /// grammar fails to compile.
    #[must_use]
    pub const fn query_kind(self) -> QueryKind {
        match self {
            Self::Watch => QueryKind::Watch,
            Self::Version => QueryKind::Version,
            Self::ClaimsList => QueryKind::ClaimsList,
            Self::WorkList => QueryKind::WorkList,
            Self::AttemptsPane => QueryKind::AttemptPane,
            Self::MachinesWindowsCapture => QueryKind::WindowCapture,
            Self::MachinesWindowsList
            | Self::MachinesWindowsSend
            | Self::MachinesWindowsKeys
            | Self::MachinesWindowsInterrupt => QueryKind::WindowsConnection,
            Self::WindowsList => QueryKind::WindowsList,
            Self::MachinesWindowsStream => QueryKind::WindowsStream,
            Self::SwarmsBoardRead => QueryKind::SwarmBoard,
            Self::SwarmsGraph => QueryKind::SwarmGraph,
            Self::CairnChanges => QueryKind::CairnChanges,
            Self::CairnDetail => QueryKind::CairnDetail,

            Self::Health
            | Self::Snapshot
            | Self::MachinesList
            | Self::MachinesDrift
            | Self::MachinesSpec
            | Self::MachinesStatus
            | Self::MachinesCordon
            | Self::MachinesUncordon
            | Self::MachinesTaints
            | Self::DisruptionBudgetsList
            | Self::DisruptionBudgetsSet
            | Self::FinalizersList
            | Self::FinalizersConfirm
            | Self::FinalizersForceClear
            | Self::RepositoriesList
            | Self::MachinesDrain
            | Self::ClaimsAcquire
            | Self::ClaimsRenew
            | Self::ClaimsRelease
            | Self::ClaimsWiden
            | Self::ClaimsNarrow
            | Self::ClaimsRenewSession
            | Self::WorkAdmit
            | Self::WorkPriority
            | Self::WorkResetBudget
            | Self::WorkPromoteFleet
            | Self::WorkCancel
            | Self::AttemptsList
            | Self::AttemptsPrompt
            | Self::AttemptsInterrupt
            | Self::AttemptsHandoff
            | Self::AttemptsCancel
            | Self::DecisionsList
            | Self::Metrics
            | Self::DecisionsAnswer
            | Self::DispatchStatus
            | Self::DispatchPause
            | Self::DispatchResume
            | Self::PlacementCapabilities
            | Self::PlacementSplitPlan
            | Self::PlacementSplitSubmit
            | Self::PlacementSplitStatus
            | Self::PlacementMovePlan
            | Self::PlacementMoveSubmit
            | Self::PlacementMoveStatus
            | Self::PlacementGuestMoveOverview
            | Self::PlacementGuestMovePlan
            | Self::PlacementGuestMoveSubmit
            | Self::PlacementGuestMoveStatus
            | Self::SwarmsList
            | Self::SwarmsCreate
            | Self::SwarmsGet
            | Self::SwarmsMembers
            | Self::SwarmsBoardPost
            | Self::SwarmsVerdicts
            | Self::SwarmsWatchdog
            | Self::SwarmsFailover
            | Self::ReconcilePlan
            | Self::WorkloadIdentityToken
            | Self::TokensList
            | Self::TokensCreate
            | Self::TokensRevoke
            | Self::ApprovalsList
            | Self::ApprovalsApprove
            | Self::RemediatePlan
            | Self::ConfigReload
            | Self::RemediateApply
            | Self::ComputeScalePlan
            | Self::ComputeScaleApply
            | Self::MergeTrainStatus
            | Self::MergeTrainEnqueue
            | Self::MergeTrainDequeue
            | Self::MergeTrainPause
            | Self::MergeTrainResume
            | Self::MergeTrainReorder
            | Self::MergeTrainFlush
            | Self::ProjectsList
            | Self::ProjectsEnroll
            | Self::ProjectsRemove
            | Self::ProjectsSyncCairns
            | Self::CairnCreate
            | Self::CairnArtifact
            | Self::CairnValidate
            | Self::CairnDepend
            | Self::CairnPromote
            | Self::CairnArchive
            | Self::Whoami
            | Self::MachinesWindowsControlGet
            | Self::MachinesWindowsControlAcquire
            | Self::MachinesWindowsControlRelease
            | Self::PresenceList
            | Self::PresenceHeartbeat
            | Self::FairnessStatus
            | Self::SlurmStatus
            | Self::SlurmSubmit
            | Self::SlurmJobGet
            | Self::SlurmJobCancel
            | Self::SlurmCairnDagLaunch
            | Self::HcConnectionsList
            | Self::HcConnectionsRegister
            | Self::HcConnectionsRemove => QueryKind::None,
        }
    }

    /// Resolve a string RPC identifier slug (such as `spec.id`) to its typed [`FleetRpcId`].
    #[must_use]
    pub fn from_spec_id(spec_id: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|route| route.spec().id == spec_id)
    }

    /// Resolve a concrete `(method, path)` against the registry and return its typed [`FleetRpcId`].
    #[must_use]
    pub fn lookup(method: HttpMethod, path: &str) -> Option<Self> {
        let spec = lookup_rpc(method, path)?;
        Self::from_spec_id(spec.id)
    }

    /// Validate all parameterized segments in `concrete_path` against this route's template.
    #[must_use]
    pub fn validate_path_params(self, concrete_path: &str) -> bool {
        let template_path = self.spec().path;
        let mut template_segs = template_path.split('/');
        let mut concrete_segs = concrete_path.split('/');
        loop {
            match (template_segs.next(), concrete_segs.next()) {
                (Some(template_seg), Some(concrete_seg)) => {
                    if let Some(param_name) = template_seg
                        .strip_prefix('{')
                        .and_then(|rest| rest.strip_suffix('}'))
                    {
                        let Some(validator) = ParamValidator::for_param(self, param_name) else {
                            return false;
                        };
                        if !validator.validate(concrete_seg) {
                            return false;
                        }
                    } else if template_seg != concrete_seg {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        }
    }
}

/// Canonical fixed-size array of all [`FleetRpcSpec`] entries, derived directly from [`FleetRpcId`].
pub const FLEET_RPC_SPECS: [FleetRpcSpec; FleetRpcId::COUNT] = [
    FleetRpcId::Health.spec(),
    FleetRpcId::Snapshot.spec(),
    FleetRpcId::Watch.spec(),
    FleetRpcId::MachinesList.spec(),
    FleetRpcId::MachinesDrift.spec(),
    FleetRpcId::MachinesSpec.spec(),
    FleetRpcId::MachinesStatus.spec(),
    FleetRpcId::MachinesCordon.spec(),
    FleetRpcId::MachinesUncordon.spec(),
    FleetRpcId::MachinesTaints.spec(),
    FleetRpcId::DisruptionBudgetsList.spec(),
    FleetRpcId::DisruptionBudgetsSet.spec(),
    FleetRpcId::FinalizersList.spec(),
    FleetRpcId::FinalizersConfirm.spec(),
    FleetRpcId::FinalizersForceClear.spec(),
    FleetRpcId::MachinesWindowsList.spec(),
    FleetRpcId::MachinesWindowsCapture.spec(),
    FleetRpcId::MachinesWindowsSend.spec(),
    FleetRpcId::MachinesWindowsKeys.spec(),
    FleetRpcId::MachinesWindowsInterrupt.spec(),
    FleetRpcId::RepositoriesList.spec(),
    FleetRpcId::MachinesDrain.spec(),
    FleetRpcId::Version.spec(),
    FleetRpcId::ClaimsList.spec(),
    FleetRpcId::ClaimsAcquire.spec(),
    FleetRpcId::ClaimsRenew.spec(),
    FleetRpcId::ClaimsRelease.spec(),
    FleetRpcId::ClaimsWiden.spec(),
    FleetRpcId::ClaimsNarrow.spec(),
    FleetRpcId::ClaimsRenewSession.spec(),
    FleetRpcId::WorkList.spec(),
    FleetRpcId::WorkAdmit.spec(),
    FleetRpcId::WorkPriority.spec(),
    FleetRpcId::WorkResetBudget.spec(),
    FleetRpcId::WorkPromoteFleet.spec(),
    FleetRpcId::WorkCancel.spec(),
    FleetRpcId::AttemptsList.spec(),
    FleetRpcId::AttemptsPane.spec(),
    FleetRpcId::AttemptsPrompt.spec(),
    FleetRpcId::AttemptsInterrupt.spec(),
    FleetRpcId::AttemptsHandoff.spec(),
    FleetRpcId::AttemptsCancel.spec(),
    FleetRpcId::DecisionsList.spec(),
    FleetRpcId::Metrics.spec(),
    FleetRpcId::DecisionsAnswer.spec(),
    FleetRpcId::DispatchStatus.spec(),
    FleetRpcId::DispatchPause.spec(),
    FleetRpcId::DispatchResume.spec(),
    FleetRpcId::PlacementCapabilities.spec(),
    FleetRpcId::PlacementSplitPlan.spec(),
    FleetRpcId::PlacementSplitSubmit.spec(),
    FleetRpcId::PlacementSplitStatus.spec(),
    FleetRpcId::PlacementMovePlan.spec(),
    FleetRpcId::PlacementMoveSubmit.spec(),
    FleetRpcId::PlacementMoveStatus.spec(),
    FleetRpcId::PlacementGuestMoveOverview.spec(),
    FleetRpcId::PlacementGuestMovePlan.spec(),
    FleetRpcId::PlacementGuestMoveSubmit.spec(),
    FleetRpcId::PlacementGuestMoveStatus.spec(),
    FleetRpcId::SwarmsList.spec(),
    FleetRpcId::SwarmsCreate.spec(),
    FleetRpcId::SwarmsGet.spec(),
    FleetRpcId::SwarmsMembers.spec(),
    FleetRpcId::SwarmsBoardRead.spec(),
    FleetRpcId::SwarmsBoardPost.spec(),
    FleetRpcId::SwarmsVerdicts.spec(),
    FleetRpcId::SwarmsWatchdog.spec(),
    FleetRpcId::SwarmsFailover.spec(),
    FleetRpcId::SwarmsGraph.spec(),
    FleetRpcId::ReconcilePlan.spec(),
    FleetRpcId::WorkloadIdentityToken.spec(),
    FleetRpcId::TokensList.spec(),
    FleetRpcId::TokensCreate.spec(),
    FleetRpcId::TokensRevoke.spec(),
    FleetRpcId::ApprovalsList.spec(),
    FleetRpcId::ApprovalsApprove.spec(),
    FleetRpcId::RemediatePlan.spec(),
    FleetRpcId::ConfigReload.spec(),
    FleetRpcId::RemediateApply.spec(),
    FleetRpcId::ComputeScalePlan.spec(),
    FleetRpcId::ComputeScaleApply.spec(),
    FleetRpcId::MergeTrainStatus.spec(),
    FleetRpcId::MergeTrainEnqueue.spec(),
    FleetRpcId::MergeTrainDequeue.spec(),
    FleetRpcId::MergeTrainPause.spec(),
    FleetRpcId::MergeTrainResume.spec(),
    FleetRpcId::MergeTrainReorder.spec(),
    FleetRpcId::MergeTrainFlush.spec(),
    FleetRpcId::ProjectsList.spec(),
    FleetRpcId::ProjectsEnroll.spec(),
    FleetRpcId::ProjectsRemove.spec(),
    FleetRpcId::ProjectsSyncCairns.spec(),
    FleetRpcId::CairnChanges.spec(),
    FleetRpcId::CairnDetail.spec(),
    FleetRpcId::CairnCreate.spec(),
    FleetRpcId::CairnArtifact.spec(),
    FleetRpcId::CairnValidate.spec(),
    FleetRpcId::CairnDepend.spec(),
    FleetRpcId::CairnPromote.spec(),
    FleetRpcId::CairnArchive.spec(),
    FleetRpcId::Whoami.spec(),
    FleetRpcId::WindowsList.spec(),
    FleetRpcId::MachinesWindowsControlGet.spec(),
    FleetRpcId::MachinesWindowsControlAcquire.spec(),
    FleetRpcId::MachinesWindowsControlRelease.spec(),
    FleetRpcId::MachinesWindowsStream.spec(),
    FleetRpcId::PresenceList.spec(),
    FleetRpcId::PresenceHeartbeat.spec(),
    FleetRpcId::FairnessStatus.spec(),
    FleetRpcId::SlurmStatus.spec(),
    FleetRpcId::SlurmSubmit.spec(),
    FleetRpcId::SlurmJobGet.spec(),
    FleetRpcId::SlurmJobCancel.spec(),
    FleetRpcId::SlurmCairnDagLaunch.spec(),
    FleetRpcId::HcConnectionsList.spec(),
    FleetRpcId::HcConnectionsRegister.spec(),
    FleetRpcId::HcConnectionsRemove.spec(),
];

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut ra = a;
    let mut rb = b;
    while let (Some((&ba, tail_a)), Some((&bb, tail_b))) = (ra.split_first(), rb.split_first()) {
        if ba != bb {
            return false;
        }
        ra = tail_a;
        rb = tail_b;
    }
    true
}

const fn contains_id_param(path: &[u8]) -> bool {
    let mut rest = path;
    while let Some((&b0, t0)) = rest.split_first() {
        if b0 == b'{'
            && let Some((&b1, t1)) = t0.split_first()
            && b1 == b'i'
            && let Some((&b2, t2)) = t1.split_first()
            && b2 == b'd'
            && let Some((&b3, _)) = t2.split_first()
            && b3 == b'}'
        {
            return true;
        }
        rest = t0;
    }
    false
}

const fn verify_const_invariants() -> bool {
    if FleetRpcId::ALL.len() != FleetRpcId::COUNT {
        return false;
    }
    if FLEET_RPC_SPECS.len() != FleetRpcId::COUNT {
        return false;
    }
    let mut routes: &[FleetRpcId] = &FleetRpcId::ALL;
    let mut specs: &[FleetRpcSpec] = &FLEET_RPC_SPECS;
    while let (Some((&route, next_routes)), Some((spec, next_specs))) =
        (routes.split_first(), specs.split_first())
    {
        let expected = route.spec();
        if !bytes_eq(expected.id.as_bytes(), spec.id.as_bytes()) {
            return false;
        }
        let has_id = contains_id_param(expected.path.as_bytes());
        let classified_id = !matches!(route.id_param_kind(), IdParamKind::None);
        if has_id != classified_id {
            return false;
        }
        routes = next_routes;
        specs = next_specs;
    }
    true
}

const _: () = assert!(verify_const_invariants());

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeSet;

    use super::*;
    use crate::rpc_registry::FLEET_RPC_REGISTRY;

    #[test]
    fn fleet_rpc_id_all_is_unique_and_matches_registry_one_to_one() {
        assert_eq!(FleetRpcId::ALL.len(), FleetRpcId::COUNT);
        assert_eq!(FLEET_RPC_REGISTRY.len(), FleetRpcId::COUNT);

        let mut seen = BTreeSet::new();
        for (&route, spec) in FleetRpcId::ALL.iter().zip(FLEET_RPC_REGISTRY.iter()) {
            assert!(
                seen.insert(route),
                "duplicate FleetRpcId variant: {route:?}"
            );
            assert_eq!(route.spec(), *spec);
            assert_eq!(FleetRpcId::from_spec_id(spec.id), Some(route));
        }
    }

    #[test]
    fn id_param_kind_matches_template_path_for_every_route() {
        for &route in &FleetRpcId::ALL {
            let spec = route.spec();
            let has_id = spec.path.contains("{id}");
            match route.id_param_kind() {
                IdParamKind::None => {
                    assert!(
                        !has_id,
                        "route `{}` has `{{id}}` in `{}` but IdParamKind::None",
                        spec.id, spec.path
                    );
                }
                IdParamKind::HexIdentity | IdParamKind::FinalizerOrTokenId => {
                    assert!(
                        has_id,
                        "route `{}` has no `{{id}}` in `{}` but non-None IdParamKind",
                        spec.id, spec.path
                    );
                }
            }
        }
    }

    #[test]
    fn validate_path_params_accepts_valid_and_rejects_invalid_segments() {
        let valid_hex = "0123456789abcdef".repeat(4);
        assert!(
            FleetRpcId::WorkPriority
                .validate_path_params(&alloc::format!("/v1/work/{valid_hex}/priority"))
        );
        assert!(!FleetRpcId::WorkPriority.validate_path_params("/v1/work/not-hex/priority"));

        assert!(FleetRpcId::TokensRevoke.validate_path_params("/v1/tokens/tok-1_abc/revoke"));
        assert!(!FleetRpcId::TokensRevoke.validate_path_params("/v1/tokens/bad!id/revoke"));

        assert!(
            FleetRpcId::MachinesWindowsSend
                .validate_path_params("/v1/machines/aspen3/windows/t2p/send")
        );
        assert!(
            FleetRpcId::MachinesWindowsSend
                .validate_path_params("/v1/machines/aspen3/windows/w1:p1/send")
        );
        assert!(
            !FleetRpcId::MachinesWindowsSend
                .validate_path_params("/v1/machines/ASPEN3/windows/t2p/send")
        );
        assert!(
            !FleetRpcId::MachinesWindowsSend
                .validate_path_params("/v1/machines/aspen3/windows/--help/send")
        );

        assert!(
            FleetRpcId::MachinesWindowsControlAcquire
                .validate_path_params("/v1/machines/aspen3/windows/t2p/control/acquire")
        );
        assert!(
            FleetRpcId::MachinesWindowsStream
                .validate_path_params("/v1/machines/aspen3/windows/w1:p1/stream")
        );
        assert!(
            !FleetRpcId::MachinesWindowsControlGet
                .validate_path_params("/v1/machines/ASPEN3/windows/t2p/control")
        );
    }

    #[test]
    fn multi_user_query_kinds_expose_expected_keys() {
        assert_eq!(FleetRpcId::Whoami.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::WindowsList.query_kind(), QueryKind::WindowsList);
        assert_eq!(
            QueryKind::WindowsList.allowed_keys(),
            &["machine", "connection", "owner"]
        );
        assert_eq!(
            FleetRpcId::MachinesWindowsStream.query_kind(),
            QueryKind::WindowsStream
        );
        assert_eq!(
            QueryKind::WindowsStream.allowed_keys(),
            &["history", "observe", "connection"]
        );
        assert_eq!(
            FleetRpcId::MachinesWindowsCapture.query_kind(),
            QueryKind::WindowCapture
        );
        assert_eq!(
            QueryKind::WindowCapture.allowed_keys(),
            &["lines", "format", "source", "connection"]
        );
        assert_eq!(QueryKind::WindowsConnection.allowed_keys(), &["connection"]);
        for route in [
            FleetRpcId::MachinesWindowsList,
            FleetRpcId::MachinesWindowsSend,
            FleetRpcId::MachinesWindowsKeys,
            FleetRpcId::MachinesWindowsInterrupt,
        ] {
            assert_eq!(route.query_kind(), QueryKind::WindowsConnection);
        }
        assert_eq!(FleetRpcId::WorkList.query_kind(), QueryKind::WorkList);
        assert_eq!(
            QueryKind::WorkList.allowed_keys(),
            &["repo", "owner", "tenant", "mine"]
        );
        assert_eq!(FleetRpcId::Watch.query_kind(), QueryKind::Watch);
        assert_eq!(
            QueryKind::Watch.allowed_keys(),
            &["since", "format", "wait_ms", "repo"]
        );
        assert_eq!(FleetRpcId::PresenceList.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::PresenceHeartbeat.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::FairnessStatus.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::ClaimsRenewSession.query_kind(), QueryKind::None);
        assert_eq!(
            FleetRpcId::ClaimsRenewSession.id_param_kind(),
            IdParamKind::None
        );
        assert!(FleetRpcId::ClaimsRenewSession.validate_path_params("/v1/claims/renew-session"));
        assert!(!FleetRpcId::ClaimsRenewSession.validate_path_params("/v1/claims/other"));
        assert_eq!(FleetRpcId::SlurmStatus.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::SlurmSubmit.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::SlurmJobGet.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::SlurmJobCancel.query_kind(), QueryKind::None);
        assert_eq!(FleetRpcId::SlurmStatus.id_param_kind(), IdParamKind::None);
        assert_eq!(FleetRpcId::SlurmSubmit.id_param_kind(), IdParamKind::None);
        assert_eq!(
            FleetRpcId::SlurmJobGet.id_param_kind(),
            IdParamKind::FinalizerOrTokenId
        );
        assert_eq!(
            FleetRpcId::SlurmJobCancel.id_param_kind(),
            IdParamKind::FinalizerOrTokenId
        );
        let valid_hex = "0123456789abcdef".repeat(4);
        assert!(
            FleetRpcId::SlurmJobGet
                .validate_path_params(&alloc::format!("/v1/slurm/jobs/{valid_hex}"))
        );
        assert!(FleetRpcId::SlurmJobGet.validate_path_params("/v1/slurm/jobs/job-42_ok"));
        assert!(!FleetRpcId::SlurmJobGet.validate_path_params("/v1/slurm/jobs/bad!id"));
        assert!(FleetRpcId::SlurmJobCancel.validate_path_params("/v1/slurm/jobs/job-42/cancel"));
        assert!(!FleetRpcId::SlurmJobCancel.validate_path_params("/v1/slurm/jobs/bad!id/cancel"));
        for (route, valid_path, bad_path) in [
            (
                FleetRpcId::HcConnectionsList,
                "/v1/hc/connections",
                "/v1/hc/connections/extra",
            ),
            (
                FleetRpcId::HcConnectionsRegister,
                "/v1/hc/connections/register",
                "/v1/hc/connections/other",
            ),
            (
                FleetRpcId::HcConnectionsRemove,
                "/v1/hc/connections/remove",
                "/v1/hc/connections/delete",
            ),
            (
                FleetRpcId::MergeTrainFlush,
                "/v1/merge-train/flush",
                "/v1/merge-train/flush/extra",
            ),
            (
                FleetRpcId::ProjectsSyncCairns,
                "/v1/projects/sync-cairns",
                "/v1/projects/sync-cairns/extra",
            ),
            (
                FleetRpcId::SlurmCairnDagLaunch,
                "/v1/slurm/cairn-dag/launch",
                "/v1/slurm/cairn-dag/launch/extra",
            ),
        ] {
            assert_eq!(route.query_kind(), QueryKind::None);
            assert_eq!(route.id_param_kind(), IdParamKind::None);
            assert!(route.validate_path_params(valid_path));
            assert!(!route.validate_path_params(bad_path));
        }
    }
}
