use std::os::unix::fs::PermissionsExt;

const CERT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/cert.pem"
));
const KEY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/key.pem"
));
const TOKEN_LENGTH: usize = 64;

pub struct LaunchedService {
    pub _service: super::client::Service,
    pub addr: std::net::SocketAddr,
    pub op_tok: String,
    pub vw_tok: String,
    pub wk_tok: String,
}

fn init_repo(repo_dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let repo = git2::Repository::init(repo_dir)?;
    std::fs::write(repo_dir.join("lib.rs"), b"pub fn ok() {}\n")?;
    let mut index = repo.index()?;
    index.add_path(std::path::Path::new("lib.rs"))?;
    let tree_id = index.write_tree()?;
    let tree = repo.find_tree(tree_id)?;
    let sig = git2::Signature::now("test", "test@example.invalid")?;
    let _commit = repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])?;
    Ok(())
}

struct ProfileInputs<'a> {
    dir: &'a std::path::Path,
    repo_dir: &'a std::path::Path,
    name: &'a str,
    addr: std::net::SocketAddr,
    is_restricted: bool,
}

fn build_profile_json(inputs: &ProfileInputs<'_>) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": format!("p2-test-{}", inputs.name),
        "listen_address": inputs.addr.to_string(),
        "origin": format!("https://localhost:{}", inputs.addr.port()),
        "tls": {
            "certificate_path": inputs.dir.join("cert.pem"),
            "private_key_path": inputs.dir.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": inputs.dir.join("operator.token"),
        "worker_token_file": inputs.dir.join("worker.token"),
        "restricted_projection": inputs.is_restricted,
        "state_directory": inputs.dir.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": inputs.repo_dir,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32, "max_path_bytes": 1024,
                "max_file_bytes": 4096, "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": inputs.dir.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65536,
                    "maximum_connections": 4, "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576
                },
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job", "kind": "test", "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {
                    "max_nodes": 8, "max_edges": 16, "max_log_references": 32,
                    "max_log_read_bytes": 4096, "max_total_log_bytes": 65536
                }
            }
        }],
        "bounds": {
            "max_request_bytes": 65536, "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096, "max_connections": 8, "timeout_seconds": 5,
            "poll_interval_ms": 50, "max_projects": 2, "max_runs": 8,
            "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096,
            "max_requests": 32, "max_events_per_run": 8, "max_state_bytes": 1_048_576
        }
    })
}

fn write_creds(
    dir: &std::path::Path,
) -> Result<(String, String, String), Box<dyn std::error::Error>> {
    std::fs::write(dir.join("cert.pem"), CERT)?;
    let key_path = dir.join("key.pem");
    std::fs::write(&key_path, KEY)?;
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o400))?;
    let op_tok = "a".repeat(TOKEN_LENGTH);
    let vw_tok = "c".repeat(TOKEN_LENGTH);
    let wk_tok = "b".repeat(TOKEN_LENGTH);
    for (file, tok) in [
        ("operator.token", &op_tok),
        ("viewer.token", &vw_tok),
        ("worker.token", &wk_tok),
    ] {
        let path = dir.join(file);
        std::fs::write(&path, tok)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400))?;
    }
    Ok((op_tok, vw_tok, wk_tok))
}

pub fn launch_service(
    root: &std::path::Path,
    name: &str,
    db_path: Option<&std::path::Path>,
    is_restricted: bool,
) -> Result<LaunchedService, Box<dyn std::error::Error>> {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    let repo_dir = dir.join("repository");
    init_repo(&repo_dir)?;
    let (op_tok, vw_tok, wk_tok) = write_creds(&dir)?;

    let addr = super::client::free_addr()?;
    let profile_path = dir.join("profile.json");
    let profile = build_profile_json(&ProfileInputs {
        dir: &dir,
        repo_dir: &repo_dir,
        name,
        addr,
        is_restricted,
    });
    std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
    let access_path = dir.join("access.json");
    std::fs::write(
        &access_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{"id": "reader", "label": "Reader", "token_file": dir.join("viewer.token")}]
        }))?,
    )?;

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"));
    let _cmd = cmd
        .args(["serve", "--profile"])
        .arg(&profile_path)
        .arg("--access")
        .arg(&access_path);
    if let Some(db) = db_path {
        let _cmd = cmd.arg("--implementation-work").arg(db);
    }
    let child = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    super::client::wait_ready(addr)?;
    Ok(LaunchedService {
        _service: super::client::Service(child),
        addr,
        op_tok,
        vw_tok,
        wk_tok,
    })
}
