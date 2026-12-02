//! Unified attention aggregation tests across CI, implementation work, and Fleet.

// r[verify kiln.implementation.campaign.unified_attention_and_recovery]
#[test]
fn unified_attention_aggregates_all_six_kinds_and_survives_unavailable_fleet()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("work.sqlite");
    let (attempt2_id, plan_id, snap) = super::setup::seed_attention_store(&db_path)?;
    let untrusted_run = super::setup::sample_untrusted_run()?;
    let now_ms = 5_000;
    let healthy = super::super::triage::data::SourceHealth {
        is_configured: true,
        is_available: true,
        error: None,
    };
    let proj = super::super::triage::merge::assemble_attention(
        now_ms,
        super::super::triage::data::CiAttentionInput {
            health: healthy.clone(),
            runs: vec![untrusted_run],
            repositories: vec!["onix/kiln".into()],
        },
        super::super::triage::data::ImplAttentionInput {
            health: healthy.clone(),
            snapshot: Some(snap.clone()),
        },
        super::setup::sample_fleet_input(&attempt2_id, now_ms)?,
    );
    assert_eq!(proj.counts.untrusted_run_approval, 1);
    assert_eq!(proj.counts.fleet_session_decision, 1);
    assert_eq!(proj.counts.campaign_decision, 1);
    assert_eq!(proj.counts.plan_review_gate, 1);
    assert_eq!(proj.counts.unknown_termination_or_dispatch, 1);
    assert_eq!(proj.counts.expiring_or_conflict_claim, 2);
    assert_eq!(proj.total, 7);
    let plan_item = proj
        .items
        .iter()
        .find(|item| item.kind == super::super::triage::data::AttentionKind::PlanReviewGate)
        .ok_or("plan item")?;
    assert_eq!(plan_item.target.plan_id.as_deref(), Some(plan_id.as_str()));
    assert_eq!(
        plan_item.context_preview.pointer("/steps/0/id"),
        Some(&serde_json::json!("step-1"))
    );
    assert!(plan_item.allowed_actions.contains(&"accept_plan"));

    // Fleet unavailable still keeps CI + implementation items visible.
    let degraded = super::super::triage::merge::assemble_attention(
        now_ms,
        super::super::triage::data::CiAttentionInput {
            health: healthy.clone(),
            runs: Vec::new(),
            repositories: Vec::new(),
        },
        super::super::triage::data::ImplAttentionInput {
            health: healthy,
            snapshot: Some(snap),
        },
        super::setup::degraded_fleet_input(),
    );
    assert!(!degraded.sources.fleet.is_available);
    assert_eq!(
        degraded.sources.fleet.error.as_deref(),
        Some("fleet_unavailable")
    );
    assert_eq!(degraded.counts.plan_review_gate, 1);
    assert_eq!(degraded.counts.unknown_termination_or_dispatch, 1);
    assert_eq!(degraded.counts.campaign_decision, 1);
    Ok(())
}
