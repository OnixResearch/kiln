pub(crate) const MAX_TEST_PROJECTS: usize = 16;

pub(crate) struct ProjectSpec<'a> {
    pub(crate) id: &'a str,
    pub(crate) repo_slug: &'a str,
    pub(crate) scope_root: Option<&'a str>,
}

pub(crate) type FixtureTuple = (
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    std::collections::BTreeMap<String, std::path::PathBuf>,
    std::collections::BTreeMap<String, String>,
);

pub(crate) type BackendMap =
    std::collections::BTreeMap<String, std::sync::Arc<parking_lot::Mutex<super::one::Backend>>>;

pub(crate) fn init_git_repo(path: &std::path::Path, msg: &str) -> super::one::TestResult<String> {
    let repo = git2::Repository::init(path).map_err(|err| format!("git init: {err}"))?;
    std::fs::write(path.join("source.txt"), format!("{msg}\n").as_bytes())
        .map_err(|err| format!("write source: {err}"))?;
    let mut index = repo.index().map_err(|err| format!("git index: {err}"))?;
    index
        .add_path(std::path::Path::new("source.txt"))
        .map_err(|err| format!("git add: {err}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|err| format!("git write tree: {err}"))?;
    let tree = repo
        .find_tree(tree_id)
        .map_err(|err| format!("git find tree: {err}"))?;
    let sig = git2::Signature::now("test", "test@example.invalid")
        .map_err(|err| format!("git sig: {err}"))?;
    let oid = repo
        .commit(Some("refs/heads/main"), &sig, &sig, msg, &tree, &[])
        .map_err(|err| format!("git commit: {err}"))?;
    Ok(oid.to_string())
}

pub(crate) fn advance_git_repo(
    path: &std::path::Path,
    msg: &str,
) -> super::one::TestResult<String> {
    let repo = git2::Repository::open(path).map_err(|err| format!("git open: {err}"))?;
    let head = repo
        .find_reference("refs/heads/main")
        .and_then(|r| r.peel_to_commit())
        .map_err(|err| format!("git head: {err}"))?;
    std::fs::write(path.join("source.txt"), format!("{msg}\n").as_bytes())
        .map_err(|err| format!("write source: {err}"))?;
    let mut index = repo.index().map_err(|err| format!("git index: {err}"))?;
    index
        .add_path(std::path::Path::new("source.txt"))
        .map_err(|err| format!("git add: {err}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|err| format!("git write tree: {err}"))?;
    let tree = repo
        .find_tree(tree_id)
        .map_err(|err| format!("git find tree: {err}"))?;
    let sig = git2::Signature::now("test", "test@example.invalid")
        .map_err(|err| format!("git sig: {err}"))?;
    let oid = repo
        .commit(Some("refs/heads/main"), &sig, &sig, msg, &tree, &[&head])
        .map_err(|err| format!("git commit: {err}"))?;
    Ok(oid.to_string())
}

fn project_config_json(
    root: &std::path::Path,
    spec: &ProjectSpec<'_>,
    dir: &std::path::Path,
) -> serde_json::Value {
    let mut obj = serde_json::json!({
        "id": spec.id,
        "label": spec.repo_slug,
        "repository_path": dir,
        "reference": "refs/heads/main",
        "source_limits": {
            "max_entries": 32,
            "max_path_bytes": 1024,
            "max_file_bytes": 4096,
            "max_total_bytes": 16384
        },
        "workflow": {
            "socket_path": root.join(format!("{}.sock", spec.id)),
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
    });
    if let Some(scope_root) = spec.scope_root
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("scope".into(), serde_json::json!({ "root": scope_root }));
    }
    obj
}

pub(crate) fn multi_fixture(specs: &[ProjectSpec<'_>]) -> super::one::TestResult<FixtureTuple> {
    if specs.len() > MAX_TEST_PROJECTS {
        return Err(format!("too many test projects: {}", specs.len()));
    }
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let mut repo_paths = std::collections::BTreeMap::new();
    let mut revisions = std::collections::BTreeMap::new();
    let mut projects_json = Vec::with_capacity(specs.len());

    for spec in specs.iter().take(MAX_TEST_PROJECTS) {
        let dir = root.path().join(format!("repo-{}", spec.id));
        let rev = init_git_repo(&dir, spec.id)?;
        let obj = project_config_json(root.path(), spec, &dir);
        if repo_paths.len() < MAX_TEST_PROJECTS {
            repo_paths.insert(spec.id.to_owned(), dir);
        }
        if revisions.len() < MAX_TEST_PROJECTS {
            revisions.insert(spec.id.to_owned(), rev);
        }
        if projects_json.len() < MAX_TEST_PROJECTS {
            projects_json.push(obj);
        }
    }

    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "fanout-tests",
            "listen_address": "127.0.0.1:9443",
            "origin": "https://localhost:9443",
            "tls": {
                "certificate_path": root.path().join("cert.pem"),
                "private_key_path": root.path().join("key.pem"),
                "min_version": "TLS1.3"
            },
            "operator_token_file": root.path().join("operator.token"),
            "worker_token_file": root.path().join("worker.token"),
            "state_directory": root.path().join("state"),
            "projects": projects_json,
            "bounds": {
                "max_request_bytes": 16384,
                "max_response_bytes": 1_048_576,
                "max_header_bytes": 4096,
                "max_connections": 4,
                "timeout_seconds": 2,
                "poll_interval_ms": 10,
                "max_projects": 16,
                "max_runs": 64,
                "max_artifact_bytes": 1024,
                "max_artifacts": 2,
                "max_run_artifact_bytes": 2048,
                "max_total_artifact_bytes": 4096,
                "max_log_read_bytes": 4096,
                "max_requests": 128,
                "max_events_per_run": 8,
                "max_state_bytes": 1_048_576
            }
        }))
        .map_err(|err| format!("parse profile: {err}"))?;

    Ok((root, profile, repo_paths, revisions))
}

pub(crate) fn open_engine_with_backends(
    profile: kiln_web_service::profile::ServiceProfile,
) -> super::one::TestResult<(kiln_web_service::engine::Engine, BackendMap)> {
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    let mut backends = std::collections::BTreeMap::new();
    for project in profile.projects.iter().take(MAX_TEST_PROJECTS) {
        let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::one::Backend::new()));
        let cap = project
            .execution_capabilities(profile.bounds.max_runs)
            .map_err(|err| format!("capabilities: {err}"))?;
        if ports.len() < MAX_TEST_PROJECTS {
            ports.insert(
                project.id.clone(),
                Box::new(super::one::Port {
                    profile: cap,
                    backend: std::sync::Arc::clone(&backend),
                }),
            );
        }
        if backends.len() < MAX_TEST_PROJECTS {
            backends.insert(project.id.clone(), backend);
        }
    }
    let engine = kiln_web_service::engine::Engine::open_with_ports(profile, ports)
        .map_err(|err| format!("open engine: {err}"))?;
    Ok((engine, backends))
}
