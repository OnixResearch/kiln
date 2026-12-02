fn assert_invalid_claim_bodies(fixture: &crate::support::harness::Fixture) {
    let peer = crate::support::harness::PEER;
    for (body, status) in [
        (
            crate::support::harness::claim_body("OnixResearch/kiln ../etc", "s3"),
            400,
        ),
        (
            crate::support::harness::claim_body("OnixResearch/kiln", "s3"),
            400,
        ),
        (
            serde_json::json!({ "scope": "OnixResearch/kiln x", "tool": "omp" }),
            400,
        ),
        (
            serde_json::json!({
                "scope": "OnixResearch/kiln x",
                "tool": "omp",
                "session": "s",
                "purpose": "p",
                "extra": 1
            }),
            400,
        ),
        (
            serde_json::json!({
                "scope": "OnixResearch/kiln y",
                "tool": "omp",
                "session": "s",
                "purpose": "p",
                "lease_minutes": 100_000
            }),
            400,
        ),
    ] {
        assert_eq!(
            fixture.call(peer, "POST", "/v1/claims", Some(body)).status,
            status
        );
    }
}

fn assert_renew_statuses(fixture: &crate::support::harness::Fixture, identity: &str, fence: u64) {
    let peer = crate::support::harness::PEER;
    let renew = format!("/v1/claims/{identity}/renew");
    assert_eq!(
        fixture
            .call(
                "aspen1",
                "POST",
                &renew,
                Some(serde_json::json!({ "fence": fence })),
            )
            .status,
        403
    );
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &renew,
                Some(serde_json::json!({ "fence": fence + 9 })),
            )
            .status,
        409
    );
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &renew,
                Some(serde_json::json!({ "fence": fence, "lease_minutes": 30 })),
            )
            .status,
        200
    );
    let unknown = format!("/v1/claims/{}/renew", "e".repeat(64));
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &unknown,
                Some(serde_json::json!({ "fence": 1 })),
            )
            .status,
        404
    );
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                "/v1/claims/zz/renew",
                Some(serde_json::json!({ "fence": 1 })),
            )
            .status,
        400
    );
}

fn assert_release_statuses(fixture: &crate::support::harness::Fixture, identity: &str, fence: u64) {
    let peer = crate::support::harness::PEER;
    let release = format!("/v1/claims/{identity}/release");
    let released = fixture.call(
        peer,
        "POST",
        &release,
        Some(serde_json::json!({ "fence": fence, "note": "done" })),
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(
        crate::support::harness::text(&released.body, "/outcome"),
        "released"
    );
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &release,
                Some(serde_json::json!({ "fence": fence })),
            )
            .status,
        409
    );
}

fn assert_misc_routes(fixture: &crate::support::harness::Fixture) {
    let peer = crate::support::harness::PEER;
    assert_eq!(fixture.call(peer, "GET", "/v1/nothing", None).status, 404);
    assert_eq!(fixture.call(peer, "DELETE", "/v1/claims", None).status, 405);
    assert_eq!(fixture.call(peer, "GET", "/v2/claims", None).status, 404);
    assert_eq!(fixture.call(peer, "POST", "/v1/machines", None).status, 405);
    for path in ["/v1/machines", "/v1/work", "/v1/attempts", "/v1/decisions"] {
        assert_eq!(fixture.call(peer, "GET", path, None).status, 200, "{path}");
    }
}

fn acquire_initial_claims(fixture: &crate::support::harness::Fixture) -> (String, u64) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let mut declared =
        crate::support::harness::claim_body("OnixResearch/kiln crates/kiln-fleet", "s1");
    if let Some(object) = declared.as_object_mut() {
        object.insert("host".into(), serde_json::json!(coord));
    }
    let granted = fixture.call(peer, "POST", "/v1/claims", Some(declared.clone()));
    assert_eq!(granted.status, 201, "{}", granted.body);
    assert_eq!(
        crate::support::harness::text(&granted.body, "/claim/holder/host"),
        peer
    );
    let identity = crate::support::harness::text(&granted.body, "/claim/identity").to_owned();
    let fence = granted
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    assert_eq!(
        fixture
            .call(peer, "POST", "/v1/claims", Some(declared))
            .status,
        200
    );
    let conflict = fixture.call(
        coord,
        "POST",
        "/v1/claims",
        Some(crate::support::harness::claim_body(
            "onixresearch/kiln crates",
            "s2",
        )),
    );
    assert_eq!(conflict.status, 409);
    assert_eq!(
        crate::support::harness::text(&conflict.body, "/code"),
        "fleet_claim_conflict"
    );
    assert_eq!(
        fixture
            .call(
                coord,
                "POST",
                "/v1/claims",
                Some(crate::support::harness::claim_body(
                    "OnixResearch/kiln docs",
                    "s2",
                )),
            )
            .status,
        201
    );
    (identity, fence)
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.api.scenario.identity] r[verify kiln.fleet.claims.scenario.conflict]
fn claims_bind_the_authenticated_host_and_map_statuses() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let (identity, fence) = acquire_initial_claims(&fixture);
    assert_invalid_claim_bodies(&fixture);
    let listed = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/claims",
        None,
    );
    assert_eq!(listed.status, 200);
    assert_eq!(
        listed
            .body
            .pointer("/claims")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_renew_statuses(&fixture, &identity, fence);
    assert_release_statuses(&fixture, &identity, fence);
    assert_misc_routes(&fixture);
    Ok(())
}
