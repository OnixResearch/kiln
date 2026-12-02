#[test]
fn touched_immediate_reclaim_waiter_blocks_renew_and_metrics() -> crate::support::harness::TestResult
{
    let fixture = crate::support::harness::fixture()?;
    let now = 8_000_000_u64;

    let whole = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/kiln .",
                "tool": "omp",
                "session": "sess-whole",
                "purpose": "repo-wide check",
                "force_whole": true,
                "reason": "workspace audit",
                "lease_minutes": 20
            })),
        ),
        now,
    );
    assert_eq!(whole.status, 201, "{}", whole.body);
    let whole_id = crate::support::harness::text(&whole.body, "/claim/identity").to_owned();
    let whole_fence = whole
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing whole fence")?;

    let metrics1 = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/metrics", None),
        now + 100,
    );
    assert_eq!(metrics1.status, 200);
    let text1 = metrics1.text.as_deref().ok_or("metrics not text")?;
    assert!(text1.contains("kiln_fleet_claims_whole_open 1"), "{text1}");
    assert!(text1.contains("kiln_fleet_claim_waiters 0"), "{text1}");

    let touched = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{whole_id}/touched"),
            Some(serde_json::json!({
                "fence": whole_fence,
                "files": ["crates/kiln-core/src/lib.rs"],
                "pinned": ["docs"]
            })),
        ),
        now + 200,
    );
    assert_eq!(touched.status, 200, "{}", touched.body);
    assert_eq!(
        crate::support::harness::text(&touched.body, "/outcome"),
        "touched"
    );
    assert_eq!(
        touched.body.pointer("/claim/touched"),
        Some(&serde_json::json!(["crates/kiln-core/src/lib.rs"]))
    );
    assert_eq!(
        touched.body.pointer("/claim/pinned"),
        Some(&serde_json::json!(["docs"]))
    );

    // Untouched unit is immediately auto-carved from the whole-repo claim.
    let carved = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/kiln crates/kiln-fleet",
                "tool": "codex",
                "session": "sess-carver",
                "purpose": "narrow fleet fix"
            })),
        ),
        now + 300,
    );
    assert_eq!(carved.status, 201, "{}", carved.body);

    let listed = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/claims", None),
        now + 400,
    );
    let claims = listed
        .body
        .pointer("/claims")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing claims")?;
    let whole_after = claims
        .iter()
        .find(|c| crate::support::harness::text(c, "/identity") == whole_id)
        .ok_or("missing whole claim")?;
    assert_eq!(
        whole_after.get("carved_units"),
        Some(&serde_json::json!(["crates/kiln-fleet"]))
    );

    // Requesting a touched unit on the whole claim with wait_secs registers a waiter and returns teaching 409.
    let blocked = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/kiln crates/kiln-core",
                "tool": "codex",
                "session": "sess-waiter",
                "purpose": "need core",
                "wait_secs": 1
            })),
        ),
        now + 500,
    );
    assert_eq!(blocked.status, 409, "{}", blocked.body);
    assert_eq!(
        crate::support::harness::text(&blocked.body, "/code"),
        "fleet_claim_conflict"
    );
    assert_eq!(
        blocked.body.get("holder_touched"),
        Some(&serde_json::json!(["crates/kiln-core/src/lib.rs"]))
    );
    assert_eq!(
        blocked.body.get("holder_pinned"),
        Some(&serde_json::json!(["docs"]))
    );
    assert!(
        blocked.body.pointer("/waiter/id").is_some(),
        "{}",
        blocked.body
    );

    let metrics2 = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/metrics", None),
        now + 2_000,
    );
    let text2 = metrics2.text.as_deref().ok_or("metrics not text")?;
    assert!(text2.contains("kiln_fleet_claim_waiters 1"), "{text2}");

    // Waiter on an untouched unit (or narrow claim with waiter) blocks renew when queued on untouched scope.
    let narrow_resp = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/aspen crates",
                "tool": "omp",
                "session": "sess-parent",
                "purpose": "broad narrow claim"
            })),
        ),
        now + 2_100,
    );
    assert_eq!(narrow_resp.status, 201, "{}", narrow_resp.body);
    let narrow_id = crate::support::harness::text(&narrow_resp.body, "/claim/identity").to_owned();
    let narrow_fence = narrow_resp
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing narrow fence")?;
    let waiter_resp = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/aspen crates/aspen-core",
                "tool": "codex",
                "session": "sess-waiter-2",
                "purpose": "need aspen-core",
                "wait_secs": 1
            })),
        ),
        now + 2_200,
    );
    assert_eq!(waiter_resp.status, 409, "{}", waiter_resp.body);
    let renew_blocked = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{narrow_id}/renew"),
            Some(serde_json::json!({ "fence": narrow_fence })),
        ),
        now + 3_500,
    );
    assert_eq!(renew_blocked.status, 409, "{}", renew_blocked.body);
    assert_eq!(
        crate::support::harness::text(&renew_blocked.body, "/code"),
        "fleet_claim_waiter_blocked"
    );
    Ok(())
}

#[test]
fn release_session_releases_only_matching_session_and_tool() -> crate::support::harness::TestResult
{
    let fixture = crate::support::harness::fixture()?;
    let now = 9_000_000_u64;
    for (scope, tool, session) in [
        ("onixresearch/kiln crates/kiln-fleet", "codex", "sess-rel"),
        ("onixresearch/aspen crates/aspen-core", "codex", "sess-rel"),
        ("onixresearch/kiln docs", "omp", "sess-rel"),
    ] {
        let resp = fixture.service.route(
            crate::support::harness::PEER,
            &crate::support::harness::request(
                "POST",
                "/v1/claims",
                Some(serde_json::json!({
                    "scope": scope,
                    "tool": tool,
                    "session": session,
                    "purpose": "release-session test"
                })),
            ),
            now,
        );
        assert_eq!(resp.status, 201, "{}", resp.body);
    }

    let released = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims/release-session",
            Some(serde_json::json!({
                "session": "sess-rel",
                "tool": "codex",
                "note": "session done"
            })),
        ),
        now + 1_000,
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(
        crate::support::harness::text(&released.body, "/outcome"),
        "released"
    );
    assert_eq!(released.body.get("count"), Some(&serde_json::json!(2)));

    let remaining = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/claims", None),
        now + 2_000,
    );
    let claims = remaining
        .body
        .pointer("/claims")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing claims")?;
    assert_eq!(claims.len(), 1, "{}", remaining.body);
    assert_eq!(
        crate::support::harness::text(claims.first().ok_or("missing claim")?, "/holder/tool"),
        "omp"
    );
    Ok(())
}
