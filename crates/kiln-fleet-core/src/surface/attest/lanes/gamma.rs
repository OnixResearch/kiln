/// Input parameters for proving a Cairn change promotion into `WorkLedger`.
#[derive(Clone, Copy, Debug)]
pub struct CairnPromoteInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub project_has_checkout: bool,
    pub is_dispatchable: bool,
    pub archived: bool,
    pub validation_passed: bool,
    pub task_done: u32,
    pub task_total: u32,
    pub priority: u16,
    pub budget_attempts: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnPromotePayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
    pub priority: crate::wire_types::WorkPriority,
    pub budget_attempts: crate::wire_types::AttemptBudget,
}
pub type VerifiedCairnPromote = crate::surface::attest::VerifiedAction<CairnPromotePayload>;

/// Prove that promoting a Cairn change into `WorkLedger` is legal.
///
/// Rejects unauthorized roles (requires BOTH `CairnWrite` and `WorkMutate` +
/// repo scope), missing checkout, `observed` projects, archived changes,
/// failed gates, AND already-100%-completed changes (`cairn_change_tasks_complete`).
pub fn prove_cairn_promote(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &CairnPromoteInput<'_>,
) -> Result<VerifiedCairnPromote, crate::surface::attest::ActionBlock> {
    let repo = crate::wire_types::RepoSlug::parse(input.repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::CairnWrite,
        Some(repo.as_str()),
    )?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::WorkMutate,
        Some(repo.as_str()),
    )?;
    if !input.project_has_checkout {
        return Err(crate::surface::attest::ActionBlock::ProjectMissingCheckout);
    }
    if !input.is_dispatchable {
        return Err(crate::surface::attest::ActionBlock::ProjectObservedMode);
    }
    let cid =
        crate::wire_types::CairnChangeId::parse(input.change_id.trim()).map_err(|detail| {
            crate::surface::attest::ActionBlock::InvalidInput {
                field: "change_id",
                detail,
            }
        })?;
    if input.archived {
        return Err(crate::surface::attest::ActionBlock::CairnArchived);
    }
    if !input.validation_passed {
        return Err(crate::surface::attest::ActionBlock::CairnGatesFailed);
    }
    if crate::cairn_dag::cairn_change_tasks_complete(input.task_done, input.task_total) {
        return Err(crate::surface::attest::ActionBlock::CairnTasksAlreadyCompleted);
    }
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
        CairnPromotePayload {
            repository: repo,
            change_id: cid,
            priority,
            budget_attempts,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnArchivePayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
}
pub type VerifiedCairnArchive = crate::surface::attest::VerifiedAction<CairnArchivePayload>;

/// Prove that archiving an active Cairn change is authorized and valid.
pub fn prove_cairn_archive(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
) -> Result<VerifiedCairnArchive, crate::surface::attest::ActionBlock> {
    let repo = crate::wire_types::RepoSlug::parse(repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::CairnWrite,
        Some(repo.as_str()),
    )?;
    if !project_has_checkout {
        return Err(crate::surface::attest::ActionBlock::ProjectMissingCheckout);
    }
    let cid = crate::wire_types::CairnChangeId::parse(change_id.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "change_id",
            detail,
        }
    })?;
    if archived {
        return Err(crate::surface::attest::ActionBlock::CairnArchived);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        CairnArchivePayload {
            repository: repo,
            change_id: cid,
        },
    ))
}
