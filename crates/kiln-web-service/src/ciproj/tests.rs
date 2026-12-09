use kiln_ci_core::forge_projection::{AttributeStatus, CommitState, MAX_MATRIX_PAGE_SIZE};

fn check(name: &str, outcome: &str) -> kiln_review_core::change_review::CiCheck {
    kiln_review_core::change_review::CiCheck {
        name: name.to_owned(),
        kind: "test".to_owned(),
        outcome: outcome.to_owned(),
        artifact_digest: None,
    }
}

fn fact(
    revision: char,
    ordinal: u64,
    terminal: bool,
    success: bool,
    checks: Vec<kiln_review_core::change_review::CiCheck>,
) -> kiln_review_core::change_review::CiFact {
    kiln_review_core::change_review::CiFact {
        project: "kiln".to_owned(),
        repository: "https://github.com/OnixResearch/kiln.git".to_owned(),
        revision: revision.to_string().repeat(40),
        run_id: format!("run-{ordinal}"),
        ordinal,
        success,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal,
        untrusted: None,
        checks,
    }
}

fn query(target: &str) -> super::MatrixQuery {
    super::parse_matrix_query(target).unwrap_or_else(|code| unreachable!("{code}"))
}

fn body(response: &crate::engine::ApiResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).unwrap_or_default()
}

fn attributes(value: &serde_json::Value) -> Vec<String> {
    value
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("attribute").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

// r[verify kiln.ci.forge.badges]
#[test]
fn matrix_query_admits_bounded_parameters_and_rejects_everything_else() {
    let parsed = query(
        "/api/v1/ci/matrix?repo=OnixResearch/kiln&limit=2&after=checks.a&status=failed&revision=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );
    assert_eq!(parsed.repository.as_str(), "onixresearch/kiln");
    assert_eq!(parsed.page.limit(), 2);
    assert_eq!(parsed.page.after(), Some("checks.a"));
    assert_eq!(parsed.page.status(), Some(AttributeStatus::Failed));
    assert!(parsed.revision.is_some());
    let encoded = query("/api/v1/ci/matrix?repo=OnixResearch%2Fkiln");
    assert_eq!(
        encoded.page.limit(),
        kiln_ci_core::forge_projection::DEFAULT_MATRIX_PAGE_SIZE
    );
    let over = format!(
        "/api/v1/ci/matrix?repo=a/b&limit={}",
        MAX_MATRIX_PAGE_SIZE + 1
    );
    for (target, code) in [
        ("/api/v1/ci/matrix", "matrix_query_invalid"),
        ("/api/v1/ci/matrixx?repo=a/b", "matrix_route_invalid"),
        ("/api/v1/ci/matrix?limit=5", "matrix_repository_required"),
        ("/api/v1/ci/matrix?repo=a", "matrix_repository_invalid"),
        (
            "/api/v1/ci/matrix?repo=a/b&repo=a/b",
            "matrix_query_duplicate",
        ),
        ("/api/v1/ci/matrix?repo=a/b&other=1", "matrix_query_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&limit=0", "matrix_limit_invalid"),
        (
            "/api/v1/ci/matrix?repo=a/b&limit=-1",
            "matrix_limit_invalid",
        ),
        (over.as_str(), "matrix_limit_invalid"),
        (
            "/api/v1/ci/matrix?repo=a/b&after=bad%20cursor",
            "matrix_cursor_invalid",
        ),
        (
            "/api/v1/ci/matrix?repo=a/b&status=green",
            "matrix_status_invalid",
        ),
        (
            "/api/v1/ci/matrix?repo=a/b&revision=HEAD",
            "matrix_revision_invalid",
        ),
        ("/api/v1/ci/matrix?repo=a/b&limit=", "matrix_query_invalid"),
        (
            "/api/v1/ci/matrix?repo=a/b&limit=%zz",
            "matrix_query_invalid",
        ),
    ] {
        assert_eq!(
            super::parse_matrix_query(target).err(),
            Some(code),
            "{target}"
        );
    }
}

// r[verify kiln.ci.forge.badges]
#[test]
fn matrix_response_pages_latest_canonical_fact_with_whole_matrix_summary() {
    let facts = vec![
        fact('a', 1, true, true, vec![check("old", "pass")]),
        fact(
            'b',
            2,
            false,
            false,
            vec![
                check("checks.d", "fail"),
                check("checks.a", "pass"),
                check("checks.c", "unknown"),
                check("checks.b", "skipped"),
            ],
        ),
    ];
    let first = super::matrix_response(
        &query("/api/v1/ci/matrix?repo=onixresearch/kiln&limit=2"),
        &facts,
    );
    assert_eq!(first.status, 200);
    assert_eq!(
        first.headers,
        vec![("Cache-Control", "no-store".to_owned())]
    );
    let first_body = body(&first);
    assert_eq!(attributes(&first_body), vec!["checks.a", "checks.b"]);
    assert_eq!(
        first_body
            .get("next_cursor")
            .and_then(serde_json::Value::as_str),
        Some("checks.b")
    );
    assert_eq!(
        first_body
            .get("aggregate")
            .and_then(serde_json::Value::as_str),
        Some("failure")
    );
    assert_eq!(
        first_body
            .pointer("/summary/running")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        first_body
            .get("total_rows")
            .and_then(serde_json::Value::as_u64),
        Some(4)
    );
    let second = super::matrix_response(
        &query("/api/v1/ci/matrix?repo=onixresearch/kiln&limit=2&after=checks.b"),
        &facts,
    );
    let second_body = body(&second);
    assert_eq!(attributes(&second_body), vec!["checks.c", "checks.d"]);
    assert_eq!(
        second_body.get("next_cursor"),
        Some(&serde_json::Value::Null)
    );

    // Pinning an exact older revision selects that fact.
    let pinned = super::matrix_response(
        &query(
            "/api/v1/ci/matrix?repo=onixresearch/kiln&revision=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        &facts,
    );
    assert_eq!(attributes(&body(&pinned)), vec!["old"]);
    // Unknown repositories and revisions are 404 without leaking anything.
    for target in [
        "/api/v1/ci/matrix?repo=onixresearch/other",
        "/api/v1/ci/matrix?repo=onixresearch/kiln&revision=cccccccccccccccccccccccccccccccccccccccc",
    ] {
        assert_eq!(super::matrix_response(&query(target), &facts).status, 404);
    }
}

#[test]
fn terminal_failed_gate_never_projects_green_matrix() {
    let facts = vec![fact('a', 1, true, false, vec![check("checks.a", "pass")])];
    let response =
        super::matrix_response(&query("/api/v1/ci/matrix?repo=onixresearch/kiln"), &facts);
    let value = body(&response);
    assert_eq!(
        value.get("aggregate").and_then(serde_json::Value::as_str),
        Some(CommitState::Failure.as_str())
    );
    assert_eq!(
        value
            .get("gate_success")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        super::attribute_status("unknown", true),
        AttributeStatus::Unknown
    );
    assert_eq!(
        super::attribute_status("unknown", false),
        AttributeStatus::Running
    );
}

#[test]
fn matrix_resolves_local_digest_facts_through_enrolled_project_repository() {
    let mut local_fact = fact('d', 7, true, true, vec![check("test", "pass")]);
    local_fact.project = "kiln-self-ci-v2".to_owned();
    local_fact.repository =
        "0f39cf5b4a1d841b012ec9cdec4db64cf65c1c9e0d76740269a2b2131eb8ecf7".to_owned();
    let projects = vec![crate::badges::ProjectVisibility {
        project_id: "kiln-self-ci-v2".to_owned(),
        repository: "/home/brittonr/git/OnixResearch/kiln".to_owned(),
        visibility: kiln_ci_core::forge_projection::RepoVisibility::Private,
    }];
    let response = super::matrix_response_for_projects(
        &query(&format!(
            "/api/v1/ci/matrix?repo=OnixResearch/kiln&revision={}",
            "d".repeat(40)
        )),
        &projects,
        &[local_fact],
    );
    assert_eq!(response.status, 200);
    let value = body(&response);
    assert_eq!(
        value.get("project").and_then(serde_json::Value::as_str),
        Some("kiln-self-ci-v2")
    );
    assert_eq!(
        value.get("aggregate").and_then(serde_json::Value::as_str),
        Some(CommitState::Success.as_str())
    );
}

fn step_log_key(attempt: &str, step: &str) -> kiln_ci_core::ci_scheduler::step_logs::StepLogKey {
    kiln_ci_core::ci_scheduler::step_logs::StepLogKey {
        attempt_id: kiln_types::AttemptId::new(attempt).unwrap_or_else(|_| unreachable!()),
        step_id: kiln_types::Alias::new(step).unwrap_or_else(|_| unreachable!()),
    }
}

fn sample_log_book() -> (
    kiln_ci_core::ci_scheduler::step_logs::StepLogKey,
    kiln_ci_core::ci_scheduler::step_logs::StepLogBook,
) {
    use kiln_ci_core::ci_scheduler::step_logs::{
        LogChannel, SecretRedactor, StepLogBook, StepLogBounds,
    };

    let key = step_log_key("attempt-42", "cargo-test");
    let mut book = StepLogBook::new(StepLogBounds::default()).unwrap_or_else(|_| unreachable!());
    book.open_step(
        key.clone(),
        SecretRedactor::new(["top-secret-lit"]).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());
    book.append(&key, LogChannel::Header, b"runner=linux-x86_64\n")
        .unwrap_or_else(|_| unreachable!());
    book.append(
        &key,
        LogChannel::Stdout,
        b"alpha\nBearer secret-tok\ntop-secret-lit\n",
    )
    .unwrap_or_else(|_| unreachable!());
    book.append(&key, LogChannel::Stderr, b"warn: retry\n")
        .unwrap_or_else(|_| unreachable!());
    (key, book)
}

// r[verify kiln.ci.logs.indexed]
#[test]
fn logs_query_parser_admits_range_cursor_sse_and_rejects_invalid_inputs() {
    use kiln_ci_core::ci_scheduler::step_logs::{LogChannel, LogOffset, LogSequence};

    let range = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&channel=stdout&offset=12&limit=512",
        None,
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    assert_eq!(range.format, super::LogsFormat::Json);
    assert_eq!(range.limit, 512);
    assert_eq!(
        range.mode,
        super::LogsReadMode::Range {
            channel: LogChannel::Stdout,
            offset: LogOffset::new(12),
        }
    );

    let sse_accept = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&cursor=3",
        Some("text/event-stream, application/json;q=0.5"),
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    assert_eq!(sse_accept.format, super::LogsFormat::Sse);
    assert_eq!(
        sse_accept.mode,
        super::LogsReadMode::Tail {
            cursor: LogSequence::new(3),
            channel: None,
        }
    );

    // Last-Event-ID resumes at id + 1 when cursor query param is omitted.
    let sse_resume = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&format=sse",
        None,
        Some("7"),
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    assert_eq!(
        sse_resume.mode,
        super::LogsReadMode::Tail {
            cursor: LogSequence::new(8),
            channel: None,
        }
    );

    for (target, accept, last_id, expected) in [
        (
            "/api/v1/ci/log?attempt_id=a&step_id=b",
            None,
            None,
            "logs_route_invalid",
        ),
        ("/api/v1/ci/logs", None, None, "logs_query_invalid"),
        (
            "/api/v1/ci/logs?step_id=build",
            None,
            None,
            "logs_attempt_id_required",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1",
            None,
            None,
            "logs_step_id_required",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&unknown=1",
            None,
            None,
            "logs_query_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&attempt_id=attempt-1&step_id=build",
            None,
            None,
            "logs_query_duplicate",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&channel=bogus",
            None,
            None,
            "logs_channel_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&offset=0",
            None,
            None,
            "logs_channel_required",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&channel=stdout&offset=0&cursor=0",
            None,
            None,
            "logs_mode_conflict",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&channel=stdout&offset=0&format=sse",
            None,
            None,
            "logs_sse_requires_cursor",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&limit=0",
            None,
            None,
            "logs_limit_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&limit=4097",
            None,
            None,
            "logs_limit_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&format=xml",
            None,
            None,
            "logs_format_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&offset=-1&channel=stdout",
            None,
            None,
            "logs_offset_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&cursor=abc",
            None,
            None,
            "logs_cursor_invalid",
        ),
        (
            "/api/v1/ci/logs?attempt_id=attempt-1&step_id=build&format=sse",
            None,
            Some("nope"),
            "logs_cursor_invalid",
        ),
    ] {
        assert_eq!(
            super::parse_logs_query(target, accept, last_id, 4_096).err(),
            Some(expected),
            "{target}"
        );
    }
}

// r[verify kiln.ci.logs.indexed]
#[test]
fn logs_response_renders_range_cursor_sse_and_fails_closed_on_out_of_range() {
    let (key, mut book) = sample_log_book();

    // Range read on stdout starting at offset 6 ("Bearer [REDACTED]\n[REDACTED]\n").
    let range_query = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-42&step_id=cargo-test&channel=stdout&offset=6&limit=1024",
        None,
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    let range_resp = super::logs_response(&range_query, &book);
    assert_eq!(range_resp.status, 200);
    assert_eq!(
        range_resp.headers,
        vec![("Cache-Control", "no-store".to_owned())]
    );
    let range_json = body(&range_resp);
    assert_eq!(
        range_json.get("schema").and_then(serde_json::Value::as_str),
        Some(super::LOG_RANGE_SCHEMA)
    );
    let text = range_json
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert_eq!(text, "Bearer [REDACTED]\n[REDACTED]\n");
    assert!(!text.contains("secret-tok"));
    assert!(!text.contains("top-secret-lit"));

    // Out-of-range offset returns 400 with step_log_offset_out_of_range + no-store.
    let oob_query = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-42&step_id=cargo-test&channel=stdout&offset=9999&limit=64",
        None,
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    let oob_resp = super::logs_response(&oob_query, &book);
    assert_eq!(oob_resp.status, 400);
    assert_eq!(
        oob_resp.headers,
        vec![("Cache-Control", "no-store".to_owned())]
    );
    assert_eq!(
        body(&oob_resp)
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("step_log_offset_out_of_range")
    );

    // Cursor tail JSON and resume from next_cursor.
    let tail_q1 = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-42&step_id=cargo-test&cursor=0&limit=1",
        None,
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    let tail_r1 = super::logs_response(&tail_q1, &book);
    assert_eq!(tail_r1.status, 200);
    let tail_j1 = body(&tail_r1);
    assert_eq!(
        tail_j1
            .get("next_cursor")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        tail_j1.get("complete").and_then(serde_json::Value::as_bool),
        Some(false)
    );

    // SSE heartbeat when caught up on an in-progress step.
    let heartbeat_q = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-42&step_id=cargo-test&cursor=3&format=sse",
        None,
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    let heartbeat = super::logs_response(&heartbeat_q, &book);
    assert_eq!(heartbeat.status, 200);
    assert_eq!(heartbeat.content_type, "text/event-stream; charset=utf-8");
    assert_eq!(String::from_utf8_lossy(&heartbeat.body), ": heartbeat\n\n");

    // Seal step and render SSE frames from cursor=1 (chunks 1, 2 + complete event).
    let _ = book.finish_step(&key).unwrap_or_else(|_| unreachable!());
    let sse_q = super::parse_logs_query(
        "/api/v1/ci/logs?attempt_id=attempt-42&step_id=cargo-test&cursor=1",
        Some("text/event-stream"),
        None,
        4_096,
    )
    .unwrap_or_else(|code| unreachable!("{code}"));
    let sse_resp = super::logs_response(&sse_q, &book);
    assert_eq!(sse_resp.status, 200);
    assert_eq!(sse_resp.content_type, "text/event-stream; charset=utf-8");
    assert_eq!(
        sse_resp.headers,
        vec![("Cache-Control", "no-store".to_owned())]
    );
    let sse_text = String::from_utf8_lossy(&sse_resp.body);
    assert!(sse_text.contains("id: 1\nevent: chunk\ndata: "));
    assert!(sse_text.contains("id: 2\nevent: chunk\ndata: "));
    assert!(sse_text.contains("event: complete\ndata: "));
    assert!(sse_text.contains("\"next_cursor\":3"));
    assert!(!sse_text.contains("secret-tok"));
}
