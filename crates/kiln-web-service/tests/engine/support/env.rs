fn workflow_json(root: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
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

fn bounds_json() -> serde_json::Value {
    serde_json::json!({
        "max_request_bytes": 16384,
        "max_response_bytes": 1_048_576,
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
        "max_state_bytes": 1_048_576
    })
}

fn profile_json(root: &std::path::Path, repository_path: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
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
            "workflow": workflow_json(root)
        }],
        "bounds": bounds_json()
    })
}

pub fn fixture() -> crate::support::TestResult<(
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    String,
)> {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let repository_path = root.path().join("repository");
    let repository = git2::Repository::init(&repository_path).map_err(crate::support::err)?;
    std::fs::write(
        repository_path.join("source.txt"),
        b"exact reviewed source\n",
    )
    .map_err(crate::support::err)?;
    let mut index = repository.index().map_err(crate::support::err)?;
    index
        .add_path(std::path::Path::new("source.txt"))
        .map_err(crate::support::err)?;
    let tree_id = index.write_tree().map_err(crate::support::err)?;
    let tree = repository.find_tree(tree_id).map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let revision = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "fixture",
            &tree,
            &[],
        )
        .map_err(crate::support::err)?;
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(profile_json(root.path(), &repository_path))
            .map_err(crate::support::err)?;
    Ok((root, profile, revision.to_string()))
}

pub fn try_open(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> Result<kiln_web_service::engine::Engine, String> {
    let capability = profile
        .projects
        .first()
        .ok_or_else(|| "fixture first element missing".to_owned())?
        .execution_capabilities(profile.bounds.max_runs)
        .map_err(crate::support::err)?;
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    ports.insert(
        "fixture".into(),
        Box::new(crate::support::stub::Port {
            profile: capability,
            backend,
        }),
    );
    kiln_web_service::engine::Engine::open_with_ports(profile, ports)
}

pub fn open(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<kiln_web_service::engine::Engine> {
    try_open(profile, backend)
}

pub fn finish_notifications(
    engine: &mut kiln_web_service::engine::Engine,
    notifications: Vec<kiln_web_service::engine::NotificationWork>,
) -> crate::support::TestResult {
    for notification in notifications {
        let delivered = notification.deliver().map_err(crate::support::err)?;
        engine
            .record_notification(delivered)
            .map_err(crate::support::err)?;
    }
    Ok(())
}

pub fn poll(engine: &mut kiln_web_service::engine::Engine) -> crate::support::TestResult {
    let notifications = engine.poll().map_err(crate::support::err)?;
    finish_notifications(engine, notifications)
}
