//! Attention item builders for Fleet session decisions and claims.

fn build_fleet_decision_item(
    decision: &kiln_core::fleet::Decision,
    attempt_hints: &std::collections::BTreeMap<String, super::data::FleetAttemptHint>,
    now_ms: u64,
) -> super::data::UnifiedAttentionItem {
    let attempt_str = decision.attempt.as_str().to_owned();
    let hint = attempt_hints.get(&attempt_str);
    let is_stale_observation = kiln_core::fleet::is_stale_observation_decision(decision);
    let short_attempt = attempt_str.get(..12).unwrap_or(&attempt_str);
    let title = if is_stale_observation {
        format!("Stale agent observation on attempt {short_attempt}")
    } else {
        format!("Agent question on attempt {short_attempt}")
    };
    super::data::UnifiedAttentionItem {
        id: format!("fleet_decision:{}", decision.identity.as_str()),
        kind: super::data::AttentionKind::FleetSessionDecision,
        severity: super::data::AttentionSeverity::High,
        title,
        target: super::data::AttentionTarget {
            attempt_id: Some(attempt_str),
            decision_id: Some(decision.identity.as_str().to_owned()),
            machine: hint.and_then(|item| item.machine.clone()),
            ..super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": decision.question,
            "question": decision.question,
            "session": decision.session,
            "attempt": decision.attempt,
            "raised_ms": decision.raised_ms,
            "stale_observation": is_stale_observation,
            "session_state": hint.and_then(|item| item.session_state.as_deref()),
        }),
        age_ms: Some(now_ms.saturating_sub(decision.raised_ms)),
        ttl_remaining_ms: None,
        allowed_actions: vec![
            "answer_decision",
            "inspect_pane",
            "cancel_attempt",
            "inspect",
        ],
    }
}

fn build_expiring_claim_item(
    claim: &kiln_core::fleet::FleetClaim,
    now_ms: u64,
) -> super::data::UnifiedAttentionItem {
    let remaining = claim.expires_ms.saturating_sub(now_ms);
    let severity = if remaining <= super::data::CLAIM_CRITICAL_WINDOW_MS {
        super::data::AttentionSeverity::High
    } else {
        super::data::AttentionSeverity::Medium
    };
    let scope = claim.scope.text();
    super::data::UnifiedAttentionItem {
        id: format!("expiring_claim:{}", claim.identity.as_str()),
        kind: super::data::AttentionKind::ExpiringOrConflictClaim,
        severity,
        title: format!("Claim expiring soon: {scope}"),
        target: super::data::AttentionTarget {
            attempt_id: claim.attempt.as_ref().map(|item| item.as_str().to_owned()),
            claim_id: Some(claim.identity.as_str().to_owned()),
            fence: Some(claim.fence),
            machine: Some(claim.holder.host.clone()),
            scope: Some(scope.clone()),
            ..super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Claim held by {} for {} expires in {}s.",
                claim.holder.label(),
                scope,
                remaining / 1000
            ),
            "subkind": "expiring_claim",
            "holder": claim.holder.label(),
            "scope_text": scope,
            "purpose": claim.purpose,
            "expires_ms": claim.expires_ms,
        }),
        age_ms: Some(now_ms.saturating_sub(claim.granted_ms)),
        ttl_remaining_ms: Some(remaining),
        allowed_actions: vec!["renew_claim", "release_claim", "inspect"],
    }
}

fn build_foreign_claim_item(
    foreign: &super::data::ForeignClaimView,
    has_live_overlap: bool,
    now_ms: u64,
) -> super::data::UnifiedAttentionItem {
    let scope_text = if foreign.scope_text.is_empty() {
        foreign.scope.text()
    } else {
        foreign.scope_text.clone()
    };
    let age_ms = if foreign.age_ms > 0 {
        foreign.age_ms
    } else {
        now_ms.saturating_sub(foreign.date_unix_ms)
    };
    let digest = blake3::hash(format!("{}:{}", foreign.message_id, scope_text).as_bytes())
        .to_hex()
        .to_string();
    let severity = if has_live_overlap {
        super::data::AttentionSeverity::High
    } else {
        super::data::AttentionSeverity::Medium
    };
    let holder_display = if foreign.holder.is_empty() {
        &foreign.author
    } else {
        &foreign.holder
    };
    let short_digest = digest.get(..16).unwrap_or(&digest);
    super::data::UnifiedAttentionItem {
        id: format!("foreign_claim:{short_digest}"),
        kind: super::data::AttentionKind::ExpiringOrConflictClaim,
        severity,
        title: format!("Foreign claim conflict: {scope_text}"),
        target: super::data::AttentionTarget {
            scope: Some(scope_text.clone()),
            ..super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Foreign swarm claim on {} held by {} (author {}).",
                scope_text, holder_display, foreign.author
            ),
            "subkind": "foreign_claim",
            "scope_text": scope_text,
            "holder": foreign.holder,
            "author": foreign.author,
            "message_id": foreign.message_id,
            "overlaps_live_claim": has_live_overlap,
        }),
        age_ms: Some(age_ms),
        ttl_remaining_ms: foreign.stale_after_ms.checked_sub(age_ms),
        allowed_actions: vec!["inspect"],
    }
}

pub(super) fn append_fleet_items(
    fleet: &super::data::FleetAttentionInput,
    now_ms: u64,
    known_repositories: &std::collections::BTreeSet<String>,
    sink: &mut super::data::AttentionSink,
) {
    for decision in &fleet.decisions {
        if sink.is_full() {
            return;
        }
        if decision.is_open() {
            sink.push(build_fleet_decision_item(
                decision,
                &fleet.attempt_hints,
                now_ms,
            ));
        }
    }
    let live_claims: Vec<&kiln_core::fleet::FleetClaim> = fleet
        .claims
        .iter()
        .filter(|claim| claim.is_live(now_ms))
        .collect();
    let horizon = now_ms.saturating_add(super::data::CLAIM_EXPIRING_WINDOW_MS);
    for claim in &live_claims {
        if sink.is_full() {
            return;
        }
        if claim.expires_ms <= horizon {
            sink.push(build_expiring_claim_item(claim, now_ms));
        }
    }
    for foreign in &fleet.foreign_claims {
        if sink.is_full() {
            return;
        }
        let has_live_overlap = live_claims
            .iter()
            .any(|claim| kiln_core::fleet::overlaps(&foreign.scope, &claim.scope));
        let has_repo_overlap = known_repositories.iter().any(|repo| {
            super::merge::repository_matches_scope_target(repo, foreign.scope.target_text())
        });
        if has_live_overlap || has_repo_overlap {
            sink.push(build_foreign_claim_item(foreign, has_live_overlap, now_ms));
        }
    }
}
