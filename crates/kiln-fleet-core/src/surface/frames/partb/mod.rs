//! Wire DTOs for Herdr panes, attempts, work queue, projects, Cairn, and merge train.

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;

pub use alpha::{
    AttemptLifecycleState, WireHerdrPane, WirePaneScroll, WorkAdmitRequest, WorkCancelRequest,
    WorkPriorityRequest, WorkPromoteFleetRequest, WorkResetBudgetRequest,
};
pub use beta::{
    CairnArtifactKind, CairnAutoImportSummaryDto, CairnDependAction, CairnStage, CairnTaskItemDto,
    ProjectEnrollRequest, ProjectMode, ProjectRecordDto, ProjectRemoveRequest, ProjectSource,
    ProjectsSyncCairnsRequest, ProjectsSyncCairnsResponse,
};
pub use delta::{
    MergeTrainAllowlistRuleDto, MergeTrainAttachDerivationRequest, MergeTrainDequeueRequest,
    MergeTrainDerivationInput, MergeTrainFlushRequest, MergeTrainMetricsDto,
    MergeTrainNextBatchPreviewDto, MergeTrainPathMatchRuleDto, MergeTrainPauseRequest,
    MergeTrainPolicySummaryDto, MergeTrainRecordProofRequest, MergeTrainResumeRequest,
    MergeTrainSkippedPrPreviewDto,
};
pub use epsilon::{
    MergeTrainConflictLocationDto, MergeTrainEntryDto, MergeTrainEventDto,
    MergeTrainQueuedEntryDto, MergeTrainStatusDto,
};
pub use gamma::{
    CairnArchiveRequest, CairnArtifactRequest, CairnChangeDetailDto, CairnChangeSummaryDto,
    CairnCreateRequest, CairnDependRequest, CairnPromoteRequest, CairnValidateRequest,
    CairnValidationResultDto,
};
