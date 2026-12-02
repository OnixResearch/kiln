use alloc::string::ToString;

impl super::ActionBlock {
    /// Human-readable diagnostic suitable for tooltips, notices, and HTTP error bodies.
    #[must_use]
    pub fn reason(&self) -> alloc::string::String {
        match self {
            Self::NotConnected => "Fleet coordinator is disconnected or unavailable.".to_string(),
            Self::OperatorRoleRequired => {
                "Operator role is required to perform mutations.".to_string()
            }
            Self::PeerOperatorRequired => {
                "Direct peer operator identity (non-token admin machine) is required.".to_string()
            }
            Self::InsufficientRole { required } => {
                alloc::format!("Caller role does not permit this action (requires {required}).")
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
            } => alloc::format!(
                "Disruption budget `{budget}` already at capacity (max_unavailable={max_unavailable})."
            ),
            Self::ComputeProviderFailClosed { provider } => alloc::format!(
                "Compute provider `{provider:?}` is fail-closed for live scale application."
            ),
            Self::FinalizerInvalidPhase => {
                "Finalizers may only be force-cleared in `terminating` or `finalizer_stuck` phase."
                    .to_string()
            }
            Self::FinalizerKeyNotPending => {
                "Selected finalizer key is not currently pending on this attempt.".to_string()
            }
            Self::FinalizerReasonInvalid => alloc::format!(
                "Force-clear reason must be non-empty single-line text within {} bytes.",
                crate::finalizers::MAX_FORCE_CLEAR_REASON_BYTES
            ),
            Self::SlurmNotConfigured => {
                "Slurm cluster integration is not configured on the coordinator.".to_string()
            }
            Self::SlurmDisabled => "Slurm cluster integration is currently disabled.".to_string(),
            Self::SlurmCapacityFull {
                active_jobs,
                max_in_flight,
            } => alloc::format!(
                "Slurm in-flight job capacity is full ({active_jobs}/{max_in_flight})."
            ),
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
                alloc::format!("Work attempt budget is already at the hard ceiling ({max}).")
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
                alloc::format!("Pane floor control is currently held by `{holder}`.")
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
            Self::CairnDependencyLimit => alloc::format!(
                "Cairn change already has the maximum {} dependencies.",
                super::MAX_CAIRN_DEPS
            ),
            Self::CairnDag(verdict) => verdict
                .block_reason()
                .unwrap_or("Cairn DAG is launchable.")
                .to_string(),
            Self::EndpointUnsupported => {
                "Connected endpoint does not support this action.".to_string()
            }
            Self::InvalidInput { field, detail } => alloc::format!("Invalid `{field}`: {detail}"),
        }
    }
}

impl core::fmt::Display for super::ActionBlock {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.reason())
    }
}
