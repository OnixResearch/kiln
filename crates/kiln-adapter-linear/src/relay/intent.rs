//! Pure deterministic planning for Linear claim mirror events.

/// Lifecycle event emitted after Kiln SQLite commits a claim or handoff transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearClaimMirrorEvent {
    Grant {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        expires_ms: u64,
        purpose: String,
    },
    Renew {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        previous_expires_ms: u64,
        expires_ms: u64,
    },
    Release {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        reason: String,
        expired: bool,
    },
    Handoff {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        commit: String,
        attempt: String,
    },
}

impl LinearClaimMirrorEvent {
    #[must_use]
    pub fn issue_identifier(&self) -> &str {
        match self {
            Self::Grant {
                issue_identifier, ..
            }
            | Self::Renew {
                issue_identifier, ..
            }
            | Self::Release {
                issue_identifier, ..
            }
            | Self::Handoff {
                issue_identifier, ..
            } => issue_identifier,
        }
    }
}

/// Extract the first valid Linear issue identifier (e.g., `ENG-123`) from free-form text
/// such as a claim purpose (`"ENG-123: implement intake"` or `"[ENG-123] fix"`).
///
/// When `allowed_teams` is non-empty, only identifiers whose team prefix appears in
/// `allowed_teams` are returned.
#[must_use]
pub fn extract_linear_issue_identifier(
    text: &str,
    allowed_teams: &std::collections::BTreeSet<String>,
) -> Option<String> {
    if text.len() > 4_096 {
        return None;
    }
    for token in text.split(|ch: char| {
        ch.is_ascii_whitespace()
            || matches!(
                ch,
                '[' | ']' | '(' | ')' | '{' | '}' | ':' | ',' | ';' | '/' | '#' | '"' | '\''
            )
    }) {
        let candidate = token.trim_matches('.');
        if !crate::valid_linear_identifier(candidate) {
            continue;
        }
        if !allowed_teams.is_empty()
            && crate::identifier_team_key(candidate)
                .is_none_or(|team| !allowed_teams.contains(team))
        {
            continue;
        }
        return Some(candidate.to_owned());
    }
    None
}

/// Pure planner: turn one committed Kiln claim/handoff lifecycle event into a
/// deterministic [`LinearMirrorPlan`] (or `None` if disabled, team-filtered, or
/// an identical-TTL renewal).
pub fn plan_claim_mirror(
    config: &super::LinearMirrorConfig,
    event: &LinearClaimMirrorEvent,
) -> kiln_provider_api::PortResult<Option<super::LinearMirrorPlan>> {
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    let identifier = event.issue_identifier();
    if !crate::valid_linear_identifier(identifier) {
        return Err(crate::domain(
            "linear_mirror_identifier",
            "issue_identifier",
            "Linear mirror issue identifier must match <TEAM>-<N>",
        ));
    }
    if !config.team_keys.is_empty()
        && crate::identifier_team_key(identifier)
            .is_none_or(|team| !config.team_keys.contains(team))
    {
        return Ok(None);
    }
    build_event_plan(config, event)
}

fn build_event_plan(
    config: &super::LinearMirrorConfig,
    event: &LinearClaimMirrorEvent,
) -> kiln_provider_api::PortResult<Option<super::LinearMirrorPlan>> {
    match event {
        LinearClaimMirrorEvent::Grant {
            issue_identifier,
            holder,
            scope,
            fence,
            expires_ms,
            purpose,
        } => format_grant_plan(
            config,
            issue_identifier,
            (holder, scope, *fence),
            (*expires_ms, purpose),
        ),
        LinearClaimMirrorEvent::Renew {
            issue_identifier,
            holder,
            scope,
            fence,
            previous_expires_ms,
            expires_ms,
        } => format_renew_plan(
            issue_identifier,
            (holder, scope, *fence),
            (*previous_expires_ms, *expires_ms),
        ),
        LinearClaimMirrorEvent::Release {
            issue_identifier,
            holder,
            scope,
            fence,
            reason,
            expired,
        } => Ok(Some(format_release_plan(
            config,
            issue_identifier,
            (holder, scope, *fence),
            (reason, *expired),
        ))),
        LinearClaimMirrorEvent::Handoff {
            issue_identifier,
            holder,
            scope,
            fence,
            commit,
            attempt,
        } => Ok(Some(super::LinearMirrorPlan {
            issue_identifier: issue_identifier.clone(),
            target_state: config.in_review_state.clone(),
            attach_label_id: None,
            comment_body: format!(
                "HANDOFF holder={} scope={} fence={fence} attempt={} commit={}",
                sanitize_inline(holder, 128),
                sanitize_inline(scope, 256),
                sanitize_inline(attempt, 64),
                sanitize_inline(commit, 64),
            ),
        })),
    }
}

fn format_grant_plan(
    config: &super::LinearMirrorConfig,
    issue_identifier: &str,
    meta: (&str, &str, u64),
    detail: (u64, &str),
) -> kiln_provider_api::PortResult<Option<super::LinearMirrorPlan>> {
    let (holder, scope, fence) = meta;
    let (expires_ms, purpose) = detail;
    let eta = crate::format_rfc3339_utc(expires_ms)?;
    let mut comment_body = format!(
        "CLAIM holder={} scope={} fence={fence} eta={eta}",
        sanitize_inline(holder, 128),
        sanitize_inline(scope, 256),
    );
    let clean_purpose = sanitize_inline(purpose, super::MAX_MIRROR_DETAIL_BYTES);
    if !clean_purpose.is_empty() {
        comment_body.push_str("\npurpose: ");
        comment_body.push_str(&clean_purpose);
    }
    if comment_body.len() > super::MAX_MIRROR_COMMENT_BYTES {
        return Err(crate::domain(
            "linear_mirror_comment_bound",
            "comment",
            "mirrored claim comment exceeds byte bound",
        ));
    }
    Ok(Some(super::LinearMirrorPlan {
        issue_identifier: issue_identifier.to_owned(),
        target_state: config.in_progress_state.clone(),
        attach_label_id: config.claim_label_id.clone(),
        comment_body,
    }))
}

fn format_renew_plan(
    issue_identifier: &str,
    meta: (&str, &str, u64),
    ttls: (u64, u64),
) -> kiln_provider_api::PortResult<Option<super::LinearMirrorPlan>> {
    let (holder, scope, fence) = meta;
    let (previous_expires_ms, expires_ms) = ttls;
    if expires_ms == previous_expires_ms {
        return Ok(None);
    }
    let eta = crate::format_rfc3339_utc(expires_ms)?;
    Ok(Some(super::LinearMirrorPlan {
        issue_identifier: issue_identifier.to_owned(),
        target_state: None,
        attach_label_id: None,
        comment_body: format!(
            "RENEW holder={} scope={} fence={fence} eta={eta}",
            sanitize_inline(holder, 128),
            sanitize_inline(scope, 256),
        ),
    }))
}

fn format_release_plan(
    config: &super::LinearMirrorConfig,
    issue_identifier: &str,
    meta: (&str, &str, u64),
    status: (&str, bool),
) -> super::LinearMirrorPlan {
    let (holder, scope, fence) = meta;
    let (reason, is_expired) = status;
    let clean_reason = sanitize_inline(reason, super::MAX_MIRROR_DETAIL_BYTES);
    let fallback = if is_expired {
        "lease expired"
    } else {
        "released"
    };
    let effective_reason = if clean_reason.is_empty() {
        fallback
    } else {
        clean_reason.as_str()
    };
    let verb = if is_expired { "EXPIRED" } else { "RELEASE" };
    super::LinearMirrorPlan {
        issue_identifier: issue_identifier.to_owned(),
        target_state: config.todo_state.clone(),
        attach_label_id: None,
        comment_body: format!(
            "{verb} holder={} scope={} fence={fence} reason={effective_reason}",
            sanitize_inline(holder, 128),
            sanitize_inline(scope, 256),
        ),
    }
}

fn sanitize_inline(value: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in value.trim().chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > max_bytes {
            break;
        }
        out.push(safe);
    }
    out
}
