// r[verify kiln.fleet.operator_plane.scenario.stuck]
#[test]
fn admits_valid_observed_graph_bounded_logs_freshness_and_redaction() -> super::support::TestResult
{
    let work = super::support::id('a')?;
    let attempt_id = super::support::id('b')?;
    let execution = super::support::ext_ref("lattice", "workflow", "exec-42")?;
    let attempt = super::support::sample_attempt(&work, &attempt_id, 3, Some(execution.clone()))?;
    let route = super::support::sample_route(std::path::Path::new("/var/lib/kiln/artifacts"));
    let bounds = super::super::ArtifactBounds {
        freshness_window_ms: 60_000,
        ..super::super::ArtifactBounds::default()
    };
    let payload = serde_json::to_vec(&serde_json::json!({
        "schema": super::super::ARTIFACT_SCHEMA,
        "work_identity": work,
        "attempt_identity": attempt_id,
        "fence": 3,
        "execution": execution,
        "observed_at_ms": 100_000,
        "execution_state": "running",
        "graph": {
            "graph_identity": "graph-42",
            "nodes": [
                { "id": "plan", "kind": "agent", "state": "completed", "terminal": true, "successful": true, "adapter": "local", "receipt": "rcpt-1" },
                { "id": "verify", "kind": "test", "state": "running", "terminal": false, "successful": false }
            ],
            "edges": [
                { "source": "plan", "target": "verify" }
            ]
        },
        "logs": {
            "redacted": false,
            "truncated": false,
            "entries": [
                { "node_id": "plan", "stream": "stdout", "cursor": 0, "text": "Bearer secret-token-123\nok\n" },
                { "node_id": "verify", "stream": "stderr", "cursor": 0, "text": "running tests" }
            ]
        }
    }))?;

    let fresh = super::super::project_artifact(&payload, &attempt, &route, 120_000, &bounds)
        .map_err(|err| format!("unexpected projection error: {err:?}"))?;
    assert_eq!(fresh.status, "available");
    assert_eq!(fresh.freshness, "fresh");
    assert_eq!(fresh.age_ms, Some(20_000));
    assert_eq!(fresh.graph.status, "available");
    assert_eq!(fresh.graph.nodes.len(), 2);
    assert_eq!(fresh.graph.edges.len(), 1);
    assert_eq!(fresh.logs.status, "available");
    assert!(fresh.logs.redacted);
    assert!(!fresh.logs.truncated);
    let first_entry = fresh
        .logs
        .entries
        .first()
        .ok_or("missing first log entry")?;
    assert_eq!(first_entry.text, "Bearer [REDACTED]\nok\n");
    assert!(first_entry.redacted);

    let stale = super::super::project_artifact(&payload, &attempt, &route, 200_000, &bounds)
        .map_err(|err| format!("unexpected stale projection error: {err:?}"))?;
    assert_eq!(stale.freshness, "stale");
    assert_eq!(stale.age_ms, Some(100_000));
    Ok(())
}

// r[verify kiln.fleet.operator_plane.scenario.stuck]
#[test]
fn truncates_oversized_logs_and_sets_truncation_indicators() -> super::support::TestResult {
    let work = super::support::id('a')?;
    let attempt_id = super::support::id('b')?;
    let execution = super::support::ext_ref("lattice", "workflow", "exec-trunc")?;
    let attempt = super::support::sample_attempt(&work, &attempt_id, 1, Some(execution.clone()))?;
    let route = super::support::sample_route(std::path::Path::new("/var/lib/kiln/artifacts"));
    let bounds = super::super::ArtifactBounds {
        max_log_entries: 3,
        max_log_bytes: 10,
        ..super::super::ArtifactBounds::default()
    };
    let payload = serde_json::to_vec(&serde_json::json!({
        "schema": super::super::ARTIFACT_SCHEMA,
        "work_identity": work,
        "attempt_identity": attempt_id,
        "fence": 1,
        "execution": execution,
        "observed_at_ms": 5_000,
        "logs": {
            "entries": [
                { "node_id": "n1", "stream": "stdout", "cursor": 0, "text": "123456" },
                { "node_id": "n1", "stream": "stdout", "cursor": 6, "text": "abcdef" },
                { "node_id": "n1", "stream": "stderr", "cursor": 0, "text": "more" }
            ]
        }
    }))?;
    let view = super::super::project_artifact(&payload, &attempt, &route, 6_000, &bounds)
        .map_err(|err| format!("unexpected projection error: {err:?}"))?;
    assert!(view.logs.truncated);
    assert_eq!(view.logs.retained_bytes, 10);
    assert_eq!(view.logs.retained_entries, 2);
    assert_eq!(view.logs.omitted_entries, 1);
    assert_eq!(view.logs.total_bytes, 16);
    let second = view
        .logs
        .entries
        .get(1)
        .ok_or("missing truncated second entry")?;
    assert_eq!(second.text, "abcd");
    assert!(second.truncated);
    Ok(())
}

// r[verify kiln.fleet.operator_plane.scenario.stuck]
#[test]
fn refuses_crossed_identity_malformed_graph_and_malformed_log_payloads()
-> super::support::TestResult {
    let work = super::support::id('a')?;
    let attempt_id = super::support::id('b')?;
    let other = super::support::id('c')?;
    let execution = super::support::ext_ref("lattice", "workflow", "exec-1")?;
    let wrong_exec = super::support::ext_ref("lattice", "workflow", "exec-other")?;
    let attempt = super::support::sample_attempt(&work, &attempt_id, 4, Some(execution.clone()))?;
    let route = super::support::sample_route(std::path::Path::new("/var/lib/kiln/artifacts"));
    let bounds = super::super::ArtifactBounds::default();

    for bad in [
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": other, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100 }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": other, "fence": 4, "execution": execution, "observed_at_ms": 100 }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 3, "execution": execution, "observed_at_ms": 100 }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": wrong_exec, "observed_at_ms": 100 }),
    ] {
        let bytes = serde_json::to_vec(&bad)?;
        assert_eq!(
            super::super::project_artifact(&bytes, &attempt, &route, 200, &bounds),
            Err(super::super::ProjectionError::IdentityMismatch)
        );
    }

    for malformed in [
        serde_json::json!({ "schema": "wrong.v1", "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100 }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100, "graph": { "nodes": [{ "id": "a", "kind": "agent", "state": "completed", "terminal": true, "successful": true }], "edges": [{ "source": "a", "target": "missing" }] } }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100, "graph": { "nodes": [{ "id": "a", "kind": "agent", "state": "running", "terminal": true, "successful": false }], "edges": [] } }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100, "logs": { "entries": [{ "node_id": "a", "stream": "shell", "cursor": 0, "text": "hi" }] } }),
        serde_json::json!({ "schema": super::super::ARTIFACT_SCHEMA, "work_identity": work, "attempt_identity": attempt_id, "fence": 4, "execution": execution, "observed_at_ms": 100, "logs": { "entries": [{ "node_id": "a", "stream": "stdout", "cursor": 0, "text": "bad\u{0000}byte" }] } }),
    ] {
        let bytes = serde_json::to_vec(&malformed)?;
        assert_eq!(
            super::super::project_artifact(&bytes, &attempt, &route, 200, &bounds),
            Err(super::super::ProjectionError::Malformed)
        );
    }
    Ok(())
}

// r[verify kiln.fleet.operator_plane.scenario.stuck]
#[test]
fn unauthorized_restricted_and_query_admission_fail_closed() {
    let a = "aa".repeat(32);
    let w = "bb".repeat(32);
    let route = super::super::ROUTE;
    let target = format!("{route}?attempt={a}&fence=2&work={w}");
    assert!(
        super::super::admit_request("GET", &[], crate::engine::Role::Operator, false, &target)
            .is_ok()
    );

    let forbidden = Err(super::super::AdmissionError {
        status: 403,
        code: "execution_artifacts_forbidden",
    });
    assert_eq!(
        super::super::admit_request("GET", &[], crate::engine::Role::Operator, true, &target),
        forbidden
    );
    for role in [crate::engine::Role::Viewer, crate::engine::Role::Worker] {
        assert_eq!(
            super::super::admit_request("GET", &[], role, false, &target),
            forbidden
        );
    }
    let bad_method = Err(super::super::AdmissionError {
        status: 405,
        code: "execution_artifacts_method_invalid",
    });
    assert_eq!(
        super::super::admit_request("POST", &[], crate::engine::Role::Operator, false, &target),
        bad_method
    );
    assert_eq!(
        super::super::admit_request("GET", b"{}", crate::engine::Role::Operator, false, &target),
        bad_method
    );
    for bad in [
        format!("{route}?attempt={a}&fence=0&work={w}"),
        format!("{route}?attempt={a}&fence=02&work={w}"),
        format!("{route}?attempt={}&fence=2&work={w}", a.to_uppercase()),
        format!("{route}?work={w}&attempt={a}&fence=2"),
        format!("{route}?attempt={a}&fence=2&work={w}&path=/etc/passwd"),
        format!("{route}?attempt={a}&fence=2&work={w}#frag"),
    ] {
        assert_eq!(
            super::super::admit_request("GET", &[], crate::engine::Role::Operator, false, &bad),
            Err(super::super::AdmissionError {
                status: 400,
                code: "execution_artifacts_query_invalid",
            }),
            "{bad}"
        );
    }
}
