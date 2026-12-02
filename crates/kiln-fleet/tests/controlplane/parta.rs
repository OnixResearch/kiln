fn assert_lagging_and_synced_status(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let status_lag = service.route(
        crate::fixture::PEER,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "old000",
                "observed_generation": 0,
                "system_path": "/nix/store/old-system",
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 0,
                    "reason": "booted",
                    "updated_ms": now + 20
                }]
            })),
        )?,
        now + 20,
    );
    assert_eq!(status_lag.status, 200, "{}", status_lag.body);
    assert_eq!(
        status_lag
            .body
            .pointer("/report/drift/state")
            .and_then(serde_json::Value::as_str),
        Some("drifted")
    );

    let status_ok = service.route(
        crate::fixture::PEER,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "abc123def",
                "observed_generation": 1,
                "system_path": "/nix/store/new-system",
                "conditions": [
                    {
                        "kind": "ready",
                        "status": "true",
                        "observed_generation": 1,
                        "reason": "deployed",
                        "updated_ms": now + 30
                    },
                    {
                        "kind": "smoke_passed",
                        "status": "true",
                        "observed_generation": 1,
                        "reason": "smoke_ok",
                        "updated_ms": now + 30
                    }
                ]
            })),
        )?,
        now + 30,
    );
    assert_eq!(status_ok.status, 200, "{}", status_ok.body);
    assert_eq!(
        status_ok
            .body
            .pointer("/report/drift/state")
            .and_then(serde_json::Value::as_str),
        Some("in_sync")
    );
    Ok(())
}

fn assert_snapshot_in_sync(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let snap = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 40,
    );
    assert_eq!(snap.status, 200, "{}", snap.body);
    assert_eq!(
        snap.body
            .pointer("/drift/aspen3/drift/state")
            .and_then(serde_json::Value::as_str),
        Some("in_sync")
    );
    assert!(
        snap.body
            .get("head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= 3
    );
    assert!(
        snap.body
            .pointer("/claims/claims")
            .is_some_and(serde_json::Value::is_array)
    );
    assert!(
        snap.body
            .pointer("/machines/machines")
            .is_some_and(serde_json::Value::is_array)
    );
    Ok(())
}

#[test]
fn drift_spec_cas_status_and_snapshot_work_end_to_end() -> crate::fixture::TestResult {
    let (_dir, service) = crate::fixture::test_service()?;
    let now = 1_700_000_000_000;

    let r1 = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(serde_json::json!({
                "target_rev": "abc123def",
                "target_flake_ref": "github:onixcomputer/onix-core/abc123def",
                "expected_generation": 0
            })),
        )?,
        now,
    );
    assert_eq!(r1.status, 200, "{}", r1.body);
    assert_eq!(
        r1.body
            .pointer("/spec/spec_generation")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    let rv1 = r1
        .body
        .get("rv")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    assert!(rv1 >= 1);

    let stale = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(serde_json::json!({
                "target_rev": "zzz999",
                "target_flake_ref": "github:onixcomputer/onix-core/zzz999",
                "expected_generation": 0
            })),
        )?,
        now + 10,
    );
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert_eq!(
        stale.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_drift_generation_stale")
    );

    assert_lagging_and_synced_status(&service, now)?;
    assert_snapshot_in_sync(&service, now)
}
