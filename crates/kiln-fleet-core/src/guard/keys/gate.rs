use alloc::string::ToString;

/// Evaluate whether a pull-request author association is auto-trusted.
#[must_use]
pub fn evaluate_pr_trust(
    association: super::AuthorAssociation,
    trusted: &[super::AuthorAssociation],
) -> bool {
    association != super::AuthorAssociation::None && trusted.contains(&association)
}

fn validate_pr_approval_input(
    input: &super::CreatePrApprovalInput<'_>,
) -> crate::types::CoreResult<()> {
    if !super::check::is_valid_repository(input.repository) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_repository",
            "repository",
            "repository must be a valid `owner/repo` slug",
        ));
    }
    if input.pull_request_number == 0 {
        return Err(crate::support::refusal(
            "fleet_pr_approval_number",
            "pull_request_number",
            "pull request number must be positive",
        ));
    }
    if !crate::support::bounded_token(input.candidate_id, super::MAX_PR_FIELD_BYTES) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_candidate",
            "candidate_id",
            "candidate_id must be bounded ASCII graphic text",
        ));
    }
    if !crate::support::bounded_token(input.revision, super::MAX_PR_FIELD_BYTES) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_revision",
            "revision",
            "revision must be bounded ASCII graphic text",
        ));
    }
    if !crate::support::bounded_line(input.author, super::MAX_TOKEN_OWNER_BYTES) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_author",
            "author",
            "author must be non-empty single-line text within byte bound",
        ));
    }
    Ok(())
}

/// Create a pending [`super::PrApprovalRecord`] bound to an exact `candidate_id` and `revision`.
///
/// # Errors
/// Refuses malformed repository names, zero PR numbers, or invalid/oversized
/// candidate, revision, or author strings.
pub fn create_pr_approval(
    input: &super::CreatePrApprovalInput<'_>,
) -> crate::types::CoreResult<super::PrApprovalRecord> {
    validate_pr_approval_input(input)?;

    let mut id_bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut id_bytes, super::PR_APPROVAL_ID_DOMAIN, "domain")?;
    crate::support::push_field(
        &mut id_bytes,
        &input.repository.to_ascii_lowercase(),
        "repository",
    )?;
    crate::support::push_field(
        &mut id_bytes,
        &input.pull_request_number.to_string(),
        "pull_request_number",
    )?;
    crate::support::push_field(&mut id_bytes, input.candidate_id, "candidate_id")?;
    crate::support::push_field(&mut id_bytes, input.revision, "revision")?;
    crate::support::push_field(&mut id_bytes, input.author, "author")?;
    crate::support::push_field(&mut id_bytes, input.association.as_tag(), "association")?;
    crate::support::push_field(&mut id_bytes, &input.now_ms.to_string(), "created_ms")?;
    let approval_id = crate::support::content_identity(&id_bytes)?
        .as_str()
        .to_string();

    Ok(super::PrApprovalRecord {
        approval_id,
        repository: input.repository.to_string(),
        pull_request_number: input.pull_request_number,
        candidate_id: input.candidate_id.to_string(),
        revision: input.revision.to_string(),
        author: input.author.to_string(),
        association: input.association,
        status: super::PrApprovalStatus::Pending,
        decided_by: None,
        decided_ms: None,
        reason: None,
        created_ms: input.now_ms,
    })
}

/// Decide a pending [`super::PrApprovalRecord`], requiring `Admin | RepoWriter` role and
/// an exact `expected_candidate_id` match to prevent TOCTOU approval across pushed commits.
///
/// # Errors
/// Refuses unauthorized approver roles, invalid approver or reason text, already-decided
/// records, and stale `expected_candidate_id` values.
pub fn decide_pr_approval(
    record: &super::PrApprovalRecord,
    input: &super::DecidePrApprovalInput<'_>,
) -> crate::types::CoreResult<super::PrApprovalRecord> {
    if !matches!(
        input.approver_role,
        super::TokenRole::Admin | super::TokenRole::RepoWriter
    ) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_forbidden",
            "approver_role",
            "approver role must be admin or repo_writer",
        ));
    }
    if !crate::support::bounded_line(input.approver, super::MAX_TOKEN_OWNER_BYTES) {
        return Err(crate::support::refusal(
            "fleet_pr_approval_approver",
            "approver",
            "approver must be non-empty single-line text within byte bound",
        ));
    }
    if record.status != super::PrApprovalStatus::Pending {
        return Err(crate::support::refusal(
            "fleet_pr_approval_already_decided",
            "status",
            "pr approval record has already been decided",
        ));
    }
    if !crate::support::bounded_token(input.expected_candidate_id, super::MAX_PR_FIELD_BYTES)
        || record.candidate_id != input.expected_candidate_id
    {
        return Err(crate::support::refusal(
            "fleet_pr_approval_candidate_mismatch",
            "expected_candidate_id",
            "expected candidate_id does not match approval record candidate_id",
        ));
    }
    if let Some(reason_text) = input.reason
        && !crate::support::bounded_line(reason_text, super::MAX_APPROVAL_REASON_BYTES)
    {
        return Err(crate::support::refusal(
            "fleet_pr_approval_reason",
            "reason",
            "approval reason must be non-empty single-line text within byte bound",
        ));
    }

    let mut updated = record.clone();
    updated.status = if input.approve {
        super::PrApprovalStatus::Approved
    } else {
        super::PrApprovalStatus::Rejected
    };
    updated.decided_by = Some(input.approver.to_string());
    updated.decided_ms = Some(input.now_ms);
    updated.reason = input.reason.map(ToString::to_string);
    Ok(updated)
}
