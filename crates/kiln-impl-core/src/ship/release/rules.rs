//! Admission rules for publication plans and observed integration receipts.

/// Admit a publication plan for an exactly verified attempt.
// r[impl kiln.implementation.publication]
pub fn admit_publication_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    verification: &crate::CandidateVerification,
    plan: &super::model::PublicationPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff_identity = crate::admit_candidate_handoff(work, attempt, handoff)?;
    let verification_identity =
        crate::admit_candidate_verification(work, attempt, handoff, verification)?;
    let stored = attempt.verification.as_ref().ok_or_else(|| {
        super::codec::refusal(
            "implementation_publication_verification",
            "publication.verification",
            "publication requires a retained verification receipt",
        )
    })?;
    let work_identity = work.identity()?;
    if attempt.phase != crate::AttemptPhase::Verified
        || attempt.handoff.as_ref() != Some(handoff)
        || attempt.candidate.as_ref() != Some(&handoff.candidate)
        || stored != verification
        || plan.handoff != handoff_identity
        || plan.verification != verification_identity
        || !plan_fields_match(work, attempt, handoff, &work_identity, plan)
    {
        return Err(super::codec::refusal(
            "implementation_publication_binding",
            "publication.plan",
            "publication plan does not bind the exact verified candidate and branch",
        ));
    }
    plan.base.validate()?;
    plan.candidate.validate()?;
    plan.tree.validate()?;
    encode_plan_identity(plan)
}

fn plan_fields_match(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    work_identity: &crate::types::ContentId,
    plan: &super::model::PublicationPlan,
) -> bool {
    plan.schema == super::model::PUBLICATION_SCHEMA
        && plan.work_identity == *work_identity
        && plan.work_revision == work.revision
        && plan.attempt == attempt.identity
        && plan.fence == attempt.fence
        && plan.repository == work.repository
        && super::github_repository(&plan.repository)
        && super::bounded_branch(&plan.base_branch)
        && Some(&plan.base) == handoff.base.as_ref()
        && plan.candidate == handoff.candidate
        && plan.tree == handoff.tree
        && plan.branch == super::codec::branch_for(work_identity, &attempt.identity)
        && matches!(
            work.terminal_policy,
            crate::TerminalPolicy::VerifiedPullRequest | crate::TerminalPolicy::VerifiedIntegrated
        )
        && super::bounded(&plan.title, super::model::MAX_TITLE_BYTES)
        && super::bounded(&plan.body, super::model::MAX_BODY_BYTES)
}

fn encode_plan_identity(
    plan: &super::model::PublicationPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::codec::push_str_into(&mut bytes, super::model::PUBLICATION_SCHEMA)?;
    for value in [
        plan.work_identity.as_str(),
        plan.attempt.as_str(),
        plan.handoff.as_str(),
        plan.verification.as_str(),
        &plan.repository,
        plan.branch.as_str(),
    ] {
        super::codec::push_str_into(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&plan.work_revision.to_be_bytes());
    bytes.extend_from_slice(&plan.fence.to_be_bytes());
    super::codec::push_str_into(&mut bytes, &plan.base_branch)?;
    super::push_external(&mut bytes, &plan.base)?;
    super::push_external(&mut bytes, &plan.candidate)?;
    super::push_external(&mut bytes, &plan.tree)?;
    super::codec::push_str_into(&mut bytes, &plan.title)?;
    super::codec::push_str_into(&mut bytes, &plan.body)?;
    crate::content_identity(&bytes)
}

/// Admit one independently observed integration receipt for a published PR.
// r[impl kiln.implementation.integration]
pub fn admit_integration(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    record: &super::model::PublicationRecord,
    receipt: &super::model::IntegrationReceipt,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let pull_request = record.pull_request.as_ref().ok_or_else(|| {
        super::codec::refusal(
            "implementation_integration_pr",
            "integration.pull_request",
            "integration requires a retained pull request identity",
        )
    })?;
    let work_identity = work.identity()?;
    if !record_accepts_integration(work, attempt, &work_identity, record, receipt)
        || !receipt_matches_record(&work_identity, work.revision, record, pull_request, receipt)
    {
        return Err(super::codec::refusal(
            "implementation_integration_binding",
            "integration.receipt",
            "integration receipt does not bind the exact published candidate",
        ));
    }
    encode_integration_identity(receipt)
}

fn record_accepts_integration(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    work_identity: &crate::types::ContentId,
    record: &super::model::PublicationRecord,
    receipt: &super::model::IntegrationReceipt,
) -> bool {
    let publication = &record.plan;
    work.terminal_policy == crate::TerminalPolicy::VerifiedIntegrated
        && attempt.phase == crate::AttemptPhase::Verified
        && record.schema == super::model::PUBLICATION_SCHEMA
        && publication.work_identity == *work_identity
        && publication.work_revision == work.revision
        && publication.attempt == attempt.identity
        && publication.fence == attempt.fence
        && attempt.work_identity == publication.work_identity
        && attempt.work_revision == publication.work_revision
        && matches!(
            record.phase,
            super::model::PublicationPhase::PullRequestPublished
                | super::model::PublicationPhase::Integrated
                | super::model::PublicationPhase::SourceReconciled
        )
        && (record.phase == super::model::PublicationPhase::PullRequestPublished
            || record.integration.as_ref() == Some(receipt))
}

fn receipt_matches_record(
    work_identity: &crate::types::ContentId,
    work_revision: u64,
    record: &super::model::PublicationRecord,
    pull_request: &crate::types::ExternalRef,
    receipt: &super::model::IntegrationReceipt,
) -> bool {
    let publication = &record.plan;
    receipt.schema == super::model::INTEGRATION_SCHEMA
        && receipt.work_identity == *work_identity
        && receipt.work_revision == work_revision
        && receipt.attempt == publication.attempt
        && receipt.fence == publication.fence
        && receipt.handoff == publication.handoff
        && receipt.verification == publication.verification
        && receipt.candidate == publication.candidate
        && receipt.pull_request == *pull_request
        && receipt.base_ref == publication.base_branch
        && receipt.mapping.expected_base == publication.base
        && receipt.mapping.candidate_tree == publication.tree
        && receipt.mapping.landed_tree == publication.tree
        && super::codec::is_commit_identity(&receipt.merge_commit)
        && super::codec::is_commit_identity(&receipt.base_head)
}

fn encode_integration_identity(
    receipt: &super::model::IntegrationReceipt,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::codec::push_str_into(&mut bytes, super::model::INTEGRATION_SCHEMA)?;
    for value in [
        receipt.work_identity.as_str(),
        receipt.attempt.as_str(),
        receipt.handoff.as_str(),
        receipt.verification.as_str(),
        &receipt.base_ref,
    ] {
        super::codec::push_str_into(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&receipt.work_revision.to_be_bytes());
    bytes.extend_from_slice(&receipt.fence.to_be_bytes());
    for reference in [
        &receipt.candidate,
        &receipt.pull_request,
        &receipt.merge_commit,
        &receipt.base_head,
        &receipt.mapping.expected_base,
        &receipt.mapping.candidate_tree,
        &receipt.mapping.landed_tree,
    ] {
        super::push_external(&mut bytes, reference)?;
    }
    crate::content_identity(&bytes)
}
