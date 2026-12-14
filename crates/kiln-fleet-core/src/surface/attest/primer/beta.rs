/// Returns `true` when `trimmed` targets a machine window pane-control endpoint.
#[must_use]
pub fn is_pane_control_path(trimmed: &str) -> bool {
    trimmed.starts_with("/v1/machines/")
        && (trimmed.ends_with("/send")
            || trimmed.ends_with("/keys")
            || trimmed.ends_with("/interrupt")
            || trimmed.ends_with("/control/acquire")
            || trimmed.ends_with("/control/release"))
}

/// Mirror of `kiln-fleet/src/api.rs::required_token_action` for parity across
/// coordinator and client surfaces.
#[must_use]
pub fn required_token_action(method: &str, path: &str) -> crate::tokens::ApiTokenAction {
    let trimmed = path.trim_end_matches('/');
    if method == "GET" {
        let is_pane_observe = trimmed == "/v1/windows"
            || (trimmed.starts_with("/v1/machines/") && trimmed.contains("/windows"));
        return if is_pane_observe {
            crate::tokens::ApiTokenAction::PaneObserve
        } else {
            crate::tokens::ApiTokenAction::ReadFleet
        };
    }
    if matches!(
        trimmed,
        "/v1/presence" | "/v1/remediate/plan" | "/v1/compute/scale/plan"
    ) {
        return crate::tokens::ApiTokenAction::ReadFleet;
    }
    if trimmed == "/v1/tokens" || trimmed.starts_with("/v1/tokens/") {
        return crate::tokens::ApiTokenAction::ManageTokens;
    }
    if trimmed.starts_with("/v1/approvals/") {
        return crate::tokens::ApiTokenAction::ApprovePr;
    }
    if matches!(
        trimmed,
        "/v1/claims" | "/v1/hc/connections/register" | "/v1/hc/connections/remove"
    ) || trimmed.starts_with("/v1/claims/")
    {
        return crate::tokens::ApiTokenAction::ManageClaims;
    }
    if matches!(trimmed, "/v1/work/admit" | "/v1/cairn/promote") || trimmed.starts_with("/v1/work/")
    {
        return crate::tokens::ApiTokenAction::WorkMutate;
    }
    if matches!(
        trimmed,
        "/v1/projects/enroll" | "/v1/projects/remove" | "/v1/projects/sync-cairns"
    ) {
        return crate::tokens::ApiTokenAction::ProjectManage;
    }
    if trimmed.starts_with("/v1/cairn/") {
        return crate::tokens::ApiTokenAction::CairnWrite;
    }
    if is_pane_control_path(trimmed) {
        return crate::tokens::ApiTokenAction::PaneControl;
    }
    if matches!(
        trimmed,
        "/v1/workload-identity/token" | "/v1/remediate/apply"
    ) {
        return crate::tokens::ApiTokenAction::ManageEffects;
    }
    if matches!(trimmed, "/v1/slurm/submit" | "/v1/slurm/cairn-dag/launch") {
        return crate::tokens::ApiTokenAction::TriggerBuild;
    }
    crate::tokens::ApiTokenAction::AdminControl
}

pub(super) const fn required_role_label(action: crate::tokens::ApiTokenAction) -> &'static str {
    match action {
        crate::tokens::ApiTokenAction::AdminControl
        | crate::tokens::ApiTokenAction::ManageTokens
        | crate::tokens::ApiTokenAction::ProjectManage => "admin",
        crate::tokens::ApiTokenAction::ManageEffects
        | crate::tokens::ApiTokenAction::ApprovePr
        | crate::tokens::ApiTokenAction::WorkMutate
        | crate::tokens::ApiTokenAction::PaneControl => "admin or repo_writer",
        crate::tokens::ApiTokenAction::ManageClaims
        | crate::tokens::ApiTokenAction::TriggerBuild
        | crate::tokens::ApiTokenAction::CairnWrite => "admin, repo_writer, or pr_author",
        crate::tokens::ApiTokenAction::ReadFleet | crate::tokens::ApiTokenAction::PaneObserve => {
            "any authenticated role"
        }
    }
}

/// Deterministic reason why a mutating UI/CLI/Web/Fleet action is blocked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActionBlock {
    NotConnected,
    OperatorRoleRequired,
    PeerOperatorRequired,
    InsufficientRole {
        required: &'static str,
    },
    RepositoryOutOfScope,
    NotResourceOwner,
    DispatchStateUnknown,
    InvalidMachineLabel,
    MachineDegradedCannotResume,
    DisruptionBudgetExceeded {
        budget: alloc::string::String,
        max_unavailable: usize,
    },
    ComputeProviderFailClosed {
        provider: crate::autoscaler::ComputeProviderKind,
    },
    FinalizerInvalidPhase,
    FinalizerKeyNotPending,
    FinalizerReasonInvalid,
    SlurmNotConfigured,
    SlurmDisabled,
    SlurmCapacityFull {
        active_jobs: usize,
        max_in_flight: usize,
    },
    SlurmJobAlreadyTerminal,
    SlurmPartitionNotAllowed,
    InvalidClaimIdentity,
    ClaimNotOpen,
    ClaimInvalidFence,
    ClaimExpired,
    ClaimHolderMismatch,
    TokenAlreadyRevoked,
    PrApprovalAlreadyDecided,
    WorkBudgetAlreadyMaxed {
        max: u32,
    },
    WorkRepositoryUnenrolled,
    WorkPriorityUnchanged,
    MergeTrainPaused,
    MergeTrainNotPaused,
    MergeTrainBatchInFlight,
    MergeTrainMissingBaseSha,
    MergeTrainEmpty,
    MergeTrainInvalidPrNumber,
    MergeTrainAlreadyAtTop,
    MergeTrainPrNotReviewed,
    MergeTrainDuplicatePr,
    MergeTrainQueueFull,
    MergeTrainTargetMismatch,
    MergeTrainActorRequired,
    MergeTrainPositionInvalid,
    MergeTrainPrNotInQueue,
    AttemptEnded,
    AttemptNotStarted,
    AttemptAfterHandoff,
    PaneControlHeldByOther {
        holder: alloc::string::String,
    },
    HcConnectionStaticOrReserved,
    HcConnectionLimitReached,
    NoEnrolledProjects,
    ProjectNotEnrolled,
    ProjectMissingCheckout,
    ProjectObservedMode,
    ProjectIsStatic,
    CairnArchived,
    CairnAlreadyExists,
    CairnGatesFailed,
    CairnTasksAlreadyCompleted,
    CairnSelfDependency,
    CairnDependencyMissing,
    CairnDependencyCycle,
    CairnDependencyLimit,
    CairnDag(crate::cairn_dag::CairnDagLaunchability),
    EndpointUnsupported,
    InvalidInput {
        field: &'static str,
        detail: alloc::string::String,
    },
}

impl ActionBlock {
    /// Compact uppercase badge label for cockpit UI headers, tables, and action bars.
    #[must_use]
    pub const fn badge_label(&self) -> &'static str {
        match self {
            Self::NotConnected => "DISCONNECTED",
            Self::OperatorRoleRequired => "READ ONLY",
            Self::PeerOperatorRequired => "OPERATOR PEER ONLY",
            Self::InsufficientRole { .. } => "FORBIDDEN",
            Self::RepositoryOutOfScope => "REPO OUT OF SCOPE",
            Self::NotResourceOwner => "NOT OWNER",
            Self::DispatchStateUnknown => "DISPATCH UNKNOWN",
            Self::InvalidMachineLabel => "INVALID MACHINE",
            Self::MachineDegradedCannotResume => "DEGRADED",
            Self::DisruptionBudgetExceeded { .. } => "BUDGET FULL",
            Self::ComputeProviderFailClosed { .. } => "FAIL CLOSED",
            Self::FinalizerInvalidPhase => "NOT TERMINATING",
            Self::FinalizerKeyNotPending => "NOT PENDING",
            Self::FinalizerReasonInvalid => "INVALID REASON",
            Self::SlurmNotConfigured => "SLURM OFF",
            Self::SlurmDisabled => "SLURM DISABLED",
            Self::SlurmCapacityFull { .. } => "SLURM FULL",
            Self::SlurmJobAlreadyTerminal => "TERMINAL JOB",
            Self::SlurmPartitionNotAllowed => "DENIED PARTITION",
            Self::InvalidClaimIdentity => "INVALID CLAIM",
            Self::ClaimNotOpen => "CLAIM CLOSED",
            Self::ClaimInvalidFence => "INVALID FENCE",
            Self::ClaimExpired => "EXPIRED",
            Self::ClaimHolderMismatch => "FOREIGN HOST",
            Self::TokenAlreadyRevoked => "REVOKED",
            Self::PrApprovalAlreadyDecided => "DECIDED",
            Self::WorkBudgetAlreadyMaxed { .. } => "BUDGET MAXED",
            Self::WorkRepositoryUnenrolled => "UNENROLLED",
            Self::WorkPriorityUnchanged => "NO CHANGE",
            Self::MergeTrainPaused => "TRAIN PAUSED",
            Self::MergeTrainNotPaused => "NOT PAUSED",
            Self::MergeTrainBatchInFlight => "BATCH IN FLIGHT",
            Self::MergeTrainMissingBaseSha => "NO BASE SHA",
            Self::MergeTrainEmpty => "QUEUE EMPTY",
            Self::MergeTrainInvalidPrNumber => "INVALID PR",
            Self::MergeTrainAlreadyAtTop => "AT TOP",
            Self::MergeTrainPrNotReviewed => "UNREVIEWED",
            Self::MergeTrainDuplicatePr => "DUPLICATE PR",
            Self::MergeTrainQueueFull => "QUEUE FULL",
            Self::MergeTrainTargetMismatch => "TARGET MISMATCH",
            Self::MergeTrainActorRequired => "ACTOR REQUIRED",
            Self::MergeTrainPositionInvalid => "INVALID POS",
            Self::MergeTrainPrNotInQueue => "NOT IN QUEUE",
            Self::AttemptEnded => "ENDED",
            Self::AttemptNotStarted => "NOT STARTED",
            Self::AttemptAfterHandoff => "HANDOFF RECEIVED",
            Self::PaneControlHeldByOther { .. } => "LOCKED",
            Self::HcConnectionStaticOrReserved => "RESERVED",
            Self::HcConnectionLimitReached => "LIMIT REACHED",
            Self::NoEnrolledProjects => "NO PROJECTS",
            Self::ProjectNotEnrolled => "NOT ENROLLED",
            Self::ProjectMissingCheckout => "NO CHECKOUT",
            Self::ProjectObservedMode => "OBSERVED ONLY",
            Self::ProjectIsStatic => "STATIC PROJECT",
            Self::CairnArchived => "ARCHIVED",
            Self::CairnAlreadyExists => "ALREADY EXISTS",
            Self::CairnGatesFailed => "GATES FAILED",
            Self::CairnTasksAlreadyCompleted => "ALL TASKS DONE",
            Self::CairnSelfDependency => "SELF DEP",
            Self::CairnDependencyMissing => "MISSING DEP",
            Self::CairnDependencyCycle => "CYCLE",
            Self::CairnDependencyLimit => "DEP LIMIT",
            Self::CairnDag(verdict) => verdict.badge_label(),
            Self::EndpointUnsupported => "UNSUPPORTED",
            Self::InvalidInput { .. } => "INVALID INPUT",
        }
    }
}
