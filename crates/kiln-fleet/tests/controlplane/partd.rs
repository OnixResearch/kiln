fn assert_fdb_pause_breach(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let fdb = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/disruption-budgets",
            None,
            Some(serde_json::json!({
                "disruption_budgets": [{
                    "name": "aspen-pool",
                    "hosts": [crate::fixture::PEER, crate::fixture::PEER_TWO],
                    "max_unavailable": 1
                }]
            })),
        )?,
        now,
    );
    assert_eq!(fdb.status, 200, "{}", fdb.body);

    let c1 = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/pause",
            None,
            Some(serde_json::json!({ "reason": "nixos deploy" })),
        )?,
        now + 10,
    );
    assert_eq!(c1.status, 200, "{}", c1.body);

    let c2 = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen1/pause",
            None,
            Some(serde_json::json!({ "reason": "concurrent deploy" })),
        )?,
        now + 20,
    );
    assert_eq!(c2.status, 409, "{}", c2.body);
    assert_eq!(
        c2.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_disruption_budget_exceeded")
    );
    Ok(())
}

fn assert_fdb_claim_breach(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let claim_breach = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/claims",
            None,
            Some(serde_json::json!({
                "scope": "aspen1 system",
                "tool": "onix-deploy",
                "session": "s1",
                "purpose": "deploy aspen1",
                "lease_minutes": 15
            })),
        )?,
        now + 25,
    );
    assert_eq!(claim_breach.status, 409, "{}", claim_breach.body);
    assert_eq!(
        claim_breach
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_disruption_budget_exceeded")
    );
    Ok(())
}

fn assert_degraded_blocks_resume(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let spec_resp = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(serde_json::json!({
                "target_rev": "rev1",
                "target_flake_ref": "github:onixcomputer/onix-core/rev1"
            })),
        )?,
        now + 30,
    );
    assert_eq!(spec_resp.status, 200, "{}", spec_resp.body);
    let degraded = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "rev1",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "smoke_passed",
                    "status": "false",
                    "observed_generation": 1,
                    "reason": "unit failed",
                    "updated_ms": now + 35
                }]
            })),
        )?,
        now + 35,
    );
    assert_eq!(degraded.status, 200, "{}", degraded.body);
    let resume_denied = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("POST", "/v1/machines/aspen3/resume", None, None)?,
        now + 40,
    );
    assert_eq!(resume_denied.status, 409, "{}", resume_denied.body);
    assert_eq!(
        resume_denied
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_machine_degraded")
    );
    Ok(())
}

fn assert_clear_degraded_and_taints(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let cleared = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "rev1",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 1,
                    "reason": "healthy",
                    "updated_ms": now + 45
                }]
            })),
        )?,
        now + 45,
    );
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    let resume_ok = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("POST", "/v1/machines/aspen3/resume", None, None)?,
        now + 50,
    );
    assert_eq!(resume_ok.status, 200, "{}", resume_ok.body);

    let non_op = service.route(
        crate::fixture::PEER,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/taints",
            None,
            Some(serde_json::json!({ "taints": [] })),
        )?,
        now + 55,
    );
    assert_eq!(non_op.status, 403, "{}", non_op.body);
    Ok(())
}

#[test]
fn pause_fdb_quorum_taints_and_degraded_resume_guard_work() -> crate::fixture::TestResult {
    let (_dir, service) = crate::fixture::test_service()?;
    let now = 1_700_000_000_000;
    assert_fdb_pause_breach(&service, now)?;
    assert_fdb_claim_breach(&service, now)?;
    assert_degraded_blocks_resume(&service, now)?;
    assert_clear_degraded_and_taints(&service, now)
}
