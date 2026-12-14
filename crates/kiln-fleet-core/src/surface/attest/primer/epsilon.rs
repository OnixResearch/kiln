use alloc::string::ToString;

pub(in crate::surface::attest) fn validate_machine_label(
    raw: &str,
) -> Result<crate::wire_types::MachineLabel, super::ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("unknown") {
        return Err(super::ActionBlock::InvalidMachineLabel);
    }
    crate::wire_types::MachineLabel::parse(trimmed)
        .map_err(|_| super::ActionBlock::InvalidMachineLabel)
}

pub(in crate::surface::attest) fn validate_bounded_text(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
    allow_multiline: bool,
) -> Result<alloc::string::String, super::ActionBlock> {
    let text = if allow_multiline { raw } else { raw.trim() };
    if text.trim().is_empty() {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: "must not be empty".to_string(),
        });
    }
    if text.len() > max_bytes {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: alloc::format!("must not exceed {max_bytes} bytes"),
        });
    }
    let has_disallowed = if allow_multiline {
        text.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    } else {
        text.chars().any(char::is_control)
    };
    if has_disallowed {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: if allow_multiline {
                "must not contain disallowed control characters"
            } else {
                "must not contain control characters"
            }
            .to_string(),
        });
    }
    Ok(text.to_string())
}

pub(in crate::surface::attest) fn validate_bounded_single_line(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<alloc::string::String, super::ActionBlock> {
    validate_bounded_text(raw, field, max_bytes, false)
}

pub(in crate::surface::attest) fn validate_non_anonymous_actor(
    raw: &str,
) -> Result<alloc::string::String, super::ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.eq_ignore_ascii_case("anonymous")
        || trimmed.eq_ignore_ascii_case("unknown")
        || trimmed.chars().any(char::is_control)
    {
        return Err(super::ActionBlock::MergeTrainActorRequired);
    }
    Ok(trimmed.to_string())
}

/// Parse a canonical [`crate::finalizers::FinalizerKey`] from either its wire identifier
/// (`kiln.worktree/pruned`) or its snake_case enum tag (`worktree_pruned`).
#[must_use]
pub fn parse_finalizer_key(raw: &str) -> Option<crate::finalizers::FinalizerKey> {
    match raw.trim() {
        "kiln.worktree/pruned" | "worktree_pruned" => {
            Some(crate::finalizers::FinalizerKey::WorktreePruned)
        }
        "kiln.claim/released" | "claim_released" => {
            Some(crate::finalizers::FinalizerKey::ClaimReleased)
        }
        "kiln.herdr/pane-closed" | "herdr_pane_closed" => {
            Some(crate::finalizers::FinalizerKey::HerdrPaneClosed)
        }
        "kiln.guest/stopped" | "guest_stopped" => {
            Some(crate::finalizers::FinalizerKey::GuestStopped)
        }
        "kiln.artifact/flushed" | "artifact_flushed" => {
            Some(crate::finalizers::FinalizerKey::ArtifactFlushed)
        }
        _ => None,
    }
}

/// Returns `true` when a Slurm job state string is terminal and cannot be cancelled.
#[must_use]
pub fn slurm_job_state_is_terminal(state: &str) -> bool {
    let upper = state.trim().to_ascii_uppercase();
    let base = upper.split_whitespace().next().unwrap_or("");
    matches!(
        base,
        "COMPLETED"
            | "CD"
            | "FAILED"
            | "F"
            | "CANCELLED"
            | "CA"
            | "TIMEOUT"
            | "TO"
            | "NODE_FAIL"
            | "NF"
            | "OUT_OF_MEMORY"
            | "OOM"
            | "BOOT_FAIL"
            | "BF"
            | "DEADLINE"
            | "DL"
            | "PREEMPTED"
            | "PR"
    )
}

/// Returns `true` when `agent_kind` matches an allowlisted Cairn Slurm agent kind.
#[must_use]
pub fn normalize_cairn_agent_kind(raw: Option<&str>) -> Option<&'static str> {
    let candidate = raw.unwrap_or(super::DEFAULT_CAIRN_DAG_AGENT_KIND).trim();
    super::ALLOWED_CAIRN_AGENT_KINDS
        .into_iter()
        .find(|allowed| candidate.eq_ignore_ascii_case(allowed))
}

pub(in crate::surface::attest) fn valid_partition_syntax(partition: &str) -> bool {
    kiln_types::is_valid_safe_id(partition, super::MAX_SLURM_PARTITION_BYTES)
}

pub(in crate::surface::attest) fn validate_attempt_state_active(
    state: &str,
) -> Result<(), super::ActionBlock> {
    match state.trim().to_ascii_lowercase().as_str() {
        "succeeded" | "failed" | "cancelled" | "canceled" | "ended" | "terminal" | "expired"
        | "abandoned" => Err(super::ActionBlock::AttemptEnded),
        _ => Ok(()),
    }
}

pub(in crate::surface::attest) fn parse_repo_slug(
    raw: &str,
) -> Result<crate::wire_types::RepoSlug, super::ActionBlock> {
    crate::wire_types::RepoSlug::parse(raw.trim()).map_err(|detail| {
        super::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })
}

pub(in crate::surface::attest) fn parse_cairn_change_id(
    raw: &str,
    field: &'static str,
) -> Result<crate::wire_types::CairnChangeId, super::ActionBlock> {
    crate::wire_types::CairnChangeId::parse(raw.trim())
        .map_err(|detail| super::ActionBlock::InvalidInput { field, detail })
}

pub(in crate::surface::attest) fn parse_work_priority(
    priority: u16,
) -> Result<crate::wire_types::WorkPriority, super::ActionBlock> {
    crate::wire_types::WorkPriority::from_u16(priority).map_err(|detail| {
        super::ActionBlock::InvalidInput {
            field: "priority",
            detail,
        }
    })
}

pub(in crate::surface::attest) fn parse_attempt_budget(
    budget_attempts: u32,
) -> Result<crate::wire_types::AttemptBudget, super::ActionBlock> {
    crate::wire_types::AttemptBudget::new(budget_attempts).map_err(|detail| {
        super::ActionBlock::InvalidInput {
            field: "budget_attempts",
            detail,
        }
    })
}

pub(in crate::surface::attest) fn authorize_repo_action(
    auth: &super::CallerAuthContext<'_>,
    action: crate::tokens::ApiTokenAction,
    repository: &str,
) -> Result<crate::wire_types::RepoSlug, super::ActionBlock> {
    let repo = parse_repo_slug(repository)?;
    auth.authorize_action(action, Some(repo.as_str()))?;
    Ok(repo)
}

pub(in crate::surface::attest) fn prove_cairn_change_base(
    auth: &super::CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
) -> Result<
    (
        crate::wire_types::RepoSlug,
        crate::wire_types::CairnChangeId,
    ),
    super::ActionBlock,
> {
    let repo = authorize_repo_action(auth, crate::tokens::ApiTokenAction::CairnWrite, repository)?;
    if !project_has_checkout {
        return Err(super::ActionBlock::ProjectMissingCheckout);
    }
    let cid = parse_cairn_change_id(change_id, "change_id")?;
    Ok((repo, cid))
}

pub(in crate::surface::attest) fn prove_active_cairn_change(
    auth: &super::CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
) -> Result<
    (
        crate::wire_types::RepoSlug,
        crate::wire_types::CairnChangeId,
    ),
    super::ActionBlock,
> {
    let (repo, cid) = prove_cairn_change_base(auth, repository, change_id, project_has_checkout)?;
    if archived {
        return Err(super::ActionBlock::CairnArchived);
    }
    Ok((repo, cid))
}

pub(in crate::surface::attest) fn prove_work_target(
    auth: &super::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
) -> Result<(crate::wire_types::RepoSlug, crate::wire_types::HexIdentity), super::ActionBlock> {
    let repo = authorize_repo_action(auth, crate::tokens::ApiTokenAction::WorkMutate, repository)?;
    let work_id = crate::wire_types::HexIdentity::parse(work_id.trim()).map_err(|detail| {
        super::ActionBlock::InvalidInput {
            field: "work_id",
            detail,
        }
    })?;
    Ok((repo, work_id))
}

pub(in crate::surface::attest) fn prove_work_target_action<P>(
    auth: &super::CallerAuthContext<'_>,
    work_id: &str,
    repository: &str,
    build: impl FnOnce(crate::wire_types::HexIdentity, crate::wire_types::RepoSlug) -> P,
) -> Result<super::VerifiedAction<P>, super::ActionBlock> {
    let (repository, work_id) = prove_work_target(auth, work_id, repository)?;
    Ok(super::VerifiedAction::new(build(work_id, repository)))
}

pub(in crate::surface::attest) fn prove_active_cairn_action<P>(
    auth: &super::CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
    build: impl FnOnce(crate::wire_types::RepoSlug, crate::wire_types::CairnChangeId) -> P,
) -> Result<super::VerifiedAction<P>, super::ActionBlock> {
    let (repo, cid) =
        prove_active_cairn_change(auth, repository, change_id, project_has_checkout, archived)?;
    Ok(super::VerifiedAction::new(build(repo, cid)))
}

pub(in crate::surface::attest) fn prove_admin_actor_action<P>(
    auth: &super::CallerAuthContext<'_>,
    actor: &str,
    precondition_error: Option<super::ActionBlock>,
    build: impl FnOnce(alloc::string::String) -> P,
) -> Result<super::VerifiedAction<P>, super::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = validate_non_anonymous_actor(actor)?;
    if let Some(block) = precondition_error {
        return Err(block);
    }
    Ok(super::VerifiedAction::new(build(actor)))
}

pub(in crate::surface::attest) fn prove_single_line_action<P>(
    auth: &super::CallerAuthContext<'_>,
    action: crate::tokens::ApiTokenAction,
    raw: &str,
    field: &'static str,
    max_bytes: usize,
    precondition_error: Option<super::ActionBlock>,
    build: impl FnOnce(alloc::string::String) -> P,
) -> Result<super::VerifiedAction<P>, super::ActionBlock> {
    auth.authorize_action(action, None)?;
    let value = validate_bounded_single_line(raw, field, max_bytes)?;
    if let Some(block) = precondition_error {
        return Err(block);
    }
    Ok(super::VerifiedAction::new(build(value)))
}
