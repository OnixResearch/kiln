type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn exact_operator_only_read_admission() {
    let id = "ab".repeat(32);
    let target = format!("{}?attempt={id}&fence=2", super::ROUTE);
    assert_eq!(
        super::admit::exact_query(&target).map(|(_, fence)| fence),
        Some(2)
    );
    for suffix in [
        format!("attempt={id}&fence=0"),
        format!("attempt={id}&fence=02"),
        format!("attempt={id}&fence=2&extra=x"),
        format!("fence=2&attempt={id}"),
        format!("attempt={}&fence=2", id.to_uppercase()),
    ] {
        assert!(super::admit::exact_query(&format!("{}?{suffix}", super::ROUTE)).is_none());
    }
    let call = |method, path, role| {
        super::handle(&super::ResponseRequest {
            database: None,
            config: None,
            method,
            target: path,
            role,
            principal: "owner",
            post_body: &[],
        })
        .status
    };
    assert_eq!(call("GET", &target, crate::engine::Role::Worker), 403);
    assert_eq!(call("GET", &target, crate::engine::Role::Viewer), 403);
    assert_eq!(call("PUT", &target, crate::engine::Role::Operator), 405);
    assert_eq!(call("POST", &target, crate::engine::Role::Operator), 503);
    assert_eq!(call("GET", &target, crate::engine::Role::Operator), 503);
    assert_eq!(
        call(
            "GET",
            "/api/implementation/dispatch-recovery?attempt=bad",
            crate::engine::Role::Operator,
        ),
        400
    );
}

#[test]
fn started_transport_without_seal_is_never_reported_recoverable() -> TestResult {
    let identity = kiln_core::types::ContentId::from_blake3_hex("ab".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let work = kiln_core::types::ContentId::from_blake3_hex("cd".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let attempt: kiln_core::implementation::ImplementationAttempt =
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.implementation-attempt.v2",
            "identity": identity,
            "canonical_key": work,
            "work_identity": work,
            "work_revision": 1,
            "ordinal": 1,
            "fence": 2,
            "lease_until_ms": 1000,
            "phase": "claimed",
            "workflow": null,
            "candidate": null,
            "failure": null,
            "cause": null,
            "superseded_by": null
        }))?;
    let mut stored = serde_json::to_value(kiln_core::implementation::AttemptLedger::default())?;
    stored
        .get_mut("attempts")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("attempts map")?
        .insert(
            identity.as_str().to_owned(),
            serde_json::to_value(&attempt)?,
        );
    stored
        .as_object_mut()
        .ok_or("ledger object")?
        .insert("dispatch_started".to_owned(), serde_json::json!([identity]));
    let ledger: kiln_core::implementation::AttemptLedger = serde_json::from_value(stored)?;
    let result = super::observe::observation(None, &ledger, &attempt)?;
    assert_eq!(
        result.get("transport_state"),
        Some(&serde_json::json!("started"))
    );
    assert_eq!(
        result.get("recovery_status"),
        Some(&serde_json::json!("missing_exact_request_seal"))
    );
    assert!(
        result
            .get("workflow")
            .is_some_and(serde_json::Value::is_null)
    );
    Ok(())
}

#[test]
fn unknown_never_claims_a_missing_execution_or_termination() -> TestResult {
    let attempt = kiln_core::types::ContentId::from_blake3_hex("ab".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let work = kiln_core::types::ContentId::from_blake3_hex("cd".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let reply = super::replay::unknown(&attempt, 2, &work);
    assert_eq!(reply.status, 503);
    let result: serde_json::Value = serde_json::from_slice(&reply.body)?;
    assert_eq!(result.get("outcome"), Some(&serde_json::json!("unknown")));
    assert_eq!(
        result.get("attempt"),
        Some(&serde_json::json!(attempt.as_str()))
    );
    assert_eq!(
        result.get("work_identity"),
        Some(&serde_json::json!(work.as_str()))
    );
    assert!(result.get("workflow").is_none());
    Ok(())
}

#[test]
fn command_requires_one_digest_and_no_route_inputs() -> TestResult {
    let digest = "ab".repeat(32);
    let command = format!("{{\"request_digest\":\"{digest}\"}}");
    assert_eq!(
        serde_json::from_str::<super::RecoveryCommand>(&command)?
            .request_digest
            .as_str(),
        digest.as_str()
    );
    for extra in ["socket_path", "request", "executable", "attempt", "fence"] {
        let command = format!("{{\"request_digest\":\"{digest}\",\"{extra}\":\"/tmp/other\"}}");
        assert!(serde_json::from_str::<super::RecoveryCommand>(&command).is_err());
    }
    assert!(serde_json::from_str::<super::RecoveryCommand>("{}").is_err());
    Ok(())
}

#[test]
fn startup_inputs_are_bounded_and_do_not_accept_relative_routes() -> TestResult {
    assert!(!super::absolute(std::path::Path::new("relative.json")));
    assert!(!super::absolute(std::path::Path::new("/trusted/../socket")));
    assert!(super::absolute(std::path::Path::new("/trusted/socket")));
    let input = tempfile::NamedTempFile::new()?;
    std::fs::write(input.path(), b"12345")?;
    assert!(super::read_bounded(input.path(), 4).is_err());
    assert_eq!(super::read_bounded(input.path(), 5)?, b"12345");
    Ok(())
}
