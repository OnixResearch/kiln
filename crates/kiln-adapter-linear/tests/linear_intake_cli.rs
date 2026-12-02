use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use kiln_adapter_linear::intake::LINEAR_SNAPSHOT_SCHEMA;
use kiln_adapter_linear::policy::{LinearIntakePolicy, LinearPriorityMap};
use kiln_core::implementation::{
    AcceptanceObligation, Enrollment, TerminalPolicy, WorkBudget, WorkSourceKind,
};
use kiln_core::types::{ContentId, ExternalRef};
use kiln_implementer::Implementer;
use serde_json::{Value, json};

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|_| unreachable!());
}

fn sample_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: BTreeSet::from(["operator".to_owned()]),
    }
}

fn sample_policy() -> LinearIntakePolicy {
    LinearIntakePolicy {
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        actor: "operator".to_owned(),
        team_key: Some("ENG".to_owned()),
        team_id: None,
        state_types: BTreeSet::from(["unstarted".to_owned(), "started".to_owned()]),
        state_names: BTreeSet::new(),
        labels: BTreeSet::from(["kiln".to_owned()]),
        exclude_labels: BTreeSet::from(["blocked-manual".to_owned()]),
        base: Some(
            ExternalRef::new("git", "commit", &"a".repeat(40)).unwrap_or_else(|_| unreachable!()),
        ),
        base_branch: Some("main".to_owned()),
        requested_outcome: "implement the admitted Linear issue".to_owned(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified by canonical Kiln checks".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: BTreeSet::from(["write_source".to_owned()]),
        verification_profile: ContentId::from_blake3_hex("b".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority_map: LinearPriorityMap::default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn issue_json(
    id: &str,
    identifier: &str,
    title: &str,
    description: &str,
    priority: u8,
    state_name: &str,
    state_type: &str,
    team_key: &str,
    labels: &[&str],
    updated_at: &str,
) -> Value {
    json!({
        "id": id,
        "identifier": identifier,
        "title": title,
        "description": description,
        "priority": priority,
        "url": format!("https://linear.app/onix/issue/{identifier}"),
        "branchName": format!("eng/{}", identifier.to_ascii_lowercase()),
        "updatedAt": updated_at,
        "team": { "id": format!("team-{team_key}"), "key": team_key },
        "state": { "name": state_name, "type": state_type },
        "labels": {
            "nodes": labels.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>()
        },
        "relations": { "nodes": [] },
        "inverseRelations": { "nodes": [] }
    })
}

fn spawn_mock_graphql(
    responses: Vec<(&'static str, String)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let handle = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap_or_else(|_| unreachable!());
            let mut raw = Vec::new();
            let mut buf = [0u8; 2048];
            let mut header_end = None;
            let mut content_length = 0usize;
            loop {
                let read = stream.read(&mut buf).unwrap_or(0);
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(buf.get(..read).unwrap_or(&[]));
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(raw.get(..pos).unwrap_or(&[]));
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            content_length = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_length
                {
                    break;
                }
            }
            requests.push(String::from_utf8_lossy(&raw).into_owned());
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(resp.as_bytes())
                .unwrap_or_else(|_| unreachable!());
        }
        requests
    });
    (format!("http://{addr}/graphql"), handle)
}

#[test]
fn cli_policy_check_and_offline_snapshot_admission_with_idempotency_and_supersession() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = dir.path().join("work.sqlite");
    let enrollment_file = dir.path().join("enrollment.json");
    let policy_file = dir.path().join("policy.json");
    let snapshot_file = dir.path().join("snapshot.json");

    let enrollment = sample_enrollment();
    let policy = sample_policy();
    write(
        &enrollment_file,
        &serde_json::to_vec(&enrollment).unwrap_or_else(|_| unreachable!()),
    );
    write(
        &policy_file,
        &serde_json::to_vec(&policy).unwrap_or_else(|_| unreachable!()),
    );

    // 1. policy-check succeeds
    let check = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["policy-check", "--enrollment"])
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let check_json: Value =
        serde_json::from_slice(&check.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(check_json.pointer("/policy"), Some(&json!("admitted")));
    assert_eq!(
        check_json.pointer("/repository"),
        Some(&json!("onixresearch/kiln"))
    );

    // 2. Offline snapshot admit (admits 1, closes 1, filters out 2)
    let snapshot_v1 = json!({
        "schema": LINEAR_SNAPSHOT_SCHEMA,
        "issues": [
            issue_json("uuid-1", "ENG-123", "Add Linear adapter", "Initial spec", 1, "Todo", "unstarted", "ENG", &["kiln"], "2026-12-02T10:00:00.000Z"),
            issue_json("uuid-2", "ENG-124", "Completed item", "Already done", 2, "Done", "completed", "ENG", &["kiln"], "2026-12-02T10:01:00.000Z"),
            issue_json("uuid-3", "ENG-125", "Unlabeled item", "No kiln label", 2, "Todo", "unstarted", "ENG", &["other"], "2026-12-02T10:02:00.000Z"),
            issue_json("uuid-4", "OPS-126", "Other team", "Wrong team", 1, "Todo", "unstarted", "OPS", &["kiln"], "2026-12-02T10:03:00.000Z"),
        ]
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&snapshot_v1).unwrap_or_else(|_| unreachable!()),
    );

    let first = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["admit", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .args(["--sequence", "10"])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_summary: Value =
        serde_json::from_slice(&first.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        first_summary,
        json!({ "admitted": 1, "duplicate": 0, "superseded": 0, "stale": 0, "closed": 1, "unselected": 2 })
    );

    // 3. Re-admitting identical snapshot at higher sequence is idempotent (duplicate: 1)
    let replay = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["admit", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .args(["--sequence", "11"])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let replay_summary: Value =
        serde_json::from_slice(&replay.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        replay_summary,
        json!({ "admitted": 0, "duplicate": 1, "superseded": 0, "stale": 0, "closed": 1, "unselected": 2 })
    );

    // 4. Updated issue content at sequence 12 supersedes cleanly
    let snapshot_v2 = json!({
        "schema": LINEAR_SNAPSHOT_SCHEMA,
        "issues": [
            issue_json("uuid-1", "ENG-123", "Add Linear adapter (updated)", "Updated spec", 2, "In Progress", "started", "ENG", &["kiln"], "2026-12-02T11:00:00.000Z"),
        ]
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&snapshot_v2).unwrap_or_else(|_| unreachable!()),
    );
    let updated = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["admit", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .args(["--sequence", "12"])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let updated_summary: Value =
        serde_json::from_slice(&updated.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        updated_summary,
        json!({ "admitted": 0, "duplicate": 0, "superseded": 1, "stale": 0, "closed": 0, "unselected": 0 })
    );

    let mut implementer =
        Implementer::open(&database, enrollment).unwrap_or_else(|_| unreachable!());
    let ledger = implementer.work().unwrap_or_else(|_| unreachable!());
    assert_eq!(ledger.current().count(), 1);
    assert_eq!(ledger.superseded().len(), 1);
    let current = ledger.current().next().unwrap_or_else(|| unreachable!());
    assert_eq!(current.title, "ENG-123: Add Linear adapter (updated)");
    assert_eq!(current.priority, 75);
    assert_eq!(
        current.aliases.first().map(|a| a.kind),
        Some(WorkSourceKind::LinearIssue)
    );
}

#[test]
fn cli_poll_paginates_mock_graphql_server_and_rejects_bad_secrets_and_http_errors() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = dir.path().join("poll.sqlite");
    let enrollment_file = dir.path().join("enrollment.json");
    let policy_file = dir.path().join("policy.json");
    let secret_file = dir.path().join("linear.key");
    let empty_secret = dir.path().join("empty.key");

    let enrollment = sample_enrollment();
    let policy = sample_policy();
    write(
        &enrollment_file,
        &serde_json::to_vec(&enrollment).unwrap_or_else(|_| unreachable!()),
    );
    write(
        &policy_file,
        &serde_json::to_vec(&policy).unwrap_or_else(|_| unreachable!()),
    );
    write(&secret_file, b"lin_api_cli_test_token_999\n");
    write(&empty_secret, b"\n");

    let page1 = serde_json::to_string(&json!({
        "data": {
            "issues": {
                "nodes": [issue_json("uuid-10", "ENG-500", "Page one", "desc1", 1, "Todo", "unstarted", "ENG", &["kiln"], "2026-12-02T12:00:00.000Z")],
                "pageInfo": { "hasNextPage": true, "endCursor": "cur-2" }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let page2 = serde_json::to_string(&json!({
        "data": {
            "issues": {
                "nodes": [issue_json("uuid-11", "ENG-501", "Page two", "desc2", 4, "In Progress", "started", "ENG", &["kiln"], "2026-12-02T12:05:00.000Z")],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!());

    let (endpoint, handle) = spawn_mock_graphql(vec![("200 OK", page1), ("200 OK", page2)]);
    let poll = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["poll", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--secret-file")
        .arg(&secret_file)
        .args([
            "--endpoint",
            &endpoint,
            "--max-pages",
            "4",
            "--timeout-ms",
            "5000",
        ])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        poll.status.success(),
        "{}",
        String::from_utf8_lossy(&poll.stderr)
    );
    let summary: Value = serde_json::from_slice(&poll.stdout).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        summary,
        json!({ "admitted": 2, "duplicate": 0, "superseded": 0, "stale": 0, "closed": 0, "unselected": 0 })
    );
    let captured = handle.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(captured.len(), 2);
    assert!(
        captured
            .first()
            .is_some_and(|req| req.contains("Authorization: lin_api_cli_test_token_999"))
    );

    // Negative: missing secret file fails closed without printing secret path leaks or succeeding.
    let missing = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["poll", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--secret-file")
        .arg(dir.path().join("does-not-exist.key"))
        .args(["--endpoint", &endpoint])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!missing.status.success());

    // Negative: empty secret file fails closed.
    let empty = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["poll", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--secret-file")
        .arg(&empty_secret)
        .args(["--endpoint", &endpoint])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!empty.status.success());

    // Negative: 401 unauthorized response fails closed and never leaks token in stderr.
    let (err_endpoint, err_handle) =
        spawn_mock_graphql(vec![("401 Unauthorized", "{}".to_owned())]);
    let unauth = Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["poll", "--database"])
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--secret-file")
        .arg(&secret_file)
        .args(["--endpoint", &err_endpoint])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!unauth.status.success());
    let stderr = String::from_utf8_lossy(&unauth.stderr);
    assert!(stderr.contains("linear_unauthorized"), "{stderr}");
    assert!(!stderr.contains("lin_api_cli_test_token_999"), "{stderr}");
    let _ = err_handle.join();
}
