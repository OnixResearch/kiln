pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Lockstep client fixture bound on received response bytes.
pub const CLIENT_BODY_LIMIT: usize = 64 * 1024;

fn fixture_workflow_json(root: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "socket_path": root.join("lattice.sock"),
        "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
        "transport_limits": {
            "maximum_frame_bytes": 1048576,
            "maximum_log_bytes": 65536,
            "maximum_connections": 4,
            "read_deadline_milliseconds": 1000,
            "write_deadline_milliseconds": 1000
        },
        "adapter_limits": {
            "maximum_request_bytes": 1048576,
            "maximum_response_bytes": 1048576
        },
        "policy_id": "reviewed-policy",
        "provider_profile_id": "reviewed-lattice",
        "platform": "linux-x86_64",
        "nodes": [{
            "id": "job",
            "kind": "test",
            "effect_class": "test",
            "adapter_kind": "local",
            "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        }],
        "edges": [],
        "controls": {"cancel": true, "pause": false, "resume": false},
        "bounds": {
            "max_nodes": 8,
            "max_edges": 16,
            "max_log_references": 32,
            "max_log_read_bytes": 4096,
            "max_total_log_bytes": 65536
        }
    })
}

fn fixture_profile(
    root: &std::path::Path,
    repository_path: &std::path::Path,
) -> TestResult<kiln_web_service::profile::ServiceProfile> {
    let workflow = fixture_workflow_json(root);
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "isolated-tests",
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
        "projects": [{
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
            "workflow": workflow
        }],
        "bounds": {
            "max_request_bytes": 16384,
            "max_response_bytes": 1048576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": 4,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 32,
            "max_events_per_run": 8,
            "max_state_bytes": 1048576
        }
    }))?)
}

pub fn fixture() -> TestResult<(
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    String,
)> {
    let root = tempfile::tempdir()?;
    let repository_path = root.path().join("repository");
    let repository = git2::Repository::init(&repository_path)?;
    std::fs::write(
        repository_path.join("source.txt"),
        b"exact reviewed source\n",
    )?;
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
    let profile = fixture_profile(root.path(), &repository_path)?;
    Ok((root, profile, revision.to_string()))
}

pub fn open(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::mock::Backend>>,
) -> TestResult<kiln_web_service::engine::Engine> {
    let capability = profile
        .projects
        .first()
        .ok_or("fixture first project absent")?
        .execution_capabilities(profile.bounds.max_runs)?;
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    let _previous = ports.insert(
        "fixture".into(),
        crate::mock::new_workflow_port(capability, backend),
    );
    Ok(kiln_web_service::engine::Engine::open_with_ports(
        profile, ports,
    )?)
}

pub fn call(
    engine: &mut kiln_web_service::engine::Engine,
    method: &str,
    path: &str,
    body: &serde_json::Value,
    role: kiln_web_service::engine::Role,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    let encoded = serde_json::to_vec(body)?;
    Ok(engine.api(method, path, &encoded, role)?)
}

pub fn get(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    role: kiln_web_service::engine::Role,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    Ok(engine.api("GET", path, &[], role)?)
}

pub fn value(response: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub fn field<'a>(value: &'a serde_json::Value, name: &str) -> TestResult<&'a serde_json::Value> {
    value
        .get(name)
        .ok_or_else(|| format!("fixture field {name} absent").into())
}

pub fn enroll(engine: &mut kiln_web_service::engine::Engine) -> TestResult {
    let response = call(
        engine,
        "POST",
        "/api/projects",
        &serde_json::json!({"project_id": "fixture", "request_id": "enroll"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    Ok(())
}

pub fn start(
    engine: &mut kiln_web_service::engine::Engine,
    key: &str,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    call(
        engine,
        "POST",
        "/api/runs",
        &serde_json::json!({"project_id": "fixture", "request_id": key}),
        kiln_web_service::engine::Role::Operator,
    )
}
