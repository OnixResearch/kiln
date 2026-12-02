//! Sealed proof-carrying action witnesses (`no_std + alloc`).
//!
//! "Parse, don't validate" for every mutating cockpit, CLI, Web, GUI, and Fleet
//! action: every [`VerifiedAction<T>`] wraps a **private** payload and exposes
//! neither `Default` nor a public constructor. The only way to mint a witness is
//! through a `prove_*` function in this module, making impossible or doomed
//! mutating actions a compile-time error across all surfaces.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::autoscaler::ComputeProviderKind;
use crate::cairn_dag::{
    CairnDagLaunchability, CairnLaunchCandidate, cairn_change_tasks_complete,
    evaluate_cairn_dag_launchability,
};
use crate::finalizers::{FinalizerKey, MAX_FORCE_CLEAR_REASON_BYTES};
use crate::scheduling::{FleetDisruptionBudget, admit_disruption, can_resume};
use crate::tokens::{
    ApiTokenAction, MAX_APPROVAL_REASON_BYTES, TokenRole, repo_matches_scope, role_permits,
};
use crate::wire_types::{
    AttemptBudget, CairnChangeId, CallerWhoamiDto, HC_CONNECTION_ALL_ID, HexIdentity, MachineLabel,
    PaneHandle, RepoSlug, WorkPriority,
};

/// Allowlisted coding agent kinds for Cairn DAG Slurm launches.
pub const ALLOWED_CAIRN_AGENT_KINDS: [&str; 4] = ["omp", "claude", "codex", "agy"];
/// Default coding agent kind when omitted.
pub const DEFAULT_CAIRN_DAG_AGENT_KIND: &str = "omp";
/// Maximum dependencies permitted on one Cairn change.
pub const MAX_CAIRN_DEPS: usize = 64;
/// Maximum byte length for bounded single-line operator/UI text fields.
pub const MAX_ACTION_TEXT_BYTES: usize = 4_096;
/// Maximum byte length for Cairn artifact markdown content (256 KiB).
pub const MAX_CAIRN_ARTIFACT_BYTES: usize = 256 * 1_024;
/// Maximum byte length for a Slurm partition identifier.
pub const MAX_SLURM_PARTITION_BYTES: usize = 64;
/// Minimum Slurm memory request in MiB.
pub const MIN_SLURM_MEMORY_MB: u64 = 256;
/// Fallback ceiling on CPUs when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_CPUS_LIMIT: u32 = 256;
/// Fallback ceiling on memory in MiB when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_MEMORY_MB_LIMIT: u64 = 1_048_576;
/// Fallback ceiling on time limit in minutes when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_TIME_LIMIT_MINUTES: u32 = 10_080;
/// Maximum arguments in a direct Slurm submit command.
pub const MAX_SLURM_COMMAND_ARGS: usize = 64;
/// Maximum bytes per Slurm command argument.
pub const MAX_SLURM_ARG_BYTES: usize = 4_096;
/// Maximum byte length for a Slurm job label.
pub const MAX_SLURM_JOB_LABEL_BYTES: usize = 64;
/// Maximum work attempt budget ceiling (`kiln_impl_core::MAX_ATTEMPTS_BOUND`).
pub const MAX_WORK_ATTEMPTS_BOUND: u32 = kiln_impl_core::MAX_ATTEMPTS_BOUND as u32;
/// Maximum byte length for an `hc` connection identifier.
pub const MAX_HC_CONNECTION_ID_BYTES: usize = 64;
/// Maximum byte length for an `hc` host target.
pub const MAX_HC_HOST_BYTES: usize = 253;
/// Maximum byte length for a pane input payload.
pub const MAX_PANE_INPUT_BYTES: usize = 4_096;
/// Maximum byte length for an attempt prompt nudge.
pub const MAX_ATTEMPT_PROMPT_BYTES: usize = 8_192;

// ---------------------------------------------------------------------------
// Sealed proof-carrying witness container
// ---------------------------------------------------------------------------

/// Sealed proof-carrying witness for a validated mutating action.
///
/// The inner `payload` field is private and this type intentionally does not
/// implement `Default` or expose any public constructor. Callers may only
/// obtain a `VerifiedAction<T>` by passing all preconditions of a `prove_*`
/// constructor in [`crate::action_witnesses`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedAction<T> {
    payload: T,
}

impl<T> VerifiedAction<T> {
    #[inline]
    const fn new(payload: T) -> Self {
        Self { payload }
    }

    /// Borrow the verified payload.
    #[must_use]
    #[inline]
    pub const fn as_inner(&self) -> &T {
        &self.payload
    }

    /// Consume the witness and extract the verified payload.
    #[must_use]
    #[inline]
    pub fn into_inner(self) -> T {
        self.payload
    }
}

// ---------------------------------------------------------------------------
// Caller authorization context (1-to-1 mirror of kiln-fleet api.rs)
// ---------------------------------------------------------------------------

/// Effective caller identity and authorization capability snapshot.
///
/// Mirrors `kiln-fleet`'s `enforce_rpc_access_tier`, `required_token_action`,
/// `role_permits`, `repo_matches_scope`, and peer-operator (`is_admin &&
/// token_id.is_none()`) checks 1-to-1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallerAuthContext<'a> {
    pub connected: bool,
    pub role: TokenRole,
    pub is_peer_operator: bool,
    pub principal: &'a str,
    pub machine: &'a str,
    pub allowed_repos: &'a [String],
}

impl<'a> CallerAuthContext<'a> {
    /// Derive a [`CallerAuthContext`] from `GET /v1/whoami` and connection state.
    #[must_use]
    pub fn from_whoami(whoami: Option<&'a CallerWhoamiDto>, connected: bool) -> Self {
        match whoami {
            Some(dto) => Self {
                connected,
                role: dto.role,
                is_peer_operator: dto.is_admin && dto.token_id.is_none(),
                principal: dto.principal.as_str(),
                machine: dto.machine.as_str(),
                allowed_repos: dto.allowed_repos.as_slice(),
            },
            None => Self {
                connected: false,
                role: TokenRole::ReadOnly,
                is_peer_operator: false,
                principal: "",
                machine: "",
                allowed_repos: &[],
            },
        }
    }

    /// Construct a connected peer-operator context (mTLS/Tailscale operator with
    /// no API token restrictions).
    #[must_use]
    pub const fn peer_operator(principal: &'a str, machine: &'a str) -> Self {
        Self {
            connected: true,
            role: TokenRole::Admin,
            is_peer_operator: true,
            principal,
            machine,
            allowed_repos: &[],
        }
    }

    /// Construct a disconnected, unprivileged context.
    #[must_use]
    pub const fn disconnected() -> Self {
        Self {
            connected: false,
            role: TokenRole::ReadOnly,
            is_peer_operator: false,
            principal: "",
            machine: "",
            allowed_repos: &[],
        }
    }

    /// Returns `true` when the caller has a live connection to the fleet authority.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// Returns `true` when the caller holds [`TokenRole::Admin`].
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        matches!(self.role, TokenRole::Admin)
    }

    /// Returns `true` when the caller is a direct peer operator (`is_admin && token_id.is_none()`).
    #[must_use]
    pub const fn is_peer_operator(&self) -> bool {
        self.is_peer_operator
    }

    /// Returns `true` when the caller's role permits `action`.
    #[must_use]
    pub const fn permits_action(&self, action: ApiTokenAction) -> bool {
        role_permits(self.role, action)
    }

    /// Returns `true` when `repository` falls within this caller's `allowed_repos`.
    ///
    /// Admins and callers with an empty `allowed_repos` list are unrestricted;
    /// scoped non-admin tokens must match at least one pattern (`*`, `owner/*`,
    /// or exact case-insensitive repository slug).
    #[must_use]
    pub fn repo_in_scope(&self, repository: &str) -> bool {
        if self.is_admin() || self.allowed_repos.is_empty() {
            return true;
        }
        let trimmed = repository.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.allowed_repos.iter().any(|pattern| {
            let pat = pattern.trim();
            !pat.is_empty()
                && (pat == "*"
                    || pat.eq_ignore_ascii_case(trimmed)
                    || repo_matches_scope(trimmed, pat))
        })
    }

    /// Returns `true` when the caller is an Admin or owns the resource named by `owner`.
    #[must_use]
    pub fn owns_or_is_admin(&self, owner: &str) -> bool {
        if self.is_admin() {
            return true;
        }
        let trimmed = owner.trim();
        !trimmed.is_empty()
            && (trimmed.eq_ignore_ascii_case(self.principal)
                || trimmed.eq_ignore_ascii_case(self.machine))
    }

    /// Returns `true` when the caller is an Admin or matches `holder_host`.
    #[must_use]
    pub fn holder_host_or_operator(&self, holder_host: &str) -> bool {
        if self.is_admin() {
            return true;
        }
        let trimmed = holder_host.trim();
        !trimmed.is_empty() && trimmed.eq_ignore_ascii_case(self.machine)
    }

    /// Require a connected session and a peer-operator identity (`token_id.is_none()`).
    fn require_peer_operator(&self) -> Result<(), ActionBlock> {
        if !self.connected {
            return Err(ActionBlock::NotConnected);
        }
        if !self.is_peer_operator {
            return Err(ActionBlock::PeerOperatorRequired);
        }
        Ok(())
    }

    /// Require a connected session, role permission for `action`, and optional
    /// repository scope authorization.
    fn authorize_action(
        &self,
        action: ApiTokenAction,
        repo: Option<&str>,
    ) -> Result<(), ActionBlock> {
        if !self.connected {
            return Err(ActionBlock::NotConnected);
        }
        if !role_permits(self.role, action) {
            return Err(ActionBlock::InsufficientRole {
                required: required_role_label(action),
            });
        }
        if let Some(repository) = repo
            && !self.repo_in_scope(repository)
        {
            return Err(ActionBlock::RepositoryOutOfScope);
        }
        Ok(())
    }
}

/// Mirror of `kiln-fleet/src/api.rs::required_token_action` for parity across
/// coordinator and client surfaces.
#[must_use]
pub fn required_token_action(method: &str, path: &str) -> ApiTokenAction {
    let trimmed = path.trim_end_matches('/');
    if method == "GET" {
        if trimmed == "/v1/windows"
            || (trimmed.starts_with("/v1/machines/") && trimmed.contains("/windows"))
        {
            return ApiTokenAction::PaneObserve;
        }
        return ApiTokenAction::ReadFleet;
    }
    if trimmed == "/v1/presence" {
        ApiTokenAction::ReadFleet
    } else if trimmed == "/v1/tokens" || trimmed.starts_with("/v1/tokens/") {
        ApiTokenAction::ManageTokens
    } else if trimmed.starts_with("/v1/approvals/") {
        ApiTokenAction::ApprovePr
    } else if trimmed == "/v1/claims"
        || trimmed.starts_with("/v1/claims/")
        || trimmed == "/v1/hc/connections/register"
        || trimmed == "/v1/hc/connections/remove"
    {
        ApiTokenAction::ManageClaims
    } else if trimmed == "/v1/work/admit" || trimmed.starts_with("/v1/work/") {
        ApiTokenAction::WorkMutate
    } else if trimmed == "/v1/projects/enroll"
        || trimmed == "/v1/projects/remove"
        || trimmed == "/v1/projects/sync-cairns"
    {
        ApiTokenAction::ProjectManage
    } else if trimmed == "/v1/cairn/promote" {
        ApiTokenAction::WorkMutate
    } else if trimmed.starts_with("/v1/cairn/") {
        ApiTokenAction::CairnWrite
    } else if trimmed.starts_with("/v1/machines/")
        && (trimmed.ends_with("/send")
            || trimmed.ends_with("/keys")
            || trimmed.ends_with("/interrupt")
            || trimmed.ends_with("/control/acquire")
            || trimmed.ends_with("/control/release"))
    {
        ApiTokenAction::PaneControl
    } else if trimmed == "/v1/workload-identity/token" || trimmed == "/v1/remediate/apply" {
        ApiTokenAction::ManageEffects
    } else if trimmed == "/v1/slurm/submit" || trimmed == "/v1/slurm/cairn-dag/launch" {
        ApiTokenAction::TriggerBuild
    } else if trimmed == "/v1/remediate/plan" || trimmed == "/v1/compute/scale/plan" {
        ApiTokenAction::ReadFleet
    } else {
        ApiTokenAction::AdminControl
    }
}

const fn required_role_label(action: ApiTokenAction) -> &'static str {
    match action {
        ApiTokenAction::AdminControl
        | ApiTokenAction::ManageTokens
        | ApiTokenAction::ProjectManage => "admin",
        ApiTokenAction::ManageEffects
        | ApiTokenAction::ApprovePr
        | ApiTokenAction::WorkMutate
        | ApiTokenAction::PaneControl => "admin or repo_writer",
        ApiTokenAction::ManageClaims
        | ApiTokenAction::TriggerBuild
        | ApiTokenAction::CairnWrite => "admin, repo_writer, or pr_author",
        ApiTokenAction::ReadFleet | ApiTokenAction::PaneObserve => "any authenticated role",
    }
}

// ---------------------------------------------------------------------------
// Unified ActionBlock enum
// ---------------------------------------------------------------------------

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
        budget: String,
        max_unavailable: usize,
    },
    ComputeProviderFailClosed {
        provider: ComputeProviderKind,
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
        holder: String,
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
    CairnDag(CairnDagLaunchability),
    EndpointUnsupported,
    InvalidInput {
        field: &'static str,
        detail: String,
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

    /// Canonical HTTP status code corresponding to the coordinator rejection.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::NotConnected | Self::DispatchStateUnknown => 503,
            Self::SlurmNotConfigured | Self::SlurmDisabled => 501,
            Self::OperatorRoleRequired
            | Self::PeerOperatorRequired
            | Self::InsufficientRole { .. }
            | Self::RepositoryOutOfScope
            | Self::NotResourceOwner
            | Self::ClaimHolderMismatch => 403,
            Self::ProjectNotEnrolled | Self::MergeTrainPrNotInQueue | Self::CairnArchived => 404,
            Self::MergeTrainEmpty | Self::NoEnrolledProjects => 200,
            Self::MachineDegradedCannotResume
            | Self::DisruptionBudgetExceeded { .. }
            | Self::ComputeProviderFailClosed { .. }
            | Self::FinalizerInvalidPhase
            | Self::FinalizerKeyNotPending
            | Self::SlurmCapacityFull { .. }
            | Self::SlurmJobAlreadyTerminal
            | Self::ClaimNotOpen
            | Self::ClaimInvalidFence
            | Self::ClaimExpired
            | Self::TokenAlreadyRevoked
            | Self::PrApprovalAlreadyDecided
            | Self::WorkBudgetAlreadyMaxed { .. }
            | Self::MergeTrainPaused
            | Self::MergeTrainNotPaused
            | Self::MergeTrainBatchInFlight
            | Self::MergeTrainDuplicatePr
            | Self::MergeTrainQueueFull
            | Self::AttemptEnded
            | Self::AttemptNotStarted
            | Self::AttemptAfterHandoff
            | Self::PaneControlHeldByOther { .. }
            | Self::HcConnectionStaticOrReserved
            | Self::HcConnectionLimitReached
            | Self::ProjectIsStatic
            | Self::CairnAlreadyExists
            | Self::CairnTasksAlreadyCompleted
            | Self::CairnDependencyCycle => 409,
            Self::CairnDag(verdict) => match verdict {
                CairnDagLaunchability::RootNotFound => 404,
                CairnDagLaunchability::RootArchived
                | CairnDagLaunchability::AllTasksCompleted { .. }
                | CairnDagLaunchability::DependencyCycle => 409,
                CairnDagLaunchability::RepositoryEmpty
                | CairnDagLaunchability::NoActiveChanges
                | CairnDagLaunchability::Launchable { .. } => 400,
            },
            Self::InvalidMachineLabel
            | Self::FinalizerReasonInvalid
            | Self::SlurmPartitionNotAllowed
            | Self::InvalidClaimIdentity
            | Self::WorkRepositoryUnenrolled
            | Self::WorkPriorityUnchanged
            | Self::MergeTrainMissingBaseSha
            | Self::MergeTrainInvalidPrNumber
            | Self::MergeTrainAlreadyAtTop
            | Self::MergeTrainPrNotReviewed
            | Self::MergeTrainTargetMismatch
            | Self::MergeTrainActorRequired
            | Self::MergeTrainPositionInvalid
            | Self::ProjectMissingCheckout
            | Self::ProjectObservedMode
            | Self::CairnGatesFailed
            | Self::CairnSelfDependency
            | Self::CairnDependencyMissing
            | Self::CairnDependencyLimit
            | Self::EndpointUnsupported
            | Self::InvalidInput { .. } => 400,
        }
    }

    /// Stable machine-readable error code matching coordinator responses.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::NotConnected => "fleet_unavailable",
            Self::OperatorRoleRequired => "operator_required",
            Self::PeerOperatorRequired => "fleet_operator",
            Self::InsufficientRole { .. } | Self::RepositoryOutOfScope => "fleet_token",
            Self::NotResourceOwner => "fleet_hc_connection_forbidden",
            Self::DispatchStateUnknown => "fleet_dispatch_unknown",
            Self::InvalidMachineLabel => "fleet_machine_invalid",
            Self::MachineDegradedCannotResume => "fleet_machine_degraded",
            Self::DisruptionBudgetExceeded { .. } => "fleet_disruption_budget_exceeded",
            Self::ComputeProviderFailClosed { .. } => "compute_provisioner_unavailable",
            Self::FinalizerInvalidPhase => "fleet_finalizer_phase",
            Self::FinalizerKeyNotPending => "fleet_finalizer_not_pending",
            Self::FinalizerReasonInvalid => "fleet_finalizer_reason",
            Self::SlurmNotConfigured => "slurm_not_configured",
            Self::SlurmDisabled => "slurm_disabled",
            Self::SlurmCapacityFull { .. } => "slurm_max_in_flight",
            Self::SlurmJobAlreadyTerminal => "slurm_job_terminal",
            Self::SlurmPartitionNotAllowed => "slurm_partition_denied",
            Self::InvalidClaimIdentity => "fleet_identity",
            Self::ClaimNotOpen => "fleet_claim_not_open",
            Self::ClaimInvalidFence => "fleet_claim_fence",
            Self::ClaimExpired => "fleet_claim_stale",
            Self::ClaimHolderMismatch => "fleet_claim_machine",
            Self::TokenAlreadyRevoked => "fleet_token_revoked",
            Self::PrApprovalAlreadyDecided => "fleet_pr_approval_decided",
            Self::WorkBudgetAlreadyMaxed { .. } => "work_budget_maxed",
            Self::WorkRepositoryUnenrolled => "implementation_unenrolled",
            Self::WorkPriorityUnchanged => "work_priority_unchanged",
            Self::MergeTrainPaused => "merge_train_train_paused",
            Self::MergeTrainNotPaused => "merge_train_not_paused",
            Self::MergeTrainBatchInFlight => "merge_train_batch_already_in_flight",
            Self::MergeTrainMissingBaseSha
            | Self::MergeTrainInvalidPrNumber
            | Self::MergeTrainAlreadyAtTop => "merge_train_invalid_input",
            Self::MergeTrainEmpty => "merge_train_empty",
            Self::MergeTrainPrNotReviewed => "merge_train_not_reviewed",
            Self::MergeTrainDuplicatePr => "merge_train_duplicate_entry",
            Self::MergeTrainQueueFull => "merge_train_queue_full",
            Self::MergeTrainTargetMismatch => "merge_train_target_mismatch",
            Self::MergeTrainActorRequired => "merge_train_empty_actor",
            Self::MergeTrainPositionInvalid => "merge_train_position_out_of_range",
            Self::MergeTrainPrNotInQueue => "merge_train_pr_not_found",
            Self::AttemptEnded => "fleet_session_ended",
            Self::AttemptNotStarted => "fleet_session_not_started",
            Self::AttemptAfterHandoff => "fleet_session_state",
            Self::PaneControlHeldByOther { .. } => "pane_control_conflict",
            Self::HcConnectionStaticOrReserved => "fleet_hc_connection_reserved",
            Self::HcConnectionLimitReached => "fleet_hc_connection_limit",
            Self::NoEnrolledProjects => "no_enrolled_projects",
            Self::ProjectNotEnrolled => "project_not_enrolled",
            Self::ProjectMissingCheckout => "cairn_checkout_missing",
            Self::ProjectObservedMode => "cairn_project_observed",
            Self::ProjectIsStatic => "project_is_static",
            Self::CairnArchived => "cairn_change_unknown",
            Self::CairnAlreadyExists => "cairn_change_exists",
            Self::CairnGatesFailed => "cairn_gates_failed",
            Self::CairnTasksAlreadyCompleted => "cairn_tasks_already_completed",
            Self::CairnSelfDependency => "cairn_depend_self",
            Self::CairnDependencyMissing => "cairn_depend_missing",
            Self::CairnDependencyCycle => "cairn_depend_cycle",
            Self::CairnDependencyLimit => "cairn_depend_limit",
            Self::CairnDag(verdict) => match verdict {
                CairnDagLaunchability::RepositoryEmpty => "cairn_dag_repository_invalid",
                CairnDagLaunchability::NoActiveChanges => "cairn_dag_empty",
                CairnDagLaunchability::RootNotFound => "cairn_dag_root_not_found",
                CairnDagLaunchability::RootArchived => "cairn_dag_root_archived",
                CairnDagLaunchability::AllTasksCompleted { .. } => "cairn_dag_all_completed",
                CairnDagLaunchability::DependencyCycle => "cairn_dag_cycle",
                CairnDagLaunchability::Launchable { .. } => "cairn_dag_launchable",
            },
            Self::EndpointUnsupported => "endpoint_unsupported",
            Self::InvalidInput { .. } => "invalid_input",
        }
    }

    /// Human-readable diagnostic suitable for tooltips, notices, and HTTP error bodies.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::NotConnected => "Fleet coordinator is disconnected or unavailable.".to_string(),
            Self::OperatorRoleRequired => {
                "Operator role is required to perform mutations.".to_string()
            }
            Self::PeerOperatorRequired => {
                "Direct peer operator identity (non-token admin machine) is required.".to_string()
            }
            Self::InsufficientRole { required } => {
                format!("Caller role does not permit this action (requires {required}).")
            }
            Self::RepositoryOutOfScope => {
                "Caller token repository scope does not authorize this repository.".to_string()
            }
            Self::NotResourceOwner => {
                "Only the resource owner or an admin may modify this resource.".to_string()
            }
            Self::DispatchStateUnknown => {
                "Dispatch state is unknown or connecting; wait for live telemetry.".to_string()
            }
            Self::InvalidMachineLabel => {
                "Machine label must match `[a-z0-9][a-z0-9-]{0,62}` and cannot be `unknown`."
                    .to_string()
            }
            Self::MachineDegradedCannotResume => {
                "Degraded machine cannot be resumed until drift is resolved.".to_string()
            }
            Self::DisruptionBudgetExceeded {
                budget,
                max_unavailable,
            } => format!(
                "Disruption budget `{budget}` already at capacity (max_unavailable={max_unavailable})."
            ),
            Self::ComputeProviderFailClosed { provider } => format!(
                "Compute provider `{provider:?}` is fail-closed for live scale application."
            ),
            Self::FinalizerInvalidPhase => {
                "Finalizers may only be force-cleared in `terminating` or `finalizer_stuck` phase."
                    .to_string()
            }
            Self::FinalizerKeyNotPending => {
                "Selected finalizer key is not currently pending on this attempt.".to_string()
            }
            Self::FinalizerReasonInvalid => format!(
                "Force-clear reason must be non-empty single-line text within {MAX_FORCE_CLEAR_REASON_BYTES} bytes."
            ),
            Self::SlurmNotConfigured => {
                "Slurm cluster integration is not configured on the coordinator.".to_string()
            }
            Self::SlurmDisabled => "Slurm cluster integration is currently disabled.".to_string(),
            Self::SlurmCapacityFull {
                active_jobs,
                max_in_flight,
            } => format!("Slurm in-flight job capacity is full ({active_jobs}/{max_in_flight})."),
            Self::SlurmJobAlreadyTerminal => {
                "Slurm job is already in a terminal state and cannot be cancelled.".to_string()
            }
            Self::SlurmPartitionNotAllowed => {
                "Selected Slurm partition is not in the coordinator's allowed_partitions."
                    .to_string()
            }
            Self::InvalidClaimIdentity => {
                "Claim identity must be a 64-character lowercase hexadecimal BLAKE3 digest."
                    .to_string()
            }
            Self::ClaimNotOpen => "Claim is no longer open.".to_string(),
            Self::ClaimInvalidFence => "Claim fence must be greater than zero.".to_string(),
            Self::ClaimExpired => {
                "Claim lease has already expired and cannot be renewed.".to_string()
            }
            Self::ClaimHolderMismatch => {
                "Only the claim holder host or a fleet operator may renew or release this claim."
                    .to_string()
            }
            Self::TokenAlreadyRevoked => "API token has already been revoked.".to_string(),
            Self::PrApprovalAlreadyDecided => {
                "Pull request approval has already been decided.".to_string()
            }
            Self::WorkBudgetAlreadyMaxed { max } => {
                format!("Work attempt budget is already at the hard ceiling ({max}).")
            }
            Self::WorkRepositoryUnenrolled => {
                "Repository must be enrolled as dispatchable before admitting work.".to_string()
            }
            Self::WorkPriorityUnchanged => {
                "Requested priority equals the current work priority.".to_string()
            }
            Self::MergeTrainPaused => "Merge train is paused; resume before flushing.".to_string(),
            Self::MergeTrainNotPaused => "Merge train is not currently paused.".to_string(),
            Self::MergeTrainBatchInFlight => {
                "A merge train batch is already in flight.".to_string()
            }
            Self::MergeTrainMissingBaseSha => {
                "Merge train target base SHA is missing; cannot flush queued PRs.".to_string()
            }
            Self::MergeTrainEmpty => {
                "Merge train has no queued PRs or active bisect batch to flush.".to_string()
            }
            Self::MergeTrainInvalidPrNumber => {
                "Pull request number must be greater than zero.".to_string()
            }
            Self::MergeTrainAlreadyAtTop => {
                "Pull request is already at the top of the merge queue.".to_string()
            }
            Self::MergeTrainPrNotReviewed => {
                "Pull request must be reviewed before enqueuing onto the merge train.".to_string()
            }
            Self::MergeTrainDuplicatePr => {
                "Pull request is already present in the merge train.".to_string()
            }
            Self::MergeTrainQueueFull => "Merge train queue is at capacity.".to_string(),
            Self::MergeTrainTargetMismatch => {
                "Pull request repository or target branch does not match the merge train."
                    .to_string()
            }
            Self::MergeTrainActorRequired => {
                "A non-anonymous operator actor identity is required for merge train mutations."
                    .to_string()
            }
            Self::MergeTrainPositionInvalid => {
                "Target merge train position is out of range or unchanged.".to_string()
            }
            Self::MergeTrainPrNotInQueue => {
                "Pull request was not found in the merge train queue.".to_string()
            }
            Self::AttemptEnded => "Attempt has already ended.".to_string(),
            Self::AttemptNotStarted => "Attempt has no started agent session yet.".to_string(),
            Self::AttemptAfterHandoff => {
                "Attempt has already received a handoff and cannot accept prompts.".to_string()
            }
            Self::PaneControlHeldByOther { holder } => {
                format!("Pane floor control is currently held by `{holder}`.")
            }
            Self::HcConnectionStaticOrReserved => {
                "Reserved (`all`) and static hc connections cannot be registered or removed."
                    .to_string()
            }
            Self::HcConnectionLimitReached => {
                "Maximum number of dynamic hc connections has been reached.".to_string()
            }
            Self::NoEnrolledProjects => {
                "No enrolled projects are available to synchronize.".to_string()
            }
            Self::ProjectNotEnrolled => "Repository is not enrolled.".to_string(),
            Self::ProjectMissingCheckout => {
                "Enrolled project has no configured local checkout path.".to_string()
            }
            Self::ProjectObservedMode => {
                "Project is in observed mode; enroll as dispatchable to promote work.".to_string()
            }
            Self::ProjectIsStatic => {
                "Static projects configured on disk cannot be removed via the API.".to_string()
            }
            Self::CairnArchived => {
                "Archived Cairn changes are immutable and cannot be mutated or validated."
                    .to_string()
            }
            Self::CairnAlreadyExists => {
                "An active Cairn change with this ID already exists in the repository.".to_string()
            }
            Self::CairnGatesFailed => {
                "Cairn change has not passed required proposal/design/tasks validation gates."
                    .to_string()
            }
            Self::CairnTasksAlreadyCompleted => {
                "All tasks in this Cairn change are already complete — archive instead.".to_string()
            }
            Self::CairnSelfDependency => "A Cairn change cannot depend on itself.".to_string(),
            Self::CairnDependencyMissing => {
                "Dependency target does not exist in active Cairn changes.".to_string()
            }
            Self::CairnDependencyCycle => {
                "Adding this dependency would introduce a dependency cycle.".to_string()
            }
            Self::CairnDependencyLimit => {
                format!("Cairn change already has the maximum {MAX_CAIRN_DEPS} dependencies.")
            }
            Self::CairnDag(verdict) => verdict
                .block_reason()
                .unwrap_or("Cairn DAG is launchable.")
                .to_string(),
            Self::EndpointUnsupported => {
                "Connected endpoint does not support this action.".to_string()
            }
            Self::InvalidInput { field, detail } => format!("Invalid `{field}`: {detail}"),
        }
    }
}

impl fmt::Display for ActionBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}

// ---------------------------------------------------------------------------
// Shared validation helpers
// ---------------------------------------------------------------------------

fn validate_machine_label(raw: &str) -> Result<MachineLabel, ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("unknown") {
        return Err(ActionBlock::InvalidMachineLabel);
    }
    MachineLabel::parse(trimmed).map_err(|_| ActionBlock::InvalidMachineLabel)
}

fn validate_bounded_single_line(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<String, ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: "must not be empty".to_string(),
        });
    }
    if trimmed.len() > max_bytes {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: format!("must not exceed {max_bytes} bytes"),
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: "must not contain control characters".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

fn validate_bounded_multiline(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<String, ActionBlock> {
    if raw.trim().is_empty() {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: "must not be empty".to_string(),
        });
    }
    if raw.len() > max_bytes {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: format!("must not exceed {max_bytes} bytes"),
        });
    }
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(ActionBlock::InvalidInput {
            field,
            detail: "must not contain disallowed control characters".to_string(),
        });
    }
    Ok(raw.to_string())
}

fn validate_non_anonymous_actor(raw: &str) -> Result<String, ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.eq_ignore_ascii_case("anonymous")
        || trimmed.eq_ignore_ascii_case("unknown")
        || trimmed.chars().any(char::is_control)
    {
        return Err(ActionBlock::MergeTrainActorRequired);
    }
    Ok(trimmed.to_string())
}

/// Parse a canonical [`FinalizerKey`] from either its wire identifier
/// (`kiln.worktree/pruned`) or its snake_case enum tag (`worktree_pruned`).
#[must_use]
pub fn parse_finalizer_key(raw: &str) -> Option<FinalizerKey> {
    match raw.trim() {
        "kiln.worktree/pruned" | "worktree_pruned" => Some(FinalizerKey::WorktreePruned),
        "kiln.claim/released" | "claim_released" => Some(FinalizerKey::ClaimReleased),
        "kiln.herdr/pane-closed" | "herdr_pane_closed" => Some(FinalizerKey::HerdrPaneClosed),
        "kiln.guest/stopped" | "guest_stopped" => Some(FinalizerKey::GuestStopped),
        "kiln.artifact/flushed" | "artifact_flushed" => Some(FinalizerKey::ArtifactFlushed),
        _ => None,
    }
}

/// Returns `true` when a Slurm job state string is terminal and cannot be cancelled.
#[must_use]
pub fn slurm_job_state_is_terminal(state: &str) -> bool {
    let upper = state.trim().to_ascii_uppercase();
    let base = upper.split_whitespace().next().unwrap_or("");
    matches!(
        base,
        "COMPLETED"
            | "CD"
            | "FAILED"
            | "F"
            | "CANCELLED"
            | "CA"
            | "TIMEOUT"
            | "TO"
            | "NODE_FAIL"
            | "NF"
            | "OUT_OF_MEMORY"
            | "OOM"
            | "BOOT_FAIL"
            | "BF"
            | "DEADLINE"
            | "DL"
            | "PREEMPTED"
            | "PR"
    )
}

/// Returns `true` when `agent_kind` matches an allowlisted Cairn Slurm agent kind.
#[must_use]
pub fn normalize_cairn_agent_kind(raw: Option<&str>) -> Option<&'static str> {
    let candidate = raw.unwrap_or(DEFAULT_CAIRN_DAG_AGENT_KIND).trim();
    ALLOWED_CAIRN_AGENT_KINDS
        .into_iter()
        .find(|allowed| candidate.eq_ignore_ascii_case(allowed))
}

fn valid_partition_syntax(partition: &str) -> bool {
    !partition.is_empty()
        && partition.len() <= MAX_SLURM_PARTITION_BYTES
        && partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn validate_attempt_state_active(state: &str) -> Result<(), ActionBlock> {
    match state.trim().to_ascii_lowercase().as_str() {
        "succeeded" | "failed" | "cancelled" | "canceled" | "ended" | "terminal" | "expired"
        | "abandoned" => Err(ActionBlock::AttemptEnded),
        _ => Ok(()),
    }
}

fn pane_held_by_other(
    auth: &CallerAuthContext<'_>,
    holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
) -> Option<String> {
    let lease = holder?;
    let name = lease.holder.trim();
    if name.is_empty() || lease.expires_ms <= now_ms {
        return None;
    }
    if name.eq_ignore_ascii_case(auth.principal) || name.eq_ignore_ascii_case(auth.machine) {
        return None;
    }
    Some(name.to_string())
}

// ---------------------------------------------------------------------------
// Witness payloads, aliases, input specs, and prove_* constructors
// ---------------------------------------------------------------------------

// 1. Operator capability (Web cockpit gate)
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperatorCapabilityPayload {
    pub is_operator: bool,
    pub fleet_available: bool,
}
pub type VerifiedOperatorCapability = VerifiedAction<OperatorCapabilityPayload>;

/// Prove that the web session holds `Role::Operator` and a reachable fleet backend.
pub fn prove_operator_capability(
    is_operator: bool,
    fleet_available: bool,
) -> Result<VerifiedOperatorCapability, ActionBlock> {
    if !is_operator {
        return Err(ActionBlock::OperatorRoleRequired);
    }
    if !fleet_available {
        return Err(ActionBlock::NotConnected);
    }
    Ok(VerifiedAction::new(OperatorCapabilityPayload {
        is_operator,
        fleet_available,
    }))
}

// 2. Dispatch toggle
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatchTogglePayload {
    pub pause: bool,
}
pub type VerifiedDispatchToggle = VerifiedAction<DispatchTogglePayload>;

/// Prove that the caller may toggle global fleet dispatch pause/resume.
pub fn prove_dispatch_toggle(
    auth: &CallerAuthContext<'_>,
    dispatch_state: &str,
    pause: bool,
) -> Result<VerifiedDispatchToggle, ActionBlock> {
    auth.require_peer_operator()?;
    match dispatch_state.trim().to_ascii_lowercase().as_str() {
        "running" | "paused" => Ok(VerifiedAction::new(DispatchTogglePayload { pause })),
        _ => Err(ActionBlock::DispatchStateUnknown),
    }
}

// 3. Machine pause / resume / drain
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachinePausePayload {
    pub machine: MachineLabel,
}
pub type VerifiedMachinePause = VerifiedAction<MachinePausePayload>;

/// Prove that pausing `machine` is authorized, valid, and satisfies disruption budgets.
pub fn prove_machine_pause(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    budgets: &[FleetDisruptionBudget],
    unavailable_hosts: &BTreeSet<String>,
) -> Result<VerifiedMachinePause, ActionBlock> {
    auth.require_peer_operator()?;
    let label = validate_machine_label(machine)?;
    admit_disruption(budgets, unavailable_hosts, label.as_str()).map_err(|violation| {
        ActionBlock::DisruptionBudgetExceeded {
            budget: violation.budget,
            max_unavailable: violation.max_unavailable,
        }
    })?;
    Ok(VerifiedAction::new(MachinePausePayload { machine: label }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineResumePayload {
    pub machine: MachineLabel,
}
pub type VerifiedMachineResume = VerifiedAction<MachineResumePayload>;

/// Prove that resuming `machine` is authorized, valid, and not blocked by degraded drift.
pub fn prove_machine_resume(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    is_degraded: bool,
) -> Result<VerifiedMachineResume, ActionBlock> {
    auth.require_peer_operator()?;
    let label = validate_machine_label(machine)?;
    can_resume(is_degraded).map_err(|_| ActionBlock::MachineDegradedCannotResume)?;
    Ok(VerifiedAction::new(MachineResumePayload { machine: label }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineDrainPayload {
    pub machine: MachineLabel,
    pub draining: bool,
}
pub type VerifiedMachineDrain = VerifiedAction<MachineDrainPayload>;

/// Prove that draining or undraining `machine` is authorized with a valid machine label.
pub fn prove_machine_drain(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    draining: bool,
) -> Result<VerifiedMachineDrain, ActionBlock> {
    auth.require_peer_operator()?;
    let label = validate_machine_label(machine)?;
    Ok(VerifiedAction::new(MachineDrainPayload {
        machine: label,
        draining,
    }))
}

// 4. Live policy reload / compute scale apply / remediation apply
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LivePolicyReloadMode {
    Reconcile,
    Remediate,
    ReloadDisk,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LivePolicyReloadPayload {
    pub mode: LivePolicyReloadMode,
}
pub type VerifiedLivePolicyReload = VerifiedAction<LivePolicyReloadPayload>;

/// Prove that reloading/reconciling live policy is authorized (`AdminControl`).
pub fn prove_live_policy_reload(
    auth: &CallerAuthContext<'_>,
    mode: LivePolicyReloadMode,
) -> Result<VerifiedLivePolicyReload, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    Ok(VerifiedAction::new(LivePolicyReloadPayload { mode }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComputeScaleApplyPayload {
    pub pool_id: String,
    pub provider: ComputeProviderKind,
}
pub type VerifiedComputeScaleApply = VerifiedAction<ComputeScaleApplyPayload>;

/// Prove that applying compute autoscaling is authorized and backed by a live provisioner.
pub fn prove_compute_scale_apply(
    auth: &CallerAuthContext<'_>,
    pool_id: &str,
    provider: ComputeProviderKind,
    slurm_enabled: bool,
) -> Result<VerifiedComputeScaleApply, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let pool_id = validate_bounded_single_line(pool_id, "pool_id", 128)?;
    let provisionable = match provider {
        ComputeProviderKind::MicroVmPool => true,
        ComputeProviderKind::Slurm => slurm_enabled,
        ComputeProviderKind::CloudApi
        | ComputeProviderKind::BareMetalWake
        | ComputeProviderKind::DryRun => false,
    };
    if !provisionable {
        return Err(ActionBlock::ComputeProviderFailClosed { provider });
    }
    Ok(VerifiedAction::new(ComputeScaleApplyPayload {
        pool_id,
        provider,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemediationApplyPayload {
    pub target: String,
}
pub type VerifiedRemediationApply = VerifiedAction<RemediationApplyPayload>;

/// Prove that applying a remediation plan is authorized (`ManageEffects`).
pub fn prove_remediation_apply(
    auth: &CallerAuthContext<'_>,
    target: &str,
) -> Result<VerifiedRemediationApply, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageEffects, None)?;
    let target = validate_bounded_single_line(target, "target", 256)?;
    Ok(VerifiedAction::new(RemediationApplyPayload { target }))
}

// 5. Finalizer force-clear
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizerForceClearPayload {
    pub attempt_id: String,
    pub key: FinalizerKey,
    pub reason: String,
}
pub type VerifiedFinalizerForceClear = VerifiedAction<FinalizerForceClearPayload>;

/// Prove that force-clearing a pending attempt finalizer is legal.
///
/// Strictly requires `phase` in `terminating | finalizer_stuck` (rejects
/// `running`, `terminal`, and unknown phases), canonical `key` present in
/// `pending`, and a non-empty bounded single-line `reason`.
pub fn prove_finalizer_force_clear(
    auth: &CallerAuthContext<'_>,
    attempt_id: &str,
    phase: &str,
    pending: &[&str],
    key: &str,
    reason: &str,
) -> Result<VerifiedFinalizerForceClear, ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = validate_bounded_single_line(attempt_id, "attempt_id", 128)?;
    let phase_norm = phase.trim().to_ascii_lowercase();
    if !matches!(phase_norm.as_str(), "terminating" | "finalizer_stuck") {
        return Err(ActionBlock::FinalizerInvalidPhase);
    }
    let parsed_key = parse_finalizer_key(key).ok_or(ActionBlock::FinalizerKeyNotPending)?;
    let is_pending = pending
        .iter()
        .filter_map(|candidate| parse_finalizer_key(candidate))
        .any(|candidate| candidate == parsed_key);
    if !is_pending {
        return Err(ActionBlock::FinalizerKeyNotPending);
    }
    let trimmed_reason = reason.trim();
    if trimmed_reason.is_empty()
        || trimmed_reason.len() > MAX_FORCE_CLEAR_REASON_BYTES
        || trimmed_reason.chars().any(char::is_control)
    {
        return Err(ActionBlock::FinalizerReasonInvalid);
    }
    Ok(VerifiedAction::new(FinalizerForceClearPayload {
        attempt_id,
        key: parsed_key,
        reason: trimmed_reason.to_string(),
    }))
}

// 6. Slurm readiness, direct submit, and cancel
/// Snapshot of Slurm cluster readiness and hard resource caps.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlurmReadiness {
    pub configured: bool,
    pub enabled: bool,
    pub active_jobs: usize,
    pub max_in_flight: usize,
    pub default_partition: String,
    pub allowed_partitions: Vec<String>,
    pub max_cpus: u32,
    pub max_gpus: u32,
    pub max_memory_mb: u64,
    pub max_time_limit_minutes: u32,
}

impl SlurmReadiness {
    /// Returns `true` when `partition` is explicitly permitted by `allowed_partitions`.
    #[must_use]
    pub fn partition_allowed(&self, partition: &str) -> bool {
        if self.allowed_partitions.is_empty() {
            return valid_partition_syntax(partition);
        }
        self.allowed_partitions.iter().any(|p| p == partition)
    }

    /// Resolve an optional partition choice against `default_partition` and `allowed_partitions`.
    pub fn resolve_partition(&self, requested: Option<&str>) -> Result<String, ActionBlock> {
        let candidate = requested
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_partition.trim());
        if !valid_partition_syntax(candidate) || !self.partition_allowed(candidate) {
            return Err(ActionBlock::SlurmPartitionNotAllowed);
        }
        Ok(candidate.to_string())
    }

    fn require_live_capacity(&self) -> Result<(), ActionBlock> {
        if !self.configured {
            return Err(ActionBlock::SlurmNotConfigured);
        }
        if !self.enabled {
            return Err(ActionBlock::SlurmDisabled);
        }
        if self.max_in_flight > 0 && self.active_jobs >= self.max_in_flight {
            return Err(ActionBlock::SlurmCapacityFull {
                active_jobs: self.active_jobs,
                max_in_flight: self.max_in_flight,
            });
        }
        Ok(())
    }
}

/// Input parameters for proving a direct Slurm batch job submission.
#[derive(Clone, Copy, Debug)]
pub struct SlurmSubmitInput<'a> {
    pub partition: Option<&'a str>,
    pub cpus: u32,
    pub gpus: u32,
    pub memory_mb: u64,
    pub time_limit_minutes: u32,
    pub command: &'a [String],
    pub job_label: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmSubmitPayload {
    pub partition: String,
    pub cpus: u32,
    pub gpus: u32,
    pub memory_mb: u64,
    pub time_limit_minutes: u32,
    pub command: Vec<String>,
    pub job_label: Option<String>,
}
pub type VerifiedSlurmSubmit = VerifiedAction<SlurmSubmitPayload>;

/// Prove that a direct Slurm batch submission is authorized, within capacity,
/// and satisfies partition/resource/command bounds.
pub fn prove_slurm_submit(
    auth: &CallerAuthContext<'_>,
    slurm: Option<&SlurmReadiness>,
    input: &SlurmSubmitInput<'_>,
) -> Result<VerifiedSlurmSubmit, ActionBlock> {
    auth.authorize_action(ApiTokenAction::TriggerBuild, None)?;
    let readiness = slurm.ok_or(ActionBlock::SlurmNotConfigured)?;
    readiness.require_live_capacity()?;
    let partition = readiness.resolve_partition(input.partition)?;
    let max_cpus = if readiness.max_cpus > 0 {
        readiness.max_cpus
    } else {
        MAX_SLURM_CPUS_LIMIT
    };
    if input.cpus == 0 || input.cpus > max_cpus {
        return Err(ActionBlock::InvalidInput {
            field: "cpus",
            detail: format!("must lie within 1..={max_cpus}"),
        });
    }
    if readiness.max_gpus > 0 && input.gpus > readiness.max_gpus {
        return Err(ActionBlock::InvalidInput {
            field: "gpus",
            detail: format!("must lie within 0..={}", readiness.max_gpus),
        });
    }
    let max_mem = if readiness.max_memory_mb > 0 {
        readiness.max_memory_mb
    } else {
        MAX_SLURM_MEMORY_MB_LIMIT
    };
    if input.memory_mb < MIN_SLURM_MEMORY_MB || input.memory_mb > max_mem {
        return Err(ActionBlock::InvalidInput {
            field: "memory_mb",
            detail: format!("must lie within {MIN_SLURM_MEMORY_MB}..={max_mem}"),
        });
    }
    let max_time = if readiness.max_time_limit_minutes > 0 {
        readiness.max_time_limit_minutes
    } else {
        MAX_SLURM_TIME_LIMIT_MINUTES
    };
    if input.time_limit_minutes == 0 || input.time_limit_minutes > max_time {
        return Err(ActionBlock::InvalidInput {
            field: "time_limit_minutes",
            detail: format!("must lie within 1..={max_time}"),
        });
    }
    if input.command.is_empty() || input.command.len() > MAX_SLURM_COMMAND_ARGS {
        return Err(ActionBlock::InvalidInput {
            field: "command",
            detail: format!("must have 1..={MAX_SLURM_COMMAND_ARGS} arguments"),
        });
    }
    for arg in input.command {
        if arg.is_empty() || arg.len() > MAX_SLURM_ARG_BYTES || arg.chars().any(char::is_control) {
            return Err(ActionBlock::InvalidInput {
                field: "command",
                detail: "arguments must be non-empty, bounded, and free of control characters"
                    .to_string(),
            });
        }
    }
    let job_label = match input.job_label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(label) => {
            let valid = label.len() <= MAX_SLURM_JOB_LABEL_BYTES
                && label
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !valid {
                return Err(ActionBlock::InvalidInput {
                    field: "job_label",
                    detail: "must be ASCII alphanumeric/[._-] starting with alphanumeric"
                        .to_string(),
                });
            }
            Some(label.to_string())
        }
        None => None,
    };
    Ok(VerifiedAction::new(SlurmSubmitPayload {
        partition,
        cpus: input.cpus,
        gpus: input.gpus,
        memory_mb: input.memory_mb,
        time_limit_minutes: input.time_limit_minutes,
        command: input.command.to_vec(),
        job_label,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCancelPayload {
    pub job_id: String,
}
pub type VerifiedSlurmCancel = VerifiedAction<SlurmCancelPayload>;

/// Prove that cancelling a Slurm job is authorized (`AdminControl`), Slurm is
/// configured/enabled, and the job is non-terminal.
pub fn prove_slurm_cancel(
    auth: &CallerAuthContext<'_>,
    slurm: Option<&SlurmReadiness>,
    job_id: &str,
    state: &str,
) -> Result<VerifiedSlurmCancel, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let readiness = slurm.ok_or(ActionBlock::SlurmNotConfigured)?;
    if !readiness.configured {
        return Err(ActionBlock::SlurmNotConfigured);
    }
    if !readiness.enabled {
        return Err(ActionBlock::SlurmDisabled);
    }
    let job_id = validate_bounded_single_line(job_id, "job_id", 64)?;
    if !job_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(ActionBlock::InvalidInput {
            field: "job_id",
            detail: "must be ASCII alphanumeric/[-_.]".to_string(),
        });
    }
    if slurm_job_state_is_terminal(state) {
        return Err(ActionBlock::SlurmJobAlreadyTerminal);
    }
    Ok(VerifiedAction::new(SlurmCancelPayload { job_id }))
}

// 7. Claims, sessions, and API tokens
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimRenewPayload {
    pub identity: HexIdentity,
    pub fence: u64,
}
pub type VerifiedClaimRenew = VerifiedAction<ClaimRenewPayload>;

/// Prove that renewing an open, unexpired claim is authorized and well-formed.
pub fn prove_claim_renew(
    auth: &CallerAuthContext<'_>,
    identity: &str,
    fence: u64,
    is_open: bool,
    expires_ms: Option<u64>,
    now_ms: u64,
    holder_host: Option<&str>,
) -> Result<VerifiedClaimRenew, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageClaims, None)?;
    let identity =
        HexIdentity::parse(identity.trim()).map_err(|_| ActionBlock::InvalidClaimIdentity)?;
    if fence == 0 {
        return Err(ActionBlock::ClaimInvalidFence);
    }
    if !is_open {
        return Err(ActionBlock::ClaimNotOpen);
    }
    if let Some(exp) = expires_ms
        && exp <= now_ms
    {
        return Err(ActionBlock::ClaimExpired);
    }
    if let Some(host) = holder_host
        && !auth.holder_host_or_operator(host)
    {
        return Err(ActionBlock::ClaimHolderMismatch);
    }
    Ok(VerifiedAction::new(ClaimRenewPayload { identity, fence }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimReleasePayload {
    pub identity: HexIdentity,
    pub fence: u64,
}
pub type VerifiedClaimRelease = VerifiedAction<ClaimReleasePayload>;

/// Prove that releasing an open claim is authorized and well-formed.
pub fn prove_claim_release(
    auth: &CallerAuthContext<'_>,
    identity: &str,
    fence: u64,
    is_open: bool,
    holder_host: Option<&str>,
) -> Result<VerifiedClaimRelease, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageClaims, None)?;
    let identity =
        HexIdentity::parse(identity.trim()).map_err(|_| ActionBlock::InvalidClaimIdentity)?;
    if fence == 0 {
        return Err(ActionBlock::ClaimInvalidFence);
    }
    if !is_open {
        return Err(ActionBlock::ClaimNotOpen);
    }
    if let Some(host) = holder_host
        && !auth.holder_host_or_operator(host)
    {
        return Err(ActionBlock::ClaimHolderMismatch);
    }
    Ok(VerifiedAction::new(ClaimReleasePayload { identity, fence }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRenewPayload {
    pub session: String,
}
pub type VerifiedSessionRenew = VerifiedAction<SessionRenewPayload>;

/// Prove that renewing all claims for a session is authorized with a non-empty session identifier.
pub fn prove_session_renew(
    auth: &CallerAuthContext<'_>,
    session: &str,
) -> Result<VerifiedSessionRenew, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageClaims, None)?;
    let session = validate_bounded_single_line(session, "session", 128)?;
    Ok(VerifiedAction::new(SessionRenewPayload { session }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenRevokePayload {
    pub token_id: String,
}
pub type VerifiedTokenRevoke = VerifiedAction<TokenRevokePayload>;

/// Prove that revoking an API token is authorized (`ManageTokens` Admin-only)
/// and the token is not already revoked.
pub fn prove_token_revoke(
    auth: &CallerAuthContext<'_>,
    token_id: &str,
    is_revoked: bool,
) -> Result<VerifiedTokenRevoke, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageTokens, None)?;
    let token_id = validate_bounded_single_line(token_id, "token_id", 128)?;
    if is_revoked {
        return Err(ActionBlock::TokenAlreadyRevoked);
    }
    Ok(VerifiedAction::new(TokenRevokePayload { token_id }))
}

// 8. PR approvals and Work Ledger mutations
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrApprovalDecisionPayload {
    pub approval_id: String,
    pub candidate_id: String,
    pub approve: bool,
    pub reason: Option<String>,
}
pub type VerifiedPrApprovalDecision = VerifiedAction<PrApprovalDecisionPayload>;

/// Prove that deciding a pending PR contributor approval is authorized (`ApprovePr`).
pub fn prove_pr_approval_decision(
    auth: &CallerAuthContext<'_>,
    approval_id: &str,
    repository: Option<&str>,
    candidate_id: &str,
    is_pending: bool,
    approve: bool,
    reason: Option<&str>,
) -> Result<VerifiedPrApprovalDecision, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ApprovePr, repository)?;
    if !is_pending {
        return Err(ActionBlock::PrApprovalAlreadyDecided);
    }
    let approval_id = validate_bounded_single_line(approval_id, "approval_id", 128)?;
    let candidate_id = validate_bounded_single_line(candidate_id, "candidate_id", 128)?;
    let reason = match reason.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_bounded_single_line(
            raw,
            "reason",
            MAX_APPROVAL_REASON_BYTES,
        )?),
        None => None,
    };
    Ok(VerifiedAction::new(PrApprovalDecisionPayload {
        approval_id,
        candidate_id,
        approve,
        reason,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkAdmitPayload {
    pub repository: RepoSlug,
    pub title: String,
    pub priority: WorkPriority,
    pub budget_attempts: AttemptBudget,
}
pub type VerifiedWorkAdmit = VerifiedAction<WorkAdmitPayload>;

/// Prove that admitting a work item into `WorkLedger` is authorized and valid.
pub fn prove_work_admit(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    is_enrolled_dispatchable: bool,
    title: &str,
    priority: u16,
    budget_attempts: u32,
) -> Result<VerifiedWorkAdmit, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    if !is_enrolled_dispatchable {
        return Err(ActionBlock::WorkRepositoryUnenrolled);
    }
    let title = validate_bounded_single_line(title, "title", 256)?;
    let priority =
        WorkPriority::from_u16(priority).map_err(|detail| ActionBlock::InvalidInput {
            field: "priority",
            detail,
        })?;
    let budget_attempts =
        AttemptBudget::new(budget_attempts).map_err(|detail| ActionBlock::InvalidInput {
            field: "budget_attempts",
            detail,
        })?;
    Ok(VerifiedAction::new(WorkAdmitPayload {
        repository: repo,
        title,
        priority,
        budget_attempts,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkReprioritizePayload {
    pub work_id: HexIdentity,
    pub repository: RepoSlug,
    pub target_priority: WorkPriority,
}
pub type VerifiedWorkReprioritize = VerifiedAction<WorkReprioritizePayload>;

/// Prove that changing a work item's priority is authorized and actually changes priority.
pub fn prove_work_reprioritize(
    auth: &CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
    current_priority: u8,
    target_priority: u16,
) -> Result<VerifiedWorkReprioritize, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    let work_id =
        HexIdentity::parse(work_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "work_id",
            detail,
        })?;
    let target =
        WorkPriority::from_u16(target_priority).map_err(|detail| ActionBlock::InvalidInput {
            field: "priority",
            detail,
        })?;
    if target.get() == current_priority {
        return Err(ActionBlock::WorkPriorityUnchanged);
    }
    Ok(VerifiedAction::new(WorkReprioritizePayload {
        work_id,
        repository: repo,
        target_priority: target,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkBudgetResetPayload {
    pub work_id: HexIdentity,
    pub repository: RepoSlug,
}
pub type VerifiedWorkBudgetReset = VerifiedAction<WorkBudgetResetPayload>;

/// Prove that granting additional retry budget is authorized and below `MAX_ATTEMPTS_BOUND` (10).
pub fn prove_work_budget_reset(
    auth: &CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
    attempt_count: u32,
    budget_attempts: u32,
) -> Result<VerifiedWorkBudgetReset, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    let work_id =
        HexIdentity::parse(work_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "work_id",
            detail,
        })?;
    if attempt_count.max(budget_attempts) >= MAX_WORK_ATTEMPTS_BOUND {
        return Err(ActionBlock::WorkBudgetAlreadyMaxed {
            max: MAX_WORK_ATTEMPTS_BOUND,
        });
    }
    Ok(VerifiedAction::new(WorkBudgetResetPayload {
        work_id,
        repository: repo,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkPromoteFleetPayload {
    pub work_id: HexIdentity,
    pub repository: RepoSlug,
}
pub type VerifiedWorkPromoteFleet = VerifiedAction<WorkPromoteFleetPayload>;

/// Prove that promoting a work item to fleet dispatch is authorized and well-formed.
pub fn prove_work_promote_fleet(
    auth: &CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
) -> Result<VerifiedWorkPromoteFleet, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    let work_id =
        HexIdentity::parse(work_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "work_id",
            detail,
        })?;
    Ok(VerifiedAction::new(WorkPromoteFleetPayload {
        work_id,
        repository: repo,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkCancelPayload {
    pub work_id: HexIdentity,
    pub repository: RepoSlug,
}
pub type VerifiedWorkCancel = VerifiedAction<WorkCancelPayload>;

/// Prove that cancelling a work item is authorized and well-formed.
pub fn prove_work_cancel(
    auth: &CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
) -> Result<VerifiedWorkCancel, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    let work_id =
        HexIdentity::parse(work_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "work_id",
            detail,
        })?;
    Ok(VerifiedAction::new(WorkCancelPayload {
        work_id,
        repository: repo,
    }))
}

// 9. Merge Train mutations
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainPausePayload {
    pub actor: String,
}
pub type VerifiedMergeTrainPause = VerifiedAction<MergeTrainPausePayload>;

/// Prove that pausing the merge train is authorized (`AdminControl`) with a non-anonymous actor.
pub fn prove_merge_train_pause(
    auth: &CallerAuthContext<'_>,
    actor: &str,
    currently_paused: bool,
) -> Result<VerifiedMergeTrainPause, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if currently_paused {
        return Err(ActionBlock::MergeTrainPaused);
    }
    Ok(VerifiedAction::new(MergeTrainPausePayload { actor }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainResumePayload {
    pub actor: String,
}
pub type VerifiedMergeTrainResume = VerifiedAction<MergeTrainResumePayload>;

/// Prove that resuming a paused merge train is authorized (`AdminControl`) with a non-anonymous actor.
pub fn prove_merge_train_resume(
    auth: &CallerAuthContext<'_>,
    actor: &str,
    currently_paused: bool,
) -> Result<VerifiedMergeTrainResume, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if !currently_paused {
        return Err(ActionBlock::MergeTrainNotPaused);
    }
    Ok(VerifiedAction::new(MergeTrainResumePayload { actor }))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MergeTrainFlushPayload {
    pub queued_len: usize,
    pub has_bisect: bool,
}
pub type VerifiedMergeTrainFlush = VerifiedAction<MergeTrainFlushPayload>;

/// Prove that flushing the merge train will not be rejected as paused, in-flight,
/// missing `target_base_sha`, or empty.
pub fn prove_merge_train_flush(
    auth: &CallerAuthContext<'_>,
    paused: bool,
    has_active_batch: bool,
    has_bisect: bool,
    queued_len: usize,
    has_target_base_sha: bool,
) -> Result<VerifiedMergeTrainFlush, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    if paused {
        return Err(ActionBlock::MergeTrainPaused);
    }
    if has_active_batch {
        return Err(ActionBlock::MergeTrainBatchInFlight);
    }
    if !has_bisect {
        if queued_len == 0 {
            return Err(ActionBlock::MergeTrainEmpty);
        }
        if !has_target_base_sha {
            return Err(ActionBlock::MergeTrainMissingBaseSha);
        }
    }
    Ok(VerifiedAction::new(MergeTrainFlushPayload {
        queued_len,
        has_bisect,
    }))
}

/// Input parameters for proving a merge train PR enqueue.
#[derive(Clone, Copy, Debug)]
pub struct MergeTrainEnqueueInput<'a> {
    pub pr_number: u64,
    pub repository: &'a str,
    pub target_branch: &'a str,
    pub head_sha: &'a str,
    pub reviewed: bool,
    pub train_repository: Option<&'a str>,
    pub train_target_branch: Option<&'a str>,
    pub existing_pr_numbers: &'a [u64],
    pub active_entry_count: usize,
    pub max_train_entries: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainEnqueuePayload {
    pub actor: String,
    pub pr_number: u64,
    pub repository: RepoSlug,
    pub target_branch: String,
    pub head_sha: String,
}
pub type VerifiedMergeTrainEnqueue = VerifiedAction<MergeTrainEnqueuePayload>;

/// Prove that enqueuing a pull request onto the merge train is authorized and legal.
pub fn prove_merge_train_enqueue(
    auth: &CallerAuthContext<'_>,
    actor: &str,
    input: &MergeTrainEnqueueInput<'_>,
) -> Result<VerifiedMergeTrainEnqueue, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if input.pr_number == 0 {
        return Err(ActionBlock::MergeTrainInvalidPrNumber);
    }
    if !input.reviewed {
        return Err(ActionBlock::MergeTrainPrNotReviewed);
    }
    let repo =
        RepoSlug::parse(input.repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "repository",
            detail,
        })?;
    let target_branch = validate_bounded_single_line(input.target_branch, "target_branch", 256)?;
    let head_sha = validate_bounded_single_line(input.head_sha, "head_sha", 64)?;
    if let Some(train_repo) = input
        .train_repository
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !train_repo.eq_ignore_ascii_case(repo.as_str())
    {
        return Err(ActionBlock::MergeTrainTargetMismatch);
    }
    if let Some(train_branch) = input
        .train_target_branch
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && train_branch != target_branch
    {
        return Err(ActionBlock::MergeTrainTargetMismatch);
    }
    if input.existing_pr_numbers.contains(&input.pr_number) {
        return Err(ActionBlock::MergeTrainDuplicatePr);
    }
    if input.max_train_entries > 0 && input.active_entry_count >= input.max_train_entries {
        return Err(ActionBlock::MergeTrainQueueFull);
    }
    Ok(VerifiedAction::new(MergeTrainEnqueuePayload {
        actor,
        pr_number: input.pr_number,
        repository: repo,
        target_branch,
        head_sha,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainReorderPayload {
    pub actor: String,
    pub pr_number: u64,
    pub new_position: usize,
}
pub type VerifiedMergeTrainReorder = VerifiedAction<MergeTrainReorderPayload>;

/// Prove that reordering a queued pull request is authorized and in-bounds.
pub fn prove_merge_train_reorder(
    auth: &CallerAuthContext<'_>,
    actor: &str,
    pr_number: u64,
    current_position: Option<usize>,
    new_position: usize,
    queue_len: usize,
) -> Result<VerifiedMergeTrainReorder, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if pr_number == 0 {
        return Err(ActionBlock::MergeTrainInvalidPrNumber);
    }
    if queue_len == 0 {
        return Err(ActionBlock::MergeTrainEmpty);
    }
    let Some(curr) = current_position else {
        return Err(ActionBlock::MergeTrainPrNotInQueue);
    };
    if curr == 0 || curr > queue_len {
        return Err(ActionBlock::MergeTrainPrNotInQueue);
    }
    if new_position == 1 && curr == 1 {
        return Err(ActionBlock::MergeTrainAlreadyAtTop);
    }
    if queue_len <= 1 || new_position == 0 || new_position > queue_len || new_position == curr {
        return Err(ActionBlock::MergeTrainPositionInvalid);
    }
    Ok(VerifiedAction::new(MergeTrainReorderPayload {
        actor,
        pr_number,
        new_position,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainDequeuePayload {
    pub actor: String,
    pub pr_number: u64,
}
pub type VerifiedMergeTrainDequeue = VerifiedAction<MergeTrainDequeuePayload>;

/// Prove that dequeuing a pull request from the merge train is authorized (`AdminControl`).
pub fn prove_merge_train_dequeue(
    auth: &CallerAuthContext<'_>,
    actor: &str,
    pr_number: u64,
) -> Result<VerifiedMergeTrainDequeue, ActionBlock> {
    auth.authorize_action(ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if pr_number == 0 {
        return Err(ActionBlock::MergeTrainInvalidPrNumber);
    }
    Ok(VerifiedAction::new(MergeTrainDequeuePayload {
        actor,
        pr_number,
    }))
}

// 10. Attempts, pane floor control, and hc connections
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptPromptPayload {
    pub attempt_id: String,
    pub text: String,
}
pub type VerifiedAttemptPrompt = VerifiedAction<AttemptPromptPayload>;

/// Prove that sending an operator prompt to an active attempt is legal.
pub fn prove_attempt_prompt(
    auth: &CallerAuthContext<'_>,
    attempt_id: &str,
    state: &str,
    agent_name: &str,
    text: &str,
) -> Result<VerifiedAttemptPrompt, ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = validate_bounded_single_line(attempt_id, "attempt_id", 128)?;
    validate_attempt_state_active(state)?;
    if state.trim().eq_ignore_ascii_case("handoff_received") {
        return Err(ActionBlock::AttemptAfterHandoff);
    }
    if agent_name.trim().is_empty() {
        return Err(ActionBlock::AttemptNotStarted);
    }
    let text = validate_bounded_multiline(text, "text", MAX_ATTEMPT_PROMPT_BYTES)?;
    Ok(VerifiedAction::new(AttemptPromptPayload {
        attempt_id,
        text,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptInterruptPayload {
    pub attempt_id: String,
}
pub type VerifiedAttemptInterrupt = VerifiedAction<AttemptInterruptPayload>;

/// Prove that interrupting an active attempt is legal.
pub fn prove_attempt_interrupt(
    auth: &CallerAuthContext<'_>,
    attempt_id: &str,
    state: &str,
    agent_name: &str,
) -> Result<VerifiedAttemptInterrupt, ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = validate_bounded_single_line(attempt_id, "attempt_id", 128)?;
    validate_attempt_state_active(state)?;
    if agent_name.trim().is_empty() {
        return Err(ActionBlock::AttemptNotStarted);
    }
    Ok(VerifiedAction::new(AttemptInterruptPayload { attempt_id }))
}

/// Active pane floor-control lease observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneControlHolder<'a> {
    pub holder: &'a str,
    pub expires_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneControlAcquirePayload {
    pub machine: MachineLabel,
    pub pane_id: PaneHandle,
    pub force: bool,
}
pub type VerifiedPaneControlAcquire = VerifiedAction<PaneControlAcquirePayload>;

/// Prove that acquiring floor control on a pane is authorized and uncontested (unless admin-forced).
pub fn prove_pane_control_acquire(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    pane_id: &str,
    current_holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
    force: bool,
) -> Result<VerifiedPaneControlAcquire, ActionBlock> {
    auth.authorize_action(ApiTokenAction::PaneControl, None)?;
    let machine = validate_machine_label(machine)?;
    let pane_id =
        PaneHandle::parse(pane_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        })?;
    if let Some(holder) = pane_held_by_other(auth, current_holder, now_ms)
        && !(force && auth.is_admin())
    {
        return Err(ActionBlock::PaneControlHeldByOther { holder });
    }
    Ok(VerifiedAction::new(PaneControlAcquirePayload {
        machine,
        pane_id,
        force,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneControlReleasePayload {
    pub machine: MachineLabel,
    pub pane_id: PaneHandle,
}
pub type VerifiedPaneControlRelease = VerifiedAction<PaneControlReleasePayload>;

/// Prove that releasing floor control on a pane is authorized.
pub fn prove_pane_control_release(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    pane_id: &str,
    current_holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
) -> Result<VerifiedPaneControlRelease, ActionBlock> {
    auth.authorize_action(ApiTokenAction::PaneControl, None)?;
    let machine = validate_machine_label(machine)?;
    let pane_id =
        PaneHandle::parse(pane_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        })?;
    if let Some(holder) = pane_held_by_other(auth, current_holder, now_ms)
        && !auth.is_admin()
    {
        return Err(ActionBlock::PaneControlHeldByOther { holder });
    }
    Ok(VerifiedAction::new(PaneControlReleasePayload {
        machine,
        pane_id,
    }))
}

/// Kind of interactive terminal input delivered to a live pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneInputKind {
    SendText,
    SendKeys,
    Interrupt,
    Paste,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneWindowInputPayload {
    pub machine: MachineLabel,
    pub pane_id: PaneHandle,
    pub kind: PaneInputKind,
    pub text: Option<String>,
}
pub type VerifiedPaneWindowInput = VerifiedAction<PaneWindowInputPayload>;

/// Prove that sending input to a pane is authorized and not blocked by another
/// active principal's floor-control lease.
pub fn prove_pane_window_input(
    auth: &CallerAuthContext<'_>,
    machine: &str,
    pane_id: &str,
    current_holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
    kind: PaneInputKind,
    text: Option<&str>,
) -> Result<VerifiedPaneWindowInput, ActionBlock> {
    auth.authorize_action(ApiTokenAction::PaneControl, None)?;
    let machine = validate_machine_label(machine)?;
    let pane_id =
        PaneHandle::parse(pane_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        })?;
    if let Some(holder) = pane_held_by_other(auth, current_holder, now_ms) {
        return Err(ActionBlock::PaneControlHeldByOther { holder });
    }
    let validated_text = match kind {
        PaneInputKind::SendText | PaneInputKind::SendKeys | PaneInputKind::Paste => {
            let raw = text.ok_or_else(|| ActionBlock::InvalidInput {
                field: "text",
                detail: "input text must be provided".to_string(),
            })?;
            Some(validate_bounded_multiline(
                raw,
                "text",
                MAX_PANE_INPUT_BYTES,
            )?)
        }
        PaneInputKind::Interrupt => None,
    };
    Ok(VerifiedAction::new(PaneWindowInputPayload {
        machine,
        pane_id,
        kind,
        text: validated_text,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HcConnectionRegisterPayload {
    pub connection_id: String,
    pub host: String,
}
pub type VerifiedHcConnectionRegister = VerifiedAction<HcConnectionRegisterPayload>;

/// Prove that registering a dynamic `hc` connection profile is authorized and non-colliding.
pub fn prove_hc_connection_register(
    auth: &CallerAuthContext<'_>,
    connection_id: &str,
    host: &str,
    existing_static_ids: &[&str],
    at_limit: bool,
) -> Result<VerifiedHcConnectionRegister, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageClaims, None)?;
    if at_limit {
        return Err(ActionBlock::HcConnectionLimitReached);
    }
    let id =
        validate_bounded_single_line(connection_id, "connection_id", MAX_HC_CONNECTION_ID_BYTES)?;
    if id.eq_ignore_ascii_case(HC_CONNECTION_ALL_ID)
        || existing_static_ids
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&id))
    {
        return Err(ActionBlock::HcConnectionStaticOrReserved);
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ActionBlock::InvalidInput {
            field: "connection_id",
            detail: "must contain only ASCII alphanumeric or `._-`".to_string(),
        });
    }
    let host = validate_bounded_single_line(host, "host", MAX_HC_HOST_BYTES)?;
    Ok(VerifiedAction::new(HcConnectionRegisterPayload {
        connection_id: id,
        host,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HcConnectionRemovePayload {
    pub connection_id: String,
}
pub type VerifiedHcConnectionRemove = VerifiedAction<HcConnectionRemovePayload>;

/// Prove that removing a dynamic `hc` connection profile is authorized (owner or Admin).
pub fn prove_hc_connection_remove(
    auth: &CallerAuthContext<'_>,
    connection_id: &str,
    is_dynamic_user_connection: bool,
    owner: &str,
) -> Result<VerifiedHcConnectionRemove, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ManageClaims, None)?;
    let id =
        validate_bounded_single_line(connection_id, "connection_id", MAX_HC_CONNECTION_ID_BYTES)?;
    if id.eq_ignore_ascii_case(HC_CONNECTION_ALL_ID) || !is_dynamic_user_connection {
        return Err(ActionBlock::HcConnectionStaticOrReserved);
    }
    if !auth.owns_or_is_admin(owner) {
        return Err(ActionBlock::NotResourceOwner);
    }
    Ok(VerifiedAction::new(HcConnectionRemovePayload {
        connection_id: id,
    }))
}

// 11. Projects and Cairn lifecycle
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectEnrollPayload {
    pub repository: RepoSlug,
    pub project: String,
    pub checkout: Option<String>,
}
pub type VerifiedProjectEnroll = VerifiedAction<ProjectEnrollPayload>;

/// Prove that enrolling a project is authorized (`ProjectManage` Admin-only) and well-formed.
pub fn prove_project_enroll(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    project: &str,
    checkout: Option<&str>,
) -> Result<VerifiedProjectEnroll, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ProjectManage, None)?;
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    let project = validate_bounded_single_line(project, "project", 128)?;
    let checkout = match checkout.map(str::trim).filter(|s| !s.is_empty()) {
        Some(path) => Some(validate_bounded_single_line(path, "checkout", 1_024)?),
        None => None,
    };
    Ok(VerifiedAction::new(ProjectEnrollPayload {
        repository: repo,
        project,
        checkout,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectRemovePayload {
    pub repository: RepoSlug,
}
pub type VerifiedProjectRemove = VerifiedAction<ProjectRemovePayload>;

/// Prove that removing an enrolled dynamic project is authorized (`ProjectManage` Admin-only).
pub fn prove_project_remove(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    is_enrolled: bool,
    is_static: bool,
) -> Result<VerifiedProjectRemove, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ProjectManage, None)?;
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    if !is_enrolled {
        return Err(ActionBlock::ProjectNotEnrolled);
    }
    if is_static {
        return Err(ActionBlock::ProjectIsStatic);
    }
    Ok(VerifiedAction::new(ProjectRemovePayload {
        repository: repo,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectsSyncCairnsPayload {
    pub enrolled_project_count: usize,
    pub repository: Option<RepoSlug>,
}
pub type VerifiedProjectsSyncCairns = VerifiedAction<ProjectsSyncCairnsPayload>;

/// Prove that synchronizing Cairn changes across enrolled projects is authorized
/// (`ProjectManage` Admin-only) and non-empty.
pub fn prove_projects_sync_cairns(
    auth: &CallerAuthContext<'_>,
    enrolled_project_count: usize,
    repository: Option<&str>,
) -> Result<VerifiedProjectsSyncCairns, ActionBlock> {
    auth.authorize_action(ApiTokenAction::ProjectManage, None)?;
    if enrolled_project_count == 0 {
        return Err(ActionBlock::NoEnrolledProjects);
    }
    let repo = match repository.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            RepoSlug::parse(raw).map_err(|detail| ActionBlock::InvalidInput {
                field: "repository",
                detail,
            })?,
        ),
        None => None,
    };
    Ok(VerifiedAction::new(ProjectsSyncCairnsPayload {
        enrolled_project_count,
        repository: repo,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnCreatePayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub title: String,
}
pub type VerifiedCairnCreate = VerifiedAction<CairnCreatePayload>;

/// Prove that creating/scaffolding a new Cairn change is authorized and non-colliding.
pub fn prove_cairn_create(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    already_exists: bool,
    title: &str,
) -> Result<VerifiedCairnCreate, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    if !project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let cid =
        CairnChangeId::parse(change_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        })?;
    if already_exists {
        return Err(ActionBlock::CairnAlreadyExists);
    }
    let title = validate_bounded_single_line(title, "title", 256)?;
    Ok(VerifiedAction::new(CairnCreatePayload {
        repository: repo,
        change_id: cid,
        title,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnArtifactUpdatePayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub artifact: String,
    pub content: String,
}
pub type VerifiedCairnArtifactUpdate = VerifiedAction<CairnArtifactUpdatePayload>;

/// Prove that updating a Cairn markdown artifact is authorized and on an active change.
pub fn prove_cairn_artifact_update(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
    artifact: &str,
    content: &str,
) -> Result<VerifiedCairnArtifactUpdate, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    if !project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let cid =
        CairnChangeId::parse(change_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        })?;
    if archived {
        return Err(ActionBlock::CairnArchived);
    }
    let artifact_norm = artifact.trim().to_ascii_lowercase();
    if !matches!(artifact_norm.as_str(), "proposal" | "design" | "tasks") {
        return Err(ActionBlock::InvalidInput {
            field: "artifact",
            detail: "must be one of `proposal`, `design`, or `tasks`".to_string(),
        });
    }
    let content = validate_bounded_multiline(content, "content", MAX_CAIRN_ARTIFACT_BYTES)?;
    Ok(VerifiedAction::new(CairnArtifactUpdatePayload {
        repository: repo,
        change_id: cid,
        artifact: artifact_norm,
        content,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnValidatePayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
}
pub type VerifiedCairnValidate = VerifiedAction<CairnValidatePayload>;

/// Prove that validating a Cairn change's gates is authorized and targeting an active change.
pub fn prove_cairn_validate(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
) -> Result<VerifiedCairnValidate, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    if !project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let cid =
        CairnChangeId::parse(change_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        })?;
    if archived {
        return Err(ActionBlock::CairnArchived);
    }
    Ok(VerifiedAction::new(CairnValidatePayload {
        repository: repo,
        change_id: cid,
    }))
}

/// Input parameters for proving a Cairn dependency mutation.
#[derive(Clone, Copy, Debug)]
pub struct CairnDependInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub dependency: &'a str,
    pub add: bool,
    pub project_has_checkout: bool,
    pub archived: bool,
    pub active_graph: &'a BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnDependPayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub dependency: CairnChangeId,
    pub add: bool,
}
pub type VerifiedCairnDepend = VerifiedAction<CairnDependPayload>;

fn graph_reaches(graph: &BTreeMap<String, Vec<String>>, start: &str, target: &str) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = Vec::new();
    stack.push(start);
    while let Some(node) = stack.pop() {
        if node == target {
            return true;
        }
        if !visited.insert(node) {
            continue;
        }
        if let Some(neighbors) = graph.get(node) {
            for next in neighbors {
                stack.push(next.as_str());
            }
        }
    }
    false
}

/// Prove that adding or removing a Cairn `depends_on` edge is authorized,
/// non-archived, non-self, non-missing, bounded, and acyclic.
pub fn prove_cairn_depend(
    auth: &CallerAuthContext<'_>,
    input: &CairnDependInput<'_>,
) -> Result<VerifiedCairnDepend, ActionBlock> {
    let repo =
        RepoSlug::parse(input.repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "repository",
            detail,
        })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    if !input.project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let cid = CairnChangeId::parse(input.change_id.trim()).map_err(|detail| {
        ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        }
    })?;
    let dep = CairnChangeId::parse(input.dependency.trim()).map_err(|detail| {
        ActionBlock::InvalidInput {
            field: "dependency",
            detail,
        }
    })?;
    if input.archived {
        return Err(ActionBlock::CairnArchived);
    }
    if input.add {
        if dep == cid {
            return Err(ActionBlock::CairnSelfDependency);
        }
        if !input.active_graph.contains_key(dep.as_str()) {
            return Err(ActionBlock::CairnDependencyMissing);
        }
        let current_deps = input
            .active_graph
            .get(cid.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if current_deps.iter().any(|existing| existing == dep.as_str()) {
            return Err(ActionBlock::InvalidInput {
                field: "dependency",
                detail: "dependency is already present".to_string(),
            });
        }
        if current_deps.len() >= MAX_CAIRN_DEPS {
            return Err(ActionBlock::CairnDependencyLimit);
        }
        if graph_reaches(input.active_graph, dep.as_str(), cid.as_str()) {
            return Err(ActionBlock::CairnDependencyCycle);
        }
    }
    Ok(VerifiedAction::new(CairnDependPayload {
        repository: repo,
        change_id: cid,
        dependency: dep,
        add: input.add,
    }))
}

/// Input parameters for proving a Cairn change promotion into `WorkLedger`.
#[derive(Clone, Copy, Debug)]
pub struct CairnPromoteInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub project_has_checkout: bool,
    pub is_dispatchable: bool,
    pub archived: bool,
    pub validation_passed: bool,
    pub task_done: u32,
    pub task_total: u32,
    pub priority: u16,
    pub budget_attempts: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnPromotePayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub priority: WorkPriority,
    pub budget_attempts: AttemptBudget,
}
pub type VerifiedCairnPromote = VerifiedAction<CairnPromotePayload>;

/// Prove that promoting a Cairn change into `WorkLedger` is legal.
///
/// Rejects unauthorized roles (requires BOTH `CairnWrite` and `WorkMutate` +
/// repo scope), missing checkout, `observed` projects, archived changes,
/// failed gates, AND already-100%-completed changes (`cairn_change_tasks_complete`).
pub fn prove_cairn_promote(
    auth: &CallerAuthContext<'_>,
    input: &CairnPromoteInput<'_>,
) -> Result<VerifiedCairnPromote, ActionBlock> {
    let repo =
        RepoSlug::parse(input.repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "repository",
            detail,
        })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    auth.authorize_action(ApiTokenAction::WorkMutate, Some(repo.as_str()))?;
    if !input.project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    if !input.is_dispatchable {
        return Err(ActionBlock::ProjectObservedMode);
    }
    let cid = CairnChangeId::parse(input.change_id.trim()).map_err(|detail| {
        ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        }
    })?;
    if input.archived {
        return Err(ActionBlock::CairnArchived);
    }
    if !input.validation_passed {
        return Err(ActionBlock::CairnGatesFailed);
    }
    if cairn_change_tasks_complete(input.task_done, input.task_total) {
        return Err(ActionBlock::CairnTasksAlreadyCompleted);
    }
    let priority =
        WorkPriority::from_u16(input.priority).map_err(|detail| ActionBlock::InvalidInput {
            field: "priority",
            detail,
        })?;
    let budget_attempts =
        AttemptBudget::new(input.budget_attempts).map_err(|detail| ActionBlock::InvalidInput {
            field: "budget_attempts",
            detail,
        })?;
    Ok(VerifiedAction::new(CairnPromotePayload {
        repository: repo,
        change_id: cid,
        priority,
        budget_attempts,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnArchivePayload {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
}
pub type VerifiedCairnArchive = VerifiedAction<CairnArchivePayload>;

/// Prove that archiving an active Cairn change is authorized and valid.
pub fn prove_cairn_archive(
    auth: &CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
) -> Result<VerifiedCairnArchive, ActionBlock> {
    let repo = RepoSlug::parse(repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
        field: "repository",
        detail,
    })?;
    auth.authorize_action(ApiTokenAction::CairnWrite, Some(repo.as_str()))?;
    if !project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let cid =
        CairnChangeId::parse(change_id.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        })?;
    if archived {
        return Err(ActionBlock::CairnArchived);
    }
    Ok(VerifiedAction::new(CairnArchivePayload {
        repository: repo,
        change_id: cid,
    }))
}

// 12. Slurm Cairn DAG Plan (`dry_run: true`) & Launch (`dry_run: false`)
/// Input parameters for proving a Slurm Cairn DAG dry-run plan or live launch.
#[derive(Clone, Copy, Debug)]
pub struct SlurmCairnDagInput<'a> {
    pub candidates: &'a [CairnLaunchCandidate<'a>],
    pub repository: &'a str,
    pub root_change_id: Option<&'a str>,
    pub project_has_checkout: bool,
    pub agent_kind: Option<&'a str>,
    pub partition: Option<&'a str>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub slurm: Option<&'a SlurmReadiness>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCairnDagPlanPayload {
    pub repository: RepoSlug,
    pub root_change_id: Option<CairnChangeId>,
    pub agent_kind: &'static str,
    pub partition: Option<String>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub launchability: CairnDagLaunchability,
}
pub type VerifiedSlurmCairnDagPlan = VerifiedAction<SlurmCairnDagPlanPayload>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCairnDagLaunchPayload {
    pub repository: RepoSlug,
    pub root_change_id: Option<CairnChangeId>,
    pub agent_kind: &'static str,
    pub partition: String,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub launchable_nodes: usize,
    pub total_active_nodes: usize,
}
pub type VerifiedSlurmCairnDagLaunch = VerifiedAction<SlurmCairnDagLaunchPayload>;

fn validate_dag_common(
    auth: &CallerAuthContext<'_>,
    input: &SlurmCairnDagInput<'_>,
) -> Result<
    (
        RepoSlug,
        Option<CairnChangeId>,
        &'static str,
        CairnDagLaunchability,
    ),
    ActionBlock,
> {
    let repo =
        RepoSlug::parse(input.repository.trim()).map_err(|detail| ActionBlock::InvalidInput {
            field: "repository",
            detail,
        })?;
    auth.authorize_action(ApiTokenAction::TriggerBuild, Some(repo.as_str()))?;
    if !input.project_has_checkout {
        return Err(ActionBlock::ProjectMissingCheckout);
    }
    let root_cid = match input
        .root_change_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(
                CairnChangeId::parse(raw).map_err(|detail| ActionBlock::InvalidInput {
                    field: "root_change_id",
                    detail,
                })?,
            )
        }
        None => None,
    };
    let agent_kind =
        normalize_cairn_agent_kind(input.agent_kind).ok_or_else(|| ActionBlock::InvalidInput {
            field: "agent_kind",
            detail: format!("must be one of: {}", ALLOWED_CAIRN_AGENT_KINDS.join(", ")),
        })?;

    let verdict = evaluate_cairn_dag_launchability(
        input.candidates,
        repo.as_str(),
        root_cid.as_ref().map(CairnChangeId::as_str),
    );
    match verdict {
        CairnDagLaunchability::RepositoryEmpty
        | CairnDagLaunchability::NoActiveChanges
        | CairnDagLaunchability::RootNotFound
        | CairnDagLaunchability::RootArchived
        | CairnDagLaunchability::DependencyCycle => return Err(ActionBlock::CairnDag(verdict)),
        CairnDagLaunchability::Launchable { .. }
        | CairnDagLaunchability::AllTasksCompleted { .. } => {}
    }

    Ok((repo, root_cid, agent_kind, verdict))
}

fn validate_dag_optional_resources(input: &SlurmCairnDagInput<'_>) -> Result<(), ActionBlock> {
    let (max_cpus, max_mem, max_time) = match input.slurm {
        Some(s) if s.configured && s.enabled => (
            if s.max_cpus > 0 {
                s.max_cpus
            } else {
                MAX_SLURM_CPUS_LIMIT
            },
            if s.max_memory_mb > 0 {
                s.max_memory_mb
            } else {
                MAX_SLURM_MEMORY_MB_LIMIT
            },
            if s.max_time_limit_minutes > 0 {
                s.max_time_limit_minutes
            } else {
                MAX_SLURM_TIME_LIMIT_MINUTES
            },
        ),
        _ => (
            MAX_SLURM_CPUS_LIMIT,
            MAX_SLURM_MEMORY_MB_LIMIT,
            MAX_SLURM_TIME_LIMIT_MINUTES,
        ),
    };
    if let Some(cpus) = input.cpus
        && (cpus == 0 || cpus > max_cpus)
    {
        return Err(ActionBlock::InvalidInput {
            field: "cpus",
            detail: format!("must lie within 1..={max_cpus}"),
        });
    }
    if let Some(mem) = input.memory_mb
        && (mem < MIN_SLURM_MEMORY_MB || mem > max_mem)
    {
        return Err(ActionBlock::InvalidInput {
            field: "memory_mb",
            detail: format!("must lie within {MIN_SLURM_MEMORY_MB}..={max_mem}"),
        });
    }
    if let Some(time) = input.time_limit_minutes
        && (time == 0 || time > max_time)
    {
        return Err(ActionBlock::InvalidInput {
            field: "time_limit_minutes",
            detail: format!("must lie within 1..={max_time}"),
        });
    }
    Ok(())
}

/// Prove that a dry-run (`dry_run: true`) Slurm Cairn DAG preview/plan is valid.
///
/// Rejects missing checkout, empty repository, missing/archived root, dependency
/// cycles, invalid agent kind, and denied partitions (when Slurm is enabled).
/// Permits `AllTasksCompleted` and disabled/unconfigured Slurm for dry-run inspection.
pub fn prove_slurm_cairn_dag_plan(
    auth: &CallerAuthContext<'_>,
    input: &SlurmCairnDagInput<'_>,
) -> Result<VerifiedSlurmCairnDagPlan, ActionBlock> {
    let (repo, root_cid, agent_kind, verdict) = validate_dag_common(auth, input)?;
    validate_dag_optional_resources(input)?;
    let partition = match input.slurm {
        Some(s) if s.configured && s.enabled => Some(s.resolve_partition(input.partition)?),
        _ => match input.partition.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                if !valid_partition_syntax(raw) {
                    return Err(ActionBlock::SlurmPartitionNotAllowed);
                }
                Some(raw.to_string())
            }
            None => None,
        },
    };
    Ok(VerifiedAction::new(SlurmCairnDagPlanPayload {
        repository: repo,
        root_change_id: root_cid,
        agent_kind,
        partition,
        cpus: input.cpus,
        memory_mb: input.memory_mb,
        time_limit_minutes: input.time_limit_minutes,
        launchability: verdict,
    }))
}

/// Prove that a live (`dry_run: false`) Slurm Cairn DAG launch is legal and will
/// submit at least one incomplete node without hitting a coordinator error.
pub fn prove_slurm_cairn_dag_launch(
    auth: &CallerAuthContext<'_>,
    input: &SlurmCairnDagInput<'_>,
) -> Result<VerifiedSlurmCairnDagLaunch, ActionBlock> {
    let (repo, root_cid, agent_kind, verdict) = validate_dag_common(auth, input)?;
    let (launchable_nodes, total_active_nodes) = match verdict {
        CairnDagLaunchability::Launchable {
            launchable_nodes,
            total_active_nodes,
        } => (launchable_nodes, total_active_nodes),
        other => return Err(ActionBlock::CairnDag(other)),
    };
    let readiness = input.slurm.ok_or(ActionBlock::SlurmNotConfigured)?;
    readiness.require_live_capacity()?;
    let partition = readiness.resolve_partition(input.partition)?;
    validate_dag_optional_resources(input)?;
    Ok(VerifiedAction::new(SlurmCairnDagLaunchPayload {
        repository: repo,
        root_change_id: root_cid,
        agent_kind,
        partition,
        cpus: input.cpus,
        memory_mb: input.memory_mb,
        time_limit_minutes: input.time_limit_minutes,
        launchable_nodes,
        total_active_nodes,
    }))
}

// ---------------------------------------------------------------------------
// Comprehensive positive + negative unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const VALID_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn peer_admin() -> CallerAuthContext<'static> {
        CallerAuthContext::peer_operator("britton@desktop", "desktop")
    }

    fn token_caller<'a>(role: TokenRole, allowed_repos: &'a [String]) -> CallerAuthContext<'a> {
        CallerAuthContext {
            connected: true,
            role,
            is_peer_operator: false,
            principal: "token-user",
            machine: "worker-1",
            allowed_repos,
        }
    }

    fn slurm_ready() -> SlurmReadiness {
        SlurmReadiness {
            configured: true,
            enabled: true,
            active_jobs: 2,
            max_in_flight: 8,
            default_partition: "cpu".to_string(),
            allowed_partitions: vec!["cpu".to_string(), "gpu-a100".to_string()],
            max_cpus: 32,
            max_gpus: 4,
            max_memory_mb: 65_536,
            max_time_limit_minutes: 1_440,
        }
    }

    #[test]
    fn caller_auth_context_mirrors_whoami_and_repo_scope() {
        let dto = CallerWhoamiDto {
            principal: "alice@host".to_string(),
            machine: "host-a".to_string(),
            user_login: Some("alice".to_string()),
            token_id: Some("tok-1".to_string()),
            role: TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/*".to_string()],
            can_mutate_work: true,
            can_write_cairn: true,
            can_manage_projects: false,
            can_control_panes: true,
            is_admin: false,
        };
        let ctx = CallerAuthContext::from_whoami(Some(&dto), true);
        assert!(ctx.is_connected());
        assert!(!ctx.is_peer_operator());
        assert!(ctx.repo_in_scope("onixresearch/kiln"));
        assert!(!ctx.repo_in_scope("otherorg/repo"));
        assert!(ctx.permits_action(ApiTokenAction::WorkMutate));
        assert!(!ctx.permits_action(ApiTokenAction::ProjectManage));

        let admin_with_token = CallerWhoamiDto {
            role: TokenRole::Admin,
            is_admin: true,
            token_id: Some("tok-admin".to_string()),
            ..dto.clone()
        };
        let tok_admin = CallerAuthContext::from_whoami(Some(&admin_with_token), true);
        assert!(tok_admin.is_admin());
        assert!(!tok_admin.is_peer_operator());

        let admin_peer = CallerWhoamiDto {
            role: TokenRole::Admin,
            is_admin: true,
            token_id: None,
            ..dto
        };
        assert!(CallerAuthContext::from_whoami(Some(&admin_peer), true).is_peer_operator());
        assert!(!CallerAuthContext::from_whoami(None, true).is_connected());
    }

    #[test]
    fn operator_capability_and_dispatch_toggle_gates() {
        assert_eq!(
            prove_operator_capability(false, true),
            Err(ActionBlock::OperatorRoleRequired)
        );
        assert_eq!(
            prove_operator_capability(true, false),
            Err(ActionBlock::NotConnected)
        );
        assert!(prove_operator_capability(true, true).is_ok());

        let admin_tok = token_caller(TokenRole::Admin, &[]);
        assert_eq!(
            prove_dispatch_toggle(&admin_tok, "running", true),
            Err(ActionBlock::PeerOperatorRequired)
        );
        assert_eq!(
            prove_dispatch_toggle(&peer_admin(), "unknown", true),
            Err(ActionBlock::DispatchStateUnknown)
        );
        assert_eq!(
            prove_dispatch_toggle(&peer_admin(), "connecting", false),
            Err(ActionBlock::DispatchStateUnknown)
        );
        let ok = prove_dispatch_toggle(&peer_admin(), "running", true);
        assert!(ok.is_ok());
        assert_eq!(ok.map(|w| w.into_inner().pause), Ok(true));
    }

    #[test]
    fn machine_pause_resume_drain_enforce_label_degraded_and_budget() {
        let auth = peer_admin();
        let budgets = vec![FleetDisruptionBudget {
            name: "gpu-pool".to_string(),
            hosts: vec!["aspen1".to_string(), "aspen2".to_string()],
            max_unavailable: 1,
        }];
        let mut unavailable = BTreeSet::new();
        unavailable.insert("aspen1".to_string());

        assert_eq!(
            prove_machine_pause(&auth, "aspen2", &budgets, &unavailable),
            Err(ActionBlock::DisruptionBudgetExceeded {
                budget: "gpu-pool".to_string(),
                max_unavailable: 1,
            })
        );
        assert!(prove_machine_pause(&auth, "aspen1", &budgets, &unavailable).is_ok());
        assert!(prove_machine_pause(&auth, "desktop", &budgets, &unavailable).is_ok());
        assert_eq!(
            prove_machine_pause(&auth, "unknown", &budgets, &unavailable),
            Err(ActionBlock::InvalidMachineLabel)
        );
        assert_eq!(
            prove_machine_drain(&auth, "UPPER_BAD", true),
            Err(ActionBlock::InvalidMachineLabel)
        );
        assert_eq!(
            prove_machine_resume(&auth, "aspen1", true),
            Err(ActionBlock::MachineDegradedCannotResume)
        );
        assert!(prove_machine_resume(&auth, "aspen1", false).is_ok());
    }

    #[test]
    fn policy_compute_remediation_and_finalizer_witnesses() {
        let writer = token_caller(TokenRole::RepoWriter, &[]);
        let author = token_caller(TokenRole::PrAuthor, &[]);
        let admin_tok = token_caller(TokenRole::Admin, &[]);
        let peer = peer_admin();

        assert!(matches!(
            prove_live_policy_reload(&writer, LivePolicyReloadMode::Reconcile),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert!(prove_live_policy_reload(&admin_tok, LivePolicyReloadMode::ReloadDisk).is_ok());

        assert_eq!(
            prove_compute_scale_apply(&admin_tok, "pool-1", ComputeProviderKind::CloudApi, true),
            Err(ActionBlock::ComputeProviderFailClosed {
                provider: ComputeProviderKind::CloudApi
            })
        );
        assert_eq!(
            prove_compute_scale_apply(&admin_tok, "pool-1", ComputeProviderKind::Slurm, false),
            Err(ActionBlock::ComputeProviderFailClosed {
                provider: ComputeProviderKind::Slurm
            })
        );
        assert!(
            prove_compute_scale_apply(&admin_tok, "pool-1", ComputeProviderKind::Slurm, true)
                .is_ok()
        );
        assert!(
            prove_compute_scale_apply(
                &admin_tok,
                "pool-1",
                ComputeProviderKind::MicroVmPool,
                false
            )
            .is_ok()
        );

        assert!(matches!(
            prove_remediation_apply(&author, "plan-1"),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert!(prove_remediation_apply(&writer, "plan-1").is_ok());

        let pending = ["kiln.worktree/pruned"];
        assert_eq!(
            prove_finalizer_force_clear(
                &admin_tok,
                "att-1",
                "terminating",
                &pending,
                "kiln.worktree/pruned",
                "manual cleanup",
            ),
            Err(ActionBlock::PeerOperatorRequired)
        );
        assert_eq!(
            prove_finalizer_force_clear(
                &peer,
                "att-1",
                "running",
                &pending,
                "kiln.worktree/pruned",
                "manual cleanup",
            ),
            Err(ActionBlock::FinalizerInvalidPhase)
        );
        assert_eq!(
            prove_finalizer_force_clear(
                &peer,
                "att-1",
                "terminal",
                &pending,
                "kiln.worktree/pruned",
                "manual cleanup",
            ),
            Err(ActionBlock::FinalizerInvalidPhase)
        );
        assert_eq!(
            prove_finalizer_force_clear(
                &peer,
                "att-1",
                "terminating",
                &pending,
                "kiln.claim/released",
                "manual cleanup",
            ),
            Err(ActionBlock::FinalizerKeyNotPending)
        );
        assert_eq!(
            prove_finalizer_force_clear(
                &peer,
                "att-1",
                "finalizer_stuck",
                &pending,
                "kiln.worktree/pruned",
                "   ",
            ),
            Err(ActionBlock::FinalizerReasonInvalid)
        );
        assert!(
            prove_finalizer_force_clear(
                &peer,
                "att-1",
                "finalizer_stuck",
                &pending,
                "kiln.worktree/pruned",
                "worktree pruned manually",
            )
            .is_ok()
        );
    }

    #[test]
    fn slurm_submit_and_cancel_witnesses() {
        let ready = slurm_ready();
        let full = SlurmReadiness {
            active_jobs: 8,
            ..ready.clone()
        };
        let cmd = vec!["echo".to_string(), "ok".to_string()];
        let input = SlurmSubmitInput {
            partition: Some("cpu"),
            cpus: 4,
            gpus: 0,
            memory_mb: 4096,
            time_limit_minutes: 60,
            command: &cmd,
            job_label: Some("job-1"),
        };
        let author = token_caller(TokenRole::PrAuthor, &[]);
        let writer = token_caller(TokenRole::RepoWriter, &[]);
        let ro = token_caller(TokenRole::ReadOnly, &[]);
        let admin = token_caller(TokenRole::Admin, &[]);

        assert!(matches!(
            prove_slurm_submit(&ro, Some(&ready), &input),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_slurm_submit(&author, None, &input),
            Err(ActionBlock::SlurmNotConfigured)
        );
        assert_eq!(
            prove_slurm_submit(&author, Some(&full), &input),
            Err(ActionBlock::SlurmCapacityFull {
                active_jobs: 8,
                max_in_flight: 8
            })
        );
        let denied = SlurmSubmitInput {
            partition: Some("unlisted-gpu"),
            ..input
        };
        assert_eq!(
            prove_slurm_submit(&author, Some(&ready), &denied),
            Err(ActionBlock::SlurmPartitionNotAllowed)
        );
        assert!(prove_slurm_submit(&author, Some(&ready), &input).is_ok());

        assert!(matches!(
            prove_slurm_cancel(&writer, Some(&ready), "1234", "RUNNING"),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_slurm_cancel(&admin, Some(&ready), "1234", "COMPLETED"),
            Err(ActionBlock::SlurmJobAlreadyTerminal)
        );
        assert!(prove_slurm_cancel(&admin, Some(&ready), "1234", "RUNNING").is_ok());
    }

    #[test]
    fn claims_sessions_tokens_approvals_and_work_witnesses() {
        let ro = token_caller(TokenRole::ReadOnly, &[]);
        let author = token_caller(TokenRole::PrAuthor, &[]);
        let scoped = vec!["onixresearch/kiln".to_string()];
        let writer_scoped = token_caller(TokenRole::RepoWriter, &scoped);
        let admin = token_caller(TokenRole::Admin, &[]);

        assert_eq!(
            prove_claim_renew(&admin, "not-hex", 1, true, Some(2_000), 1_000, None),
            Err(ActionBlock::InvalidClaimIdentity)
        );
        assert_eq!(
            prove_claim_renew(&admin, VALID_HEX, 0, true, Some(2_000), 1_000, None),
            Err(ActionBlock::ClaimInvalidFence)
        );
        assert_eq!(
            prove_claim_renew(&admin, VALID_HEX, 1, false, Some(2_000), 1_000, None),
            Err(ActionBlock::ClaimNotOpen)
        );
        assert_eq!(
            prove_claim_renew(&admin, VALID_HEX, 1, true, Some(1_000), 1_000, None),
            Err(ActionBlock::ClaimExpired)
        );
        assert_eq!(
            prove_claim_renew(
                &author,
                VALID_HEX,
                1,
                true,
                Some(2_000),
                1_000,
                Some("other-host")
            ),
            Err(ActionBlock::ClaimHolderMismatch)
        );
        assert!(
            prove_claim_renew(
                &author,
                VALID_HEX,
                2,
                true,
                Some(2_000),
                1_000,
                Some("worker-1")
            )
            .is_ok()
        );
        assert!(prove_claim_release(&admin, VALID_HEX, 2, true, Some("other-host")).is_ok());
        assert!(matches!(
            prove_session_renew(&ro, "sess-1"),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert!(prove_session_renew(&author, "sess-1").is_ok());

        assert!(matches!(
            prove_token_revoke(&writer_scoped, "tok-1", false),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_token_revoke(&admin, "tok-1", true),
            Err(ActionBlock::TokenAlreadyRevoked)
        );
        assert!(prove_token_revoke(&admin, "tok-1", false).is_ok());

        assert!(matches!(
            prove_pr_approval_decision(&author, "apr-1", None, "cand-1", true, true, None),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_pr_approval_decision(&admin, "apr-1", None, "cand-1", false, true, None),
            Err(ActionBlock::PrApprovalAlreadyDecided)
        );
        assert!(
            prove_pr_approval_decision(
                &writer_scoped,
                "apr-1",
                Some("onixresearch/kiln"),
                "cand-1",
                true,
                true,
                Some("looks good")
            )
            .is_ok()
        );

        assert_eq!(
            prove_work_admit(&writer_scoped, "other/repo", true, "Fix bug", 50, 2),
            Err(ActionBlock::RepositoryOutOfScope)
        );
        assert_eq!(
            prove_work_admit(&writer_scoped, "onixresearch/kiln", false, "Fix bug", 50, 2),
            Err(ActionBlock::WorkRepositoryUnenrolled)
        );
        assert!(
            prove_work_admit(&writer_scoped, "onixresearch/kiln", true, "Fix bug", 50, 2).is_ok()
        );
        assert_eq!(
            prove_work_reprioritize(&admin, VALID_HEX, "onixresearch/kiln", 50, 50),
            Err(ActionBlock::WorkPriorityUnchanged)
        );
        assert!(prove_work_reprioritize(&admin, VALID_HEX, "onixresearch/kiln", 50, 90).is_ok());
        assert_eq!(
            prove_work_budget_reset(&admin, VALID_HEX, "onixresearch/kiln", 3, 10),
            Err(ActionBlock::WorkBudgetAlreadyMaxed { max: 10 })
        );
        assert!(prove_work_budget_reset(&admin, VALID_HEX, "onixresearch/kiln", 2, 4).is_ok());
        assert!(prove_work_promote_fleet(&admin, VALID_HEX, "onixresearch/kiln").is_ok());
        assert!(prove_work_cancel(&admin, VALID_HEX, "onixresearch/kiln").is_ok());
    }

    #[test]
    fn merge_train_and_panes_and_hc_witnesses() {
        let admin = token_caller(TokenRole::Admin, &[]);
        let writer = token_caller(TokenRole::RepoWriter, &[]);
        let peer = peer_admin();

        assert!(matches!(
            prove_merge_train_flush(&writer, false, false, false, 1, true),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_merge_train_flush(&admin, true, false, false, 1, true),
            Err(ActionBlock::MergeTrainPaused)
        );
        assert_eq!(
            prove_merge_train_flush(&admin, false, true, false, 1, true),
            Err(ActionBlock::MergeTrainBatchInFlight)
        );
        assert_eq!(
            prove_merge_train_flush(&admin, false, false, false, 1, false),
            Err(ActionBlock::MergeTrainMissingBaseSha)
        );
        assert_eq!(
            prove_merge_train_flush(&admin, false, false, false, 0, true),
            Err(ActionBlock::MergeTrainEmpty)
        );
        assert!(prove_merge_train_flush(&admin, false, false, true, 0, false).is_ok());
        assert!(prove_merge_train_flush(&admin, false, false, false, 2, true).is_ok());

        let existing = [42u64];
        let enq = MergeTrainEnqueueInput {
            pr_number: 43,
            repository: "onixresearch/kiln",
            target_branch: "main",
            head_sha: "abc1234",
            reviewed: true,
            train_repository: Some("onixresearch/kiln"),
            train_target_branch: Some("main"),
            existing_pr_numbers: &existing,
            active_entry_count: 1,
            max_train_entries: 10,
        };
        assert_eq!(
            prove_merge_train_enqueue(&admin, "anonymous", &enq),
            Err(ActionBlock::MergeTrainActorRequired)
        );
        assert_eq!(
            prove_merge_train_enqueue(
                &admin,
                "britton",
                &MergeTrainEnqueueInput {
                    reviewed: false,
                    ..enq
                }
            ),
            Err(ActionBlock::MergeTrainPrNotReviewed)
        );
        assert_eq!(
            prove_merge_train_enqueue(
                &admin,
                "britton",
                &MergeTrainEnqueueInput {
                    pr_number: 42,
                    ..enq
                }
            ),
            Err(ActionBlock::MergeTrainDuplicatePr)
        );
        assert!(prove_merge_train_enqueue(&admin, "britton", &enq).is_ok());

        assert_eq!(
            prove_merge_train_reorder(&admin, "britton", 42, Some(1), 1, 2),
            Err(ActionBlock::MergeTrainAlreadyAtTop)
        );
        assert_eq!(
            prove_merge_train_reorder(&admin, "britton", 42, Some(1), 2, 0),
            Err(ActionBlock::MergeTrainEmpty)
        );
        assert!(prove_merge_train_reorder(&admin, "britton", 42, Some(2), 1, 2).is_ok());
        assert!(prove_merge_train_dequeue(&admin, "britton", 42).is_ok());

        assert_eq!(
            prove_attempt_prompt(&peer, "att-1", "handoff_received", "claude", "hi"),
            Err(ActionBlock::AttemptAfterHandoff)
        );
        assert_eq!(
            prove_attempt_interrupt(&peer, "att-1", "running", ""),
            Err(ActionBlock::AttemptNotStarted)
        );
        assert!(prove_attempt_prompt(&peer, "att-1", "running", "claude", "continue").is_ok());

        let other_holder = PaneControlHolder {
            holder: "bob@host",
            expires_ms: 5_000,
        };
        assert_eq!(
            prove_pane_window_input(
                &writer,
                "aspen1",
                "w1:p1",
                Some(&other_holder),
                1_000,
                PaneInputKind::Interrupt,
                None,
            ),
            Err(ActionBlock::PaneControlHeldByOther {
                holder: "bob@host".to_string()
            })
        );
        assert!(
            prove_pane_window_input(
                &writer,
                "aspen1",
                "w1:p1",
                Some(&other_holder),
                6_000,
                PaneInputKind::Interrupt,
                None,
            )
            .is_ok()
        );

        assert_eq!(
            prove_hc_connection_remove(&writer, "my-conn", true, "someone-else"),
            Err(ActionBlock::NotResourceOwner)
        );
        assert_eq!(
            prove_hc_connection_remove(&admin, "all", true, "token-user"),
            Err(ActionBlock::HcConnectionStaticOrReserved)
        );
        assert!(prove_hc_connection_remove(&writer, "my-conn", true, "token-user").is_ok());
    }

    #[test]
    fn projects_cairn_and_dag_plan_vs_launch_witnesses() {
        let admin = token_caller(TokenRole::Admin, &[]);
        let writer = token_caller(TokenRole::RepoWriter, &[]);
        let author = token_caller(TokenRole::PrAuthor, &[]);

        assert!(matches!(
            prove_projects_sync_cairns(&writer, 1, None),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_projects_sync_cairns(&admin, 0, None),
            Err(ActionBlock::NoEnrolledProjects)
        );
        assert!(prove_projects_sync_cairns(&admin, 2, None).is_ok());

        let promote = CairnPromoteInput {
            repository: "onixresearch/kiln",
            change_id: "add-witnesses",
            project_has_checkout: true,
            is_dispatchable: true,
            archived: false,
            validation_passed: true,
            task_done: 1,
            task_total: 4,
            priority: 50,
            budget_attempts: 2,
        };
        assert!(matches!(
            prove_cairn_promote(&author, &promote),
            Err(ActionBlock::InsufficientRole { .. })
        ));
        assert_eq!(
            prove_cairn_promote(
                &writer,
                &CairnPromoteInput {
                    is_dispatchable: false,
                    ..promote
                }
            ),
            Err(ActionBlock::ProjectObservedMode)
        );
        assert_eq!(
            prove_cairn_promote(
                &writer,
                &CairnPromoteInput {
                    task_done: 4,
                    task_total: 4,
                    ..promote
                }
            ),
            Err(ActionBlock::CairnTasksAlreadyCompleted)
        );
        assert!(prove_cairn_promote(&writer, &promote).is_ok());

        let mut graph = BTreeMap::new();
        graph.insert("a".to_string(), vec!["b".to_string()]);
        graph.insert("b".to_string(), vec![]);
        assert_eq!(
            prove_cairn_depend(
                &writer,
                &CairnDependInput {
                    repository: "onixresearch/kiln",
                    change_id: "b",
                    dependency: "a",
                    add: true,
                    project_has_checkout: true,
                    archived: false,
                    active_graph: &graph,
                }
            ),
            Err(ActionBlock::CairnDependencyCycle)
        );

        let no_deps: Vec<String> = Vec::new();
        let done_candidates = vec![CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "done-only",
            archived: false,
            task_done: 3,
            task_total: 3,
            depends_on: &no_deps,
        }];
        let ready = slurm_ready();
        let done_input = SlurmCairnDagInput {
            candidates: &done_candidates,
            repository: "onixresearch/kiln",
            root_change_id: Some("done-only"),
            project_has_checkout: true,
            agent_kind: Some("omp"),
            partition: Some("cpu"),
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            slurm: Some(&ready),
        };
        // Dry-run plan allows AllTasksCompleted, live launch rejects it!
        assert!(prove_slurm_cairn_dag_plan(&author, &done_input).is_ok());
        assert_eq!(
            prove_slurm_cairn_dag_launch(&author, &done_input),
            Err(ActionBlock::CairnDag(
                CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
            ))
        );
        // Dry-run still rejects missing checkout and denied partitions!
        assert_eq!(
            prove_slurm_cairn_dag_plan(
                &author,
                &SlurmCairnDagInput {
                    project_has_checkout: false,
                    ..done_input
                }
            ),
            Err(ActionBlock::ProjectMissingCheckout)
        );
        assert_eq!(
            prove_slurm_cairn_dag_plan(
                &author,
                &SlurmCairnDagInput {
                    partition: Some("secret-gpu"),
                    ..done_input
                }
            ),
            Err(ActionBlock::SlurmPartitionNotAllowed)
        );
    }
}
