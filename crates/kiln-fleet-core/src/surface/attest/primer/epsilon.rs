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

pub(in crate::surface::attest) fn validate_bounded_single_line(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<alloc::string::String, super::ActionBlock> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: "must not be empty".to_string(),
        });
    }
    if trimmed.len() > max_bytes {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: alloc::format!("must not exceed {max_bytes} bytes"),
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: "must not contain control characters".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

pub(in crate::surface::attest) fn validate_bounded_multiline(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<alloc::string::String, super::ActionBlock> {
    if raw.trim().is_empty() {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: "must not be empty".to_string(),
        });
    }
    if raw.len() > max_bytes {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: alloc::format!("must not exceed {max_bytes} bytes"),
        });
    }
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(super::ActionBlock::InvalidInput {
            field,
            detail: "must not contain disallowed control characters".to_string(),
        });
    }
    Ok(raw.to_string())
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
    !partition.is_empty()
        && partition.len() <= super::MAX_SLURM_PARTITION_BYTES
        && partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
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
