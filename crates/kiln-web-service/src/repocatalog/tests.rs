use std::os::unix::fs::PermissionsExt as _;

fn test_profile(
    dir: &std::path::Path,
    repo_path: &std::path::Path,
) -> Result<crate::profile::ServiceProfile, Box<dyn std::error::Error>> {
    let op_tok = dir.join("op.token");
    let wk_tok = dir.join("wk.token");
    std::fs::write(&op_tok, "a".repeat(64))?;
    std::fs::write(&wk_tok, "b".repeat(64))?;
    std::fs::set_permissions(&op_tok, std::fs::Permissions::from_mode(0o400))?;
    std::fs::set_permissions(&wk_tok, std::fs::Permissions::from_mode(0o400))?;
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    std::fs::write(&cert, "dummy")?;
    std::fs::write(&key, "dummy")?;
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "repo-unit-test",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {"certificate_path": cert, "private_key_path": key, "min_version": "TLS1.3"},
        "operator_token_file": op_tok,
        "worker_token_file": wk_tok,
        "state_directory": dir.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repo_path,
            "reference": "refs/heads/main",
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": dir.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {"maximum_frame_bytes": 1048576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1048576, "maximum_response_bytes": 1048576},
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
            }
        }],
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1048576, "max_header_bytes": 4096,
            "max_connections": 8, "timeout_seconds": 2, "poll_interval_ms": 10, "max_projects": 2,
            "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1048576
        }
    }))?)
}

fn init_fixture_repo(repo_dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let repo = git2::Repository::init(repo_dir)?;
    std::fs::write(repo_dir.join("README.md"), b"hello")?;
    let mut idx = repo.index()?;
    idx.add_path(std::path::Path::new("README.md"))?;
    let tree_id = idx.write_tree()?;
    let tree = repo.find_tree(tree_id)?;
    let sig = git2::Signature::now("t", "t@example.invalid")?;
    repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])?;
    repo.remote("origin", "https://github.com/OnixResearch/kiln.git")?;
    std::fs::create_dir_all(repo_dir.join(".cairn/changes/my-change"))?;
    Ok(())
}

fn assert_import_and_replay(
    service: &super::CatalogService,
) -> Result<String, Box<dyn std::error::Error>> {
    let import_body = serde_json::json!({
        "provider": "radicle",
        "role": "canonical",
        "url": "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5",
        "label": "Kiln",
        "request_id": "req-import-1"
    })
    .to_string();
    let resp = service.response(
        "POST",
        "/api/repositories/import",
        import_body.as_bytes(),
        crate::engine::Role::Operator,
        None,
    );
    assert_eq!(resp.status, 201);
    let parsed: serde_json::Value = serde_json::from_slice(&resp.body)?;
    assert_eq!(
        parsed.get("action").and_then(serde_json::Value::as_str),
        Some("imported")
    );
    let repo_id = parsed
        .get("repository")
        .and_then(|r| r.get("identity"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    assert_eq!(repo_id.len(), 64);

    let replay = service.response(
        "POST",
        "/api/repositories/import",
        import_body.as_bytes(),
        crate::engine::Role::Operator,
        None,
    );
    assert_eq!(replay.status, 200);
    let replay_val: serde_json::Value = serde_json::from_slice(&replay.body)?;
    assert_eq!(
        replay_val
            .get("already_recorded")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );

    let conflict_body = serde_json::json!({
        "provider": "github",
        "role": "mirror",
        "url": "OnixResearch/kiln",
        "request_id": "req-import-1"
    })
    .to_string();
    let conflict = service.response(
        "POST",
        "/api/repositories/import",
        conflict_body.as_bytes(),
        crate::engine::Role::Operator,
        None,
    );
    assert_eq!(conflict.status, 409);
    Ok(repo_id)
}

fn assert_mirror_and_remove(
    service: &super::CatalogService,
    repo_id: &str,
    repo_dir: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mirror_body = serde_json::json!({
        "provider": "github",
        "role": "mirror",
        "url": "https://github.com/OnixResearch/kiln",
        "request_id": "req-mirror-1"
    })
    .to_string();
    let attach = service.response(
        "POST",
        &format!("/api/repositories/{repo_id}/mirrors"),
        mirror_body.as_bytes(),
        crate::engine::Role::Operator,
        None,
    );
    assert_eq!(attach.status, 200);
    let attach_val: serde_json::Value = serde_json::from_slice(&attach.body)?;
    assert_eq!(
        attach_val
            .get("repository")
            .and_then(|r| r.get("remotes"))
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        attach_val
            .get("repository")
            .and_then(|r| r.get("admission"))
            .and_then(|a| a.get("ci_configured"))
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        attach_val
            .get("repository")
            .and_then(|r| r.get("total_cairns"))
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );

    let remove_body = serde_json::json!({
        "reason": "no longer tracked",
        "request_id": "req-remove-1"
    })
    .to_string();
    let removed = service.response(
        "POST",
        &format!("/api/repositories/{repo_id}/remove"),
        remove_body.as_bytes(),
        crate::engine::Role::Operator,
        None,
    );
    assert_eq!(removed.status, 200);
    assert!(repo_dir.join("README.md").exists());
    Ok(())
}

#[test]
fn import_mirror_replay_and_remove_preserves_disk_checkout()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let repo_dir = dir.path().join("kiln");
    init_fixture_repo(&repo_dir)?;
    let profile = test_profile(dir.path(), &repo_dir)?;
    let service = super::CatalogService::new(&profile, Vec::new(), Vec::new());
    let repo_id = assert_import_and_replay(&service)?;
    assert_mirror_and_remove(&service, &repo_id, &repo_dir)
}
