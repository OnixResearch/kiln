//! Attention item builders for unknown attempt terminations and dispatch recovery.

fn build_unknown_attempt_item(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    work: Option<&kiln_core::implementation::ImplementationWork>,
    campaigns: &[(kiln_core::implementation::campaign::CampaignState, u64)],
    now_ms: u64,
) -> super::super::data::UnifiedAttentionItem {
    let cairn_change = work.and_then(super::super::merge::cairn_change_for_work);
    let campaign_id = super::super::merge::campaign_for_work(
        campaigns,
        &super::super::merge::WorkCampaignLookup {
            work_id: &attempt.work_identity,
            attempt_id: Some(&attempt.identity),
            repository: work.map(|item| item.repository.as_str()),
            cairn_change: cairn_change.as_deref(),
        },
    );
    let mut actions = Vec::with_capacity(3);
    actions.push("reconcile_termination");
    actions.push("inspect");
    if cairn_change.is_some() {
        actions.push("open_cairn");
    }
    super::super::data::UnifiedAttentionItem {
        id: format!(
            "unknown_attempt:{}:{}",
            attempt.identity.as_str(),
            attempt.fence
        ),
        kind: super::super::data::AttentionKind::UnknownTerminationOrDispatch,
        severity: super::super::data::AttentionSeverity::Critical,
        title: format!(
            "Reconcile unknown termination for attempt {}",
            attempt
                .identity
                .as_str()
                .get(..12)
                .unwrap_or(attempt.identity.as_str())
        ),
        target: super::super::data::AttentionTarget {
            campaign_id,
            cairn_change,
            work_id: Some(attempt.work_identity.as_str().to_owned()),
            attempt_id: Some(attempt.identity.as_str().to_owned()),
            fence: Some(attempt.fence),
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Attempt {} (fence {}) ended with Unknown failure; independent termination observation is required before another attempt.",
                attempt.identity.as_str(),
                attempt.fence
            ),
            "subkind": "implementation_attempt",
            "phase": attempt.phase,
            "cause": attempt.cause,
            "work_title": work.map(|item| item.title.as_str()),
            "recovery_status": "unreconciled",
        }),
        age_ms: attempt
            .ended_at_ms
            .or(Some(attempt.claimed_at_ms))
            .map(|ts| now_ms.saturating_sub(ts)),
        ttl_remaining_ms: None,
        allowed_actions: actions,
    }
}

fn build_dispatch_recovery_item(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    work: Option<&kiln_core::implementation::ImplementationWork>,
    campaigns: &[(kiln_core::implementation::campaign::CampaignState, u64)],
    now_ms: u64,
) -> super::super::data::UnifiedAttentionItem {
    let cairn_change = work.and_then(super::super::merge::cairn_change_for_work);
    let campaign_id = super::super::merge::campaign_for_work(
        campaigns,
        &super::super::merge::WorkCampaignLookup {
            work_id: &attempt.work_identity,
            attempt_id: Some(&attempt.identity),
            repository: work.map(|item| item.repository.as_str()),
            cairn_change: cairn_change.as_deref(),
        },
    );
    let mut actions = Vec::with_capacity(3);
    actions.push("dispatch_recovery");
    actions.push("inspect");
    if cairn_change.is_some() {
        actions.push("open_cairn");
    }
    super::super::data::UnifiedAttentionItem {
        id: format!(
            "dispatch_recovery:{}:{}",
            attempt.identity.as_str(),
            attempt.fence
        ),
        kind: super::super::data::AttentionKind::UnknownTerminationOrDispatch,
        severity: super::super::data::AttentionSeverity::High,
        title: format!(
            "Recover started dispatch for attempt {}",
            attempt
                .identity
                .as_str()
                .get(..12)
                .unwrap_or(attempt.identity.as_str())
        ),
        target: super::super::data::AttentionTarget {
            campaign_id,
            cairn_change,
            work_id: Some(attempt.work_identity.as_str().to_owned()),
            attempt_id: Some(attempt.identity.as_str().to_owned()),
            fence: Some(attempt.fence),
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Attempt {} (fence {}) recorded transport intent with no observed workflow execution.",
                attempt.identity.as_str(),
                attempt.fence
            ),
            "subkind": "dispatch_recovery",
            "phase": attempt.phase,
            "dispatch": "transport_started",
            "recovery_status": "retained_transport_intent",
            "work_title": work.map(|item| item.title.as_str()),
        }),
        age_ms: Some(now_ms.saturating_sub(attempt.claimed_at_ms)),
        ttl_remaining_ms: attempt.lease_until_ms.checked_sub(now_ms),
        allowed_actions: actions,
    }
}

pub(super) fn append_attempt_items(
    ledger: &kiln_core::implementation::AttemptLedger,
    work_by_id: &std::collections::BTreeMap<String, &kiln_core::implementation::ImplementationWork>,
    campaigns: &[(kiln_core::implementation::campaign::CampaignState, u64)],
    now_ms: u64,
    sink: &mut super::super::data::AttentionSink,
) {
    for attempt in ledger.unresolved() {
        if sink.is_full() {
            break;
        }
        let work = work_by_id.get(attempt.work_identity.as_str()).copied();
        sink.push(build_unknown_attempt_item(attempt, work, campaigns, now_ms));
    }
    for attempt in ledger.attempts() {
        if sink.is_full() {
            break;
        }
        if !attempt.phase.is_active()
            || attempt.workflow.is_some()
            || !ledger.dispatch_requires_recovery(&attempt.identity)
        {
            continue;
        }
        let work = work_by_id.get(attempt.work_identity.as_str()).copied();
        sink.push(build_dispatch_recovery_item(
            attempt, work, campaigns, now_ms,
        ));
    }
}
