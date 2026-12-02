fn create_pending_approval(service: &kiln_fleet::api::Service) -> Result<String, String> {
    let missing = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/approvals/does-not-exist/approve",
            Some(serde_json::json!({ "expected_candidate_id": "cand-1", "approve": true })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(missing.status, 404, "{}", missing.body);

    let created = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/approvals/new/approve",
            Some(serde_json::json!({
                "repository": "OnixResearch/kiln",
                "pull_request_number": 99,
                "candidate_id": "cand-pr-99-v1",
                "revision": "1111222233334444",
                "author": "external-contributor",
                "association": "first_time_contributor"
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        created
            .body
            .pointer("/approval/status")
            .and_then(serde_json::Value::as_str),
        Some("pending")
    );
    let approval_id = created
        .body
        .pointer("/approval/approval_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing approval_id".to_owned())?
        .to_owned();

    let listed = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/approvals", None, None)?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let approvals = listed
        .body
        .get("approvals")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "missing approvals array".to_owned())?;
    assert_eq!(approvals.len(), 1);
    Ok(approval_id)
}

fn check_approval_refusals(
    service: &kiln_fleet::api::Service,
    approve_path: &str,
) -> Result<(), String> {
    let non_op = service.route(
        crate::fixture::PEER,
        &crate::fixture::req(
            "POST",
            approve_path,
            Some(serde_json::json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": true
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS + 10,
    );
    assert_eq!(non_op.status, 403, "{}", non_op.body);
    assert_eq!(
        non_op.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_pr_approval_forbidden")
    );

    let mismatch = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            approve_path,
            Some(serde_json::json!({
                "expected_candidate_id": "cand-pr-99-v2-force-pushed",
                "approve": true,
                "reason": "stale review"
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS + 20,
    );
    assert_eq!(mismatch.status, 409, "{}", mismatch.body);
    assert_eq!(
        mismatch
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_pr_approval_candidate_mismatch")
    );
    Ok(())
}

fn check_approve_and_repeat(
    service: &kiln_fleet::api::Service,
    approve_path: &str,
) -> Result<(), String> {
    let approved = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            approve_path,
            Some(serde_json::json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": true,
                "reason": "verified clean diff"
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS + 30,
    );
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_eq!(
        approved
            .body
            .pointer("/approval/status")
            .and_then(serde_json::Value::as_str),
        Some("approved")
    );
    assert_eq!(
        approved
            .body
            .pointer("/approval/decided_by")
            .and_then(serde_json::Value::as_str),
        Some(crate::fixture::COORDINATOR)
    );

    let repeat = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            approve_path,
            Some(serde_json::json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": false
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS + 40,
    );
    assert_eq!(repeat.status, 409, "{}", repeat.body);
    assert_eq!(
        repeat.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_pr_approval_already_decided")
    );
    Ok(())
}

#[test]
fn pr_approval_create_toctou_refusal_role_check_and_approve() -> Result<(), String> {
    let (_dir, service) = crate::fixture::test_service()?;
    let approval_id = create_pending_approval(&service)?;
    let approve_path = format!("/v1/approvals/{approval_id}/approve");
    check_approval_refusals(&service, &approve_path)?;
    check_approve_and_repeat(&service, &approve_path)?;
    Ok(())
}
