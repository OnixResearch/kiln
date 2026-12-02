use alloc::string::ToString;

/// Input parameters for proving a finalizer force-clear mutation.
#[derive(Clone, Copy, Debug)]
pub struct FinalizerForceClearInput<'a> {
    pub attempt_id: &'a str,
    pub phase: &'a str,
    pub pending: &'a [&'a str],
    pub key: &'a str,
    pub reason: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizerForceClearPayload {
    pub attempt_id: alloc::string::String,
    pub key: crate::finalizers::FinalizerKey,
    pub reason: alloc::string::String,
}
pub type VerifiedFinalizerForceClear =
    crate::surface::attest::VerifiedAction<FinalizerForceClearPayload>;

/// Prove that force-clearing a pending attempt finalizer is legal.
///
/// Strictly requires `phase` in `terminating | finalizer_stuck` (rejects
/// `running`, `terminal`, and unknown phases), canonical `key` present in
/// `pending`, and a non-empty bounded single-line `reason`.
pub fn prove_finalizer_force_clear(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &FinalizerForceClearInput<'_>,
) -> Result<VerifiedFinalizerForceClear, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let attempt_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.attempt_id,
        "attempt_id",
        128,
    )?;
    let phase_norm = input.phase.trim().to_ascii_lowercase();
    if !matches!(phase_norm.as_str(), "terminating" | "finalizer_stuck") {
        return Err(crate::surface::attest::ActionBlock::FinalizerInvalidPhase);
    }
    let parsed_key = crate::surface::attest::parse_finalizer_key(input.key)
        .ok_or(crate::surface::attest::ActionBlock::FinalizerKeyNotPending)?;
    let is_pending = input
        .pending
        .iter()
        .filter_map(|candidate| crate::surface::attest::parse_finalizer_key(candidate))
        .any(|candidate| candidate == parsed_key);
    if !is_pending {
        return Err(crate::surface::attest::ActionBlock::FinalizerKeyNotPending);
    }
    let trimmed_reason = input.reason.trim();
    if trimmed_reason.is_empty()
        || trimmed_reason.len() > crate::finalizers::MAX_FORCE_CLEAR_REASON_BYTES
        || trimmed_reason.chars().any(char::is_control)
    {
        return Err(crate::surface::attest::ActionBlock::FinalizerReasonInvalid);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        FinalizerForceClearPayload {
            attempt_id,
            key: parsed_key,
            reason: trimmed_reason.to_string(),
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCancelPayload {
    pub job_id: alloc::string::String,
}
pub type VerifiedSlurmCancel = crate::surface::attest::VerifiedAction<SlurmCancelPayload>;

/// Prove that cancelling a Slurm job is authorized (`AdminControl`), Slurm is
/// configured/enabled, and the job is non-terminal.
pub fn prove_slurm_cancel(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    slurm: Option<&super::SlurmReadiness>,
    job_id: &str,
    state: &str,
) -> Result<VerifiedSlurmCancel, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let readiness = slurm.ok_or(crate::surface::attest::ActionBlock::SlurmNotConfigured)?;
    if !readiness.configured {
        return Err(crate::surface::attest::ActionBlock::SlurmNotConfigured);
    }
    if !readiness.enabled {
        return Err(crate::surface::attest::ActionBlock::SlurmDisabled);
    }
    let job_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        job_id, "job_id", 64,
    )?;
    if !job_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "job_id",
            detail: "must be ASCII alphanumeric/[-_.]".to_string(),
        });
    }
    if crate::surface::attest::slurm_job_state_is_terminal(state) {
        return Err(crate::surface::attest::ActionBlock::SlurmJobAlreadyTerminal);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        SlurmCancelPayload { job_id },
    ))
}

/// Input parameters for proving a claim lease renewal.
#[derive(Clone, Copy, Debug)]
pub struct ClaimRenewInput<'a> {
    pub identity: &'a str,
    pub fence: u64,
    pub is_open: bool,
    pub expires_ms: Option<u64>,
    pub now_ms: u64,
    pub holder_host: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimRenewPayload {
    pub identity: crate::wire_types::HexIdentity,
    pub fence: u64,
}
pub type VerifiedClaimRenew = crate::surface::attest::VerifiedAction<ClaimRenewPayload>;

/// Prove that renewing an open, unexpired claim is authorized and well-formed.
pub fn prove_claim_renew(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &ClaimRenewInput<'_>,
) -> Result<VerifiedClaimRenew, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageClaims, None)?;
    let identity = crate::wire_types::HexIdentity::parse(input.identity.trim())
        .map_err(|_| crate::surface::attest::ActionBlock::InvalidClaimIdentity)?;
    if input.fence == 0 {
        return Err(crate::surface::attest::ActionBlock::ClaimInvalidFence);
    }
    if !input.is_open {
        return Err(crate::surface::attest::ActionBlock::ClaimNotOpen);
    }
    if let Some(exp) = input.expires_ms
        && exp <= input.now_ms
    {
        return Err(crate::surface::attest::ActionBlock::ClaimExpired);
    }
    if let Some(host) = input.holder_host
        && !auth.holder_host_or_operator(host)
    {
        return Err(crate::surface::attest::ActionBlock::ClaimHolderMismatch);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        ClaimRenewPayload {
            identity,
            fence: input.fence,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimReleasePayload {
    pub identity: crate::wire_types::HexIdentity,
    pub fence: u64,
}
pub type VerifiedClaimRelease = crate::surface::attest::VerifiedAction<ClaimReleasePayload>;

/// Prove that releasing an open claim is authorized and well-formed.
pub fn prove_claim_release(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    identity: &str,
    fence: u64,
    is_open: bool,
    holder_host: Option<&str>,
) -> Result<VerifiedClaimRelease, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageClaims, None)?;
    let identity = crate::wire_types::HexIdentity::parse(identity.trim())
        .map_err(|_| crate::surface::attest::ActionBlock::InvalidClaimIdentity)?;
    if fence == 0 {
        return Err(crate::surface::attest::ActionBlock::ClaimInvalidFence);
    }
    if !is_open {
        return Err(crate::surface::attest::ActionBlock::ClaimNotOpen);
    }
    if let Some(host) = holder_host
        && !auth.holder_host_or_operator(host)
    {
        return Err(crate::surface::attest::ActionBlock::ClaimHolderMismatch);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        ClaimReleasePayload { identity, fence },
    ))
}
