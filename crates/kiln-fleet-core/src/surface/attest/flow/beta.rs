/// Input parameters for proving a merge train queue reorder.
#[derive(Clone, Copy, Debug)]
pub struct MergeTrainReorderInput<'a> {
    pub actor: &'a str,
    pub pr_number: u64,
    pub current_position: Option<u64>,
    pub new_position: u64,
    pub queue_len: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainReorderPayload {
    pub actor: alloc::string::String,
    pub pr_number: u64,
    pub new_position: usize,
}
pub type VerifiedMergeTrainReorder =
    crate::surface::attest::VerifiedAction<MergeTrainReorderPayload>;

/// Prove that reordering a queued pull request is authorized and in-bounds.
pub fn prove_merge_train_reorder(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &MergeTrainReorderInput<'_>,
) -> Result<VerifiedMergeTrainReorder, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = crate::surface::attest::primer::epsilon::validate_non_anonymous_actor(input.actor)?;
    if input.pr_number == 0 {
        return Err(crate::surface::attest::ActionBlock::MergeTrainInvalidPrNumber);
    }
    if input.queue_len == 0 {
        return Err(crate::surface::attest::ActionBlock::MergeTrainEmpty);
    }
    let Some(curr) = input.current_position else {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPrNotInQueue);
    };
    if curr == 0 || curr > input.queue_len {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPrNotInQueue);
    }
    if input.new_position == 1 && curr == 1 {
        return Err(crate::surface::attest::ActionBlock::MergeTrainAlreadyAtTop);
    }
    if input.queue_len <= 1
        || input.new_position == 0
        || input.new_position > input.queue_len
        || input.new_position == curr
    {
        return Err(crate::surface::attest::ActionBlock::MergeTrainPositionInvalid);
    }
    let new_position = usize::try_from(input.new_position)
        .map_err(|_| crate::surface::attest::ActionBlock::MergeTrainPositionInvalid)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainReorderPayload {
            actor,
            pr_number: input.pr_number,
            new_position,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainDequeuePayload {
    pub actor: alloc::string::String,
    pub pr_number: u64,
}
pub type VerifiedMergeTrainDequeue =
    crate::surface::attest::VerifiedAction<MergeTrainDequeuePayload>;

/// Prove that dequeuing a pull request from the merge train is authorized (`AdminControl`).
pub fn prove_merge_train_dequeue(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    actor: &str,
    pr_number: u64,
) -> Result<VerifiedMergeTrainDequeue, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let actor = crate::surface::attest::primer::epsilon::validate_non_anonymous_actor(actor)?;
    if pr_number == 0 {
        return Err(crate::surface::attest::ActionBlock::MergeTrainInvalidPrNumber);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        MergeTrainDequeuePayload { actor, pr_number },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptPromptPayload {
    pub attempt_id: alloc::string::String,
    pub text: alloc::string::String,
}
pub type VerifiedAttemptPrompt = crate::surface::attest::VerifiedAction<AttemptPromptPayload>;

/// Prove that sending an operator prompt to an active attempt is legal.
pub fn prove_attempt_prompt(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    attempt_id: &str,
    state: &str,
    agent_name: &str,
    text: &str,
) -> Result<VerifiedAttemptPrompt, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        attempt_id,
        "attempt_id",
        128,
    )?;
    crate::surface::attest::primer::epsilon::validate_attempt_state_active(state)?;
    if state.trim().eq_ignore_ascii_case("handoff_received") {
        return Err(crate::surface::attest::ActionBlock::AttemptAfterHandoff);
    }
    if agent_name.trim().is_empty() {
        return Err(crate::surface::attest::ActionBlock::AttemptNotStarted);
    }
    let text = crate::surface::attest::primer::epsilon::validate_bounded_multiline(
        text,
        "text",
        crate::surface::attest::MAX_ATTEMPT_PROMPT_BYTES,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        AttemptPromptPayload { attempt_id, text },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptInterruptPayload {
    pub attempt_id: alloc::string::String,
}
pub type VerifiedAttemptInterrupt = crate::surface::attest::VerifiedAction<AttemptInterruptPayload>;

/// Prove that interrupting an active attempt is legal.
pub fn prove_attempt_interrupt(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    attempt_id: &str,
    state: &str,
    agent_name: &str,
) -> Result<VerifiedAttemptInterrupt, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        attempt_id,
        "attempt_id",
        128,
    )?;
    crate::surface::attest::primer::epsilon::validate_attempt_state_active(state)?;
    if agent_name.trim().is_empty() {
        return Err(crate::surface::attest::ActionBlock::AttemptNotStarted);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        AttemptInterruptPayload { attempt_id },
    ))
}
