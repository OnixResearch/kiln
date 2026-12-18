//! Shared `#![no_std]` + `alloc` typed wire DTOs and bounded parse-don't-validate
//! newtypes for the Fleet `/v1/*` HTTP/JSON API.
//!
//! Both the `kiln-fleet` server and external clients (such as `kiln-cockpit-gui`
//! and `kiln-web-service`) compile against these exact types so wire schemas,
//! numeric/string bounds, and field omissions (such as never serializing raw
//! `terminal_title`) are enforced at compile time rather than drifted at runtime.

#[cfg(test)]
mod checks;
mod parta;
mod partb;
mod partc;

pub(crate) const fn zero_usize() -> usize {
    0
}

pub use parta::{
    AttemptBudget, CairnChangeId, DEFAULT_OPERATOR_ATTEMPT_BUDGET, DEFAULT_OPERATOR_WORK_PRIORITY,
    HC_CONNECTION_ALL_ID, HcConnectionId, HexIdentity, MachineLabel, PaneHandle, RepoSlug,
    SlurmJobId, TenantId, WorkPriority,
};
pub use partb::{
    AttemptLifecycleState, CairnArchiveRequest, CairnArtifactKind, CairnArtifactRequest,
    CairnAutoImportSummaryDto, CairnChangeDetailDto, CairnChangeSummaryDto, CairnCreateRequest,
    CairnDependAction, CairnDependRequest, CairnPromoteRequest, CairnStage, CairnTaskItemDto,
    CairnValidateRequest, CairnValidationResultDto, MergeTrainAllowlistRuleDto,
    MergeTrainAttachDerivationRequest, MergeTrainConflictLocationDto, MergeTrainDequeueRequest,
    MergeTrainDerivationInput, MergeTrainEntryDto, MergeTrainEventDto, MergeTrainFlushRequest,
    MergeTrainMetricsDto, MergeTrainNextBatchPreviewDto, MergeTrainPathMatchRuleDto,
    MergeTrainPauseRequest, MergeTrainPolicySummaryDto, MergeTrainQueuedEntryDto,
    MergeTrainRecordProofRequest, MergeTrainResumeRequest, MergeTrainSkippedPrPreviewDto,
    MergeTrainStatusDto, ProjectEnrollRequest, ProjectMode, ProjectRecordDto, ProjectRemoveRequest,
    ProjectSource, ProjectsSyncCairnsRequest, ProjectsSyncCairnsResponse, WireHerdrPane,
    WirePaneScroll, WorkAdmitRequest, WorkCancelRequest, WorkPriorityRequest,
    WorkPromoteFleetRequest, WorkResetBudgetRequest,
};
pub use partc::{
    BulkWindowsHostDto, BulkWindowsResponse, CallerWhoamiDto, FairnessStatusDto,
    HcConnectionProfileDto, HcConnectionRegisterRequest, HcConnectionRemoveRequest,
    HcConnectionScope, HcConnectionsListResponse, PaneControlAcquireRequest,
    PaneControlReleaseRequest, PaneControlStateDto, PresenceEntryDto, PresenceHeartbeatRequest,
    RenewSessionRequest, RenewSessionResponse, RenewedClaimSummaryDto, SlurmCairnDagLaunchRequest,
    SlurmCairnDagLaunchResponse, SlurmCairnDagNodeDto, SlurmCancelRequest, SlurmClusterStatusDto,
    SlurmJobDetailDto, SlurmJobSummaryDto, SlurmPartitionDto, SlurmSubmitRequest, TenantUsageDto,
    WindowSendKeysRequest, WindowSendTextRequest,
};
