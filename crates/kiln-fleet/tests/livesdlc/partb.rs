fn assert_remediate_guards(service: &kiln_fleet::api::Service) {
    assert_eq!(
        crate::fixture::call(
            service,
            crate::fixture::ApiCall {
                machine: crate::fixture::COORDINATOR,
                method: "GET",
                path: "/v1/remediate/apply",
                body: None,
                now_ms: 1_000,
            },
        )
        .status,
        405
    );
    assert_eq!(
        crate::fixture::call(
            service,
            crate::fixture::ApiCall {
                machine: crate::fixture::PEER,
                method: "POST",
                path: "/v1/remediate/apply",
                body: Some(serde_json::json!({
                    "report": crate::fixture::sample_remediation_report()
                })),
                now_ms: 1_000,
            },
        )
        .status,
        403
    );
    let invalid_report = serde_json::json!({
        "report": {
            "repository": "OnixResearch/kiln",
            "branch": "main",
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "candidate_id": "cand-bad",
            "source": { "kind": "check_gate", "gate_name": "cargo-test" },
            "error_summary": ""
        }
    });
    assert_eq!(
        crate::fixture::call(
            service,
            crate::fixture::ApiCall {
                machine: crate::fixture::COORDINATOR,
                method: "POST",
                path: "/v1/remediate/apply",
                body: Some(invalid_report),
                now_ms: 1_000,
            },
        )
        .status,
        400
    );
}

struct FinishedAttempt<'a> {
    fingerprint: &'a str,
    attempt_number: u32,
    started_ms: u64,
    work_id: &'a str,
    summary: &'a str,
}

fn mark_attempt_inactive(
    service: &kiln_fleet::api::Service,
    attempt: &FinishedAttempt<'_>,
) -> crate::fixture::TestResult {
    let mut pooled = service.store.open_route("POST /v1/remediate/apply")?;
    pooled.implementer_mut()?.record_remediation_attempt(
        &kiln_fleet_core::remediation::RemediationAttemptRecord {
            fingerprint: attempt.fingerprint.to_owned(),
            candidate_id: "cand-live-remediate-1".to_owned(),
            attempt_number: attempt.attempt_number,
            started_ms: attempt.started_ms,
            active: false,
        },
        "OnixResearch/kiln",
        "main",
        "0123456789abcdef0123456789abcdef01234567",
        Some(attempt.work_id),
        attempt.summary,
    )?;
    Ok(())
}

fn apply_remediation(
    service: &kiln_fleet::api::Service,
    policy: &serde_json::Value,
    now_ms: u64,
) -> kiln_fleet::http::Response {
    crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/remediate/apply",
            body: Some(serde_json::json!({
                "policy": policy,
                "report": crate::fixture::sample_remediation_report()
            })),
            now_ms,
        },
    )
}

fn assert_first_attempt_and_dedupe(
    service: &kiln_fleet::api::Service,
    policy: &serde_json::Value,
) -> crate::fixture::TestResult<(String, String)> {
    let first = apply_remediation(service, policy, 100_000);
    assert_eq!(first.status, 201, "body: {:?}", first.body);
    assert_eq!(
        first
            .body
            .get("enqueued")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let fingerprint = first
        .body
        .get("fingerprint")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing fingerprint")?
        .to_owned();
    let attempt_key_1 = first
        .body
        .get("attempt_key")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing attempt_key")?;
    assert_eq!(attempt_key_1, format!("{fingerprint}:1"));
    let work_id_1 = first
        .body
        .get("work_identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing work_identity")?
        .to_owned();
    assert_eq!(work_id_1.len(), 64);

    let dup = apply_remediation(service, policy, 105_000);
    assert_eq!(dup.status, 200, "body: {:?}", dup.body);
    assert_eq!(
        dup.body
            .get("enqueued")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        dup.body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("skip_active_duplicate")
    );
    Ok((fingerprint, work_id_1))
}

fn assert_cooldown_then_second_attempt(
    service: &kiln_fleet::api::Service,
    policy: &serde_json::Value,
    fingerprint: &str,
) -> crate::fixture::TestResult<String> {
    let cooldown = apply_remediation(service, policy, 120_000);
    assert_eq!(cooldown.status, 200, "body: {:?}", cooldown.body);
    assert_eq!(
        cooldown
            .body
            .get("enqueued")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("defer_cooldown")
    );

    let second = apply_remediation(service, policy, 170_000);
    assert_eq!(second.status, 201, "body: {:?}", second.body);
    assert_eq!(
        second
            .body
            .get("enqueued")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        second
            .body
            .get("attempt_key")
            .and_then(serde_json::Value::as_str),
        Some(format!("{fingerprint}:2").as_str())
    );
    let work_id_2 = second
        .body
        .get("work_identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing second work_identity")?
        .to_owned();
    Ok(work_id_2)
}

fn assert_escalation_after_budget_exhausted(
    service: &kiln_fleet::api::Service,
    policy: &serde_json::Value,
    fingerprint: &str,
    work_id_2: &str,
) -> crate::fixture::TestResult {
    mark_attempt_inactive(
        service,
        &FinishedAttempt {
            fingerprint,
            attempt_number: 2,
            started_ms: 170_000,
            work_id: work_id_2,
            summary: "repair attempt 2 finished",
        },
    )?;

    let escalated = apply_remediation(service, policy, 250_000);
    assert_eq!(escalated.status, 200, "body: {:?}", escalated.body);
    assert_eq!(
        escalated
            .body
            .get("enqueued")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        escalated
            .body
            .pointer("/decision/outcome")
            .and_then(serde_json::Value::as_str),
        Some("escalate_operator")
    );
    Ok(())
}

#[test]
fn remediate_apply_enqueues_dedupes_defers_cooldown_and_escalates() -> crate::fixture::TestResult {
    let dir = tempfile::tempdir()?;
    crate::fixture::write_enrollment(dir.path())?;
    let tailscale = crate::fixture::fake_tailscale()?;
    let doc = crate::fixture::config(dir.path(), &tailscale);
    let parsed = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&doc)?)?;
    let service = kiln_fleet::api::Service::new(parsed)?;

    assert_remediate_guards(&service);

    let policy = serde_json::json!({
        "enabled": true,
        "max_attempts_per_fingerprint": 2,
        "cooldown_ms": 60_000,
        "auto_remediate_branches": ["main"],
        "escalate_on_deploy_degraded": false
    });
    let (fingerprint, work_id_1) = assert_first_attempt_and_dedupe(&service, &policy)?;
    mark_attempt_inactive(
        &service,
        &FinishedAttempt {
            fingerprint: &fingerprint,
            attempt_number: 1,
            started_ms: 100_000,
            work_id: &work_id_1,
            summary: "repair attempt 1 finished",
        },
    )?;
    let work_id_2 = assert_cooldown_then_second_attempt(&service, &policy, &fingerprint)?;
    assert_escalation_after_budget_exhausted(&service, &policy, &fingerprint, &work_id_2)
}
