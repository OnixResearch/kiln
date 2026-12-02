fn sample_remediate_report() -> serde_json::Value {
    serde_json::json!({
        "repository": "OnixResearch/kiln",
        "branch": "main",
        "revision": "aaaabbbbccccdddd",
        "candidate_id": "cand-rem-1",
        "source": {
            "kind": "nix_build",
            "attr_path": "packages.x86_64-linux.kiln-fleet",
            "drv_path": null
        },
        "error_summary": "error[E0308]: mismatched types in api.rs",
        "log_tail": "line 1\nline 2",
        "eval_warnings": [],
        "reported_ms": crate::fixture::FIXED_NOW_MS
    })
}

fn check_remediate_cooldown_and_escalation(
    service: &kiln_fleet::api::Service,
    report: &serde_json::Value,
    fingerprint: &str,
) -> Result<(), String> {
    let cooldown = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/remediate/plan",
            Some(serde_json::json!({
                "report": report,
                "history": [{
                    "fingerprint": fingerprint,
                    "candidate_id": "cand-rem-0",
                    "attempt_number": 1,
                    "started_ms": crate::fixture::FIXED_NOW_MS - 60_000,
                    "active": false
                }]
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(cooldown.status, 200, "{}", cooldown.body);
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("defer_cooldown")
    );
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/retry_after_ms")
            .and_then(serde_json::Value::as_u64),
        Some(240_000)
    );

    let exhausted = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/remediate/plan",
            Some(serde_json::json!({
                "report": report,
                "history": [
                    { "fingerprint": fingerprint, "candidate_id": "cand-1", "attempt_number": 1, "started_ms": crate::fixture::FIXED_NOW_MS - 900_000, "active": false },
                    { "fingerprint": fingerprint, "candidate_id": "cand-2", "attempt_number": 2, "started_ms": crate::fixture::FIXED_NOW_MS - 600_000, "active": false },
                    { "fingerprint": fingerprint, "candidate_id": "cand-3", "attempt_number": 3, "started_ms": crate::fixture::FIXED_NOW_MS - 400_000, "active": false }
                ]
            })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(exhausted.status, 200, "{}", exhausted.body);
    assert_eq!(
        exhausted
            .body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("escalate_operator")
    );
    assert_eq!(
        exhausted
            .body
            .pointer("/decision/attempts_exhausted")
            .and_then(serde_json::Value::as_u64),
        Some(3)
    );
    Ok(())
}

#[test]
fn remediate_plan_handles_enqueue_cooldown_and_escalation() -> Result<(), String> {
    let (_dir, service) = crate::fixture::test_service()?;
    let report = sample_remediate_report();
    let first = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/remediate/plan",
            Some(serde_json::json!({ "report": report })),
            None,
        )?,
        crate::fixture::FIXED_NOW_MS,
    );
    assert_eq!(first.status, 200, "{}", first.body);
    let fingerprint = first
        .body
        .get("fingerprint")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing fingerprint".to_owned())?
        .to_owned();
    assert_eq!(
        first
            .body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("enqueue_repair_work")
    );
    assert_eq!(
        first
            .body
            .pointer("/decision/attempt_number")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    check_remediate_cooldown_and_escalation(&service, &report, &fingerprint)?;
    Ok(())
}

fn post_machine_status(
    service: &kiln_fleet::api::Service,
    rev: &str,
    generation: u64,
    condition: serde_json::Value,
    now_ms: u64,
) -> Result<kiln_fleet::http::Response, String> {
    Ok(service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            Some(serde_json::json!({
                "observed_rev": rev,
                "observed_generation": generation,
                "conditions": [condition]
            })),
            None,
        )?,
        now_ms,
    ))
}

fn assert_degraded_remediation(degraded: &kiln_fleet::http::Response) -> Result<(), String> {
    assert_eq!(degraded.status, 200, "{}", degraded.body);
    assert!(degraded.body.get("report").is_some());
    assert!(degraded.body.get("rv").is_some());
    let degraded_fp = degraded
        .body
        .pointer("/remediation/fingerprint")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("missing remediation fingerprint: {}", degraded.body))?;
    assert!(!degraded_fp.is_empty());
    let degraded_outcome = degraded
        .body
        .pointer("/remediation/decision/outcome")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("missing remediation outcome: {}", degraded.body))?;
    assert!(
        matches!(
            degraded_outcome,
            "enqueue_repair_work" | "escalate_operator"
        ),
        "unexpected remediation outcome: {degraded_outcome}"
    );
    assert_eq!(
        degraded
            .body
            .pointer("/remediation/decision/priority_label")
            .and_then(serde_json::Value::as_str),
        Some("urgent")
    );
    Ok(())
}

#[test]
fn report_machine_status_degraded_attaches_remediation_plan() -> Result<(), String> {
    let (_dir, service) = crate::fixture::test_service()?;

    let healthy = post_machine_status(
        &service,
        "rev-healthy-1",
        1,
        serde_json::json!({
            "kind": "ready", "status": "true", "observed_generation": 1,
            "reason": "all units active", "updated_ms": crate::fixture::FIXED_NOW_MS
        }),
        crate::fixture::FIXED_NOW_MS,
    )?;
    assert_eq!(healthy.status, 200, "{}", healthy.body);
    assert!(healthy.body.get("report").is_some());
    assert!(healthy.body.get("rv").is_some());
    assert!(healthy.body.get("remediation").is_none());

    let degraded = post_machine_status(
        &service,
        "rev-broken-2",
        2,
        serde_json::json!({
            "kind": "degraded", "status": "true", "observed_generation": 2,
            "reason": "systemd unit kiln-fleet.service failed health check",
            "updated_ms": crate::fixture::FIXED_NOW_MS + 10
        }),
        crate::fixture::FIXED_NOW_MS + 10,
    )?;
    assert_degraded_remediation(&degraded)?;

    let smoke_failed = post_machine_status(
        &service,
        "rev-broken-3",
        3,
        serde_json::json!({
            "kind": "smoke_passed", "status": "false", "observed_generation": 3,
            "reason": "nix smoke check returned exit code 1",
            "updated_ms": crate::fixture::FIXED_NOW_MS + 20
        }),
        crate::fixture::FIXED_NOW_MS + 20,
    )?;
    assert_eq!(smoke_failed.status, 200, "{}", smoke_failed.body);
    assert!(
        smoke_failed
            .body
            .pointer("/remediation/fingerprint")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|fp| !fp.is_empty())
    );
    assert_eq!(
        smoke_failed
            .body
            .pointer("/remediation/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("enqueue_repair_work")
    );
    Ok(())
}
