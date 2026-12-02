//! Fixture git repository initialization and service profile JSON builders.

pub(super) fn init_repo(path: &std::path::Path) -> Result<git2::Oid, String> {
    let repository =
        git2::Repository::init(path).map_err(crate::engine::verify::proof::debug_text)?;
    let blob = repository
        .blob(b"real source bytes\n")
        .map_err(crate::engine::verify::proof::debug_text)?;
    let mut builder = repository
        .treebuilder(None)
        .map_err(crate::engine::verify::proof::debug_text)?;
    builder
        .insert("source.txt", blob, 0o100644)
        .map_err(crate::engine::verify::proof::debug_text)?;
    builder
        .insert("requirements", blob, 0o100644)
        .map_err(crate::engine::verify::proof::debug_text)?;
    let tree_id = builder
        .write()
        .map_err(crate::engine::verify::proof::debug_text)?;
    let tree = repository
        .find_tree(tree_id)
        .map_err(crate::engine::verify::proof::debug_text)?;
    let signature = git2::Signature::new("test", "test@example.invalid", &git2::Time::new(0, 0))
        .map_err(crate::engine::verify::proof::debug_text)?;
    repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "baseline",
            &tree,
            &[],
        )
        .map_err(crate::engine::verify::proof::debug_text)
}

fn make_workflow_json(root: &std::path::Path, operation: &str) -> serde_json::Value {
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
            "operation_identity": operation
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
    })
}

pub(super) fn make_profile(
    root: &std::path::Path,
    repo_path: &std::path::Path,
) -> Result<crate::profile::ServiceProfile, String> {
    let operation = crate::engine::identity(&(
        "kiln.independent-verification.operation.v1",
        super::content('a')?,
        "job",
    ))?;
    let workflow = make_workflow_json(root, operation.as_str());
    serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "verification-tests",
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
            "repository_path": repo_path,
            "reference": "refs/heads/main",
            "retry_failed": 2,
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
    }))
    .map_err(crate::engine::verify::proof::debug_text)
}
