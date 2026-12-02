#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRenewPayload {
    pub session: alloc::string::String,
}
pub type VerifiedSessionRenew = crate::surface::attest::VerifiedAction<SessionRenewPayload>;

/// Prove that renewing all claims for a session is authorized with a non-empty session identifier.
pub fn prove_session_renew(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    session: &str,
) -> Result<VerifiedSessionRenew, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageClaims, None)?;
    let session = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        session, "session", 128,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        SessionRenewPayload { session },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenRevokePayload {
    pub token_id: alloc::string::String,
}
pub type VerifiedTokenRevoke = crate::surface::attest::VerifiedAction<TokenRevokePayload>;

/// Prove that revoking an API token is authorized (`ManageTokens` Admin-only)
/// and the token is not already revoked.
pub fn prove_token_revoke(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    token_id: &str,
    is_revoked: bool,
) -> Result<VerifiedTokenRevoke, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageTokens, None)?;
    let token_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        token_id, "token_id", 128,
    )?;
    if is_revoked {
        return Err(crate::surface::attest::ActionBlock::TokenAlreadyRevoked);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        TokenRevokePayload { token_id },
    ))
}

/// Input parameters for proving a pull request approval decision.
#[derive(Clone, Copy, Debug)]
pub struct PrApprovalDecisionInput<'a> {
    pub approval_id: &'a str,
    pub repository: Option<&'a str>,
    pub candidate_id: &'a str,
    pub is_pending: bool,
    pub approve: bool,
    pub reason: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrApprovalDecisionPayload {
    pub approval_id: alloc::string::String,
    pub candidate_id: alloc::string::String,
    pub approve: bool,
    pub reason: Option<alloc::string::String>,
}
pub type VerifiedPrApprovalDecision =
    crate::surface::attest::VerifiedAction<PrApprovalDecisionPayload>;

/// Prove that deciding a pending PR contributor approval is authorized (`ApprovePr`).
pub fn prove_pr_approval_decision(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &PrApprovalDecisionInput<'_>,
) -> Result<VerifiedPrApprovalDecision, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ApprovePr, input.repository)?;
    if !input.is_pending {
        return Err(crate::surface::attest::ActionBlock::PrApprovalAlreadyDecided);
    }
    let approval_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.approval_id,
        "approval_id",
        128,
    )?;
    let candidate_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.candidate_id,
        "candidate_id",
        128,
    )?;
    let reason = match input.reason.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            crate::surface::attest::primer::epsilon::validate_bounded_single_line(
                raw,
                "reason",
                crate::tokens::MAX_APPROVAL_REASON_BYTES,
            )?,
        ),
        None => None,
    };
    Ok(crate::surface::attest::VerifiedAction::new(
        PrApprovalDecisionPayload {
            approval_id,
            candidate_id,
            approve: input.approve,
            reason,
        },
    ))
}

/// Input parameters for proving a work item admission into `WorkLedger`.
#[derive(Clone, Copy, Debug)]
pub struct WorkAdmitInput<'a> {
    pub repository: &'a str,
    pub is_enrolled_dispatchable: bool,
    pub title: &'a str,
    pub priority: u16,
    pub budget_attempts: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkAdmitPayload {
    pub repository: crate::wire_types::RepoSlug,
    pub title: alloc::string::String,
    pub priority: crate::wire_types::WorkPriority,
    pub budget_attempts: crate::wire_types::AttemptBudget,
}
pub type VerifiedWorkAdmit = crate::surface::attest::VerifiedAction<WorkAdmitPayload>;

/// Prove that admitting a work item into `WorkLedger` is authorized and valid.
pub fn prove_work_admit(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &WorkAdmitInput<'_>,
) -> Result<VerifiedWorkAdmit, crate::surface::attest::ActionBlock> {
    let repo = crate::wire_types::RepoSlug::parse(input.repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::WorkMutate,
        Some(repo.as_str()),
    )?;
    if !input.is_enrolled_dispatchable {
        return Err(crate::surface::attest::ActionBlock::WorkRepositoryUnenrolled);
    }
    let title = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.title,
        "title",
        256,
    )?;
    let priority = crate::wire_types::WorkPriority::from_u16(input.priority).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "priority",
            detail,
        }
    })?;
    let budget_attempts =
        crate::wire_types::AttemptBudget::new(input.budget_attempts).map_err(|detail| {
            crate::surface::attest::ActionBlock::InvalidInput {
                field: "budget_attempts",
                detail,
            }
        })?;
    Ok(crate::surface::attest::VerifiedAction::new(
        WorkAdmitPayload {
            repository: repo,
            title,
            priority,
            budget_attempts,
        },
    ))
}
