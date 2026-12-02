struct ClaimMeta {
    id: String,
    fence: u64,
    expires_ms: u64,
}

fn acquire_claim(
    service: &kiln_fleet::api::Service,
    scope: &str,
    tool: &str,
    purpose: &str,
    now: u64,
) -> crate::support::harness::TestResult<(kiln_fleet::http::Response, ClaimMeta)> {
    let resp = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": scope,
                "tool": tool,
                "session": "sess-batch",
                "purpose": purpose,
                "lease_minutes": 15
            })),
        ),
        now,
    );
    assert_eq!(resp.status, 201, "{}", resp.body);
    let id = crate::support::harness::text(&resp.body, "/claim/identity").to_owned();
    let fence = resp
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing fence")?;
    let expires_ms = resp
        .body
        .pointer("/claim/expires_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing expires_ms")?;
    Ok((
        resp,
        ClaimMeta {
            id,
            fence,
            expires_ms,
        },
    ))
}

fn verify_batch_codex(
    service: &kiln_fleet::api::Service,
    now: u64,
    c2: &ClaimMeta,
    c3: &ClaimMeta,
) -> crate::support::harness::TestResult {
    // 3. Batch renew with tool filter "codex" renews id1 and id2, leaving id3 untouched.
    let batch_codex = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/claims/renew-session",
            Some(serde_json::json!({
                "session": "sess-batch",
                "tool": "codex",
                "lease_minutes": 30
            })),
        ),
        now + 20_000,
    );
    assert_eq!(batch_codex.status, 200, "{}", batch_codex.body);
    let renewed = batch_codex
        .body
        .get("renewed")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing renewed array")?;
    assert_eq!(renewed.len(), 2, "{}", batch_codex.body);
    for item in renewed {
        let prev = item
            .get("previous_fence")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing previous_fence")?;
        let next = item
            .get("fence")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing fence")?;
        let expires = item
            .get("expires_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing expires_ms")?;
        assert!(next >= prev, "fence must be preserved or bumped: {item}");
        assert_eq!(expires, now + 20_000 + 30 * 60_000);
        assert_eq!(
            item.get("next_renew_after_ms"),
            Some(&serde_json::json!(600_000))
        );
    }
    let state = service.store.open_coordinator()?.fleet_state()?;
    let claim3 = state
        .claims
        .claims
        .values()
        .find(|c| c.identity.as_str() == c3.id)
        .ok_or("missing claim3")?;
    assert_eq!(
        claim3.expires_ms, c3.expires_ms,
        "omp claim should not have been renewed"
    );
    let claim2 = state
        .claims
        .claims
        .values()
        .find(|c| c.identity.as_str() == c2.id)
        .ok_or("missing claim2")?;
    assert!(claim2.expires_ms > c2.expires_ms);
    Ok(())
}

fn verify_empty_and_invalid_batch(service: &kiln_fleet::api::Service, now: u64) {
    // 4. Empty / unknown session returns 200 with empty renewed list.
    let empty = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/claims/renew-session",
            Some(serde_json::json!({ "session": "nonexistent-session" })),
        ),
        now + 30_000,
    );
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert_eq!(
        empty
            .body
            .get("renewed")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    // 5. Negative: empty session string and out-of-range lease_minutes are rejected with 400.
    let bad_session = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/claims/renew-session",
            Some(serde_json::json!({ "session": "   " })),
        ),
        now + 30_000,
    );
    assert_eq!(bad_session.status, 400, "{}", bad_session.body);
    let bad_lease = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/claims/renew-session",
            Some(serde_json::json!({ "session": "sess-batch", "lease_minutes": 0 })),
        ),
        now + 30_000,
    );
    assert_eq!(bad_lease.status, 400, "{}", bad_lease.body);
}

#[test]
fn renew_session_renews_multiple_claims_filters_by_tool_and_reports_next_renew_after_ms()
-> crate::support::harness::TestResult {
    let f = crate::support::harness::fixture()?;
    let now = 5_000_000;

    let (resp1, c1) = acquire_claim(
        &f.service,
        "OnixResearch/kiln crates/kiln-fleet",
        "codex",
        "first slice",
        now,
    )?;
    assert_eq!(
        resp1.body.get("next_renew_after_ms"),
        Some(&serde_json::json!(300_000))
    );
    let (_, c2) = acquire_claim(
        &f.service,
        "OnixResearch/kiln crates/kiln-fleet-core",
        "codex",
        "second slice",
        now,
    )?;
    let (_, c3) = acquire_claim(
        &f.service,
        "OnixResearch/kiln docs",
        "omp",
        "other tool",
        now,
    )?;

    // 2. Single renew also includes next_renew_after_ms and extends expires_ms.
    let single = f.service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{}/renew", c1.id),
            Some(serde_json::json!({ "fence": c1.fence, "lease_minutes": 30 })),
        ),
        now + 10_000,
    );
    assert_eq!(single.status, 200, "{}", single.body);
    assert_eq!(
        single.body.get("next_renew_after_ms"),
        Some(&serde_json::json!(600_000))
    );
    let exp1_after = single
        .body
        .pointer("/claim/expires_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing exp1_after")?;
    assert!(exp1_after > c1.expires_ms);

    verify_batch_codex(&f.service, now, &c2, &c3)?;
    verify_empty_and_invalid_batch(&f.service, now);
    Ok(())
}
