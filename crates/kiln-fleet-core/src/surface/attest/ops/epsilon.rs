#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkReprioritizePayload {
    pub work_id: crate::wire_types::HexIdentity,
    pub repository: crate::wire_types::RepoSlug,
    pub target_priority: crate::wire_types::WorkPriority,
}
pub type VerifiedWorkReprioritize = crate::surface::attest::VerifiedAction<WorkReprioritizePayload>;

/// Prove that changing a work item's priority is authorized and actually changes priority.
pub fn prove_work_reprioritize(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
    current_priority: u8,
    target_priority: u16,
) -> Result<VerifiedWorkReprioritize, crate::surface::attest::ActionBlock> {
    let (repository, work_id) =
        crate::surface::attest::primer::epsilon::prove_work_target(auth, work_id, repository)?;
    let target = crate::surface::attest::primer::epsilon::parse_work_priority(target_priority)?;
    if target.get() == current_priority {
        return Err(crate::surface::attest::ActionBlock::WorkPriorityUnchanged);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        WorkReprioritizePayload {
            work_id,
            repository,
            target_priority: target,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkBudgetResetPayload {
    pub work_id: crate::wire_types::HexIdentity,
    pub repository: crate::wire_types::RepoSlug,
}
pub type VerifiedWorkBudgetReset = crate::surface::attest::VerifiedAction<WorkBudgetResetPayload>;

/// Prove that granting additional retry budget is authorized and below `MAX_ATTEMPTS_BOUND` (10).
pub fn prove_work_budget_reset(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
    attempt_count: u32,
    budget_attempts: u32,
) -> Result<VerifiedWorkBudgetReset, crate::surface::attest::ActionBlock> {
    let (repository, work_id) =
        crate::surface::attest::primer::epsilon::prove_work_target(auth, work_id, repository)?;
    if attempt_count.max(budget_attempts) >= crate::surface::attest::MAX_WORK_ATTEMPTS_BOUND {
        return Err(
            crate::surface::attest::ActionBlock::WorkBudgetAlreadyMaxed {
                max: crate::surface::attest::MAX_WORK_ATTEMPTS_BOUND,
            },
        );
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        WorkBudgetResetPayload {
            work_id,
            repository,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkPromoteFleetPayload {
    pub work_id: crate::wire_types::HexIdentity,
    pub repository: crate::wire_types::RepoSlug,
}
pub type VerifiedWorkPromoteFleet = crate::surface::attest::VerifiedAction<WorkPromoteFleetPayload>;

/// Prove that promoting a work item to fleet dispatch is authorized and well-formed.
pub fn prove_work_promote_fleet(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
) -> Result<VerifiedWorkPromoteFleet, crate::surface::attest::ActionBlock> {
    let (repository, work_id) =
        crate::surface::attest::primer::epsilon::prove_work_target(auth, work_id, repository)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        WorkPromoteFleetPayload {
            work_id,
            repository,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkCancelPayload {
    pub work_id: crate::wire_types::HexIdentity,
    pub repository: crate::wire_types::RepoSlug,
}
pub type VerifiedWorkCancel = crate::surface::attest::VerifiedAction<WorkCancelPayload>;

/// Prove that cancelling a work item is authorized and well-formed.
pub fn prove_work_cancel(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
) -> Result<VerifiedWorkCancel, crate::surface::attest::ActionBlock> {
    let (repository, work_id) =
        crate::surface::attest::primer::epsilon::prove_work_target(auth, work_id, repository)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        WorkCancelPayload {
            work_id,
            repository,
        },
    ))
}
