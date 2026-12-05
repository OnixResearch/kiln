//! End-to-end HTTP role and identity validation tests for attention, wake, plan review, and reconciliation.

fn assert_attention_and_wake(
    ctx: &crate::server::Context<'_>,
    operator: &crate::access::Principal,
    viewer: &crate::access::Principal,
    worker: &crate::access::Principal,
) {
    let req = crate::server::Request {
        method: "GET".into(),
        target: "/api/implementation/attention".into(),
        body: Vec::new(),
        headers: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        super::super::attention_response(&req, ctx, worker).status,
        403
    );
    assert_eq!(
        super::super::attention_response(&req, ctx, viewer).status,
        200
    );
    let wake_target = "/api/implementation/campaigns/camp-wake/wake";
    let wake_op = super::fixture::post_json(wake_target, &serde_json::json!({"kind":"operator"}));
    assert_eq!(
        super::super::campaign_wake_response(&wake_op, ctx, viewer).status,
        403
    );
    let wake_bad = super::fixture::post_json(wake_target, &serde_json::json!({"kind":"bogus"}));
    assert_eq!(
        super::super::campaign_wake_response(&wake_bad, ctx, operator).status,
        400
    );
    let wake_missing = super::fixture::post_json(
        "/api/implementation/campaigns/missing/wake",
        &serde_json::json!({"kind":"operator"}),
    );
    assert_eq!(
        super::super::campaign_wake_response(&wake_missing, ctx, operator).status,
        404
    );
    let wake_ok = super::fixture::post_json(
        wake_target,
        &serde_json::json!({"kind":"operator","reason":"unblock","request_id":"req-wake-1"}),
    );
    assert_eq!(
        super::super::campaign_wake_response(&wake_ok, ctx, operator).status,
        200
    );
}

fn assert_plan_review_checks(
    ctx: &crate::server::Context<'_>,
    operator: &crate::access::Principal,
    ids: &super::fixture::SeededWorkflowIds,
) {
    let other_op = super::fixture::principal("local:other", "Other", crate::engine::Role::Operator);
    let deny_req = super::fixture::post_json(
        "/api/implementation/plan-review",
        &serde_json::json!({
            "work_id": ids.work_id,
            "plan_id": ids.plan_id,
            "verdict": "accepted",
            "request_id": "req-pr-1",
        }),
    );
    assert_eq!(
        super::super::plan_review_response(&deny_req, ctx, &other_op).status,
        403
    );
    let ok_req = super::fixture::post_json(
        "/api/implementation/plan-review",
        &serde_json::json!({
            "work_id": ids.work_id,
            "plan_id": ids.plan_id,
            "verdict": "accepted",
            "request_id": "req-pr-2",
        }),
    );
    assert_eq!(
        super::super::plan_review_response(&ok_req, ctx, operator).status,
        200
    );
}

fn assert_reconcile_checks(
    ctx: &crate::server::Context<'_>,
    operator: &crate::access::Principal,
    ids: &super::fixture::SeededWorkflowIds,
) -> Result<(), Box<dyn std::error::Error>> {
    let rec_target = "/api/implementation/reconcile-termination";
    let bad_work = super::repeat_hash("9")?;
    for (body, expected) in [
        (
            serde_json::json!({"campaign_id":"camp-wake","work_id":bad_work,"attempt_id":ids.attempt_id,"fence":ids.fence,"request_id":"req-rt-1"}),
            409,
        ),
        (
            serde_json::json!({"campaign_id":"camp-wake","work_id":ids.work_id,"attempt_id":ids.attempt_id,"fence":ids.fence + 1,"request_id":"req-rt-2"}),
            409,
        ),
        (
            serde_json::json!({"campaign_id":"missing-camp","work_id":ids.work_id,"attempt_id":ids.attempt_id,"fence":ids.fence,"request_id":"req-rt-3"}),
            404,
        ),
    ] {
        let req = super::fixture::post_json(rec_target, &body);
        assert_eq!(
            super::super::reconcile_termination_response(&req, ctx, operator).status,
            expected
        );
    }
    let rec_ok = super::super::reconcile_termination_response(
        &super::fixture::post_json(
            rec_target,
            &serde_json::json!({"campaign_id":"camp-wake","work_id":ids.work_id,"attempt_id":ids.attempt_id,"fence":ids.fence,"request_id":"req-rt-4"}),
        ),
        ctx,
        operator,
    );
    assert_eq!(rec_ok.status, 200);
    let rec_json: serde_json::Value = serde_json::from_slice(&rec_ok.body)?;
    assert_eq!(rec_json.get("reconciled"), Some(&serde_json::json!(true)));
    assert_eq!(
        rec_json.get("campaign_woken"),
        Some(&serde_json::json!(true))
    );
    let replay_conflict = super::fixture::post_json(
        rec_target,
        &serde_json::json!({
            "campaign_id": "camp-wake",
            "work_id": ids.work_id,
            "attempt_id": ids.attempt_id,
            "fence": ids.fence,
            "request_id": "req-rt-5",
            "termination": {"contract_version":1,"provider_namespace":"lattice","native_kind":"termination","native_id":"different"},
        }),
    );
    assert_eq!(
        super::super::reconcile_termination_response(&replay_conflict, ctx, operator).status,
        409
    );
    Ok(())
}

// r[verify kiln.implementation.campaign.unified_attention_and_recovery]
#[test]
fn wake_reconcile_termination_and_plan_review_validate_identities_and_roles()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("impl.sqlite");
    let ids = super::fixture::seed_workflow_store(&db_path)?;
    let profile = super::fixture::build_test_profile(dir.path())?;
    let access_profile = crate::access::AccessProfile {
        schema: "kiln.web-access.v1".to_owned(),
        viewers: Vec::new(),
        proxy: None,
    };
    let credentials =
        crate::auth::Credentials::load(&profile, access_profile).map_err(std::io::Error::other)?;
    let engine = super::fixture::build_test_engine(&profile)?;
    let cobs = crate::cobs::Browser::new(None)?;
    let sources = crate::sources::Browser::new(None)?;
    let reviews = crate::reviews::Browser::new(None)?;
    let work = crate::work::Workspace::new(None)?;
    let code_review = crate::code_review::Workspace::new(None)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mantle = crate::mantle::MantleService::new();
    let ctx = crate::server::Context {
        profile: &profile,
        credentials: &credentials,
        engine: &engine,
        cobs: &cobs,
        sources: &sources,
        reviews: &reviews,
        work: &work,
        code_review: &code_review,
        inventory: None,
        implementation_work: Some(&db_path),
        campaign_controls: None,
        dispatch_recovery: None,
        native_runtime_evidence: None,
        execution_artifacts: None,
        fleet: None,
        lattice_sources: None,
        lattice_drafts: None,
        cairn_authoring: None,
        delivery_observations: None,
        mantle: &mantle,
        events: None,
        stop: &stop,
    };
    let operator = super::fixture::principal("local:operator", "Op", crate::engine::Role::Operator);
    let viewer = super::fixture::principal("local:viewer", "Viewer", crate::engine::Role::Viewer);
    let worker = super::fixture::principal("local:worker", "Worker", crate::engine::Role::Worker);
    assert_attention_and_wake(&ctx, &operator, &viewer, &worker);
    assert_plan_review_checks(&ctx, &operator, &ids);
    assert_reconcile_checks(&ctx, &operator, &ids)?;
    Ok(())
}
