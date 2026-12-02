fn propose_plan_v2(
    db_path: &std::path::Path,
    state: &crate::p2t::prep::SeedState,
) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    let plan_v2 = kiln_core::implementation::ImplementationPlan {
        schema: kiln_core::implementation::PLAN_SCHEMA.to_owned(),
        work_identity: state.work_plan_id.clone(),
        revision: 2,
        previous: Some(state.plan_v1_id.clone()),
        author: "agent:coder".into(),
        steps: vec![
            kiln_core::implementation::PlanStep {
                id: "step-1".into(),
                text: "Implement core with explicit bounds".into(),
            },
            kiln_core::implementation::PlanStep {
                id: "step-2".into(),
                text: "Add negative tests".into(),
            },
        ],
    };
    let plan_v2_id = plan_v2
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let mut imp = kiln_implementer::Implementer::open_with_local_operator(
        db_path,
        kiln_core::implementation::Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
        },
        "local:operator",
    )?;
    let _proposed =
        imp.plan_review(&kiln_core::implementation::PlanReviewCommand::Propose { plan: plan_v2 })?;
    Ok(plan_v2_id)
}

fn verify_v1_annotate(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    let (pf_get_status, pf_get) = crate::p2t::client::http_json(
        live.addr,
        "GET",
        &format!(
            "/api/implementation/plan-feedback?work={}",
            state.work_plan_id.as_str()
        ),
        &live.vw_tok,
        None,
    )?;
    assert_eq!(pf_get_status, 200);
    assert_eq!(pf_get.get("revision"), Some(&serde_json::json!(1)));
    assert_eq!(
        pf_get.pointer("/steps/0/id"),
        Some(&serde_json::json!("step-1"))
    );

    let (pf_ann_status, pf_ann) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/plan-feedback",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_plan_id,
            "plan_id": state.plan_v1_id,
            "expected_revision": 1,
            "step_id": "step-1",
            "comment": "Verify bounds explicitly",
            "blocking": true,
            "annotation_id": "ann-bounds-1",
            "request_id": "req-pf-1"
        })),
    )?;
    assert_eq!(pf_ann_status, 200);
    assert_eq!(
        pf_ann.pointer("/gate/gate"),
        Some(&serde_json::json!("unresolved"))
    );
    assert_eq!(
        pf_ann
            .get("items")
            .and_then(serde_json::Value::as_array)
            .ok_or("missing items array")?
            .len(),
        1
    );
    Ok(())
}

fn verify_v1_block_and_resolve(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/plan-review",
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_plan_id,
                "plan_id": state.plan_v1_id,
                "expected_revision": 1,
                "verdict": "accepted",
                "request_id": "req-pr-blocked"
            })),
        )?
        .0,
        409
    );

    let (pf_res_status, pf_res) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/plan-feedback",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_plan_id,
            "plan_id": state.plan_v1_id,
            "expected_revision": 1,
            "action": "resolve",
            "annotation_id": "ann-bounds-1",
            "request_id": "req-pf-resolve"
        })),
    )?;
    assert_eq!(pf_res_status, 200);
    assert_eq!(
        pf_res.pointer("/gate/gate"),
        Some(&serde_json::json!("unreviewed"))
    );
    Ok(())
}

fn verify_stale_v1_guards(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
    plan_v2_id: &kiln_core::types::ContentId,
) -> Result<(), Box<dyn std::error::Error>> {
    let (stale_pr_status, stale_pr) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/plan-review",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_plan_id,
            "plan_id": state.plan_v1_id,
            "expected_revision": 1,
            "verdict": "accepted",
            "request_id": "req-pr-stale"
        })),
    )?;
    assert_eq!(stale_pr_status, 409);
    assert_eq!(
        stale_pr.get("code"),
        Some(&serde_json::json!("implementation_plan_revision"))
    );
    assert_eq!(stale_pr.get("actual_revision"), Some(&serde_json::json!(2)));
    assert_eq!(
        stale_pr
            .get("actual_plan_id")
            .and_then(serde_json::Value::as_str),
        Some(plan_v2_id.as_str())
    );

    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/plan-feedback",
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_plan_id,
                "plan_id": state.plan_v1_id,
                "expected_revision": 1,
                "step_id": "step-1",
                "comment": "late note",
                "request_id": "req-pf-stale"
            })),
        )?
        .0,
        409
    );
    Ok(())
}

pub fn verify_plan_review_section(
    db_path: &std::path::Path,
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    verify_v1_annotate(live, state)?;
    verify_v1_block_and_resolve(live, state)?;
    let plan_v2_id = propose_plan_v2(db_path, state)?;
    verify_stale_v1_guards(live, state, &plan_v2_id)?;

    let (ok_pr_status, ok_pr) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/plan-review",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_plan_id,
            "plan_id": plan_v2_id,
            "expected_revision": 2,
            "verdict": "accepted",
            "request_id": "req-pr-ok"
        })),
    )?;
    assert_eq!(ok_pr_status, 200);
    assert_eq!(ok_pr.get("revision"), Some(&serde_json::json!(2)));
    assert_eq!(
        ok_pr.pointer("/gate/gate"),
        Some(&serde_json::json!("accepted"))
    );
    let receipt = ok_pr
        .get("receipt_digest")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing receipt_digest")?;
    assert_eq!(receipt.len(), 64);
    Ok(())
}
