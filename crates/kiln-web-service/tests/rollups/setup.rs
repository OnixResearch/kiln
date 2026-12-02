use std::os::unix::fs::PermissionsExt as _;

const COMMIT_TIMESTAMP_SECS: i64 = 1_700_000_000;

pub fn tls_fixture_bytes(name: &str) -> super::kit::TestResult<Vec<u8>> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("workspace root not found")?;
    let path = workspace_root
        .join("fixtures")
        .join("http-observation")
        .join("tls")
        .join(name);
    Ok(std::fs::read(path)?)
}

fn init_git_repo(dir: &std::path::Path) -> super::kit::TestResult<String> {
    let repo = git2::Repository::init(dir)?;
    std::fs::write(dir.join("README.md"), b"rollup fixture\n")?;
    let mut idx = repo.index()?;
    idx.add_path(std::path::Path::new("README.md"))?;
    idx.write()?;
    let tree = repo.find_tree(idx.write_tree()?)?;
    let sig_time = git2::Time::new(COMMIT_TIMESTAMP_SECS, 0);
    let sig = git2::Signature::new("Fixture", "fixture@example.invalid", &sig_time)?;
    let oid = repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])?;
    repo.set_head("refs/heads/main")?;
    Ok(oid.to_string())
}

pub fn project_profile(
    root: &std::path::Path,
    id: &str,
    repo_name: &str,
    socket_idx: u32,
) -> super::kit::TestResult<(kiln_web_service::profile::ProjectProfile, String)> {
    let repo_dir = root.join(format!("repo-{id}"));
    std::fs::create_dir_all(&repo_dir)?;
    let sha = init_git_repo(&repo_dir)?;
    let project: kiln_web_service::profile::ProjectProfile =
        serde_json::from_value(serde_json::json!({
            "id": id, "label": repo_name, "repository_path": repo_dir,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32, "max_path_bytes": 1024,
                "max_file_bytes": 4096, "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": root.join(format!("lattice-{socket_idx}.sock")),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65_536,
                    "maximum_connections": 4, "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576
                },
                "policy_id": "kiln-default", "provider_profile_id": "lattice-local",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job", "kind": "test", "effect_class": "test",
                    "adapter_kind": "local", "operation_identity": "a".repeat(64)
                }],
                "edges": [],
                "controls": { "cancel": true, "pause": false, "resume": false },
                "bounds": {
                    "max_nodes": 8, "max_edges": 16, "max_log_references": 32,
                    "max_log_read_bytes": 4096, "max_total_log_bytes": 65_536
                }
            }
        }))?;
    Ok((project, sha))
}

fn write_service_files(root: &std::path::Path) -> super::kit::TestResult<[std::path::PathBuf; 5]> {
    let cert_path = root.join("cert.pem");
    let key_path = root.join("key.pem");
    std::fs::write(&cert_path, tls_fixture_bytes("cert.pem")?)?;
    std::fs::write(&key_path, tls_fixture_bytes("key.pem")?)?;
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o400))?;
    let state_dir = root.join("state");
    std::fs::create_dir_all(&state_dir)?;
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700))?;
    let op_path = root.join("operator.token");
    let wk_path = root.join("worker.token");
    let vw_path = root.join("viewer.token");
    for (path, ch) in [(&op_path, "a"), (&wk_path, "b"), (&vw_path, "c")] {
        std::fs::write(path, ch.repeat(64))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    }
    std::fs::write(
        root.join("access.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{ "id": "reader", "label": "Fixture reader", "token_file": vw_path }]
        }))?,
    )?;
    Ok([cert_path, key_path, op_path, wk_path, state_dir])
}

pub fn make_service_profile(
    root: &std::path::Path,
    projects: Vec<kiln_web_service::profile::ProjectProfile>,
) -> super::kit::TestResult<kiln_web_service::profile::ServiceProfile> {
    let [cert_path, key_path, op_path, wk_path, state_dir] = write_service_files(root)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1", "service_id": "rollup-fixture",
        "listen_address": addr, "origin": format!("https://localhost:{}", addr.port()),
        "tls": { "certificate_path": cert_path, "private_key_path": key_path, "min_version": "TLS1.3" },
        "operator_token_file": op_path, "worker_token_file": wk_path,
        "state_directory": state_dir, "projects": projects,
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096, "max_connections": 8,
            "timeout_seconds": 2, "poll_interval_ms": 10,
            "max_projects": 16, "max_runs": 64,
            "max_artifact_bytes": 4096, "max_artifacts": 8,
            "max_run_artifact_bytes": 16384, "max_total_artifact_bytes": 65_536,
            "max_log_read_bytes": 4096, "max_requests": 128,
            "max_events_per_run": 8, "max_state_bytes": 1_048_576
        }
    }))?)
}

pub fn make_registry(
    targets: &[(&str, &str)],
    notifications: Vec<kiln_web_service::runbooks::RunbookNotificationProfile>,
) -> kiln_web_service::runbooks::RunbookRegistry {
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![kiln_web_service::runbooks::RunbookDefinition {
            id: "audit-rollup".into(),
            display_name: "Audit Rollup".into(),
            description: "Read-only audit for roll-up tests".into(),
            mode: kiln_web_service::runbooks::RunbookMode::ReadOnly,
            approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
            lattice: kiln_web_service::runbooks::RunbookLattice {
                bundle_id: Some("audit-rollup".into()),
                bundle_identity: "b".repeat(64),
                workflow_name: "audit-rollup".into(),
                workflow_revision: "c".repeat(64),
                nodes: vec![kiln_adapter_github::profile::ConfigNode {
                    id: "job".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "a".repeat(64),
                }],
                edges: Vec::new(),
            },
            params: vec![kiln_web_service::runbooks::ParamDeclaration {
                name: "target_tag".into(),
                param_type: kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 64 },
                required: false,
                default: Some(kiln_web_service::runbooks::ParamValue::Text(
                    "safe/default.txt".into(),
                )),
                bindings: vec![kiln_web_service::runbooks::ParamBinding {
                    node: "job".into(),
                    shell_env: "LATTICE_PARAM_TAG".into(),
                }],
            }],
            allowed_targets: targets
                .iter()
                .map(|(repo, pid)| kiln_web_service::runbooks::RunbookTarget {
                    repository: (*repo).to_owned(),
                    project_id: (*pid).to_owned(),
                    references: vec!["refs/heads/main".into()],
                    allow_commit_sha: false,
                })
                .collect(),
            fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
                enabled: true,
                default_max_concurrency: 4,
                max_concurrency_limit: 8,
                default_budget_cap: 3,
                max_budget_cap: 16,
                max_targets: 16,
                write_scopes: Vec::new(),
            }),
        }],
        grants: Vec::new(),
        notifications,
    }
}

pub fn open_engine(
    profile: kiln_web_service::profile::ServiceProfile,
    backends: super::kit::BackendMap,
) -> super::kit::TestResult<kiln_web_service::engine::Engine> {
    let ports = profile
        .projects
        .iter()
        .map(|project| {
            let cap = project.execution_capabilities(profile.bounds.max_runs)?;
            let port: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                Box::new(super::kit::MultiPort {
                    profile: cap,
                    project_id: project.id.clone(),
                    backends: std::sync::Arc::clone(&backends),
                });
            Ok((project.id.clone(), port))
        })
        .collect::<super::kit::TestResult<std::collections::BTreeMap<_, _>>>()?;
    Ok(kiln_web_service::engine::Engine::open_with_ports(
        profile, ports,
    )?)
}

pub fn operator() -> kiln_web_service::access::Principal {
    kiln_web_service::access::Principal {
        id: "local:operator".into(),
        label: "Operator".into(),
        role: kiln_web_service::engine::Role::Operator,
        agent: None,
    }
}

pub fn post(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
) -> super::kit::TestResult<kiln_web_service::engine::ApiResponse> {
    let bytes = serde_json::to_vec(&body)?;
    Ok(engine.api_as("POST", path, &bytes, &operator())?)
}

pub fn get(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    role: kiln_web_service::engine::Role,
) -> super::kit::TestResult<kiln_web_service::engine::ApiResponse> {
    Ok(engine.api_as(
        "GET",
        path,
        &[],
        &kiln_web_service::access::Principal {
            id: format!("system:{role:?}"),
            label: "Principal".into(),
            role,
            agent: None,
        },
    )?)
}

pub fn json_body(
    resp: &kiln_web_service::engine::ApiResponse,
) -> super::kit::TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&resp.body)?)
}

pub fn ptr_str<'a>(val: &'a serde_json::Value, path: &str) -> super::kit::TestResult<&'a str> {
    val.pointer(path)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("missing string at {path}").into())
}
