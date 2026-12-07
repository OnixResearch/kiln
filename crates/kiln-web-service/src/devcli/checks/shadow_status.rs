//! `ci shadow-status`: payload mapping, isolation and mock-HTTP publication.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;

use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;

use super::super::shadow_status::{
    MatrixSource, OUTPUT_SCHEMA, ShadowStatusRequest, execute_shadow_status, parse_request,
    plan_payload, publish_status,
};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ORIGIN: &str = "https://kiln.example";
const TOKEN: &str = "ghp_supersecrettokenvalue0123456789";

type Options = BTreeMap<&'static str, Vec<String>>;

fn options(extra: &[&'static str]) -> Options {
    let mut options: Options = BTreeMap::new();
    options.insert("--project", vec!["kiln".to_owned()]);
    options.insert("--repo", vec!["OnixResearch/Kiln".to_owned()]);
    options.insert("--revision", vec![SHA.to_owned()]);
    for flag in extra {
        options.insert(flag, vec!["true".to_owned()]);
    }
    options
}

fn request() -> ShadowStatusRequest {
    parse_request(&options(&[])).unwrap_or_else(|_| unreachable!())
}

fn env() -> crate::host::ProcessEnv {
    crate::host::ProcessEnv::from_map(
        BTreeMap::from([("GITHUB_TOKEN".to_owned(), TOKEN.to_owned())]),
        std::path::PathBuf::from("/"),
    )
}

fn matrix(
    aggregate: &str,
    terminal: bool,
    gate_success: bool,
    summary: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.ci-matrix.v1",
        "repository": "onixresearch/kiln",
        "revision": SHA,
        "run_id": "run-7",
        "project": "kiln",
        "terminal": terminal,
        "gate_success": gate_success,
        "rows": [],
        "next_cursor": null,
        "limit": 1,
        "total_rows": 4,
        "matched_rows": 4,
        "summary": summary,
        "aggregate": aggregate,
    })
}

fn summary(succeeded: u64, failed: u64, running: u64) -> serde_json::Value {
    serde_json::json!({
        "total": succeeded + failed + running,
        "queued": 0,
        "running": running,
        "succeeded": succeeded,
        "failed": failed,
        "dependency_failed": 0,
        "skipped": 0,
        "cancelled": 0,
        "unknown": 0,
    })
}

fn plan(matrix: &serde_json::Value) -> Result<serde_json::Value, String> {
    plan_payload(ORIGIN, &request(), matrix, &ShadowIsolationPolicy::reviewed_default())
        .map(|payload| serde_json::to_value(payload).unwrap_or_default())
}

struct Fixture(Result<serde_json::Value, String>);

impl MatrixSource for Fixture {
    fn fetch_matrix(&self, _path: &str) -> Result<serde_json::Value, String> {
        self.0.clone()
    }
}

fn run(
    fixture: &Fixture,
    options: &Options,
    policy: &ShadowIsolationPolicy,
    base: &str,
) -> Result<super::super::shadow_status::ShadowStatusOutcome, String> {
    let borrowed: BTreeMap<&str, Vec<String>> =
        options.iter().map(|(key, value)| (*key, value.clone())).collect();
    execute_shadow_status(fixture, ORIGIN, &borrowed, &env(), policy, base, 5_000)
}

/// One-shot GitHub mock: records the request and answers `status`.
fn mock_github(status: u16) -> (String, std::thread::JoinHandle<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap_or_else(|_| unreachable!())
    );
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().ok()?;
        let mut received = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = stream.read(&mut chunk).ok()?;
            received.extend_from_slice(chunk.get(..read)?);
            let text = String::from_utf8_lossy(&received).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if body.len() >= length || read == 0 {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
        );
        stream.write_all(response.as_bytes()).ok()?;
        Some(String::from_utf8_lossy(&received).into_owned())
    });
    (base, handle)
}

fn state_of(payload: &serde_json::Value) -> Option<&str> {
    payload.get("state").and_then(serde_json::Value::as_str)
}

#[test]
fn matrix_outcomes_map_to_shadow_success_failure_and_pending() {
    let success = plan(&matrix("success", true, true, summary(4, 0, 0))).unwrap_or_default();
    assert_eq!(state_of(&success), Some("success"));
    assert_eq!(success["context"], "kiln/ci-shadow");
    assert_eq!(success["target_url"], "https://kiln.example/api/runs/run-7");
    assert_eq!(
        success["description"],
        "Kiln shadow: 4 of 4 succeeded, 0 failed, 0 pending"
    );

    let failure = plan(&matrix("failure", true, false, summary(3, 1, 0))).unwrap_or_default();
    assert_eq!(state_of(&failure), Some("failure"));
    assert_eq!(
        failure["description"],
        "Kiln shadow: 3 of 4 succeeded, 1 failed, 0 pending"
    );

    let pending = plan(&matrix("pending", false, false, summary(2, 0, 2))).unwrap_or_default();
    assert_eq!(state_of(&pending), Some("pending"));

    let error = plan(&matrix("error", true, true, summary(0, 0, 0))).unwrap_or_default();
    assert_eq!(state_of(&error), Some("error"));
}

#[test]
fn success_is_never_projected_for_an_unfinished_run_or_failed_gate() {
    let unfinished = plan(&matrix("success", false, true, summary(4, 0, 0))).unwrap_or_default();
    assert_eq!(state_of(&unfinished), Some("pending"));
    let gate = plan(&matrix("success", true, false, summary(4, 0, 0))).unwrap_or_default();
    assert_eq!(state_of(&gate), Some("failure"));
}

#[test]
fn plan_fails_closed_on_mismatched_or_malformed_matrices() {
    let good = matrix("success", true, true, summary(4, 0, 0));
    let mut cases: Vec<(&str, serde_json::Value)> = Vec::new();
    for (name, key, value) in [
        ("revision", "revision", serde_json::json!(OTHER_SHA)),
        ("repository", "repository", serde_json::json!("onixresearch/other")),
        ("project", "project", serde_json::json!("other")),
        ("schema", "schema", serde_json::json!("kiln.ci-matrix.v0")),
        ("run id", "run_id", serde_json::json!("run/../7")),
        ("aggregate", "aggregate", serde_json::json!("green")),
    ] {
        let mut changed = good.clone();
        changed[key] = value;
        cases.push((name, changed));
    }
    cases.push(("empty object", serde_json::json!({})));
    cases.push(("null", serde_json::Value::Null));
    let mut no_summary = good.clone();
    if let Some(object) = no_summary.as_object_mut() {
        object.remove("summary");
    }
    cases.push(("missing summary", no_summary));
    for (name, case) in cases {
        assert!(plan(&case).is_err(), "{name} must fail closed");
    }
}

#[test]
fn unisolated_policies_never_yield_a_payload() {
    let mut collides = ShadowIsolationPolicy::reviewed_default();
    collides.shadow_context = "kiln/ci".to_owned();
    let mut empty = ShadowIsolationPolicy::reviewed_default();
    empty.shadow_context = String::new();
    let mut writable = ShadowIsolationPolicy::reviewed_default();
    writable.cache_access = kiln_ci_core::parity_cutover::ShadowCacheAccess::ReadWrite;
    let good = matrix("success", true, true, summary(4, 0, 0));
    for policy in [collides, empty, writable] {
        assert!(plan_payload(ORIGIN, &request(), &good, &policy).is_err());
        let fixture = Fixture(Ok(good.clone()));
        let result = run(&fixture, &options(&[]), &policy, "http://127.0.0.1:1");
        assert!(result.is_err());
    }
}

#[test]
fn dry_run_is_the_default_and_never_contacts_github() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap_or_else(|_| unreachable!())
    );
    assert!(listener.set_nonblocking(true).is_ok());
    let fixture = Fixture(Ok(matrix("success", true, true, summary(4, 0, 0))));
    let policy = ShadowIsolationPolicy::reviewed_default();
    for explicit in [options(&[]), options(&["--dry-run"])] {
        let outcome = run(&fixture, &explicit, &policy, &base).unwrap_or_else(|_| unreachable!());
        assert!(!outcome.published);
        assert_eq!(outcome.output["schema"], OUTPUT_SCHEMA);
        assert_eq!(outcome.output["mode"], "dry-run");
        assert_eq!(outcome.output["payload"]["context"], "kiln/ci-shadow");
        assert_eq!(outcome.output["payload"]["state"], "success");
        assert_eq!(outcome.output["revision"], SHA);
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn execute_publishes_exactly_one_shadow_status_over_http() {
    let (base, server) = mock_github(201);
    let fixture = Fixture(Ok(matrix("failure", true, false, summary(3, 1, 0))));
    let outcome = run(
        &fixture,
        &options(&["--execute"]),
        &ShadowIsolationPolicy::reviewed_default(),
        &base,
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(outcome.published);
    assert_eq!(outcome.output["mode"], "execute");
    let received = server.join().ok().flatten().unwrap_or_default();
    assert!(received.starts_with(&format!(
        "POST /repos/OnixResearch/Kiln/statuses/{SHA} HTTP/1.1"
    )));
    let lowered = received.to_ascii_lowercase();
    assert!(lowered.contains(&format!("authorization: bearer {TOKEN}").to_ascii_lowercase()));
    let body = received.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    let sent: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    assert_eq!(sent["context"], "kiln/ci-shadow");
    assert_eq!(sent["state"], "failure");
    assert_eq!(
        sent["description"],
        "Kiln shadow: 3 of 4 succeeded, 1 failed, 0 pending"
    );
    assert_eq!(sent["target_url"], "https://kiln.example/api/runs/run-7");
    assert!(!outcome.output.to_string().contains(TOKEN));
}

#[test]
fn github_rejection_is_an_error_that_never_leaks_the_token() {
    let (base, server) = mock_github(422);
    let fixture = Fixture(Ok(matrix("success", true, true, summary(4, 0, 0))));
    let error = run(
        &fixture,
        &options(&["--execute"]),
        &ShadowIsolationPolicy::reviewed_default(),
        &base,
    )
    .err()
    .unwrap_or_default();
    assert!(server.join().is_ok());
    assert!(error.contains("HTTP 422"), "{error}");
    assert!(!error.contains(TOKEN));
}

#[test]
fn missing_matrix_or_mismatch_fails_closed_before_any_publication() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap_or_else(|_| unreachable!())
    );
    assert!(listener.set_nonblocking(true).is_ok());
    let policy = ShadowIsolationPolicy::reviewed_default();
    let missing = Fixture(Err(
        "developer service rejected request (HTTP 404, matrix_not_found)".to_owned(),
    ));
    let error = run(&missing, &options(&["--execute"]), &policy, &base)
        .err()
        .unwrap_or_default();
    assert!(error.contains("CI matrix unavailable"), "{error}");
    let mut stale = matrix("success", true, true, summary(4, 0, 0));
    stale["revision"] = serde_json::json!(OTHER_SHA);
    let mismatch = Fixture(Ok(stale));
    let error = run(&mismatch, &options(&["--execute"]), &policy, &base)
        .err()
        .unwrap_or_default();
    assert!(error.contains("revision mismatch"), "{error}");
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn execute_requires_a_credential_and_excludes_dry_run() {
    let fixture = Fixture(Ok(matrix("success", true, true, summary(4, 0, 0))));
    let policy = ShadowIsolationPolicy::reviewed_default();
    let both = run(&fixture, &options(&["--execute", "--dry-run"]), &policy, "http://127.0.0.1:1");
    assert!(both.is_err());
    let borrowed: BTreeMap<&str, Vec<String>> = options(&["--execute"])
        .iter()
        .map(|(key, value)| (*key, value.clone()))
        .collect();
    let no_token = crate::host::ProcessEnv::from_map(BTreeMap::new(), std::path::PathBuf::from("/"));
    let error = execute_shadow_status(
        &fixture,
        ORIGIN,
        &borrowed,
        &no_token,
        &policy,
        "http://127.0.0.1:1",
        1_000,
    )
    .err()
    .unwrap_or_default();
    assert!(error.contains("GITHUB_TOKEN"), "{error}");
}

#[test]
fn publish_refuses_any_context_other_than_the_shadow_context() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap_or_else(|_| unreachable!())
    );
    assert!(listener.set_nonblocking(true).is_ok());
    let good = plan_payload(
        ORIGIN,
        &request(),
        &matrix("success", true, true, summary(4, 0, 0)),
        &ShadowIsolationPolicy::reviewed_default(),
    )
    .unwrap_or_else(|_| unreachable!());
    for context in ["kiln/ci", "kiln/ci/checks.test", "buildbot/nix-build", ""] {
        let mut forged = good.clone();
        forged.context = context.to_owned();
        assert!(publish_status(&base, TOKEN, &request(), &forged, 1_000).is_err());
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn request_admission_rejects_malformed_inputs() {
    for (key, value) in [
        ("--revision", "ABC"),
        ("--revision", "0000000000000000000000000000000000000000"),
        ("--repo", "no-slash"),
        ("--repo", "a/b/c"),
        ("--project", "has space"),
        ("--project", ""),
    ] {
        let mut changed = options(&[]);
        changed.insert(key, vec![value.to_owned()]);
        assert!(parse_request(&changed).is_err(), "{key}={value}");
    }
    let mut missing = options(&[]);
    missing.remove("--project");
    assert!(parse_request(&missing).is_err());
}
