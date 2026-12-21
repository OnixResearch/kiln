impl super::codes::FleetRpcId {
    /// Exhaustive declarative specification for this route.
    #[must_use]
    pub const fn spec(self) -> crate::rpc_registry::FleetRpcSpec {
        let tag = self as u8;
        if let Some(spec) = super::table::parta::try_spec(tag) {
            return spec;
        }
        if let Some(spec) = super::table::partb::try_spec(tag) {
            return spec;
        }
        super::table::partb::fallback()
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
    pub const fn id_param_kind(self) -> super::forms::IdParamKind {
        let fin = super::forms::IdParamKind::FinalizerOrTokenId;
        let hex = super::forms::IdParamKind::HexIdentity;
        let none = super::forms::IdParamKind::None;
        match self {
            Self::FinalizersConfirm | Self::FinalizersForceClear | Self::TokensRevoke => fin,
            Self::ApprovalsApprove | Self::SlurmJobGet | Self::SlurmJobCancel => fin,
            Self::ClaimsRenew | Self::ClaimsRelease | Self::ClaimsWiden => hex,
            Self::ClaimsNarrow | Self::ClaimsTouched | Self::WorkPriority => hex,
            Self::WorkResetBudget | Self::WorkPromoteFleet | Self::WorkCancel => hex,
            Self::AttemptsPane => hex,
            Self::AttemptsPrompt | Self::AttemptsInterrupt | Self::AttemptsHandoff => hex,
            Self::AttemptsCancel | Self::DecisionsAnswer | Self::PlacementSplitStatus => hex,
            Self::PlacementMoveStatus | Self::PlacementGuestMoveStatus | Self::SwarmsGet => hex,
            Self::SwarmsMembers | Self::SwarmsBoardRead | Self::SwarmsBoardPost => hex,
            Self::SwarmsVerdicts | Self::SwarmsWatchdog | Self::SwarmsFailover => hex,
            Self::SwarmsGraph => hex,
            Self::Health | Self::Snapshot | Self::Watch | Self::MachinesList => none,
            Self::MachinesDrift | Self::MachinesSpec | Self::MachinesStatus => none,
            Self::MachinesPause | Self::MachinesResume | Self::MachinesTaints => none,
            Self::DisruptionBudgetsList | Self::DisruptionBudgetsSet => none,
            Self::FinalizersList | Self::MachinesWindowsList => none,
            Self::MachinesWindowsCapture | Self::MachinesWindowsSend => none,
            Self::MachinesWindowsKeys | Self::MachinesWindowsInterrupt => none,
            Self::RepositoriesList | Self::MachinesDrain | Self::Version => none,
            Self::ClaimsList | Self::ClaimsAcquire | Self::ClaimsRenewSession => none,
            Self::ClaimsUnits | Self::ClaimsReleaseSession | Self::ClaimsLiveness => none,
            Self::WorkList | Self::WorkAdmit | Self::AttemptsList | Self::DecisionsList => none,
            Self::Metrics | Self::DispatchStatus | Self::DispatchPause => none,
            Self::DispatchResume | Self::PlacementCapabilities | Self::PlacementSplitPlan => none,
            Self::PlacementSplitSubmit | Self::PlacementMovePlan => none,
            Self::PlacementMoveSubmit | Self::PlacementGuestMoveOverview => none,
            Self::PlacementGuestMovePlan | Self::PlacementGuestMoveSubmit => none,
            Self::SwarmsList | Self::SwarmsCreate | Self::ReconcilePlan => none,
            Self::WorkloadIdentityToken | Self::TokensList | Self::TokensCreate => none,
            Self::ApprovalsList | Self::RemediatePlan | Self::ConfigReload => none,
            Self::RemediateApply | Self::ComputeScalePlan | Self::ComputeScaleApply => none,
            Self::MergeTrainStatus | Self::MergeTrainEnqueue | Self::MergeTrainDequeue => none,
            Self::MergeTrainPause | Self::MergeTrainResume | Self::MergeTrainReorder => none,
            Self::MergeTrainFlush
            | Self::MergeTrainAttachDerivation
            | Self::MergeTrainRecordProof => none,
            Self::ProjectsList | Self::ProjectsEnroll => none,
            Self::ProjectsRemove | Self::ProjectsSyncCairns | Self::CairnChanges => none,
            Self::CairnDetail | Self::CairnCreate | Self::CairnArtifact => none,
            Self::CairnValidate | Self::CairnDepend | Self::CairnPromote => none,
            Self::CairnArchive | Self::Whoami | Self::WindowsList => none,
            Self::MachinesWindowsControlGet | Self::MachinesWindowsControlAcquire => none,
            Self::MachinesWindowsControlRelease | Self::MachinesWindowsStream => none,
            Self::PresenceList | Self::PresenceHeartbeat | Self::FairnessStatus => none,
            Self::SlurmStatus | Self::SlurmSubmit | Self::SlurmCairnDagLaunch => none,
            Self::HcConnectionsList | Self::HcConnectionsRegister => none,
            Self::HcConnectionsRemove | Self::MachinesForget => none,
            Self::RolloutStatus | Self::WatchdogProbe => none,
        }
    }

    /// Exhaustive classification of the query string grammar accepted by this route.
    ///
    /// Adding any new [`FleetRpcId`] variant without classifying its query
    /// grammar fails to compile.
    #[must_use]
    pub const fn query_kind(self) -> super::forms::QueryKind {
        let conn = super::forms::QueryKind::WindowsConnection;
        let none = super::forms::QueryKind::None;
        match self {
            Self::Watch => super::forms::QueryKind::Watch,
            Self::Version => super::forms::QueryKind::Version,
            Self::ClaimsList => super::forms::QueryKind::ClaimsList,
            Self::ClaimsUnits => super::forms::QueryKind::ClaimsUnits,
            Self::WorkList => super::forms::QueryKind::WorkList,
            Self::AttemptsPane => super::forms::QueryKind::AttemptPane,
            Self::MachinesWindowsCapture => super::forms::QueryKind::WindowCapture,
            Self::MachinesWindowsList | Self::MachinesWindowsSend => conn,
            Self::MachinesWindowsKeys | Self::MachinesWindowsInterrupt => conn,
            Self::WindowsList => super::forms::QueryKind::WindowsList,
            Self::MachinesWindowsStream => super::forms::QueryKind::WindowsStream,
            Self::SwarmsBoardRead => super::forms::QueryKind::SwarmBoard,
            Self::SwarmsGraph => super::forms::QueryKind::SwarmGraph,
            Self::CairnChanges => super::forms::QueryKind::CairnChanges,
            Self::CairnDetail => super::forms::QueryKind::CairnDetail,
            Self::RolloutStatus => super::forms::QueryKind::RolloutStatus,
            Self::Health | Self::Snapshot | Self::MachinesList | Self::MachinesDrift => none,
            Self::MachinesSpec | Self::MachinesStatus | Self::MachinesPause => none,
            Self::MachinesResume | Self::MachinesTaints | Self::DisruptionBudgetsList => none,
            Self::DisruptionBudgetsSet | Self::FinalizersList | Self::FinalizersConfirm => none,
            Self::FinalizersForceClear | Self::RepositoriesList | Self::MachinesDrain => none,
            Self::ClaimsAcquire | Self::ClaimsRenew | Self::ClaimsRelease => none,
            Self::ClaimsWiden | Self::ClaimsNarrow | Self::ClaimsRenewSession => none,
            Self::ClaimsTouched | Self::ClaimsReleaseSession | Self::ClaimsLiveness => none,
            Self::WorkAdmit | Self::WorkPriority | Self::WorkResetBudget => none,
            Self::WorkPromoteFleet | Self::WorkCancel | Self::AttemptsList => none,
            Self::AttemptsPrompt | Self::AttemptsInterrupt | Self::AttemptsHandoff => none,
            Self::AttemptsCancel | Self::DecisionsList | Self::Metrics => none,
            Self::DecisionsAnswer | Self::DispatchStatus | Self::DispatchPause => none,
            Self::DispatchResume | Self::PlacementCapabilities | Self::PlacementSplitPlan => none,
            Self::PlacementSplitSubmit | Self::PlacementSplitStatus => none,
            Self::PlacementMovePlan | Self::PlacementMoveSubmit => none,
            Self::PlacementMoveStatus | Self::PlacementGuestMoveOverview => none,
            Self::PlacementGuestMovePlan | Self::PlacementGuestMoveSubmit => none,
            Self::PlacementGuestMoveStatus | Self::SwarmsList | Self::SwarmsCreate => none,
            Self::SwarmsGet | Self::SwarmsMembers | Self::SwarmsBoardPost => none,
            Self::SwarmsVerdicts | Self::SwarmsWatchdog | Self::SwarmsFailover => none,
            Self::ReconcilePlan | Self::WorkloadIdentityToken | Self::TokensList => none,
            Self::TokensCreate | Self::TokensRevoke | Self::ApprovalsList => none,
            Self::ApprovalsApprove | Self::RemediatePlan | Self::ConfigReload => none,
            Self::RemediateApply | Self::ComputeScalePlan | Self::ComputeScaleApply => none,
            Self::MergeTrainStatus | Self::MergeTrainEnqueue | Self::MergeTrainDequeue => none,
            Self::MergeTrainPause | Self::MergeTrainResume | Self::MergeTrainReorder => none,
            Self::MergeTrainFlush
            | Self::MergeTrainAttachDerivation
            | Self::MergeTrainRecordProof => none,
            Self::ProjectsList | Self::ProjectsEnroll => none,
            Self::ProjectsRemove | Self::ProjectsSyncCairns | Self::CairnCreate => none,
            Self::CairnArtifact | Self::CairnValidate | Self::CairnDepend => none,
            Self::CairnPromote | Self::CairnArchive | Self::Whoami => none,
            Self::MachinesWindowsControlGet | Self::MachinesWindowsControlAcquire => none,
            Self::MachinesWindowsControlRelease | Self::PresenceList => none,
            Self::PresenceHeartbeat | Self::FairnessStatus | Self::SlurmStatus => none,
            Self::SlurmSubmit | Self::SlurmJobGet | Self::SlurmJobCancel => none,
            Self::SlurmCairnDagLaunch | Self::HcConnectionsList => none,
            Self::HcConnectionsRegister | Self::HcConnectionsRemove => none,
            Self::MachinesForget | Self::WatchdogProbe => none,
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
    pub fn lookup(method: crate::rpc_registry::HttpMethod, path: &str) -> Option<Self> {
        let spec = crate::rpc_registry::lookup_rpc(method, path)?;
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
                    if !validate_segment(self, template_seg, concrete_seg) {
                        return false;
                    }
                }
                (None, None) => return true,
                (Some(_), None) | (None, Some(_)) => return false,
            }
        }
    }
}

fn validate_segment(
    route: super::codes::FleetRpcId,
    template_seg: &str,
    concrete_seg: &str,
) -> bool {
    if let Some(param_name) = template_seg
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    {
        let Some(validator) = super::forms::ParamValidator::for_param(route, param_name) else {
            return false;
        };
        validator.validate(concrete_seg)
    } else {
        template_seg == concrete_seg
    }
}

pub(super) const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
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
