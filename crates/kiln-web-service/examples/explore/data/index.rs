//! Campaign index projection builder from the canonical campaign store.

fn campaign_status(
    state: &kiln_core::implementation::campaign::CampaignState,
    is_complete: bool,
) -> &'static str {
    if state.cancelled {
        return "cancelled";
    }
    if is_complete {
        return "complete";
    }
    if state.paused {
        return "paused";
    }
    match state.evaluate().decision.operation {
        kiln_core::implementation::campaign::CampaignOperation::Blocked => "blocked",
        kiln_core::implementation::campaign::CampaignOperation::Wait => "waiting",
        _ => "active",
    }
}

fn summarize_campaign(
    store: &kiln_implementer::campaign::CampaignStore,
    state: &kiln_core::implementation::campaign::CampaignState,
) -> crate::app::Result<serde_json::Value> {
    let id = state.contract.campaign_id.clone();
    let store_version = store.version(&id)?.unwrap_or(1);
    let is_complete = state.complete();
    let pending_decisions = state
        .decisions
        .values()
        .filter(|d| {
            d.state == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
        })
        .count();
    let unissued_decisions = state
        .decisions
        .values()
        .filter(|d| d.state == kiln_core::implementation::campaign::DecisionRequestState::Unissued)
        .count();
    let pending_effects = state
        .pending_effects
        .values()
        .filter(|e| !e.progress_applied)
        .count();
    let status = campaign_status(state, is_complete);
    let updated_at = state.decisions.values().map(|d| d.created_ms).max();
    Ok(serde_json::json!({
        "campaign_id": id,
        "status": status,
        "store_version": store_version,
        "revision": state.contract.revision,
        "repository": state.contract.repository,
        "repository_identity": kiln_web_service::inventory::campaign_projection::repository_identity(&state.contract.repository),
        "member_count": state.contract.members.len(),
        "pending_decisions": pending_decisions,
        "unissued_decisions": unissued_decisions,
        "pending_effects": pending_effects,
        "paused": state.paused,
        "cancelled": state.cancelled,
        "complete": is_complete,
        "updated_at": updated_at,
    }))
}

pub(crate) fn campaign_summaries(
    campaign_db: &std::path::Path,
) -> crate::app::Result<serde_json::Value> {
    let store = kiln_implementer::campaign::CampaignStore::open(campaign_db)?;
    let states = store.list()?;
    let summaries = states
        .iter()
        .map(|state| summarize_campaign(&store, state))
        .collect::<crate::app::Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "synthetic": true,
        "schema": crate::data::CAMPAIGN_INDEX_SCHEMA,
        "campaigns": summaries,
        "bounded": true,
        "truncated": false
    }))
}
