//! Campaign query validation and pure summary/index projection.

pub(crate) const CAMPAIGN_INDEX_SCHEMA: &str = "kiln.implementation-campaigns.v1";
pub(super) const MAX_CAMPAIGN_INDEX_SCAN: usize = 1_000;
pub(super) const MAX_CAMPAIGN_INDEX_ENTRIES: usize = 200;

pub(crate) fn admit_campaign_request(
    method: &str,
    role: crate::engine::Role,
    target: &str,
) -> Result<Option<String>, super::super::AdmissionFailure> {
    if role == crate::engine::Role::Worker {
        return Err((403, "inventory_forbidden"));
    }
    if method != "GET" {
        return Err((405, "inventory_read_only"));
    }
    let Some((_, query)) = target.split_once('?') else {
        return Ok(None);
    };
    // Each percent-encoded UTF-8 byte occupies three query bytes (%HH).
    let value = query
        .strip_prefix("campaign=")
        .filter(|value| {
            value.len() <= kiln_core::implementation::campaign::MAX_ID_BYTES * 3
                && !value.contains('&')
        })
        .ok_or((400, "campaign_projection_query_invalid"))?;
    let identity = crate::engine::api::decoded(value)
        .map_err(|_| (400, "campaign_projection_query_invalid"))?;
    if identity.trim().is_empty()
        || identity.len() > kiln_core::implementation::campaign::MAX_ID_BYTES
        || identity.chars().any(char::is_control)
    {
        return Err((400, "campaign_projection_query_invalid"));
    }
    Ok(Some(identity))
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct CampaignSummary {
    pub(crate) campaign_id: String,
    pub(crate) status: &'static str,
    pub(crate) store_version: u64,
    pub(crate) revision: u64,
    pub(crate) repository: String,
    pub(crate) repository_identity: String,
    pub(crate) member_count: usize,
    pub(crate) pending_decisions: usize,
    pub(crate) unissued_decisions: usize,
    pub(crate) pending_effects: usize,
    #[serde(rename = "paused")]
    pub(crate) is_paused: bool,
    #[serde(rename = "cancelled")]
    pub(crate) is_cancelled: bool,
    #[serde(rename = "complete")]
    pub(crate) is_complete: bool,
    pub(crate) updated_at: Option<u64>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct CampaignIndex {
    pub(crate) schema: &'static str,
    pub(crate) campaigns: Vec<CampaignSummary>,
    #[serde(rename = "bounded")]
    pub(crate) is_bounded: bool,
    #[serde(rename = "truncated")]
    pub(crate) is_truncated: bool,
}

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
    let has_pending_effect = state.pending_effects.values().any(|effect| {
        !effect.progress_applied
            && matches!(
                effect.state,
                kiln_core::implementation::campaign::EffectState::IntentPersisted
                    | kiln_core::implementation::campaign::EffectState::Unknown
            )
    });
    if has_pending_effect {
        return "reconciling";
    }
    match state.evaluate().decision.operation {
        kiln_core::implementation::campaign::CampaignOperation::Blocked => "blocked",
        kiln_core::implementation::campaign::CampaignOperation::Wait => "waiting",
        kiln_core::implementation::campaign::CampaignOperation::Reconcile
        | kiln_core::implementation::campaign::CampaignOperation::AuthorArtifact
        | kiln_core::implementation::campaign::CampaignOperation::RepairArtifact
        | kiln_core::implementation::campaign::CampaignOperation::Code
        | kiln_core::implementation::campaign::CampaignOperation::RepairCode
        | kiln_core::implementation::campaign::CampaignOperation::RetryInfrastructure
        | kiln_core::implementation::campaign::CampaignOperation::Verify
        | kiln_core::implementation::campaign::CampaignOperation::Publish
        | kiln_core::implementation::campaign::CampaignOperation::Integrate
        | kiln_core::implementation::campaign::CampaignOperation::Lifecycle
        | kiln_core::implementation::campaign::CampaignOperation::RequestDecision
        | kiln_core::implementation::campaign::CampaignOperation::Replan
        | kiln_core::implementation::campaign::CampaignOperation::Complete => "active",
    }
}

pub(super) fn summarize_campaign(
    state: &kiln_core::implementation::campaign::CampaignState,
    store_version: u64,
    last_batch_ms: Option<u64>,
) -> CampaignSummary {
    let is_complete = state.complete();
    let pending_decisions = state
        .decisions
        .values()
        .filter(|decision| {
            decision.state == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
        })
        .count();
    let unissued_decisions = state
        .decisions
        .values()
        .filter(|decision| {
            decision.state == kiln_core::implementation::campaign::DecisionRequestState::Unissued
        })
        .count();
    let pending_effects = state
        .pending_effects
        .values()
        .filter(|effect| !effect.progress_applied)
        .count();
    let updated_at = last_batch_ms
        .into_iter()
        .chain(state.decisions.values().map(|decision| decision.created_ms))
        .max();
    CampaignSummary {
        campaign_id: state.contract.campaign_id.clone(),
        status: campaign_status(state, is_complete),
        store_version,
        revision: state.contract.revision,
        repository: state.contract.repository.clone(),
        repository_identity: crate::inventory::campaign_projection::repository_identity(
            &state.contract.repository,
        ),
        member_count: state.contract.members.len(),
        pending_decisions,
        unissued_decisions,
        pending_effects,
        is_paused: state.paused,
        is_cancelled: state.cancelled,
        is_complete,
        updated_at,
    }
}

pub(super) fn build_campaign_index(
    mut campaigns: Vec<CampaignSummary>,
    has_overflow: bool,
) -> CampaignIndex {
    campaigns.sort_by(|left, right| {
        let left_done = u8::from(left.is_complete || left.is_cancelled);
        let right_done = u8::from(right.is_complete || right.is_cancelled);
        left_done
            .cmp(&right_done)
            .then_with(|| {
                std::cmp::Reverse(left.updated_at).cmp(&std::cmp::Reverse(right.updated_at))
            })
            .then_with(|| left.campaign_id.cmp(&right.campaign_id))
    });
    let is_truncated = has_overflow || campaigns.len() > MAX_CAMPAIGN_INDEX_ENTRIES;
    campaigns.truncate(MAX_CAMPAIGN_INDEX_ENTRIES);
    CampaignIndex {
        schema: CAMPAIGN_INDEX_SCHEMA,
        campaigns,
        is_bounded: true,
        is_truncated,
    }
}
