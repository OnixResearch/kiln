//! Reviewed core `Implementer` entry points.

pub(super) const ENTRIES: &[crate::guard::authz::EntryPoint] = &[
    // ── Implementer: composition (lib.rs, authority_config.rs) ──
    super::operator(super::OPEN_LEDGER, "open"),
    super::operator(super::OPEN_LEDGER, "open_wal"),
    super::operator(super::OPEN_LEDGER, "from_pooled"),
    super::observe(super::OPEN_LEDGER, "into_pooled"),
    super::operator(super::OPEN_LEDGER, "set_authority"),
    super::operator(super::OPEN_LEDGER, "select_local_operator"),
    super::operator(super::OPEN_LEDGER, "open_with_local_operator"),
    super::operator(super::OPEN_LEDGER, "open_with_authority"),
    // A query-only connection under the absent profile: every mutating method
    // fails inside SQLite, and no protected operation can admit.
    super::observe(super::OPEN_LEDGER, "open_read_only"),
    super::observe(super::OPEN_LEDGER, "open_read_only_snapshot"),
    super::operator(super::CONFIG, "select_authority"),
    // A fixed clock only makes currentness reproducible; it never creates authority.
    super::operator(super::OPEN_LEDGER, "set_clock_ms"),
    // The mirror runs after committed transitions; overlap can only defer a claim.
    super::operator(super::CLAIM_DISPATCH, "set_mirror"),
    super::operator(super::CLAIM_DISPATCH, "set_overlap"),
    super::observe(super::OPEN_LEDGER, "persisted_authority_decisions"),
    super::observe(super::OPEN_LEDGER, "authority_decisions"),
    // ── Implementer: source intake and operator ledger maintenance ──
    // Enrollment-gated intake; supersession only ends older attempts.
    super::operator(super::WORK_ADMISSION, "admit"),
    super::operator(super::WORK_ADMISSION, "admit_with_supersession"),
    super::operator(super::WORK_ADMISSION, "admit_cairn_snapshot_batch"),
    super::operator(super::WORK_ADMISSION, "admit_operator_work"),
    super::operator(super::WORK_ADMISSION, "reprioritize_work"),
    super::operator(super::WORK_ADMISSION, "reset_work_budget"),
    super::operator(super::WORK_ADMISSION, "promote_work_fleet"),
    super::operator(super::WORK_ADMISSION, "cancel_work"),
    super::operator(super::WORK_ADMISSION, "compact_work_ledger"),
    super::operator(super::ATTEMPT_OUTCOMES, "supersede"),
    // Expires ended leases; it never extends or grants one.
    super::operator(super::ATTEMPT_OUTCOMES, "recover"),
    super::operator(super::CLAIM_DISPATCH, "attach_work_needs"),
    super::operator(super::OPERATOR_RECORDS, "plan_review"),
    // ── Implementer: claims ──
    super::protected(
        super::CLAIM_DISPATCH,
        "claim_next",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::CLAIM_DISPATCH,
        "claim_next_deferred",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::CLAIM_DISPATCH,
        "renew",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew,
    ),
    super::protected(
        super::ADMISSION,
        "claim_exact_winner",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::CAMPAIGN,
        "claim_campaign_work",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    // ── Implementer: admission ledger ──
    // Claim and ClaimExact admit ClaimAcquire, Request admits Dispatch, every
    // other command is operator ledger maintenance.
    super::protected(
        super::ADMISSION,
        "admission_apply",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::ADMISSION,
        "admission_apply",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::operator(super::ADMISSION, "admission_apply"),
    super::protected(
        super::ADMISSION,
        "admission_before_transport",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::ADMISSION,
        "admission_reserve_with_owner",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ADMISSION,
        "admission_execution_observed",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ADMISSION,
        "admission_settle_observed_draw",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    // Withdraws a queued admission item through its owner; ending the attempt
    // itself is `cancel` (AttemptCancel).
    super::operator(super::ADMISSION, "admission_cancel_with_owner"),
    super::observe(super::ADMISSION, "admission_snapshot"),
    super::operator(super::HOST_OWNER, "host_owner_admit"),
    super::operator(super::HOST_OWNER, "host_owner_observe"),
    super::protected(
        super::HOST_OWNER,
        "host_owner_reserve",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::HOST_OWNER,
        "host_owner_release",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    // ── Implementer: dispatch ──
    super::protected(
        super::CLAIM_DISPATCH,
        "reserve_dispatch",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::CLAIM_DISPATCH,
        "reserve_dispatch_plan",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::CLAIM_DISPATCH,
        "authorize_dispatch_plan",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::CLAIM_DISPATCH,
        "start_execution",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::operator(super::CAMPAIGN, "bind_campaign_request"),
    super::reconcile(
        super::CLAIM_DISPATCH,
        "begin_dispatch_transport",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::CLAIM_DISPATCH,
        "begin_dispatch_transport_sending",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::CLAIM_DISPATCH,
        "reconcile_dispatch",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::CLAIM_DISPATCH,
        "settle_dispatch_without_execution",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::CLAIM_DISPATCH,
        "reconcile_unknown",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "record_worker_observation",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "observe_metrics",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "record_metrics",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "produce_candidate",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "fail",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "block",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::observe(super::CLAIM_DISPATCH, "authorize_current"),
    super::observe(super::CLAIM_DISPATCH, "active_work"),
    super::observe(super::CLAIM_DISPATCH, "work_needs"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_launch"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_request"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_plan"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_requires_recovery"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_reservation"),
    super::observe(super::CLAIM_DISPATCH, "swarm_snapshots"),
    super::observe(super::ATTEMPT_OUTCOMES, "metrics"),
    super::observe(super::ATTEMPT_OUTCOMES, "metrics_report"),
    super::observe(super::CLAIM_DISPATCH, "dispatch_record"),
    super::observe(super::CAMPAIGN, "campaign_request_binding"),
    // ── Implementer: candidate, verification and cancellation ──
    super::protected(
        super::ATTEMPT_OUTCOMES,
        "admit_candidate_handoff",
        kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
    ),
    super::protected(
        super::ATTEMPT_OUTCOMES,
        "record_verification",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "begin_verification",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::reconcile(
        super::ATTEMPT_OUTCOMES,
        "record_verification_outcome",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::protected(
        super::ATTEMPT_OUTCOMES,
        "cancel",
        kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel,
    ),
    super::observe(super::ATTEMPT_OUTCOMES, "candidate_handoff"),
    super::observe(super::ATTEMPT_OUTCOMES, "verification_receipt"),
];
