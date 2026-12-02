//! Admission rules for non-PR native Git plans and receipts.

use alloc::string::ToString;

/// Admit a native route only for the exact currently verified candidate.
pub fn native_branch_operation_id(
    plan: &super::model::NativeGitPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    operation_identity(
        "branch",
        plan,
        &plan.branch_ref,
        plan.branch_expected_old.as_ref(),
    )
}

pub fn native_integration_operation_id(
    plan: &super::model::NativeGitPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    operation_identity(
        "integration",
        plan,
        &plan.target_ref,
        Some(&plan.expected_old_target),
    )
}

fn operation_identity(
    kind: &str,
    plan: &super::model::NativeGitPlan,
    destination: &str,
    expected_old: Option<&crate::types::ExternalRef>,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let bytes = serde_json::to_vec(&(
        super::model::NATIVE_GIT_SCHEMA,
        kind,
        &plan.work_identity,
        plan.work_revision,
        &plan.attempt,
        plan.fence,
        &plan.remote_identity,
        &plan.provider_profile,
        &plan.review,
        &plan.checks,
        &plan.policy,
        destination,
        expected_old,
        &plan.candidate,
        &plan.tree,
    ))
    .map_err(|_| {
        refusal(
            "implementation_native_git_encoding",
            "native_git.operation",
            "cannot encode native Git operation",
        )
    })?;
    crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
}

pub fn admit_native_git_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    verification: &crate::CandidateVerification,
    plan: &super::model::NativeGitPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff_id = crate::admit_candidate_handoff(work, attempt, handoff)?;
    let verification_id =
        crate::admit_candidate_verification(work, attempt, handoff, verification)?;
    if work.terminal_policy != crate::TerminalPolicy::VerifiedIntegrated
        || attempt.phase != crate::AttemptPhase::Verified
        || attempt.handoff.as_ref() != Some(handoff)
        || attempt.verification.as_ref() != Some(verification)
        || !plan_matches_attempt(work, attempt, &handoff_id, &verification_id, plan)?
        || !plan_refs_are_valid(handoff, plan)
    {
        return Err(refusal(
            "implementation_native_git_binding",
            "native_git.plan",
            "native Git plan does not bind the exact verified candidate, enrolled repository, distinct refs and current evidence",
        ));
    }
    validate_plan_objects(plan)?;
    if plan.branch_operation != native_branch_operation_id(plan)?
        || plan.integration_operation != native_integration_operation_id(plan)?
    {
        return Err(refusal(
            "implementation_native_git_operation",
            "native_git.plan.operation",
            "native Git operation identities do not bind this exact work/remote/ref/candidate",
        ));
    }
    let encoded = serde_json::to_vec(plan).map_err(|_| {
        refusal(
            "implementation_native_git_encoding",
            "native_git.plan",
            "cannot encode native Git plan",
        )
    })?;
    crate::types::ContentId::from_blake3_hex(blake3::hash(&encoded).to_hex().to_string())
}

fn plan_matches_attempt(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff_id: &crate::types::ContentId,
    verification_id: &crate::types::ContentId,
    plan: &super::model::NativeGitPlan,
) -> crate::types::CoreResult<bool> {
    Ok(plan.schema == super::model::NATIVE_GIT_SCHEMA
        && plan.work_identity == work.identity()?
        && plan.work_revision == work.revision
        && plan.attempt == attempt.identity
        && plan.fence == attempt.fence
        && plan.handoff == *handoff_id
        && plan.verification == *verification_id
        && plan.repository == work.repository)
}

fn plan_refs_are_valid(
    handoff: &crate::CandidateHandoff,
    plan: &super::model::NativeGitPlan,
) -> bool {
    let is_valid_ref = |reference: &str| {
        reference.starts_with("refs/")
            && !reference.contains("..")
            && !reference.chars().any(char::is_control)
    };
    plan.candidate == handoff.candidate
        && plan.tree == handoff.tree
        && handoff.base.as_ref() == Some(&plan.expected_old_target)
        && plan.branch_expected_old.is_none()
        && is_valid_ref(&plan.branch_ref)
        && is_valid_ref(&plan.target_ref)
        && plan.branch_ref != plan.target_ref
        && !plan.remote_identity.as_str().is_empty()
        && !plan.provider_profile.is_empty()
        && !plan.review.as_str().is_empty()
        && !plan.checks.as_str().is_empty()
        && !plan.policy.as_str().is_empty()
        && plan.branch_operation != plan.integration_operation
}

fn validate_plan_objects(plan: &super::model::NativeGitPlan) -> crate::types::CoreResult<()> {
    for reference in [&plan.expected_old_target, &plan.candidate, &plan.tree] {
        reference.validate()?;
    }
    if !is_commit_ref(&plan.expected_old_target)
        || !is_commit_ref(&plan.candidate)
        || plan.tree.provider_namespace.as_str() != "git"
        || plan.tree.native_kind.as_str() != "tree"
    {
        return Err(refusal(
            "implementation_native_git_objects",
            "native_git.plan",
            "native Git plan requires exact commit and tree object identities",
        ));
    }
    Ok(())
}

/// Admit only a read-back receipt matching the exact prepared plan and current fence.
pub fn admit_native_git_receipt(
    input: super::model::NativeGitReceiptInput<'_>,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let plan_bytes = serde_json::to_vec(input.plan).map_err(|_| {
        refusal(
            "implementation_native_git_encoding",
            "native_git.plan",
            "cannot encode native Git plan",
        )
    })?;
    let expected_plan_id =
        crate::types::ContentId::from_blake3_hex(blake3::hash(&plan_bytes).to_hex().to_string())?;
    if expected_plan_id != *input.plan_id {
        return Err(refusal(
            "implementation_native_git_plan_identity",
            "native_git.receipt.plan",
            "native Git receipt references a different plan identity",
        ));
    }
    if !receipt_matches_plan(&input)? {
        return Err(refusal(
            "implementation_native_git_receipt",
            "native_git.receipt",
            "native Git receipt is stale or does not prove the exact operation and remote result",
        ));
    }
    let bytes = serde_json::to_vec(input.receipt).map_err(|_| {
        refusal(
            "implementation_native_git_encoding",
            "native_git.receipt",
            "cannot encode native Git receipt",
        )
    })?;
    crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
}

fn receipt_matches_plan(
    input: &super::model::NativeGitReceiptInput<'_>,
) -> crate::types::CoreResult<bool> {
    let plan = input.plan;
    let receipt = input.receipt;
    Ok(input.current.authority
        && input.current.policy
        && input.current.review
        && receipt.schema == super::model::NATIVE_GIT_RECEIPT_SCHEMA
        && receipt.plan == *input.plan_id
        && receipt.work_identity == plan.work_identity
        && receipt.work_identity == input.work.identity()?
        && receipt.work_revision == input.work.revision
        && receipt.attempt == input.attempt.identity
        && receipt.fence == input.attempt.fence
        && receipt.fence == plan.fence
        && receipt.handoff == plan.handoff
        && receipt.verification == plan.verification
        && receipt.review == plan.review
        && receipt.checks == plan.checks
        && receipt.policy == plan.policy
        && receipt.repository == plan.repository
        && receipt.remote_identity == plan.remote_identity
        && receipt.provider_profile == plan.provider_profile
        && receipt.branch_ref == plan.branch_ref
        && receipt.target_ref == plan.target_ref
        && receipt.branch_expected_old == plan.branch_expected_old
        && receipt.expected_old_target == plan.expected_old_target
        && receipt.candidate == plan.candidate
        && receipt.tree == plan.tree
        && receipt.branch_operation == plan.branch_operation
        && receipt.integration_operation == plan.integration_operation
        && receipt.resulting_commit == plan.candidate
        && is_commit_ref(&receipt.resulting_commit))
}

fn is_commit_ref(reference: &crate::types::ExternalRef) -> bool {
    reference.provider_namespace.as_str() == "git"
        && reference.native_kind.as_str() == "commit"
        && matches!(reference.native_id.as_str().len(), 40 | 64)
        && reference
            .native_id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
}

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
