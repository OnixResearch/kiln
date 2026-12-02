//! End-to-end integration tests for the `kiln-linear-intake` binary.

mod fixture;
mod mock;

fn snapshot_v1() -> serde_json::Value {
    serde_json::json!({
        "schema": kiln_adapter_linear::intake::LINEAR_SNAPSHOT_SCHEMA,
        "issues": [
            fixture::issue_json(&fixture::IssueSpec {
                id: "uuid-1", identifier: "ENG-123", title: "Add Linear adapter",
                description: "Initial spec", priority: 1, state_name: "Todo",
                state_type: "unstarted", team_key: "ENG", labels: &["kiln"],
                updated_at: "2026-12-02T10:00:00.000Z",
            }),
            fixture::issue_json(&fixture::IssueSpec {
                id: "uuid-2", identifier: "ENG-124", title: "Completed item",
                description: "Already done", priority: 2, state_name: "Done",
                state_type: "completed", team_key: "ENG", labels: &["kiln"],
                updated_at: "2026-12-02T10:01:00.000Z",
            }),
            fixture::issue_json(&fixture::IssueSpec {
                id: "uuid-3", identifier: "ENG-125", title: "Unlabeled item",
                description: "No kiln label", priority: 2, state_name: "Todo",
                state_type: "unstarted", team_key: "ENG", labels: &["other"],
                updated_at: "2026-12-02T10:02:00.000Z",
            }),
            fixture::issue_json(&fixture::IssueSpec {
                id: "uuid-4", identifier: "OPS-126", title: "Other team",
                description: "Wrong team", priority: 1, state_name: "Todo",
                state_type: "unstarted", team_key: "OPS", labels: &["kiln"],
                updated_at: "2026-12-02T10:03:00.000Z",
            }),
        ]
    })
}

fn snapshot_v2() -> serde_json::Value {
    serde_json::json!({
        "schema": kiln_adapter_linear::intake::LINEAR_SNAPSHOT_SCHEMA,
        "issues": [
            fixture::issue_json(&fixture::IssueSpec {
                id: "uuid-1", identifier: "ENG-123", title: "Add Linear adapter (updated)",
                description: "Updated spec", priority: 2, state_name: "In Progress",
                state_type: "started", team_key: "ENG", labels: &["kiln"],
                updated_at: "2026-12-02T11:00:00.000Z",
            }),
        ]
    })
}

#[test]
fn policy_check_and_offline_snapshot_admission_with_idempotency_and_supersession() {
    let ws = fixture::create_workspace("work.sqlite");

    let check = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["policy-check", "--enrollment"])
        .arg(&ws.enrollment_file)
        .arg("--policy")
        .arg(&ws.policy_file)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let check_json: serde_json::Value =
        serde_json::from_slice(&check.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        check_json.pointer("/policy"),
        Some(&serde_json::json!("admitted"))
    );
    assert_eq!(
        check_json.pointer("/repository"),
        Some(&serde_json::json!("onixresearch/kiln"))
    );

    fixture::write_bytes(
        &ws.snapshot_file,
        &serde_json::to_vec(&snapshot_v1()).unwrap_or_else(|_| unreachable!()),
    );
    assert_eq!(
        fixture::run_admit(&ws, "10"),
        serde_json::json!({ "admitted": 1, "duplicate": 0, "superseded": 0, "stale": 0, "closed": 1, "unselected": 2 })
    );
    assert_eq!(
        fixture::run_admit(&ws, "11"),
        serde_json::json!({ "admitted": 0, "duplicate": 1, "superseded": 0, "stale": 0, "closed": 1, "unselected": 2 })
    );

    fixture::write_bytes(
        &ws.snapshot_file,
        &serde_json::to_vec(&snapshot_v2()).unwrap_or_else(|_| unreachable!()),
    );
    assert_eq!(
        fixture::run_admit(&ws, "12"),
        serde_json::json!({ "admitted": 0, "duplicate": 0, "superseded": 1, "stale": 0, "closed": 0, "unselected": 0 })
    );

    let mut implementer =
        kiln_implementer::Implementer::open(&ws.database, fixture::sample_enrollment())
            .unwrap_or_else(|_| unreachable!());
    let ledger = implementer.work().unwrap_or_else(|_| unreachable!());
    assert_eq!(ledger.current().count(), 1);
    assert_eq!(ledger.superseded().len(), 1);
    let current = ledger.current().next().unwrap_or_else(|| unreachable!());
    assert_eq!(current.title, "ENG-123: Add Linear adapter (updated)");
    assert_eq!(current.priority, 75);
    assert_eq!(
        current.aliases.first().map(|a| a.kind),
        Some(kiln_core::implementation::WorkSourceKind::LinearIssue)
    );
}

fn paginated_poll_responses() -> Vec<(&'static str, String)> {
    let page1 = serde_json::to_string(&serde_json::json!({
        "data": {
            "issues": {
                "nodes": [fixture::issue_json(&fixture::IssueSpec {
                    id: "uuid-10", identifier: "ENG-500", title: "Page one",
                    description: "desc1", priority: 1, state_name: "Todo",
                    state_type: "unstarted", team_key: "ENG", labels: &["kiln"],
                    updated_at: "2026-12-02T12:00:00.000Z",
                })],
                "pageInfo": { "hasNextPage": true, "endCursor": "cur-2" }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let page2 = serde_json::to_string(&serde_json::json!({
        "data": {
            "issues": {
                "nodes": [fixture::issue_json(&fixture::IssueSpec {
                    id: "uuid-11", identifier: "ENG-501", title: "Page two",
                    description: "desc2", priority: 4, state_name: "In Progress",
                    state_type: "started", team_key: "ENG", labels: &["kiln"],
                    updated_at: "2026-12-02T12:05:00.000Z",
                })],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    vec![("200 OK", page1), ("200 OK", page2)]
}

#[test]
fn poll_paginates_mock_graphql_server_and_rejects_bad_secrets_and_http_errors() {
    let ws = fixture::create_workspace("poll.sqlite");
    let (endpoint, handle) = mock::spawn_graphql_server(paginated_poll_responses());
    let poll = fixture::run_poll_raw(
        &ws,
        &ws.secret_file,
        &endpoint,
        &["--max-pages", "4", "--timeout-ms", "5000"],
    );
    assert!(
        poll.status.success(),
        "{}",
        String::from_utf8_lossy(&poll.stderr)
    );
    let summary: serde_json::Value =
        serde_json::from_slice(&poll.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        summary,
        serde_json::json!({ "admitted": 2, "duplicate": 0, "superseded": 0, "stale": 0, "closed": 0, "unselected": 0 })
    );
    let captured = handle.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(captured.len(), 2);
    assert!(
        captured
            .first()
            .is_some_and(|req| req.contains("Authorization: lin_api_cli_test_token_999"))
    );

    assert!(
        !fixture::run_poll_raw(&ws, &ws.missing_secret, &endpoint, &[])
            .status
            .success()
    );
    assert!(
        !fixture::run_poll_raw(&ws, &ws.empty_secret, &endpoint, &[])
            .status
            .success()
    );

    let (err_endpoint, err_handle) =
        mock::spawn_graphql_server(vec![("401 Unauthorized", "{}".to_owned())]);
    let unauth = fixture::run_poll_raw(&ws, &ws.secret_file, &err_endpoint, &[]);
    assert!(!unauth.status.success());
    let stderr = String::from_utf8_lossy(&unauth.stderr);
    assert!(stderr.contains("linear_unauthorized"), "{stderr}");
    assert!(!stderr.contains("lin_api_cli_test_token_999"), "{stderr}");
    assert!(err_handle.join().is_ok());
}
