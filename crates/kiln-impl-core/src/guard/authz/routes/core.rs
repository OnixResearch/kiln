//! Reviewed core `Implementer` entry points.

pub(super) const ENTRIES: &[crate::guard::authz::EntryPoint] = &[
    // ── Implementer: composition (lib.rs, authority_config.rs) ──
    super::operator(super::LIB, "open"),
    super::operator(super::LIB, "open_wal"),
    super::operator(super::LIB, "from_pooled"),
    super::observe(super::LIB, "into_pooled"),
    super::operator(super::LIB, "set_authority"),
    super::operator(super::LIB, "select_local_operator"),
    super::operator(super::LIB, "open_with_local_operator"),
    super::operator(super::LIB, "open_with_authority"),
    // A query-only connection under the absent profile: every mutating method
    // fails inside SQLite, and no protected operation can admit.
    super::observe(super::LIB, "open_read_only"),
    super::observe(super::LIB, "open_read_only_snapshot"),
    super::operator(super::CONFIG, "select_authority"),
    // A fixed clock only makes currentness reproducible; it never creates authority.
    super::operator(super::LIB, "set_clock_ms"),
    // The mirror runs after committed transitions; overlap can only defer a claim.
    super::operator(super::LIB, "set_mirror"),
    super::operator(super::LIB, "set_overlap"),
    super::observe(super::LIB, "persisted_authority_decisions"),
    super::observe(super::LIB, "authority_decisions"),
    // ── Implementer: source intake and operator ledger maintenance ──
    // Enrollment-gated intake; supersession only ends older attempts.
    super::operator(super::LIB, "admit"),
    super::operator(super::LIB, "admit_with_supersession"),
    super::operator(super::LIB, "admit_cairn_snapshot_batch"),
    super::operator(super::LIB, "admit_operator_work"),
    super::operator(super::LIB, "reprioritize_work"),
    super::operator(super::LIB, "reset_work_budget"),
    super::operator(super::LIB, "promote_work_fleet"),
    super::operator(super::LIB, "cancel_work"),
    super::operator(super::LIB, "compact_work_ledger"),
    super::operator(super::LIB, "supersede"),
    // Expires ended leases; it never extends or grants one.
    super::operator(super::LIB, "recover"),
    super::operator(super::LIB, "attach_work_needs"),
    super::operator(super::LIB, "plan_review"),
    // ── Implementer: claims ──
    super::protected(
        super::LIB,
        "claim_next",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::LIB,
        "claim_next_deferred",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::LIB,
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
        super::LIB,
        "reserve_dispatch",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::LIB,
        "reserve_dispatch_plan",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::LIB,
        "authorize_dispatch_plan",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::LIB,
        "start_execution",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::operator(super::CAMPAIGN, "bind_campaign_request"),
    super::reconcile(
        super::LIB,
        "begin_dispatch_transport",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "begin_dispatch_transport_sending",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "reconcile_dispatch",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "settle_dispatch_without_execution",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "reconcile_unknown",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "record_worker_observation",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "observe_metrics",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "record_metrics",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "produce_candidate",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "fail",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::LIB,
        "block",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::observe(super::LIB, "authorize_current"),
    super::observe(super::LIB, "active_work"),
    super::observe(super::LIB, "work_needs"),
    super::observe(super::LIB, "dispatch_launch"),
    super::observe(super::LIB, "dispatch_request"),
    super::observe(super::LIB, "dispatch_plan"),
    super::observe(super::LIB, "dispatch_requires_recovery"),
    super::observe(super::LIB, "dispatch_reservation"),
    super::observe(super::LIB, "swarm_snapshots"),
    super::observe(super::LIB, "metrics"),
    super::observe(super::LIB, "metrics_report"),
    super::observe(super::LIB, "dispatch_record"),
    super::observe(super::CAMPAIGN, "campaign_request_binding"),
    // ── Implementer: candidate, verification and cancellation ──
    super::protected(
        super::LIB,
        "admit_candidate_handoff",
        kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
    ),
    super::protected(
        super::LIB,
        "record_verification",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::reconcile(
        super::LIB,
        "begin_verification",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::reconcile(
        super::LIB,
        "record_verification_outcome",
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
    ),
    super::protected(
        super::LIB,
        "cancel",
        kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel,
    ),
    super::observe(super::LIB, "candidate_handoff"),
    super::observe(super::LIB, "verification_receipt"),
];
