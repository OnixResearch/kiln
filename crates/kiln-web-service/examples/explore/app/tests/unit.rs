//! Unit tests for HTTP admission, static assets, and named case hashing/resolution.

const HOST: &str = "127.0.0.1:18787";

fn parse(
    raw: &str,
) -> std::result::Result<crate::app::net::http::Request, kiln_web_service::engine::ApiResponse> {
    crate::app::net::http::decode_request(std::io::Cursor::new(raw.as_bytes()), HOST)
}

fn require_err_status(raw: &str, expected: u16) -> crate::app::Result {
    match parse(raw) {
        Ok(req) => Err(format!("expected error {expected}, got request {req:?}").into()),
        Err(resp) => {
            assert_eq!(resp.status, expected);
            Ok(())
        }
    }
}

fn sample_entry(subject_run: &str, seeder: &[u8]) -> crate::app::cases::NamedEntry {
    crate::app::cases::NamedEntry {
        case_id: "case.test".into(),
        recipe: ("explore.case.test".into(), "v1".into()),
        presentation: crate::app::cases::default_presentation(),
        interaction: crate::app::cases::full_interaction(),
        subjects: vec![("run".into(), subject_run.into())],
        seeder_source: seeder.to_vec(),
    }
}

// r[verify kiln.web.exploration.scenario.admission]
#[test]
fn same_origin_reads_and_json_writes_are_admitted_but_foreign_authority_is_not()
-> crate::app::Result {
    let get = parse("GET /examples HTTP/1.1\r\nHost: 127.0.0.1:18787\r\n\r\n")
        .map_err(|resp| format!("unexpected GET rejection: {}", resp.status))?;
    assert_eq!(get.target, "/examples");
    let post = parse("POST /api/runs HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nOrigin: http://127.0.0.1:18787\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}")
        .map_err(|resp| format!("unexpected POST rejection: {}", resp.status))?;
    assert_eq!(post.method, "POST");
    assert_eq!(post.body, b"{}");
    for raw in [
        "GET /api/session HTTP/1.1\r\nHost: attacker.invalid\r\n\r\n",
        "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nOrigin: https://attacker.invalid\r\n\r\n",
        "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nSec-Fetch-Site: cross-site\r\n\r\n",
        "POST /api/runs HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    ] {
        require_err_status(raw, 403)?;
    }
    Ok(())
}

#[test]
fn ambiguous_framing_and_incomplete_bodies_are_rejected_before_routing() -> crate::app::Result {
    for raw in [
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nTransfer-Encoding: chunked\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nContent-Length: -1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nContent-Length: 1\r\n\r\nx",
        "GET / HTTP/1.1\nHost: 127.0.0.1:18787\n\n",
        "POST /api/runs HTTP/1.1\r\nHost: 127.0.0.1:18787\r\nOrigin: http://127.0.0.1:18787\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{",
    ] {
        require_err_status(raw, 400)?;
    }
    let big_header = format!(
        "GET / HTTP/1.1\r\nHost: {HOST}\r\nX-Fill: {}\r\n\r\n",
        "x".repeat(crate::app::net::http::MAX_HEADER_BYTES)
    );
    require_err_status(&big_header, 400)?;
    let big_body = format!(
        "POST /api/runs HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: {}\r\n\r\n",
        crate::app::net::http::MAX_BODY_BYTES + 1
    );
    require_err_status(&big_body, 413)?;
    Ok(())
}

#[test]
fn static_admission_never_exposes_a_filesystem_path() {
    assert_eq!(crate::app::net::assets::resolve("/examples").status, 200);
    for path in [
        "/../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/examples/../../Cargo.toml",
        "/etc/passwd",
        "/ci-state/service.sqlite",
    ] {
        assert_eq!(crate::app::net::assets::resolve(path).status, 404);
    }
}

// r[verify kiln.web.exploration.cases]
#[test]
fn plain_examples_have_no_case_identity() {
    let example = crate::app::cases::Example::new("Title", "/?page=overview", "detail");
    assert!(example.case_id.is_none());
    assert!(example.recipe.is_none());
}

// r[verify kiln.web.exploration.cases]
#[test]
fn recipe_revision_ignores_runtime_inputs() -> crate::app::Result {
    let first = crate::app::cases::Example::named(
        sample_entry("runtime-a", b"source-a"),
        "A",
        "/?page=runs&run=runtime-a",
        "detail",
    );
    let second = crate::app::cases::Example::named(
        sample_entry("runtime-b", b"source-a"),
        "B",
        "/?page=runs&run=runtime-b",
        "other",
    );
    let first_rev = &first
        .recipe
        .as_ref()
        .ok_or("first recipe missing")?
        .revision;
    let second_rev = &second
        .recipe
        .as_ref()
        .ok_or("second recipe missing")?
        .revision;
    assert_eq!(first_rev, second_rev);
    Ok(())
}

// r[verify kiln.web.exploration.cases]
#[test]
fn recipe_revision_changes_with_source_or_requirements() -> crate::app::Result {
    let base = sample_entry("runtime-a", b"source-a");
    let first = crate::app::cases::Example::named(base.clone(), "A", "/x", "d");
    let mut changed_src = base.clone();
    changed_src.seeder_source = b"source-b".to_vec();
    let second = crate::app::cases::Example::named(changed_src, "A", "/x", "d");
    let first_rev = &first
        .recipe
        .as_ref()
        .ok_or("first recipe missing")?
        .revision;
    let second_rev = &second
        .recipe
        .as_ref()
        .ok_or("second recipe missing")?
        .revision;
    assert_ne!(first_rev, second_rev);

    let mut changed_theme = base;
    changed_theme.presentation.theme = "dark".into();
    let third = crate::app::cases::Example::named(changed_theme, "A", "/x", "d");
    let third_rev = &third
        .recipe
        .as_ref()
        .ok_or("third recipe missing")?
        .revision;
    assert_ne!(first_rev, third_rev);
    Ok(())
}

fn require_resolve_err(
    examples: &[crate::app::cases::Example],
    workspace_id: &str,
    query: &crate::app::cases::ResolutionQuery<'_>,
    expected: u16,
) -> crate::app::Result {
    match crate::app::cases::resolve_entry(examples, workspace_id, query) {
        Ok(value) => Err(format!("expected error {expected}, got {value}").into()),
        Err((status, _)) => {
            assert_eq!(status, expected);
            Ok(())
        }
    }
}

// r[verify kiln.web.exploration.cases.resolution]
#[test]
fn resolve_case_outcomes() -> crate::app::Result {
    let example = crate::app::cases::Example::named(
        sample_entry("run-1", b"source"),
        "A",
        "/?page=runs&run=run-1",
        "d",
    );
    let examples = vec![example.clone()];
    let workspace = "a".repeat(64);
    let recipe = example
        .recipe
        .as_ref()
        .ok_or("recipe missing")?
        .revision
        .clone();
    let ok = crate::app::cases::resolve_entry(
        &examples,
        &workspace,
        &crate::app::cases::ResolutionQuery {
            case_id: "case.test",
            recipe: &recipe,
            workspace: &workspace,
        },
    )
    .map_err(|(s, m)| format!("unexpected resolve error {s}: {m}"))?;
    assert_eq!(ok.get("workspace"), Some(&serde_json::json!(workspace)));
    assert_eq!(
        ok.pointer("/subjects/run"),
        Some(&serde_json::json!("run-1"))
    );

    let wrong_recipe = "0".repeat(64);
    let other_workspace = "1".repeat(64);
    let malformed_workspace = "w".repeat(64);
    for (case_id, rec, ws_id, status) in [
        ("case.missing", recipe.as_str(), workspace.as_str(), 404),
        ("case.test", wrong_recipe.as_str(), workspace.as_str(), 409),
        ("case.test", recipe.as_str(), other_workspace.as_str(), 409),
        ("bad case", recipe.as_str(), workspace.as_str(), 400),
        (
            "case.test",
            recipe.as_str(),
            malformed_workspace.as_str(),
            400,
        ),
    ] {
        require_resolve_err(
            &examples,
            &workspace,
            &crate::app::cases::ResolutionQuery {
                case_id,
                recipe: rec,
                workspace: ws_id,
            },
            status,
        )?;
    }
    Ok(())
}
