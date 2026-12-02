use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainPausePayload {
    pub actor: alloc::string::String,
}
pub type VerifiedMergeTrainPause = crate::surface::attest::VerifiedAction<MergeTrainPausePayload>;

/// Prove that pausing the merge train is authorized (`AdminControl`) with a non-anonymous actor.
pub fn prove_merge_train_pause(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    actor: &str,
    currently_paused: bool,
) -> Result<VerifiedMergeTrainPause, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = crate::surface::attest::primer::epsilon::validate_non_anonymous_actor(actor)?;
    if currently_paused {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPaused);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainPausePayload { actor },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainResumePayload {
    pub actor: alloc::string::String,
}
pub type VerifiedMergeTrainResume = crate::surface::attest::VerifiedAction<MergeTrainResumePayload>;

/// Prove that resuming a paused merge train is authorized (`AdminControl`) with a non-anonymous actor.
pub fn prove_merge_train_resume(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    actor: &str,
    currently_paused: bool,
) -> Result<VerifiedMergeTrainResume, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = crate::surface::attest::primer::epsilon::validate_non_anonymous_actor(actor)?;
    if !currently_paused {
        return Err(crate::surface::attest::ActionBlock::MergeTrainNotPaused);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainResumePayload { actor },
    ))
}

/// Input parameters for proving a merge train flush.
#[derive(Clone, Copy, Debug)]
pub struct MergeTrainFlushInput {
    pub paused: bool,
    pub has_active_batch: bool,
    pub has_bisect: bool,
    pub queued_len: u64,
    pub has_target_base_sha: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MergeTrainFlushPayload {
    pub queued_len: usize,
    pub has_bisect: bool,
}
pub type VerifiedMergeTrainFlush = crate::surface::attest::VerifiedAction<MergeTrainFlushPayload>;

/// Prove that flushing the merge train will not be rejected as paused, in-flight,
/// missing `target_base_sha`, or empty.
pub fn prove_merge_train_flush(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &MergeTrainFlushInput,
) -> Result<VerifiedMergeTrainFlush, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    if input.paused {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPaused);
    }
    if input.has_active_batch {
        return Err(crate::surface::attest::ActionBlock::MergeTrainBatchInFlight);
    }
    if !input.has_bisect {
        if input.queued_len == 0 {
            return Err(crate::surface::attest::ActionBlock::MergeTrainEmpty);
        }
        if !input.has_target_base_sha {
            return Err(crate::surface::attest::ActionBlock::MergeTrainMissingBaseSha);
        }
    }
    let queued_len = usize::try_from(input.queued_len).map_err(|_| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "queued_len",
            detail: "exceeds platform index range".to_string(),
        }
    })?;
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainFlushPayload {
            queued_len,
            has_bisect: input.has_bisect,
        },
    ))
}

/// Input parameters for proving a merge train PR enqueue.
#[derive(Clone, Copy, Debug)]
pub struct MergeTrainEnqueueInput<'a> {
    pub pr_number: u64,
    pub repository: &'a str,
    pub target_branch: &'a str,
    pub head_sha: &'a str,
    pub reviewed: bool,
    pub train_repository: Option<&'a str>,
    pub train_target_branch: Option<&'a str>,
    pub existing_pr_numbers: &'a [u64],
    pub active_entry_count: usize,
    pub max_train_entries: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainEnqueuePayload {
    pub actor: alloc::string::String,
    pub pr_number: u64,
    pub repository: crate::wire_types::RepoSlug,
    pub target_branch: alloc::string::String,
    pub head_sha: alloc::string::String,
}
pub type VerifiedMergeTrainEnqueue =
    crate::surface::attest::VerifiedAction<MergeTrainEnqueuePayload>;

/// Prove that enqueuing a pull request onto the merge train is authorized and legal.
pub fn prove_merge_train_enqueue(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    actor: &str,
    input: &MergeTrainEnqueueInput<'_>,
) -> Result<VerifiedMergeTrainEnqueue, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = crate::surface::attest::primer::epsilon::validate_non_anonymous_actor(actor)?;
    if input.pr_number == 0 {
        return Err(crate::surface::attest::ActionBlock::MergeTrainInvalidPrNumber);
    }
    if !input.reviewed {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPrNotReviewed);
    }
    let repo = crate::wire_types::RepoSlug::parse(input.repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    let target_branch = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.target_branch,
        "target_branch",
        256,
    )?;
    let head_sha = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.head_sha,
        "head_sha",
        64,
    )?;
    if let Some(train_repo) = input
        .train_repository
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !train_repo.eq_ignore_ascii_case(repo.as_str())
    {
        return Err(crate::surface::attest::ActionBlock::MergeTrainTargetMismatch);
    }
    if let Some(train_branch) = input
        .train_target_branch
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && train_branch != target_branch
    {
        return Err(crate::surface::attest::ActionBlock::MergeTrainTargetMismatch);
    }
    if input.existing_pr_numbers.contains(&input.pr_number) {
        return Err(crate::surface::attest::ActionBlock::MergeTrainDuplicatePr);
    }
    if input.max_train_entries > 0 && input.active_entry_count >= input.max_train_entries {
        return Err(crate::surface::attest::ActionBlock::MergeTrainQueueFull);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainEnqueuePayload {
            actor,
            pr_number: input.pr_number,
            repository: repo,
            target_branch,
            head_sha,
        },
    ))
}
