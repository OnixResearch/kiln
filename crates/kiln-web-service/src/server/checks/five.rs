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
    let anonymous = route(&service, "/api/v1/ci/badge/OnixResearch/kiln.svg?branch=main", None);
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
