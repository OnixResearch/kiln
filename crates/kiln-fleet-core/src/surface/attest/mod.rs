//! Sealed proof-carrying action witnesses (`no_std + alloc`).
//!
//! "Parse, don't validate" for every mutating cockpit, CLI, Web, GUI, and Fleet
//! action: every [`VerifiedAction<T>`] wraps a **private** payload and exposes
//! neither `Default` nor a public constructor. The only way to mint a witness is
//! through a `prove_*` function in this module, making impossible or doomed
//! mutating actions a compile-time error across all surfaces.

mod flow;
mod lanes;
mod ops;
mod primer;
#[cfg(test)]
mod suite;

pub use self::flow::{
    AttemptInterruptPayload, AttemptPromptPayload, HcConnectionRegisterPayload,
    HcConnectionRemovePayload, MergeTrainDequeuePayload, MergeTrainEnqueueInput,
    MergeTrainEnqueuePayload, MergeTrainFlushInput, MergeTrainFlushPayload, MergeTrainPausePayload,
    MergeTrainReorderInput, MergeTrainReorderPayload, MergeTrainResumePayload,
    PaneControlAcquireInput, PaneControlAcquirePayload, PaneControlHolder,
    PaneControlReleasePayload, PaneInputKind, PaneWindowInputPayload, PaneWindowInputSpec,
    VerifiedAttemptInterrupt, VerifiedAttemptPrompt, VerifiedHcConnectionRegister,
    VerifiedHcConnectionRemove, VerifiedMergeTrainDequeue, VerifiedMergeTrainEnqueue,
    VerifiedMergeTrainFlush, VerifiedMergeTrainPause, VerifiedMergeTrainReorder,
    VerifiedMergeTrainResume, VerifiedPaneControlAcquire, VerifiedPaneControlRelease,
    VerifiedPaneWindowInput, prove_attempt_interrupt, prove_attempt_prompt,
    prove_hc_connection_register, prove_hc_connection_remove, prove_merge_train_dequeue,
    prove_merge_train_enqueue, prove_merge_train_flush, prove_merge_train_pause,
    prove_merge_train_reorder, prove_merge_train_resume, prove_pane_control_acquire,
    prove_pane_control_release, prove_pane_window_input,
};
pub use self::lanes::{
    CairnArchivePayload, CairnArtifactUpdateInput, CairnArtifactUpdatePayload, CairnCreateInput,
    CairnCreatePayload, CairnDependInput, CairnDependPayload, CairnPromoteInput,
    CairnPromotePayload, CairnValidatePayload, ProjectEnrollPayload, ProjectRemovePayload,
    ProjectsSyncCairnsPayload, SlurmCairnDagInput, SlurmCairnDagLaunchPayload,
    SlurmCairnDagPlanPayload, VerifiedCairnArchive, VerifiedCairnArtifactUpdate,
    VerifiedCairnCreate, VerifiedCairnDepend, VerifiedCairnPromote, VerifiedCairnValidate,
    VerifiedProjectEnroll, VerifiedProjectRemove, VerifiedProjectsSyncCairns,
    VerifiedSlurmCairnDagLaunch, VerifiedSlurmCairnDagPlan, prove_cairn_archive,
    prove_cairn_artifact_update, prove_cairn_create, prove_cairn_depend, prove_cairn_promote,
    prove_cairn_validate, prove_project_enroll, prove_project_remove, prove_projects_sync_cairns,
    prove_slurm_cairn_dag_launch, prove_slurm_cairn_dag_plan,
};
pub use self::ops::{
    ClaimReleasePayload, ClaimRenewInput, ClaimRenewPayload, ComputeScaleApplyPayload,
    DispatchTogglePayload, FinalizerForceClearInput, FinalizerForceClearPayload,
    LivePolicyReloadMode, LivePolicyReloadPayload, MachineDrainPayload, MachinePausePayload,
    MachineResumePayload, OperatorCapabilityPayload, PrApprovalDecisionInput,
    PrApprovalDecisionPayload, RemediationApplyPayload, SessionRenewPayload, SlurmCancelPayload,
    SlurmReadiness, SlurmSubmitInput, SlurmSubmitPayload, TokenRevokePayload, VerifiedClaimRelease,
    VerifiedClaimRenew, VerifiedComputeScaleApply, VerifiedDispatchToggle,
    VerifiedFinalizerForceClear, VerifiedLivePolicyReload, VerifiedMachineDrain,
    VerifiedMachinePause, VerifiedMachineResume, VerifiedOperatorCapability,
    VerifiedPrApprovalDecision, VerifiedRemediationApply, VerifiedSessionRenew,
    VerifiedSlurmCancel, VerifiedSlurmSubmit, VerifiedTokenRevoke, VerifiedWorkAdmit,
    VerifiedWorkBudgetReset, VerifiedWorkCancel, VerifiedWorkPromoteFleet,
    VerifiedWorkReprioritize, WorkAdmitInput, WorkAdmitPayload, WorkBudgetResetPayload,
    WorkCancelPayload, WorkPromoteFleetPayload, WorkReprioritizePayload, prove_claim_release,
    prove_claim_renew, prove_compute_scale_apply, prove_dispatch_toggle,
    prove_finalizer_force_clear, prove_live_policy_reload, prove_machine_drain,
    prove_machine_pause, prove_machine_resume, prove_operator_capability,
    prove_pr_approval_decision, prove_remediation_apply, prove_session_renew, prove_slurm_cancel,
    prove_slurm_submit, prove_token_revoke, prove_work_admit, prove_work_budget_reset,
    prove_work_cancel, prove_work_promote_fleet, prove_work_reprioritize,
};
pub use self::primer::{
    ALLOWED_CAIRN_AGENT_KINDS, ActionBlock, CairnAgentKind, CallerAuthContext,
    DEFAULT_CAIRN_DAG_AGENT_KIND, MAX_ACTION_TEXT_BYTES, MAX_ATTEMPT_PROMPT_BYTES,
    MAX_CAIRN_ARTIFACT_BYTES, MAX_CAIRN_DEPS, MAX_HC_CONNECTION_ID_BYTES, MAX_HC_HOST_BYTES,
    MAX_PANE_INPUT_BYTES, MAX_SLURM_ARG_BYTES, MAX_SLURM_COMMAND_ARGS, MAX_SLURM_CPUS_LIMIT,
    MAX_SLURM_JOB_LABEL_BYTES, MAX_SLURM_MEMORY_MB_LIMIT, MAX_SLURM_PARTITION_BYTES,
    MAX_SLURM_TIME_LIMIT_MINUTES, MAX_WORK_ATTEMPTS_BOUND, MIN_SLURM_MEMORY_MB, VerifiedAction,
    is_pane_control_path, normalize_cairn_agent_kind, parse_finalizer_key, required_token_action,
    slurm_job_state_is_terminal,
};
