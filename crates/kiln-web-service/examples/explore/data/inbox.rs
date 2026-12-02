//! Combined implementation attention projection builder.

const MAX_ITEMS: usize = 128;

fn untrusted_run_item(
    ci_engine: &mut kiln_web_service::engine::Engine,
    ci_runs: &std::collections::BTreeMap<String, String>,
    principal: &kiln_web_service::access::Principal,
) -> Option<serde_json::Value> {
    let awaiting_id = ci_runs.get("awaiting-approval")?;
    let resp = ci_engine
        .api_as("GET", &format!("/api/runs/{awaiting_id}"), &[], principal)
        .ok()?;
    if !(200..300).contains(&resp.status) {
        return None;
    }
    let run: serde_json::Value = serde_json::from_slice(&resp.body).ok()?;
    let commit = run
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let project_id = run.get("project_id");
    let pr_label = run
        .pointer("/untrusted/pull_request")
        .and_then(serde_json::Value::as_u64)
        .map_or_else(String::new, |n| format!(" (PR #{n})"));
    Some(serde_json::json!({
        "id": format!("untrusted_run:{awaiting_id}"),
        "kind": "UntrustedRunApproval",
        "severity": "high",
        "title": format!("Untrusted run awaiting approval{pr_label}: {awaiting_id}"),
        "target": {
            "run_id": awaiting_id,
            "project_id": project_id,
            "campaign_id": null,
            "cairn_change": null,
            "work_id": null,
            "attempt_id": null,
            "fence": null,
            "claim_id": null,
            "decision_id": null,
            "plan_id": null,
            "machine": null,
            "scope": null,
            "source_commit": commit
        },
        "context_preview": {
            "summary": "Synthetic untrusted pull-request run requires explicit operator approval before execution.",
            "project_id": project_id,
            "source_revision": commit
        },
        "age_ms": Some(60_000),
        "ttl_remaining_ms": null,
        "allowed_actions": ["approve", "inspect"]
    }))
}

fn decision_to_item(
    now: u64,
    campaign_id: &str,
    store_version: u64,
    decision: &kiln_core::implementation::campaign::HumanDecisionRequest,
) -> Option<serde_json::Value> {
    let is_active = matches!(
        decision.state,
        kiln_core::implementation::campaign::DecisionRequestState::Outstanding
            | kiln_core::implementation::campaign::DecisionRequestState::Unissued
    );
    if !is_active {
        return None;
    }
    let is_outstanding =
        decision.state == kiln_core::implementation::campaign::DecisionRequestState::Outstanding;
    let actions: &[&str] = if is_outstanding {
        &["resolve_decision", "wake_campaign", "inspect"]
    } else {
        &["issue_decision", "inspect"]
    };
    Some(serde_json::json!({
        "id": format!("campaign_decision:{campaign_id}:{}", decision.identity.as_str()),
        "kind": "CampaignDecision",
        "severity": if is_outstanding { "high" } else { "medium" },
        "title": format!("Campaign {campaign_id} decision: {}", decision.member),
        "target": {
            "run_id": null,
            "project_id": null,
            "campaign_id": campaign_id,
            "cairn_change": decision.member.split('/').next(),
            "work_id": decision.work_identity.as_ref().map(|id| id.as_str().to_owned()),
            "attempt_id": null,
            "fence": null,
            "claim_id": null,
            "decision_id": decision.identity.as_str(),
            "plan_id": null,
            "machine": null,
            "scope": null,
            "source_commit": null
        },
        "context_preview": {
            "summary": decision.question,
            "question": decision.question,
            "options": decision.options,
            "recommendation": decision.recommendation,
            "member": decision.member,
            "category": decision.kind,
            "state": decision.state,
            "campaign_version": store_version
        },
        "age_ms": Some(now.saturating_sub(decision.created_ms)),
        "ttl_remaining_ms": null,
        "allowed_actions": actions
    }))
}

fn collect_campaign_decisions(now: u64, campaign_db: &std::path::Path) -> Vec<serde_json::Value> {
    let Ok(store) = kiln_implementer::campaign::CampaignStore::open(campaign_db) else {
        return Vec::new();
    };
    let Ok(states) = store.list() else {
        return Vec::new();
    };
    states
        .iter()
        .flat_map(|state| {
            let store_version = store
                .version(&state.contract.campaign_id)
                .ok()
                .flatten()
                .unwrap_or(1);
            state.decisions.values().filter_map(move |decision| {
                decision_to_item(now, &state.contract.campaign_id, store_version, decision)
            })
        })
        .take(MAX_ITEMS)
        .collect()
}

fn fleet_decision_item(now: u64) -> serde_json::Value {
    let decision_id = crate::app::hex_id("synthetic-fleet-decision-open-1");
    let attempt_active = "d".repeat(64);
    let attempt_short = attempt_active.get(..12).unwrap_or(attempt_active.as_str());
    let session_active = crate::app::hex_id("synthetic-fleet-session-1");
    serde_json::json!({
        "id": format!("fleet_decision:{decision_id}"),
        "kind": "FleetSessionDecision",
        "severity": "high",
        "title": format!("Agent question on attempt {attempt_short}"),
        "target": {
            "run_id": null,
            "project_id": null,
            "campaign_id": null,
            "cairn_change": null,
            "work_id": null,
            "attempt_id": attempt_active,
            "fence": 1,
            "claim_id": null,
            "decision_id": decision_id,
            "plan_id": null,
            "machine": "example-desktop",
            "scope": null,
            "source_commit": null
        },
        "context_preview": {
            "summary": "[Synthetic] Confirm whether to keep the release-notes artifact minimal before rerun?",
            "question": "[Synthetic] Confirm whether to keep the release-notes artifact minimal before rerun?",
            "session": session_active,
            "attempt": attempt_active,
            "raised_ms": now.saturating_sub(120_000),
            "stale_observation": false,
            "session_state": "working"
        },
        "age_ms": Some(120_000),
        "ttl_remaining_ms": null,
        "allowed_actions": ["answer_decision", "inspect_pane", "inspect"]
    })
}

fn expiring_claim_item(now: u64) -> serde_json::Value {
    let attempt_active = "d".repeat(64);
    let claim_expiring = crate::app::hex_id("synthetic-fleet-claim-expiring-1");
    serde_json::json!({
        "id": format!("expiring_claim:{claim_expiring}"),
        "kind": "ExpiringOrConflictClaim",
        "severity": "medium",
        "title": "Claim expiring soon: example/release-service crates/release",
        "target": {
            "run_id": null,
            "project_id": null,
            "campaign_id": null,
            "cairn_change": null,
            "work_id": null,
            "attempt_id": attempt_active,
            "fence": 1,
            "claim_id": claim_expiring,
            "decision_id": null,
            "plan_id": null,
            "machine": "example-desktop",
            "scope": "example/release-service crates/release",
            "source_commit": null
        },
        "context_preview": {
            "summary": "Simulated claim held by antigravity on example-desktop for example/release-service crates/release expires in 600s.",
            "subkind": "expiring_claim",
            "holder": "antigravity on example-desktop, session synth-session-1",
            "scope_text": "example/release-service crates/release",
            "purpose": "Synthetic coordination lease expiring soon (disposable example)",
            "expires_ms": now.saturating_add(crate::data::EXPIRING_CLAIM_REMAINING_MS)
        },
        "age_ms": Some(crate::data::CLAIM_LEASE_MS.saturating_sub(crate::data::EXPIRING_CLAIM_REMAINING_MS)),
        "ttl_remaining_ms": Some(crate::data::EXPIRING_CLAIM_REMAINING_MS),
        "allowed_actions": ["renew_claim", "release_claim", "inspect"]
    })
}

pub(crate) fn payload_json(
    ws: &mut crate::app::runtime::Workspace,
    now: u64,
    principal: &kiln_web_service::access::Principal,
) -> crate::app::Result<serde_json::Value> {
    let mut items: Vec<serde_json::Value> = Vec::with_capacity(MAX_ITEMS);
    let mut counts = std::collections::BTreeMap::from([
        ("UntrustedRunApproval", 0_usize),
        ("FleetSessionDecision", 0_usize),
        ("CampaignDecision", 0_usize),
        ("PlanReviewGate", 0_usize),
        ("UnknownTerminationOrDispatch", 0_usize),
        ("ExpiringOrConflictClaim", 0_usize),
    ]);
    if let Some(item) = untrusted_run_item(&mut ws.ci.engine, &ws.ci.runs, principal) {
        *counts.entry("UntrustedRunApproval").or_insert(0) += 1;
        items.push(item);
    }
    let campaign_items = collect_campaign_decisions(now, &ws.campaign);
    *counts.entry("CampaignDecision").or_insert(0) += campaign_items.len();
    items.extend(campaign_items);
    *counts.entry("FleetSessionDecision").or_insert(0) += 1;
    items.push(fleet_decision_item(now));
    *counts.entry("ExpiringOrConflictClaim").or_insert(0) += 1;
    items.push(expiring_claim_item(now));
    let total = items.len();
    Ok(serde_json::json!({
        "synthetic": true,
        "schema": crate::data::ATTENTION_SCHEMA,
        "generated_at_ms": now,
        "items": items,
        "total": total,
        "bounded": true,
        "truncated": false,
        "counts": counts,
        "sources": {
            "ci_engine": {"configured": true, "available": true, "error": null},
            "implementation_work": {"configured": true, "available": true, "error": null},
            "fleet": {"configured": true, "available": true, "error": null}
        }
    }))
}
