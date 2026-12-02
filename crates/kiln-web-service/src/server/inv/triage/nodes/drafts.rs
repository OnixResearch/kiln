//! Attention item builders for plan review gates.

fn plan_gate_label(gate: Option<&kiln_core::implementation::PlanGate>) -> &'static str {
    match gate {
        Some(kiln_core::implementation::PlanGate::NoPlan) | None => "no_plan",
        Some(kiln_core::implementation::PlanGate::Unresolved { .. }) => "unresolved",
        Some(kiln_core::implementation::PlanGate::Unreviewed { .. }) => "unreviewed",
        Some(kiln_core::implementation::PlanGate::ChangesRequested { .. }) => "changes_requested",
        Some(kiln_core::implementation::PlanGate::Accepted { .. }) => "accepted",
    }
}

fn collect_plan_steps(
    latest_plan: Option<&kiln_core::implementation::ImplementationPlan>,
) -> Vec<serde_json::Value> {
    let Some(plan) = latest_plan else {
        return Vec::new();
    };
    plan.steps
        .iter()
        .take(super::super::data::MAX_PLAN_STEPS_PREVIEW)
        .map(|step| serde_json::json!({ "id": step.id, "text": step.text }))
        .collect()
}

fn collect_unresolved_annotations(
    thread: Option<&kiln_core::implementation::PlanThread>,
) -> Vec<serde_json::Value> {
    let Some(thread) = thread else {
        return Vec::new();
    };
    let resolved_ids: std::collections::BTreeSet<&str> = thread
        .resolutions
        .iter()
        .map(|res| res.annotation.as_str())
        .collect();
    thread
        .annotations
        .iter()
        .filter(|ann| ann.blocking && !resolved_ids.contains(ann.id.as_str()))
        .map(|ann| {
            serde_json::json!({
                "id": ann.id,
                "reviewer": ann.reviewer,
                "region": ann.region,
                "note": ann.note,
                "blocking": ann.blocking,
            })
        })
        .collect()
}

fn plan_gate_actions(
    has_plan_id: bool,
    has_unresolved: bool,
    gate_label: &str,
    has_cairn_change: bool,
) -> Vec<&'static str> {
    let mut actions = Vec::with_capacity(4);
    if has_plan_id && !has_unresolved && matches!(gate_label, "unreviewed" | "changes_requested") {
        actions.push("accept_plan");
        actions.push("request_plan_changes");
    }
    actions.push("inspect");
    if has_cairn_change {
        actions.push("open_cairn");
    }
    actions
}

fn build_plan_gate_item(
    work: &kiln_core::implementation::ImplementationWork,
    work_id: &kiln_core::types::ContentId,
    ledger: &kiln_core::implementation::WorkLedger,
    snapshot: &kiln_implementer::observation::CanonicalSnapshot,
    reviewers: &[String],
) -> super::super::data::UnifiedAttentionItem {
    let cairn_change = super::super::merge::cairn_change_for_work(work);
    let campaign_id = super::super::merge::campaign_for_work(
        &snapshot.campaigns,
        &super::super::merge::WorkCampaignLookup {
            work_id,
            attempt_id: None,
            repository: Some(&work.repository),
            cairn_change: cairn_change.as_deref(),
        },
    );
    let thread = ledger.plan_thread(work_id);
    let latest_plan = thread.and_then(|value| value.plans.last());
    let plan_id = latest_plan.and_then(|plan| plan.identity().ok());
    let gate = thread.and_then(|value| value.gate().ok());
    let gate_label = plan_gate_label(gate.as_ref());
    let steps = collect_plan_steps(latest_plan);
    let unresolved_annotations = collect_unresolved_annotations(thread);
    let actions = plan_gate_actions(
        plan_id.is_some(),
        !unresolved_annotations.is_empty(),
        gate_label,
        cairn_change.is_some(),
    );
    super::super::data::UnifiedAttentionItem {
        id: format!("plan_gate:{}", work_id.as_str()),
        kind: super::super::data::AttentionKind::PlanReviewGate,
        severity: super::super::data::AttentionSeverity::High,
        title: format!("Plan review required: {}", work.title),
        target: super::super::data::AttentionTarget {
            campaign_id,
            cairn_change,
            work_id: Some(work_id.as_str().to_owned()),
            plan_id: plan_id.as_ref().map(|id| id.as_str().to_owned()),
            ..super::super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Work \"{}\" is blocked on plan_not_accepted (gate: {gate_label}).",
                work.title
            ),
            "work_title": work.title,
            "work_revision": work.revision,
            "gate": gate_label,
            "plan_id": plan_id.as_ref().map(|id| id.as_str().to_owned()),
            "revision": latest_plan.map(|plan| plan.revision),
            "author": latest_plan.map(|plan| plan.author.as_str()),
            "steps": steps,
            "unresolved_annotations": unresolved_annotations,
            "reviewers": reviewers,
        }),
        age_ms: None,
        ttl_remaining_ms: None,
        allowed_actions: actions,
    }
}

pub(super) fn append_plan_gate_items(
    ledger: &kiln_core::implementation::WorkLedger,
    snapshot: &kiln_implementer::observation::CanonicalSnapshot,
    sink: &mut super::super::data::AttentionSink,
) {
    let reviewers: Vec<String> = match ledger.plan_review_policy() {
        Some(policy) => policy.reviewers.iter().cloned().collect(),
        None => Vec::new(),
    };
    for work in ledger.current() {
        if sink.is_full() {
            break;
        }
        let (Ok(work_id), Ok(canonical_key)) = (work.identity(), work.canonical_key()) else {
            continue;
        };
        let is_plan_blocked = matches!(
            ledger.eligibility_of(&canonical_key),
            Some(kiln_core::implementation::Eligibility::Blocked { reasons })
                if reasons.contains(&kiln_core::implementation::BlockReason::PlanNotAccepted)
        );
        if is_plan_blocked {
            sink.push(build_plan_gate_item(
                work, &work_id, ledger, snapshot, &reviewers,
            ));
        }
    }
}
