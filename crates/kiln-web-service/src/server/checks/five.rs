//! End-to-end routing for canonical visibility-aware badges and the
//! authenticated paginated build matrix.
// r[verify kiln.ci.forge.badges]
// r[verify kiln.ci.forge.badges.scenario]

use std::os::unix::fs::PermissionsExt as _;

const HOST: &str = "localhost:9443";

fn init_repository(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let repository = git2::Repository::init(path)?;
    std::fs::write(path.join("source.txt"), b"exact reviewed source\n")?;
    let mut index = repository.index()?;
    index.add_path(std::path::Path::new("source.txt"))?;
    let tree = repository.find_tree(index.write_tree()?)?;
    let signature = git2::Signature::now("test", "test@example.invalid")?;
    let _commit = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "fixture",
        &tree,
        &[],
    )?;
    Ok(())
}

fn service(
    root: &std::path::Path,
    visibility: Option<&str>,
) -> Result<crate::server::wire::state::ServiceContext, Box<dyn std::error::Error>> {
    let repository = root.join("OnixResearch").join("kiln");
    std::fs::create_dir_all(&repository)?;
    init_repository(&repository)?;
    let operator = root.join("operator.token");
    let worker = root.join("worker.token");
    for (path, token) in [(&operator, "a"), (&worker, "b")] {
        std::fs::write(path, token.repeat(64))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    }
    std::fs::write(root.join("cert.pem"), "dummy")?;
    std::fs::write(root.join("key.pem"), "dummy")?;
    let mut project = serde_json::json!({
        "id": "kiln",
        "label": "Kiln",
        "repository_path": repository,
        "reference": "refs/heads/main",
        "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
        "workflow": {
            "socket_path": root.join("lattice.sock"),
            "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
            "transport_limits": {"maximum_frame_bytes": 1048576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
            "adapter_limits": {"maximum_request_bytes": 1048576, "maximum_response_bytes": 1048576},
            "policy_id": "reviewed-policy",
            "provider_profile_id": "reviewed-lattice",
            "platform": "linux-x86_64",
            "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "a".repeat(64)}],
            "edges": [],
            "controls": {"cancel": true, "pause": false, "resume": false},
            "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
        }
    });
    if let (Some(value), Some(object)) = (visibility, project.as_object_mut()) {
        object.insert("visibility".to_owned(), serde_json::Value::from(value));
    }
    let profile: crate::profile::ServiceProfile = serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "forge-projection-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": format!("https://{HOST}"),
        "tls": {"certificate_path": root.join("cert.pem"), "private_key_path": root.join("key.pem"), "min_version": "TLS1.3"},
        "operator_token_file": operator,
        "worker_token_file": worker,
        "state_directory": root.join("state"),
        "projects": [project],
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1048576, "max_header_bytes": 4096,
            "max_connections": 4, "timeout_seconds": 2, "poll_interval_ms": 10, "max_projects": 2,
            "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1048576
        }
    }))?;
    Ok(crate::server::wire::state::ServiceContext::from_profile(
        profile,
        &crate::server::Options::default(),
    )?)
}

fn get(target: &str, token: Option<&str>) -> crate::server::wire::framing::Request {
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("host".to_owned(), HOST.to_owned());
    if let Some(token) = token {
        headers.insert("authorization".to_owned(), format!("Bearer {token}"));
    }
    crate::server::wire::framing::Request {
        method: "GET".to_owned(),
        target: target.to_owned(),
        body: Vec::new(),
        headers,
    }
}

fn route(
    service: &crate::server::wire::state::ServiceContext,
    target: &str,
    token: Option<&str>,
) -> crate::engine::ApiResponse {
    crate::server::dispatch::entry::route(
        get(target, token),
        &service.as_context(),
        &service.repository_catalog,
    )
}

fn cache_control(response: &crate::engine::ApiResponse) -> Option<&str> {
    response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
        .map(|(_, value)| value.as_str())
}

fn body(response: &crate::engine::ApiResponse) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

#[test]
fn canonical_badge_route_denies_unauthenticated_private_repository_with_no_store() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let service = service(root.path(), None).unwrap_or_else(|error| unreachable!("{error}"));
    let operator = "a".repeat(64);
    let worker = "b".repeat(64);
    let target = "/api/v1/ci/badge/OnixResearch/kiln.svg";

    let anonymous = route(&service, target, None);
    assert_eq!(anonymous.status, 404);
    assert_eq!(cache_control(&anonymous), Some("no-store"));
    assert!(!body(&anonymous).contains("<svg"));
    // Unknown and private repositories are indistinguishable.
    let unknown = route(&service, "/api/v1/ci/badge/OnixResearch/missing.svg", None);
    assert_eq!((unknown.status, body(&unknown)), (404, body(&anonymous)));
    // Rejected credentials are 401, never a status.
    let rejected = route(&service, target, Some(&"f".repeat(64)));
    assert_eq!(rejected.status, 401);
    assert_eq!(cache_control(&rejected), Some("no-store"));
    // Worker machine tokens are not repository readers.
    assert_eq!(route(&service, target, Some(&worker)).status, 404);
    // Authorized principals see the private badge, never publicly cached.
    let authorized = route(&service, target, Some(&operator));
    assert_eq!(authorized.status, 200);
    assert_eq!(authorized.content_type, "image/svg+xml; charset=utf-8");
    assert_eq!(cache_control(&authorized), Some("private, no-store"));
    assert!(body(&authorized).contains("<svg"));
    // Malformed canonical targets are 404 + no-store.
    let malformed = route(&service, "/api/v1/ci/badge/../kiln.svg", None);
    assert_eq!(malformed.status, 404);
    assert_eq!(cache_control(&malformed), Some("no-store"));
    // The legacy embed route renders a constant unknown badge for private repos.
    let legacy = route(&service, "/badges/OnixResearch/kiln.svg", None);
    assert_eq!(legacy.status, 200);
    assert_eq!(cache_control(&legacy), Some("no-store"));
    assert!(body(&legacy).contains(": unknown</title>"));
}

#[test]
fn canonical_badge_route_serves_declared_public_repositories_anonymously() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let service =
        service(root.path(), Some("public")).unwrap_or_else(|error| unreachable!("{error}"));
    let anonymous = route(
        &service,
        "/api/v1/ci/badge/OnixResearch/kiln.svg?branch=main",
        None,
    );
    assert_eq!(anonymous.status, 200);
    assert_eq!(cache_control(&anonymous), Some("no-cache, max-age=0"));
    assert!(body(&anonymous).contains("OnixResearch/kiln@main"));
    assert_eq!(
        route(&service, "/api/v1/ci/badge/OnixResearch/missing.svg", None).status,
        404
    );
}

#[test]
fn matrix_route_requires_authentication_and_bounded_pagination() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let service = service(root.path(), None).unwrap_or_else(|error| unreachable!("{error}"));
    let operator = "a".repeat(64);
    let worker = "b".repeat(64);
    let target = "/api/v1/ci/matrix?repo=OnixResearch/kiln&limit=50";
    assert_eq!(route(&service, target, None).status, 401);
    assert_eq!(route(&service, target, Some(&worker)).status, 403);
    let oversized = route(
        &service,
        "/api/v1/ci/matrix?repo=OnixResearch/kiln&limit=501",
        Some(&operator),
    );
    assert_eq!(oversized.status, 400);
    assert!(body(&oversized).contains("matrix_limit_invalid"));
    let zero = route(
        &service,
        "/api/v1/ci/matrix?repo=OnixResearch/kiln&limit=0",
        Some(&operator),
    );
    assert_eq!(zero.status, 400);
    // No canonical run exists yet: 404, not an empty green matrix.
    let missing = route(&service, target, Some(&operator));
    assert_eq!(missing.status, 404);
    assert!(body(&missing).contains("matrix_not_found"));
}

fn route_with_headers(
    service: &crate::server::wire::state::ServiceContext,
    target: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
) -> crate::engine::ApiResponse {
    let mut request = get(target, token);
    for (name, value) in extra {
        request
            .headers
            .insert((*name).to_ascii_lowercase(), (*value).to_owned());
    }
    crate::server::dispatch::entry::route(
        request,
        &service.as_context(),
        &service.repository_catalog,
    )
}

// r[verify kiln.ci.logs.indexed]
#[test]
fn step_logs_route_enforces_auth_serves_range_cursor_sse_and_rejects_bad_offsets() {
    use kiln_core::ci_scheduler::step_logs::{
        LogChannel, SecretRedactor, StepLogBook, StepLogBounds, StepLogKey,
    };

    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let service = service(root.path(), None).unwrap_or_else(|error| unreachable!("{error}"));
    let operator = "a".repeat(64);
    let worker = "b".repeat(64);

    let key = StepLogKey {
        attempt_id: kiln_core::types::AttemptId::new("attempt-live-1")
            .unwrap_or_else(|_| unreachable!()),
        step_id: kiln_core::types::Alias::new("compile").unwrap_or_else(|_| unreachable!()),
    };
    let mut book = StepLogBook::new(StepLogBounds::default()).unwrap_or_else(|_| unreachable!());
    book.open_step(
        key.clone(),
        SecretRedactor::new(["live-sekrit"]).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());
    book.append(&key, LogChannel::Header, b"phase=compile\n")
        .unwrap_or_else(|_| unreachable!());
    book.append(
        &key,
        LogChannel::Stdout,
        b"line-one\nBearer secret-bearer live-sekrit\n",
    )
    .unwrap_or_else(|_| unreachable!());
    book.append(&key, LogChannel::Stderr, b"warning: unused\n")
        .unwrap_or_else(|_| unreachable!());
    let _ = book.finish_step(&key).unwrap_or_else(|_| unreachable!());

    let logs_dir = service
        .profile()
        .state_directory
        .join(crate::ci_projection::STEP_LOGS_SUBDIR);
    crate::ci_projection::persist_step_book_to_dir(&logs_dir, &key, &book)
        .unwrap_or_else(|code| unreachable!("{code}"));

    let base = "/api/v1/ci/logs?attempt_id=attempt-live-1&step_id=compile";

    // Auth & role enforcement (mirrors /api/v1/ci/matrix).
    assert_eq!(route(&service, base, None).status, 401);
    let worker_denied = route(&service, base, Some(&worker));
    assert_eq!(worker_denied.status, 403);
    assert_eq!(cache_control(&worker_denied), Some("no-store"));

    // Unknown step returns 404 + no-store.
    let missing = route(
        &service,
        "/api/v1/ci/logs?attempt_id=attempt-missing&step_id=compile&channel=stdout&offset=0",
        Some(&operator),
    );
    assert_eq!(missing.status, 404);
    assert_eq!(cache_control(&missing), Some("no-store"));
    assert!(body(&missing).contains("step_log_unknown_step"));

    // Invalid parameter & out-of-range offset return 400 + no-store.
    let bad_param = route(
        &service,
        &format!("{base}&offset=0&cursor=0&channel=stdout"),
        Some(&operator),
    );
    assert_eq!(bad_param.status, 400);
    assert_eq!(cache_control(&bad_param), Some("no-store"));
    assert!(body(&bad_param).contains("logs_mode_conflict"));

    let oob = route(
        &service,
        &format!("{base}&channel=stdout&offset=4096&limit=64"),
        Some(&operator),
    );
    assert_eq!(oob.status, 400);
    assert_eq!(cache_control(&oob), Some("no-store"));
    assert!(body(&oob).contains("step_log_offset_out_of_range"));

    // Range read on stdout starting at offset 9 skips "line-one\n" and preserves redaction.
    let range = route(
        &service,
        &format!("{base}&channel=stdout&offset=9&limit=512"),
        Some(&operator),
    );
    assert_eq!(range.status, 200);
    assert_eq!(cache_control(&range), Some("no-store"));
    let range_json: serde_json::Value = serde_json::from_slice(&range.body).unwrap_or_default();
    assert_eq!(
        range_json.get("schema").and_then(serde_json::Value::as_str),
        Some(crate::ci_projection::LOG_RANGE_SCHEMA)
    );
    assert_eq!(
        range_json.get("text").and_then(serde_json::Value::as_str),
        Some("Bearer [REDACTED] [REDACTED]\n")
    );
    assert_eq!(
        range_json
            .get("complete")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );

    // Cursor tail JSON resume: pull chunk 0, then resume from next_cursor=1.
    let tail_first = route(
        &service,
        &format!("{base}&cursor=0&limit=1"),
        Some(&operator),
    );
    assert_eq!(tail_first.status, 200);
    assert_eq!(cache_control(&tail_first), Some("no-store"));
    let tail_first_json: serde_json::Value =
        serde_json::from_slice(&tail_first.body).unwrap_or_default();
    assert_eq!(
        tail_first_json
            .get("next_cursor")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    let tail_rest = route(
        &service,
        &format!("{base}&cursor=1&limit=1024"),
        Some(&operator),
    );
    assert_eq!(tail_rest.status, 200);
    let tail_rest_json: serde_json::Value =
        serde_json::from_slice(&tail_rest.body).unwrap_or_default();
    assert_eq!(
        tail_rest_json
            .get("next_cursor")
            .and_then(serde_json::Value::as_u64),
        Some(3)
    );
    assert_eq!(
        tail_rest_json
            .get("complete")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );

    // SSE frame rendering via Accept: text/event-stream + Last-Event-ID resume.
    let sse = route_with_headers(
        &service,
        base,
        Some(&operator),
        &[("accept", "text/event-stream"), ("last-event-id", "0")],
    );
    assert_eq!(sse.status, 200);
    assert_eq!(sse.content_type, "text/event-stream; charset=utf-8");
    assert_eq!(cache_control(&sse), Some("no-store"));
    let sse_text = body(&sse);
    assert!(!sse_text.contains("id: 0\n"));
    assert!(sse_text.contains("id: 1\nevent: chunk\ndata: "));
    assert!(sse_text.contains("id: 2\nevent: chunk\ndata: "));
    assert!(sse_text.contains("event: complete\ndata: "));
    assert!(!sse_text.contains("secret-bearer"));
    assert!(!sse_text.contains("live-sekrit"));
}
