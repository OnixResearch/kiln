//! Attention item builders for unknown attempt terminations and dispatch recovery.

enum AttemptAttentionMode {
    UnknownTermination,
    DispatchRecovery,
}

fn build_attempt_item(
    mode: AttemptAttentionMode,
    attempt: &kiln_impl_core::ImplementationAttempt,
    work: Option<&kiln_impl_core::ImplementationWork>,
    campaigns: &[(kiln_impl_core::campaign::CampaignState, u64)],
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
    let short_id = attempt
        .identity
        .as_str()
        .get(..12)
        .unwrap_or(attempt.identity.as_str());
    let work_title = work.map(|item| item.title.as_str());
    let (primary_action, id_prefix, severity, title, context_preview, age_ms, ttl_remaining_ms) =
        match mode {
            AttemptAttentionMode::UnknownTermination => (
                "reconcile_termination",
                "unknown_attempt",
                super::super::data::AttentionSeverity::Critical,
                format!("Reconcile unknown termination for attempt {short_id}"),
                serde_json::json!({
                    "summary": format!(
                        "Attempt {} (fence {}) ended with Unknown failure; independent termination observation is required before another attempt.",
                        attempt.identity.as_str(),
                        attempt.fence
                    ),
                    "subkind": "implementation_attempt",
                    "phase": attempt.phase,
                    "cause": attempt.cause,
                    "work_title": work_title,
                    "recovery_status": "unreconciled",
                }),
                attempt
                    .ended_at_ms
                    .or(Some(attempt.claimed_at_ms))
                    .map(|ts| now_ms.saturating_sub(ts)),
                None,
            ),
            AttemptAttentionMode::DispatchRecovery => (
                "dispatch_recovery",
                "dispatch_recovery",
                super::super::data::AttentionSeverity::High,
                format!("Recover started dispatch for attempt {short_id}"),
                serde_json::json!({
                    "summary": format!(
                        "Attempt {} (fence {}) recorded transport intent with no observed workflow execution.",
                        attempt.identity.as_str(),
                        attempt.fence
                    ),
                    "subkind": "dispatch_recovery",
                    "phase": attempt.phase,
                    "dispatch": "transport_started",
                    "recovery_status": "retained_transport_intent",
                    "work_title": work_title,
                }),
                Some(now_ms.saturating_sub(attempt.claimed_at_ms)),
                attempt.lease_until_ms.checked_sub(now_ms),
            ),
        };
    let mut actions = Vec::with_capacity(3);
    actions.push(primary_action);
    actions.push("inspect");
    if cairn_change.is_some() {
        actions.push("open_cairn");
    }
    super::super::data::UnifiedAttentionItem {
        id: format!(
            "{id_prefix}:{}:{}",
            attempt.identity.as_str(),
            attempt.fence
        ),
        kind: super::super::data::AttentionKind::UnknownTerminationOrDispatch,
        severity,
        title,
        target: super::super::data::AttentionTarget {
            campaign_id,
            cairn_change,
            work_id: Some(attempt.work_identity.as_str().to_owned()),
            attempt_id: Some(attempt.identity.as_str().to_owned()),
            fence: Some(attempt.fence),
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview,
        age_ms,
        ttl_remaining_ms,
        allowed_actions: actions,
    }
}

pub(super) fn append_attempt_items(
    ledger: &kiln_impl_core::AttemptLedger,
    work_by_id: &std::collections::BTreeMap<String, &kiln_impl_core::ImplementationWork>,
    campaigns: &[(kiln_impl_core::campaign::CampaignState, u64)],
    now_ms: u64,
    sink: &mut super::super::data::AttentionSink,
) {
    for attempt in ledger.unresolved() {
        if sink.is_full() {
            break;
        }
        let work = work_by_id.get(attempt.work_identity.as_str()).copied();
        sink.push(build_attempt_item(
            AttemptAttentionMode::UnknownTermination,
            attempt,
            work,
            campaigns,
            now_ms,
        ));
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
        sink.push(build_attempt_item(
            AttemptAttentionMode::DispatchRecovery,
            attempt,
            work,
            campaigns,
            now_ms,
        ));
    }
}
