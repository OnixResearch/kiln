const IDENTITY_BASE_CAPACITY: usize = 128;
const IDENTITY_SCOPE_BYTES_ESTIMATE: usize = 64;

/// Deterministic swarm run identity over title, envelope scopes, bounds, and
/// creation timestamp.
///
/// # Errors
/// Returns a diagnostic if any field exceeds the encoding bound.
pub fn swarm_run_identity(
    config: &super::SwarmRunConfig,
    created_ms: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let capacity = config
        .envelope
        .allowed_scopes
        .len()
        .saturating_mul(IDENTITY_SCOPE_BYTES_ESTIMATE)
        .saturating_add(IDENTITY_BASE_CAPACITY);
    let mut bytes = alloc::vec::Vec::with_capacity(capacity);
    crate::support::push_field(&mut bytes, super::SWARM_RUN_SCHEMA, "swarm.identity")?;
    crate::support::push_field(&mut bytes, &config.title, "swarm.identity")?;
    for scope in &config.envelope.allowed_scopes {
        crate::support::push_field(&mut bytes, &scope.text(), "swarm.identity")?;
    }
    bytes.extend_from_slice(&config.max_concurrency.to_be_bytes());
    bytes.extend_from_slice(&config.max_repair_rounds.to_be_bytes());
    bytes.extend_from_slice(&config.budget_ceiling_units.to_be_bytes());
    bytes.extend_from_slice(&config.stale_after_ms.to_be_bytes());
    bytes.extend_from_slice(&created_ms.to_be_bytes());
    crate::support::content_identity(&bytes)
}

// r[impl kiln.fleet.swarm.model]
/// Create a fresh active swarm run inside `ledger`.
///
/// # Errors
/// Refuses invalid configs, duplicate identities, or exceeding [`super::MAX_SWARM_RUNS`].
pub fn create_swarm_run(
    ledger: &super::SwarmLedger,
    config: super::SwarmRunConfig,
    now_ms: u64,
) -> crate::types::CoreResult<(super::SwarmLedger, super::SwarmRun)> {
    config.validate()?;
    if ledger.runs.len() >= super::MAX_SWARM_RUNS {
        return Err(crate::support::refusal(
            "fleet_swarm_limit",
            "runs",
            "swarm runs reached their bound",
        ));
    }
    let identity = swarm_run_identity(&config, now_ms)?;
    if ledger.runs.contains_key(&identity) {
        return Err(crate::support::refusal(
            "fleet_swarm_identity",
            "identity",
            "swarm run identity already exists",
        ));
    }
    let budget = super::SwarmBudget::new(config.budget_ceiling_units);
    let run = super::SwarmRun {
        identity: identity.clone(),
        config,
        budget,
        phase: super::SwarmRunPhase::Active,
        members: alloc::collections::BTreeMap::new(),
        board: super::super::feed::SwarmBoard::default(),
        verdicts: alloc::vec::Vec::new(),
        repair_round: 0,
        approved_commit: None,
        escalation_reason: None,
        created_ms: now_ms,
        updated_ms: now_ms,
    };
    let mut next = ledger.clone();
    next.runs.insert(identity, run.clone());
    Ok((next, run))
}

fn validate_state_transition(
    new_state: &super::SwarmMemberState,
    head: u64,
) -> crate::types::CoreResult<()> {
    match new_state {
        super::SwarmMemberState::Waiting { since_seq } => {
            if *since_seq > head {
                return Err(crate::support::refusal(
                    "fleet_swarm_cursor",
                    "since_seq",
                    "waiting cursor exceeds the board head sequence",
                ));
            }
        }
        super::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor,
            reason,
            ..
        } => {
            if let Some(commit) = checkpoint_commit
                && !valid_commit_sha(commit)
            {
                return Err(crate::support::refusal(
                    "fleet_swarm_commit",
                    "checkpoint_commit",
                    "checkpoint commit must be a 40- or 64-character lowercase hex id",
                ));
            }
            if *board_cursor > head {
                return Err(crate::support::refusal(
                    "fleet_swarm_cursor",
                    "board_cursor",
                    "paused board_cursor exceeds the board head sequence",
                ));
            }
            if !crate::support::bounded_line(reason, super::MAX_PAUSE_REASON_BYTES) {
                return Err(crate::support::refusal(
                    "fleet_swarm_pause_reason",
                    "reason",
                    "pause reason is empty, oversized, or contains control characters",
                ));
            }
        }
        super::SwarmMemberState::Working
        | super::SwarmMemberState::Retired
        | super::SwarmMemberState::Terminal => {}
    }
    Ok(())
}

// r[impl kiln.fleet.swarm.model]
/// Update a member's execution state and record measured budget draw.
///
/// # Errors
/// Refuses unknown or ended members, invalid cursors, malformed commits or
/// pause reasons, or budget draw overflow.
pub fn update_member_state(
    run: &super::SwarmRun,
    member_name: &str,
    new_state: super::SwarmMemberState,
    budget_draw_delta: u64,
    now_ms: u64,
) -> crate::types::CoreResult<(super::SwarmRun, super::SwarmMember)> {
    let current = run.members.get(member_name).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        )
    })?;
    if !current.state.is_active() {
        return Err(crate::support::refusal(
            "fleet_swarm_member_ended",
            "state",
            "retired or terminal swarm members cannot transition",
        ));
    }
    validate_state_transition(&new_state, run.board.head_seq())?;

    let mut next_run = run.clone();
    next_run.budget.record_draw(budget_draw_delta)?;
    let member = next_run.members.get_mut(member_name).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        )
    })?;
    member.budget_draw = member
        .budget_draw
        .checked_add(budget_draw_delta)
        .ok_or_else(|| {
            crate::support::refusal(
                "fleet_swarm_budget",
                "budget_draw",
                "member budget draw overflows u64",
            )
        })?;
    let mut new_state = new_state;
    if let super::SwarmMemberState::Waiting { since_seq } = &new_state {
        member.last_read_seq = member.last_read_seq.max(*since_seq);
    }
    if let super::SwarmMemberState::PausedQuota { board_cursor, .. } = &mut new_state {
        let monotonic_cursor = member.last_read_seq.max(*board_cursor);
        *board_cursor = monotonic_cursor;
        member.last_read_seq = monotonic_cursor;
    }
    member.state = new_state;
    member.observed_ms = member.observed_ms.max(now_ms);
    let updated = member.clone();
    next_run.updated_ms = next_run.updated_ms.max(now_ms);
    Ok((next_run, updated))
}

/// Advance a member's monotonic board read cursor up to `up_to_seq`.
///
/// # Errors
/// Refuses unknown member names.
pub fn advance_read_cursor(
    run: &super::SwarmRun,
    member_name: &str,
    up_to_seq: u64,
) -> crate::types::CoreResult<super::SwarmRun> {
    if !run.members.contains_key(member_name) {
        return Err(crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        ));
    }
    let clamped = up_to_seq.min(run.board.head_seq());
    let mut next = run.clone();
    if let Some(member) = next.members.get_mut(member_name) {
        member.last_read_seq = member.last_read_seq.max(clamped);
    }
    Ok(next)
}

pub(crate) fn valid_member_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    !name.is_empty()
        && name.len() <= super::MAX_MEMBER_NAME_BYTES
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(crate) fn valid_harness_field(value: &str) -> bool {
    crate::support::bounded_token(value, super::MAX_HARNESS_FIELD_BYTES)
}

pub(crate) fn valid_commit_sha(value: &str) -> bool {
    matches!(
        value.len(),
        super::COMMIT_SHA1_HEX_BYTES | super::COMMIT_SHA256_HEX_BYTES
    ) && value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn valid_body_text(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.contains('\0')
}

/// Truncate `text` to at most `max_bytes` on a UTF-8 character boundary,
/// appending `...` when truncated, so synthesized board summaries cannot
/// self-DoS `SwarmBoard::append`.
pub(crate) fn truncate_for_board(
    text: alloc::string::String,
    max_bytes: usize,
) -> alloc::string::String {
    if text.len() <= max_bytes {
        return text;
    }
    let suffix = "...";
    let budget = max_bytes.saturating_sub(suffix.len());
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > budget {
            break;
        }
        end = next;
    }
    let mut out = alloc::string::String::with_capacity(end.saturating_add(suffix.len()));
    if let Some(prefix) = text.get(..end) {
        out.push_str(prefix);
    }
    out.push_str(suffix);
    out
}
