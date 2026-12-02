pub const CRATES: [&str; 3] = ["a", "b", "c"];

pub type BackendMap = std::collections::BTreeMap<
    String,
    std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
>;

pub fn commit_files(
    repository: &git2::Repository,
    files: &[(&str, &str)],
    message: &str,
) -> crate::support::TestResult<String> {
    let root = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?;
    for (path, content) in files {
        let full = root.join(path);
        let parent = full.parent().ok_or_else(|| "parent missing".to_owned())?;
        std::fs::create_dir_all(parent).map_err(crate::support::err)?;
        std::fs::write(full, content).map_err(crate::support::err)?;
    }
    let mut index = repository.index().map_err(crate::support::err)?;
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .map_err(crate::support::err)?;
    index.update_all(["*"], None).map_err(crate::support::err)?;
    index.write().map_err(crate::support::err)?;
    let tree_id = index.write_tree().map_err(crate::support::err)?;
    let tree = repository.find_tree(tree_id).map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let parent = match repository.find_reference("refs/heads/main") {
        Ok(reference) => Some(reference.peel_to_commit().map_err(crate::support::err)?),
        Err(_) => None,
    };
    let parents: Vec<_> = parent.iter().collect();
    let commit_id = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(crate::support::err)?;
    Ok(commit_id.to_string())
}

/// Workspace with crates a, b (path dependency on a) and unrelated c.
pub fn workspace_repository(
    root: &std::path::Path,
) -> crate::support::TestResult<(git2::Repository, String)> {
    let path = root.join("monorepo");
    let repository = git2::Repository::init(&path).map_err(crate::support::err)?;
    let package = |name: &str, dependencies: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{dependencies}"
        )
    };
    let b = package("b", "\n[dependencies]\na = { path = \"../a\" }\n");
    let revision = commit_files(
        &repository,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n",
            ),
            ("crates/a/Cargo.toml", &package("a", "")),
            ("crates/a/src/lib.rs", "pub fn a() {}\n"),
            ("crates/b/Cargo.toml", &b),
            ("crates/b/src/lib.rs", "pub fn b() { a::a() }\n"),
            ("crates/c/Cargo.toml", &package("c", "")),
            ("crates/c/src/lib.rs", "pub fn c() {}\n"),
        ],
        "workspace",
    )?;
    Ok((repository, revision))
}

pub fn project(
    root: &std::path::Path,
    repository: &std::path::Path,
    id: &str,
    scope: serde_json::Value,
) -> crate::support::TestResult<serde_json::Value> {
    let mut item = serde_json::json!({
        "id": id,
        "label": format!("Project {id}"),
        "repository_path": repository,
        "reference": "refs/heads/main",
        "source_limits": {"max_entries": 64, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 65536},
        "workflow": {
            "socket_path": root.join(format!("{id}.sock")),
            "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
            "transport_limits": {"maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
            "adapter_limits": {"maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576},
            "policy_id": "reviewed-policy",
            "provider_profile_id": "reviewed-lattice",
            "platform": "linux-x86_64",
            "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "a".repeat(64)}],
            "edges": [],
            "controls": {"cancel": true, "pause": false, "resume": false},
            "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
        }
    });
    if !scope.is_null() {
        crate::support::client::set(&mut item, "scope", scope)?;
    }
    Ok(item)
}

pub fn service_value(
    root: &std::path::Path,
    projects: Vec<serde_json::Value>,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "monorepo-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {"certificate_path": root.join("cert.pem"), "private_key_path": root.join("key.pem"), "min_version": "TLS1.3"},
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("state"),
        "projects": projects,
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1_048_576, "max_header_bytes": 4096,
            "max_connections": 4, "timeout_seconds": 2, "poll_interval_ms": 10,
            "max_projects": 8, "max_runs": 32, "max_artifact_bytes": 1024, "max_artifacts": 2,
            "max_run_artifact_bytes": 2048, "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096, "max_requests": 64, "max_events_per_run": 8,
            "max_state_bytes": 4_194_304
        }
    })
}

pub fn crate_scope(name: &str) -> serde_json::Value {
    serde_json::json!({"root": format!("crates/{name}"), "graphs": ["cargo"]})
}

/// Three Cargo-scoped crate projects plus one unscoped project on one repository.
pub fn monorepo_profile(
    root: &std::path::Path,
    repository: &std::path::Path,
) -> crate::support::TestResult<kiln_web_service::profile::ServiceProfile> {
    let scoped = CRATES
        .iter()
        .map(|name| project(root, repository, name, crate_scope(name)));
    let whole = std::iter::once(project(root, repository, "whole", serde_json::Value::Null));
    let projects = scoped
        .chain(whole)
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    serde_json::from_value(service_value(root, projects)).map_err(crate::support::err)
}

pub fn open_projects(
    profile: kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<(kiln_web_service::engine::Engine, BackendMap)> {
    let entries = profile
        .projects
        .iter()
        .map(|item| {
            let backend =
                std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
                    is_terminal: true,
                    ..crate::support::stub::Backend::new()
                }));
            let capability = item
                .execution_capabilities(profile.bounds.max_runs)
                .map_err(crate::support::err)?;
            let port: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                Box::new(crate::support::stub::Port {
                    profile: capability,
                    backend: backend.clone(),
                });
            Ok((item.id.clone(), backend, port))
        })
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    let backends: BackendMap = entries
        .iter()
        .map(|(id, backend, _)| (id.clone(), backend.clone()))
        .collect();
    let ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>> =
        entries
            .into_iter()
            .map(|(id, _, port)| (id, port))
            .collect();
    let engine = kiln_web_service::engine::Engine::open_with_ports(profile, ports)?;
    Ok((engine, backends))
}
