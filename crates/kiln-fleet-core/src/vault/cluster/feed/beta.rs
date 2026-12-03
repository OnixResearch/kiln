/// Response payload for reading a swarm board.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardReadResult {
    pub head_seq: u64,
    pub posts: alloc::vec::Vec<super::BoardPost>,
    pub unread_mentions: alloc::vec::Vec<u64>,
}

/// Input parameters for appending one untrusted post via [`post_to_board`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoardPostInput {
    pub sender: alloc::string::String,
    pub kind: super::BoardPostKind,
    pub mentions: alloc::vec::Vec<super::MentionTarget>,
    pub body: alloc::string::String,
    pub in_reply_to: Option<u64>,
    pub candidate_commit: Option<alloc::string::String>,
    pub now_ms: u64,
}

// r[impl kiln.fleet.swarm.model] r[impl kiln.fleet.swarm.model.scenario.untrusted_board]
/// Append one untrusted data post to the swarm board.
///
/// Enforces the untrusted-data invariant:
/// - refuses privileged post kinds (`Verdict`, `Failover`, `Watchdog`), which
///   may only be recorded by typed control-plane transitions,
/// - never mutates claims, scopes, roles, budgets, or run phase.
///
/// # Errors
/// Refuses unknown or inactive senders, privileged kinds, invalid mentions,
/// empty/oversized/NUL bodies, invalid reply references, or malformed commits.
pub fn post_to_board(
    run: &super::super::model::SwarmRun,
    input: BoardPostInput,
) -> crate::types::CoreResult<(super::super::model::SwarmRun, super::BoardPost)> {
    if input.kind.is_privileged() {
        return Err(crate::support::refusal(
            "fleet_swarm_post_kind",
            "kind",
            "verdict, failover, and watchdog board posts may only be emitted by their typed control-plane transitions",
        ));
    }
    let member = run.members.get(&input.sender).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "sender",
            "no such member in this swarm run",
        )
    })?;
    if !member.state.is_active() {
        return Err(crate::support::refusal(
            "fleet_swarm_member_ended",
            "sender",
            "retired or terminal members cannot post to the board",
        ));
    }
    let sender_role = member.role;
    let sender_name = input.sender.clone();
    let now_ms = input.now_ms;
    let mut next = run.clone();
    let post = next.board.append(super::alpha::BoardAppendEntry {
        sender: input.sender,
        sender_role,
        kind: input.kind,
        mentions: input.mentions,
        body: input.body,
        in_reply_to: input.in_reply_to,
        candidate_commit: input.candidate_commit,
        posted_ms: now_ms,
    })?;
    if let Some(updated_member) = next.members.get_mut(&sender_name) {
        updated_member.last_post_seq = Some(post.seq);
        updated_member.observed_ms = updated_member.observed_ms.max(now_ms);
        if matches!(
            updated_member.state,
            super::super::model::SwarmMemberState::Working
                | super::super::model::SwarmMemberState::Waiting { .. }
        ) {
            updated_member.consecutive_capacity_errors = 0;
            updated_member.last_capacity_failure = None;
        }
    }
    next.updated_ms = next.updated_ms.max(now_ms);
    Ok((next, post))
}

// r[impl kiln.fleet.swarm.model]
/// Read posts from a swarm run board by sequence range or explicit sequence list.
///
/// # Errors
/// Refuses an unknown `member` filter name.
pub fn read_board(
    run: &super::super::model::SwarmRun,
    member: Option<&str>,
    since: Option<u64>,
    seqs: Option<&[u64]>,
    limit: Option<u64>,
) -> crate::types::CoreResult<BoardReadResult> {
    let resolved_member = match member {
        Some(name) => Some(run.members.get(name).ok_or_else(|| {
            crate::support::refusal(
                "fleet_swarm_member_unknown",
                "member",
                "no such member in this swarm run",
            )
        })?),
        None => None,
    };
    let head_seq = run.board.head_seq();
    let posts = if let Some(exact) = seqs {
        run.board.read_seqs(exact)
    } else {
        let cursor = since.unwrap_or_else(|| resolved_member.map_or(0, |m| m.last_read_seq));
        let requested_limit = limit.unwrap_or(super::super::model::alpha::DEFAULT_READ_LIMIT_U64);
        run.board.read_since(cursor, requested_limit)
    };
    let unread_mentions = match resolved_member {
        Some(m) => run.board.unread_mentions_for(m, m.last_read_seq),
        None => alloc::vec::Vec::new(),
    };
    Ok(BoardReadResult {
        head_seq,
        posts,
        unread_mentions,
    })
}
