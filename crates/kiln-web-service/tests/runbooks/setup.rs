fn profile_json(root: &std::path::Path, repository_path: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "runbook-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("state"),
        "projects": [project_json(root, repository_path)],
        "bounds": bounds_json()
    })
}

fn project_json(root: &std::path::Path, repository_path: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "id": "fixture",
        "label": "Fixture",
        "repository_path": repository_path,
        "reference": "refs/heads/main",
        "source_limits": {
            "max_entries": 32,
            "max_path_bytes": 1024,
            "max_file_bytes": 4096,
            "max_total_bytes": 16384
        },
        "workflow": {
            "socket_path": root.join("lattice.sock"),
            "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
            "transport_limits": {
                "maximum_frame_bytes": 1_048_576,
                "maximum_log_bytes": 65536,
                "maximum_connections": 4,
                "read_deadline_milliseconds": 1000,
                "write_deadline_milliseconds": 1000
            },
            "adapter_limits": {
                "maximum_request_bytes": 1_048_576,
                "maximum_response_bytes": 1_048_576
            },
            "policy_id": "reviewed-policy",
            "provider_profile_id": "reviewed-lattice",
            "platform": "linux-x86_64",
            "nodes": [{
                "id": "job",
                "kind": "test",
                "effect_class": "test",
                "adapter_kind": "local",
                "operation_identity": "a".repeat(64)
            }],
            "edges": [],
            "controls": { "cancel": true, "pause": false, "resume": false },
            "bounds": {
                "max_nodes": 8,
                "max_edges": 16,
                "max_log_references": 32,
                "max_log_read_bytes": 4096,
                "max_total_log_bytes": 65536
            }
        }
    })
}

fn bounds_json() -> serde_json::Value {
    serde_json::json!({
        "max_request_bytes": 16384,
        "max_response_bytes": 1_048_576,
        "max_header_bytes": 4096,
        "max_connections": 4,
        "timeout_seconds": 2,
        "poll_interval_ms": 10,
        "max_projects": 2,
        "max_runs": 16,
        "max_artifact_bytes": 1024,
        "max_artifacts": 2,
        "max_run_artifact_bytes": 2048,
        "max_total_artifact_bytes": 4096,
        "max_log_read_bytes": 4096,
        "max_requests": 32,
        "max_events_per_run": 8,
        "max_state_bytes": 1_048_576
    })
}

pub fn fixture() -> super::TestResult<(
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    String,
)> {
    let root = tempfile::tempdir()?;
    let repository_path = root.path().join("repository");
    let repository = git2::Repository::init(&repository_path)?;
    std::fs::write(repository_path.join("source.txt"), b"runbook source\n")?;
    let mut index = repository.index()?;
    index.add_path(std::path::Path::new("source.txt"))?;
    let tree_id = index.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let signature = git2::Signature::now("test", "test@example.invalid")?;
    let revision = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "fixture",
        &tree,
        &[],
    )?;
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(profile_json(root.path(), &repository_path))?;
    Ok((root, profile, revision.to_string()))
}

pub fn commit_branch_update(repository_path: &std::path::Path) -> super::TestResult<String> {
    let repository = git2::Repository::open(repository_path)?;
    std::fs::write(
        repository_path.join("source.txt"),
        b"updated runbook source\n",
    )?;
    let mut index = repository.index()?;
    index.add_path(std::path::Path::new("source.txt"))?;
    let tree_id = index.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let parent = repository
        .find_reference("refs/heads/main")
        .and_then(|r| r.peel_to_commit())?;
    let signature = git2::Signature::now("test", "test@example.invalid")?;
    let oid = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "second commit",
        &tree,
        &[&parent],
    )?;
    Ok(oid.to_string())
}

pub fn open(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<super::port::Backend>>,
) -> super::TestResult<kiln_web_service::engine::Engine> {
    let capability = profile
        .projects
        .first()
        .ok_or("project missing")?
        .execution_capabilities(profile.bounds.max_runs)
        .map_err(|error| format!("capability: {error}"))?;
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    ports.insert(
        "fixture".into(),
        Box::new(super::port::StubWorkflow {
            profile: capability,
            backend,
        }),
    );
    kiln_web_service::engine::Engine::open_with_ports(profile, ports)
        .map_err(|error| format!("open: {error}").into())
}

pub fn enroll_fixture(
    engine: &mut kiln_web_service::engine::Engine,
    request_id: &str,
    actor: &kiln_web_service::access::Principal,
) -> super::TestResult {
    let resp = super::call_as(
        engine,
        "POST",
        "/api/projects",
        serde_json::json!({"project_id": "fixture", "request_id": request_id}),
        actor,
    )?;
    assert_eq!(resp.status, 200);
    Ok(())
}
