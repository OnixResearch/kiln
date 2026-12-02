//! Reviewed `kiln-implementer` CLI subcommand entry points.

pub(super) const ENTRIES: &[crate::guard::authz::EntryPoint] = &[
    // Source intake loops: they admit work and never claim or dispatch.
    super::operator(super::IMPLEMENTER_CLI, "drain"),
    super::operator(super::IMPLEMENTER_CLI, "run"),
    super::operator(super::IMPLEMENTER_CLI, "poll"),
    super::operator(super::IMPLEMENTER_CLI, "poll-run"),
    super::operator(super::IMPLEMENTER_CLI, "drain-runbooks"),
    super::operator(super::IMPLEMENTER_CLI, "poll-runbooks"),
    super::observe(super::IMPLEMENTER_CLI, "policy-check"),
    super::observe(super::IMPLEMENTER_CLI, "status"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "claim",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "cancel",
        kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "renew",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "reserve",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "reserve-plan",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "start",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::reconcile(
        super::IMPLEMENTER_CLI,
        "reconcile",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "handoff",
        kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "capture-candidate",
        kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
    ),
    // Writes a verification profile file; touches no ledger.
    super::operator(super::IMPLEMENTER_CLI, "prepare-verification-profile"),
    super::operator(super::IMPLEMENTER_CLI, "prepare-needs"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "prepare-publication",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "publish",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "prepare-stack-publication",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "publish-stack",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "recover-stack-integration",
        kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand,
    ),
    super::observe(super::IMPLEMENTER_CLI, "stack-gate"),
    // Refuses unconditionally; performs nothing.
    super::observe(super::IMPLEMENTER_CLI, "land"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "recover-integration",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "close-source",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::observe(super::IMPLEMENTER_CLI, "source-status"),
    super::operator(super::IMPLEMENTER_CLI, "metrics"),
    super::observe(super::IMPLEMENTER_CLI, "metrics-report"),
    super::operator(super::IMPLEMENTER_CLI, "recover"),
    super::operator(super::IMPLEMENTER_CLI, "reconcile-termination"),
    super::operator(super::IMPLEMENTER_CLI, "attach-needs"),
    super::observe(super::IMPLEMENTER_CLI, "needs"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "admission",
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
    ),
    super::protected(
        super::IMPLEMENTER_CLI,
        "admission",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::operator(super::IMPLEMENTER_CLI, "admission"),
    super::observe(super::IMPLEMENTER_CLI, "admission-status"),
    super::observe(super::IMPLEMENTER_CLI, "admission-explanation"),
    super::operator(super::IMPLEMENTER_CLI, "host-owner-admit"),
    super::operator(super::IMPLEMENTER_CLI, "host-owner-observe"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "host-owner-reserve",
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    ),
    super::operator(super::IMPLEMENTER_CLI, "host-owner-release"),
    super::operator(super::IMPLEMENTER_CLI, "campaign"),
    super::protected(
        super::IMPLEMENTER_CLI,
        "observe-cairn-lifecycle",
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    ),
    super::observe(super::IMPLEMENTER_CLI, "inspect-work"),
    super::observe(super::IMPLEMENTER_CLI, "inspect-attempt"),
    super::operator(super::IMPLEMENTER_CLI, "plan-review"),
    super::observe(super::IMPLEMENTER_CLI, "plan-feedback"),
    super::observe(super::IMPLEMENTER_CLI, "plan-review-receipt"),
];
