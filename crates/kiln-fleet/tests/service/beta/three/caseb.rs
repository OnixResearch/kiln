fn assert_claim_request_id_dedup(fixture: &crate::support::harness::Fixture, now: u64) {
    let peer = crate::support::harness::PEER;
    let granted = fixture.service.route(
        peer,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "OnixResearch/kiln crates/kiln-fleet",
                "tool": "omp",
                "session": "s-req",
                "purpose": "idempotency test",
                "request_id": "claim-req-1",
            })),
        ),
        now,
    );
    assert_eq!(granted.status, 201, "{}", granted.body);
    let claim_id = crate::support::harness::text(&granted.body, "/claim/identity").to_owned();
    assert_renew_dedup_and_release(fixture, &claim_id, now);
}

fn assert_renew_dedup_and_release(
    fixture: &crate::support::harness::Fixture,
    claim_id: &str,
    now: u64,
) {
    let coord = crate::support::harness::COORDINATOR;
    let renew_path = format!("/v1/claims/{claim_id}/renew");
    let renew_body = serde_json::json!({
        "fence": 1,
        "lease_minutes": 30,
        "request_id": "renew-req-1"
    });
    let renewed = fixture.service.route(
        coord,
        &crate::support::harness::request("POST", &renew_path, Some(renew_body.clone())),
        now + 10,
    );
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    assert_eq!(
        renewed.body.get("outcome"),
        Some(&serde_json::json!("renewed"))
    );

    let renewed_replay = fixture.service.route(
        coord,
        &crate::support::harness::request("POST", &renew_path, Some(renew_body)),
        now + 20,
    );
    assert_eq!(renewed_replay.status, 200);
    assert_eq!(renewed_replay.body, renewed.body);

    let renew_conflict = fixture.service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            &renew_path,
            Some(
                serde_json::json!({ "fence": 2, "lease_minutes": 60, "request_id": "renew-req-1" }),
            ),
        ),
        now + 30,
    );
    assert_eq!(renew_conflict.status, 409);

    let released = fixture.service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{claim_id}/release"),
            Some(serde_json::json!({ "fence": 1, "note": "done", "request_id": "release-req-1" })),
        ),
        now + 40,
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(
        released.body.get("outcome"),
        Some(&serde_json::json!("released"))
    );
}

fn assert_cancel_and_answer_request_id(
    fixture: &crate::support::harness::Fixture,
    now: u64,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let mut store = fixture.service.store.open_coordinator()?;
    let work = crate::support::harness::work(
        &"a".repeat(40),
        &crate::support::harness::content('b')?,
        &["crates/kiln-fleet"],
    )?;
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now + 50, kiln_impl_core::DEFAULT_LEASE_MS)?
        .ok_or("missing attempt")?;
    let attempt_id = attempt.identity.as_str().to_owned();
    let cancel_path = format!("/v1/attempts/{attempt_id}/cancel");
    let cancel_body = serde_json::json!({
        "reason": "operator stop",
        "request_id": "cancel-req-1"
    });
    let cancelled = fixture.service.route(
        coord,
        &crate::support::harness::request("POST", &cancel_path, Some(cancel_body.clone())),
        now + 60,
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let cancel_replay = fixture.service.route(
        coord,
        &crate::support::harness::request("POST", &cancel_path, Some(cancel_body)),
        now + 70,
    );
    assert_eq!(cancel_replay.status, 200);
    assert_eq!(cancel_replay.body, cancelled.body);

    let bad_req_id = fixture.service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            &cancel_path,
            Some(serde_json::json!({
                "reason": "operator stop",
                "request_id": "bad id with spaces"
            })),
        ),
        now + 80,
    );
    assert_eq!(bad_req_id.status, 400);

    let missing_decision = "c".repeat(64);
    let ans = fixture.service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/decisions/{missing_decision}/answer"),
            Some(serde_json::json!({ "text": "proceed", "request_id": "answer-req-1" })),
        ),
        now + 90,
    );
    assert_eq!(ans.status, 404, "{}", ans.body);
    Ok(())
}

#[test]
fn claim_cancel_and_answer_routes_accept_and_deduplicate_request_id()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let now: u64 = 10_000_000_000;
    assert_claim_request_id_dedup(&fixture, now);
    assert_cancel_and_answer_request_id(&fixture, now)
}
