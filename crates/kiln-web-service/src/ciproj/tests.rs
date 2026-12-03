use kiln_core::forge_projection::{AttributeStatus, CommitState, MAX_MATRIX_PAGE_SIZE};

fn check(name: &str, outcome: &str) -> kiln_core::change_review::CiCheck {
    kiln_core::change_review::CiCheck {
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
    checks: Vec<kiln_core::change_review::CiCheck>,
) -> kiln_core::change_review::CiFact {
    kiln_core::change_review::CiFact {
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
        kiln_core::forge_projection::DEFAULT_MATRIX_PAGE_SIZE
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
        ("/api/v1/ci/matrix?repo=a/b&repo=a/b", "matrix_query_duplicate"),
        ("/api/v1/ci/matrix?repo=a/b&other=1", "matrix_query_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&limit=0", "matrix_limit_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&limit=-1", "matrix_limit_invalid"),
        (over.as_str(), "matrix_limit_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&after=bad%20cursor", "matrix_cursor_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&status=green", "matrix_status_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&revision=HEAD", "matrix_revision_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&limit=", "matrix_query_invalid"),
        ("/api/v1/ci/matrix?repo=a/b&limit=%zz", "matrix_query_invalid"),
    ] {
        assert_eq!(super::parse_matrix_query(target).err(), Some(code), "{target}");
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
    let first = super::matrix_response(&query("/api/v1/ci/matrix?repo=onixresearch/kiln&limit=2"), &facts);
    assert_eq!(first.status, 200);
    assert_eq!(
        first.headers,
        vec![("Cache-Control", "no-store".to_owned())]
    );
    let first_body = body(&first);
    assert_eq!(attributes(&first_body), vec!["checks.a", "checks.b"]);
    assert_eq!(
        first_body.get("next_cursor").and_then(serde_json::Value::as_str),
        Some("checks.b")
    );
    assert_eq!(
        first_body.get("aggregate").and_then(serde_json::Value::as_str),
        Some("failure")
    );
    assert_eq!(
        first_body
            .pointer("/summary/running")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        first_body.get("total_rows").and_then(serde_json::Value::as_u64),
        Some(4)
    );
    let second = super::matrix_response(
        &query("/api/v1/ci/matrix?repo=onixresearch/kiln&limit=2&after=checks.b"),
        &facts,
    );
    let second_body = body(&second);
    assert_eq!(attributes(&second_body), vec!["checks.c", "checks.d"]);
    assert_eq!(second_body.get("next_cursor"), Some(&serde_json::Value::Null));

    // Pinning an exact older revision selects that fact.
    let pinned = super::matrix_response(
        &query("/api/v1/ci/matrix?repo=onixresearch/kiln&revision=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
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
    let response = super::matrix_response(&query("/api/v1/ci/matrix?repo=onixresearch/kiln"), &facts);
    let value = body(&response);
    assert_eq!(
        value.get("aggregate").and_then(serde_json::Value::as_str),
        Some(CommitState::Failure.as_str())
    );
    assert_eq!(
        value.get("gate_success").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(super::attribute_status("unknown", true), AttributeStatus::Unknown);
    assert_eq!(super::attribute_status("unknown", false), AttributeStatus::Running);
}
