impl super::ActionBlock {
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
                crate::cairn_dag::CairnDagLaunchability::RootNotFound => 404,
                crate::cairn_dag::CairnDagLaunchability::RootArchived
                | crate::cairn_dag::CairnDagLaunchability::RootAlreadyCompleted { .. }
                | crate::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. }
                | crate::cairn_dag::CairnDagLaunchability::DependencyCycle => 409,
                crate::cairn_dag::CairnDagLaunchability::RepositoryEmpty
                | crate::cairn_dag::CairnDagLaunchability::NoActiveChanges
                | crate::cairn_dag::CairnDagLaunchability::Launchable { .. } => 400,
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
                crate::cairn_dag::CairnDagLaunchability::RepositoryEmpty => {
                    "cairn_dag_repository_invalid"
                }
                crate::cairn_dag::CairnDagLaunchability::NoActiveChanges => "cairn_dag_empty",
                crate::cairn_dag::CairnDagLaunchability::RootNotFound => "cairn_dag_root_not_found",
                crate::cairn_dag::CairnDagLaunchability::RootArchived => "cairn_dag_root_archived",
                crate::cairn_dag::CairnDagLaunchability::RootAlreadyCompleted { .. } => {
                    "cairn_dag_root_completed"
                }
                crate::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. } => {
                    "cairn_dag_all_completed"
                }
                crate::cairn_dag::CairnDagLaunchability::DependencyCycle => "cairn_dag_cycle",
                crate::cairn_dag::CairnDagLaunchability::Launchable { .. } => {
                    "cairn_dag_launchable"
                }
            },
            Self::EndpointUnsupported => "endpoint_unsupported",
            Self::InvalidInput { .. } => "invalid_input",
        }
    }
}
