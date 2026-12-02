//! Attention item builders for campaign decisions and unapplied effects.

fn decision_actions(
    state: &kiln_core::implementation::campaign::DecisionRequestState,
    scope: &str,
    has_cairn_change: bool,
) -> Vec<&'static str> {
    let mut actions = Vec::with_capacity(3);
    if *state == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
        && scope == "current"
    {
        actions.push("resolve_decision");
    } else if *state == kiln_core::implementation::campaign::DecisionRequestState::Unissued {
        actions.push("issue_decision");
    }
    actions.push("inspect");
    if has_cairn_change {
        actions.push("open_cairn");
    }
    actions
}

fn build_campaign_decision_item(
    state: &kiln_core::implementation::campaign::CampaignState,
    store_version: u64,
    decision: &kiln_core::implementation::campaign::HumanDecisionRequest,
    now_ms: u64,
) -> super::super::data::UnifiedAttentionItem {
    let cairn_change = super::super::merge::member_cairn_change(state, &decision.member);
    let scope = kiln_cairn_service::cairn_workspace::decision_scope(state, decision);
    let severity = if decision.state
        == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
    {
        super::super::data::AttentionSeverity::High
    } else {
        super::super::data::AttentionSeverity::Medium
    };
    let actions = decision_actions(&decision.state, scope, cairn_change.is_some());
    super::super::data::UnifiedAttentionItem {
        id: format!(
            "campaign_decision:{}:{}",
            state.contract.campaign_id,
            decision.identity.as_str()
        ),
        kind: super::super::data::AttentionKind::CampaignDecision,
        severity,
        title: format!(
            "Campaign {} decision: {}",
            state.contract.campaign_id, decision.member
        ),
        target: super::super::data::AttentionTarget {
            campaign_id: Some(state.contract.campaign_id.clone()),
            cairn_change,
            work_id: decision
                .work_identity
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            decision_id: Some(decision.identity.as_str().to_owned()),
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": decision.question,
            "question": decision.question,
            "options": decision.options,
            "recommendation": decision.recommendation,
            "member": decision.member,
            "category": decision.kind,
            "state": decision.state,
            "scope": scope,
            "campaign_version": store_version,
            "policy_identity": decision.policy_identity,
            "candidate_identity": decision.candidate_identity,
            "decision_revision": decision.decision_revision,
        }),
        age_ms: Some(now_ms.saturating_sub(decision.created_ms)),
        ttl_remaining_ms: None,
        allowed_actions: actions,
    }
}

fn build_campaign_effect_item(
    state: &kiln_core::implementation::campaign::CampaignState,
    effect: &kiln_core::implementation::campaign::PendingEffect,
) -> super::super::data::UnifiedAttentionItem {
    let cairn_change = super::super::merge::member_cairn_change(state, &effect.member);
    super::super::data::UnifiedAttentionItem {
        id: format!(
            "unknown_campaign_effect:{}:{}",
            state.contract.campaign_id,
            effect.effect_id.as_str()
        ),
        kind: super::super::data::AttentionKind::UnknownTerminationOrDispatch,
        severity: super::super::data::AttentionSeverity::High,
        title: format!(
            "Reconcile {} effect in campaign {}",
            effect.owner, state.contract.campaign_id
        ),
        target: super::super::data::AttentionTarget {
            campaign_id: Some(state.contract.campaign_id.clone()),
            cairn_change,
            work_id: effect
                .work_identity
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            attempt_id: effect
                .attempt_identity
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            fence: effect.attempt_fence,
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Campaign {} member {} has unapplied {:?} effect {} ({:?}).",
                state.contract.campaign_id,
                effect.member,
                effect.operation,
                effect.effect_id.as_str(),
                effect.state
            ),
            "subkind": "campaign_effect",
            "effect_id": effect.effect_id,
            "operation": effect.operation,
            "owner": effect.owner,
            "effect_state": effect.state,
        }),
        age_ms: None,
        ttl_remaining_ms: None,
        allowed_actions: vec!["wake_campaign", "inspect"],
    }
}

pub(super) fn append_campaign_items(
    campaigns: &[(kiln_core::implementation::campaign::CampaignState, u64)],
    now_ms: u64,
    known_repositories: &mut std::collections::BTreeSet<String>,
    sink: &mut super::super::data::AttentionSink,
) {
    for (state, store_version) in campaigns {
        if known_repositories.len() < super::super::data::MAX_KNOWN_REPOSITORIES {
            known_repositories.insert(state.contract.repository.clone());
        }
        for decision in state.decisions.values() {
            if sink.is_full() {
                return;
            }
            if matches!(
                decision.state,
                kiln_core::implementation::campaign::DecisionRequestState::Outstanding
                    | kiln_core::implementation::campaign::DecisionRequestState::Unissued
            ) {
                sink.push(build_campaign_decision_item(
                    state,
                    *store_version,
                    decision,
                    now_ms,
                ));
            }
        }
        for effect in state.pending_effects.values() {
            if sink.is_full() {
                return;
            }
            let is_pending = !effect.progress_applied
                && matches!(
                    effect.state,
                    kiln_core::implementation::campaign::EffectState::Unknown
                        | kiln_core::implementation::campaign::EffectState::IntentPersisted
                );
            if is_pending {
                sink.push(build_campaign_effect_item(state, effect));
            }
        }
    }
}
