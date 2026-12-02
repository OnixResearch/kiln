pub(super) fn build_review(
    root: &std::path::Path,
    path: &std::path::Path,
    repository_id: &str,
    load: &kiln_web_service::code_review::queue_wait::Load,
    mode: &kiln_web_service::code_review::queue_wait::ModeSpec,
) -> super::Result<kiln_web_service::code_review::Profile> {
    let mut queue = serde_json::json!({
        "schema": "kiln.review-queue.v1",
        "max_entries": load.max_entries,
        "max_candidate_builds": super::MAX_CANDIDATE_BUILDS
    });
    if let (
        kiln_web_service::code_review::queue_wait::Mode::Speculative,
        Some(window),
        Some(object),
    ) = (mode.mode, mode.window, queue.as_object_mut())
    {
        object.insert("mode".into(), serde_json::json!("speculative"));
        object.insert(
            "window".into(),
            serde_json::json!({
                "floor": window.floor,
                "ceiling": window.ceiling,
                "increase": window.increase,
                "decrease": window.decrease
            }),
        );
    }
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.code-review-profile.v1",
        "database": root.join("review.sqlite"),
        "project": super::PROJECT,
        "provider": {
            "repository_id": repository_id,
            "repository_path": path,
            "target_refs": [super::MAIN],
            "capabilities": [
                "inspect",
                "compare",
                "register",
                "submit",
                "build_integration",
                "speculative_integration"
            ]
        },
        "policy": {
            "id": "queue-wait-policy",
            "eligible_reviewers": [super::REVIEWER],
            "submitters": [super::SUBMITTER],
            "minimum_approvals": 1,
            "require_ci": true
        },
        "read_principals": [super::AUTHOR, super::REVIEWER, super::SUBMITTER],
        "write_principals": [super::AUTHOR, super::REVIEWER, super::SUBMITTER],
        "signature_name": "Queue service",
        "signature_email": "queue@example.invalid",
        "queue": queue
    }))?)
}

fn workflow_json(root: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "socket_path": root.join("lattice.sock"),
        "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
        "transport_limits": {
            "maximum_frame_bytes": 1_048_576,
            "maximum_log_bytes": 65_536,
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
            "max_total_log_bytes": 65_536
        }
    })
}

pub(super) fn build_service(
    root: &std::path::Path,
    path: &std::path::Path,
) -> super::Result<kiln_web_service::profile::ServiceProfile> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "queue-wait",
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
            "id": super::PROJECT,
            "label": "Fixture",
            "repository_path": path,
            "reference": super::MAIN,
            "source_limits": {
                "max_entries": 32,
                "max_path_bytes": 1024,
                "max_file_bytes": 4096,
                "max_total_bytes": 16384
            },
            "workflow": workflow_json(root)
        }],
        "bounds": {
            "max_request_bytes": 16_384,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": 128,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 512,
            "max_events_per_run": 32,
            "max_state_bytes": 8_388_608
        }
    }))?)
}
