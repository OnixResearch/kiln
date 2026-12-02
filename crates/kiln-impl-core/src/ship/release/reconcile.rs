//! Admission rules for source-status close plans and observed receipts.

/// Admit a source-status close plan for an exactly integrated publication.
// r[impl kiln.implementation.source_status]
pub fn admit_source_status_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::model::SourceStatusPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    admit_source_status_plan_with(work, attempt, plan, false)
}

fn admit_source_status_plan_with(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::model::SourceStatusPlan,
    allow_reconciled: bool,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let record = attempt.publication.as_ref().ok_or_else(|| {
        super::codec::refusal(
            "implementation_source_status_publication",
            "source.plan",
            "source status requires a retained publication",
        )
    })?;
    let integration = record.integration.as_ref().ok_or_else(|| {
        super::codec::refusal(
            "implementation_source_status_integration",
            "source.plan",
            "source status requires a retained integration receipt",
        )
    })?;
    let integration_identity = super::rules::admit_integration(work, attempt, record, integration)?;
    if (!allow_reconciled && record.phase != super::model::PublicationPhase::Integrated)
        || plan.schema != super::model::SOURCE_STATUS_SCHEMA
        || plan.work_identity != work.identity()?
        || plan.work_revision != work.revision
        || plan.attempt != attempt.identity
        || plan.fence != attempt.fence
        || plan.integration != integration_identity
        || plan.action != super::model::SourceAction::Close
        || plan.expected_observed_revision == 0
        || plan.expected_observed_revision < plan.work_revision
        || !work.aliases.iter().any(|alias| alias == &plan.source)
        || plan.source.kind != crate::WorkSourceKind::GitHubIssue
        || work.terminal_policy != crate::TerminalPolicy::VerifiedIntegrated
    {
        return Err(super::codec::refusal(
            "implementation_source_status_plan",
            "source.plan",
            "source status plan does not bind the exact integrated work and source",
        ));
    }
    encode_source_status_plan(plan)
}

fn encode_source_status_plan(
    plan: &super::model::SourceStatusPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::codec::push_str_into(&mut bytes, super::model::SOURCE_STATUS_SCHEMA)?;
    for value in [
        plan.work_identity.as_str(),
        plan.attempt.as_str(),
        plan.integration.as_str(),
    ] {
        super::codec::push_str_into(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&plan.work_revision.to_be_bytes());
    bytes.extend_from_slice(&plan.fence.to_be_bytes());
    bytes.extend_from_slice(&plan.expected_observed_revision.to_be_bytes());
    super::codec::push_str_into(&mut bytes, plan.source.kind.as_str())?;
    super::push_external(&mut bytes, &plan.source.source)?;
    super::codec::push_str_into(&mut bytes, &plan.source.native_id)?;
    super::codec::push_str_into(&mut bytes, plan.source.version.as_str())?;
    crate::content_identity(&bytes)
}

/// Admit the independently observed closed source state.
// r[impl kiln.implementation.source_status]
pub fn admit_source_status_receipt(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::model::SourceStatusPlan,
    receipt: &super::model::SourceStatusReceipt,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let is_replay = attempt.publication.as_ref().is_some_and(|record| {
        record.phase == super::model::PublicationPhase::SourceReconciled
            && record.source_status.as_ref() == Some(receipt)
    });
    let plan_identity = admit_source_status_plan_with(work, attempt, plan, is_replay)?;
    if receipt.schema != super::model::SOURCE_STATUS_SCHEMA
        || receipt.work_identity != plan.work_identity
        || receipt.work_revision != plan.work_revision
        || receipt.attempt != plan.attempt
        || receipt.fence != plan.fence
        || receipt.integration != plan.integration
        || receipt.observed_revision != plan.expected_observed_revision
        || receipt.source != plan.source
        || receipt.state != "closed"
    {
        return Err(super::codec::refusal(
            "implementation_source_status_receipt",
            "source.receipt",
            "source status receipt does not bind the exact close plan",
        ));
    }
    encode_source_status_receipt(&plan_identity, receipt)
}

fn encode_source_status_receipt(
    plan_identity: &crate::types::ContentId,
    receipt: &super::model::SourceStatusReceipt,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::codec::push_str_into(&mut bytes, super::model::SOURCE_STATUS_SCHEMA)?;
    for value in [
        plan_identity.as_str(),
        receipt.work_identity.as_str(),
        receipt.attempt.as_str(),
        receipt.integration.as_str(),
        receipt.state.as_str(),
    ] {
        super::codec::push_str_into(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&receipt.work_revision.to_be_bytes());
    bytes.extend_from_slice(&receipt.fence.to_be_bytes());
    bytes.extend_from_slice(&receipt.observed_revision.to_be_bytes());
    super::codec::push_str_into(&mut bytes, receipt.source.kind.as_str())?;
    super::push_external(&mut bytes, &receipt.source.source)?;
    super::codec::push_str_into(&mut bytes, &receipt.source.native_id)?;
    super::codec::push_str_into(&mut bytes, receipt.source.version.as_str())?;
    crate::content_identity(&bytes)
}
