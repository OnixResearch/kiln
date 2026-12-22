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
const READY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

pub struct ServedEnv {
    pub _service: super::upstream::Service,
    pub addr: std::net::SocketAddr,
    pub op_tok: String,
    pub wk_tok: String,
    pub vw_tok: String,
}

struct ServiceConfigPaths {
    profile_path: std::path::PathBuf,
    access_path: std::path::PathBuf,
    fleet_path: std::path::PathBuf,
    op_tok: String,
    wk_tok: String,
    vw_tok: String,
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

fn service_profile_json(
    root: &std::path::Path,
    repo_dir: &std::path::Path,
    addr: std::net::SocketAddr,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "p1-served-test",
        "listen_address": addr.to_string(),
        "origin": format!("https://localhost:{}", addr.port()),
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("op.token"),
        "worker_token_file": root.join("wk.token"),
        "state_directory": root.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repo_dir,
            "reference": "refs/heads/main",
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {"maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576},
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
            "max_request_bytes": 16384, "max_response_bytes": 1_048_576, "max_header_bytes": 4096,
            "max_connections": 6, "timeout_seconds": 3, "poll_interval_ms": 50, "max_projects": 2,
            "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1_048_576
        }
    })
}

fn write_service_configs(
    root: &std::path::Path,
    repo_dir: &std::path::Path,
    addr: std::net::SocketAddr,
    fleet_addr: std::net::SocketAddr,
) -> Result<ServiceConfigPaths, Box<dyn std::error::Error>> {
    let cert_path = root.join("cert.pem");
    let key_path = root.join("key.pem");
    std::fs::write(&cert_path, CERT)?;
    std::fs::write(&key_path, KEY)?;
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o400))?;

    let op_tok_path = root.join("op.token");
    let wk_tok_path = root.join("wk.token");
    let vw_tok_path = root.join("vw.token");
    for (path, ch) in [
        (&op_tok_path, b'a'),
        (&wk_tok_path, b'b'),
        (&vw_tok_path, b'c'),
    ] {
        std::fs::write(path, vec![ch; TOKEN_LENGTH])?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    }

    let profile_path = root.join("service.json");
    // Bound max_connections = 6 so 5 concurrent SSE clients leave 1 spare slot;
    // releasing 4 clients MUST free their threads so subsequent requests succeed!
    std::fs::write(
        &profile_path,
        serde_json::to_vec(&service_profile_json(root, repo_dir, addr))?,
    )?;
    let access_path = root.join("access.json");
    std::fs::write(
        &access_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{"id": "reader", "label": "Reader", "token_file": vw_tok_path}]
        }))?,
    )?;
    let fleet_path = root.join("fleet.json");
    std::fs::write(
        &fleet_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-fleet.v1",
            "address": fleet_addr.to_string(),
            "timeout_ms": 2000,
            "max_response_bytes": 1_048_576
        }))?,
    )?;
    Ok(ServiceConfigPaths {
        profile_path,
        access_path,
        fleet_path,
        op_tok: "a".repeat(TOKEN_LENGTH),
        wk_tok: "b".repeat(TOKEN_LENGTH),
        vw_tok: "c".repeat(TOKEN_LENGTH),
    })
}

pub fn launch_served_process(
    root: &std::path::Path,
    db_path: &std::path::Path,
    fleet_addr: std::net::SocketAddr,
) -> Result<ServedEnv, Box<dyn std::error::Error>> {
    let repo_dir = root.join("repository");
    init_repo(&repo_dir)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    let cfg = write_service_configs(root, &repo_dir, addr, fleet_addr)?;

    let notify_path = root.join("notify.sock");
    let receiver = std::os::unix::net::UnixDatagram::bind(&notify_path)?;
    receiver.set_read_timeout(Some(READY_DEADLINE))?;
    let service = super::upstream::Service(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args(["serve", "--profile"])
            .arg(&cfg.profile_path)
            .arg("--access")
            .arg(&cfg.access_path)
            .arg("--fleet")
            .arg(&cfg.fleet_path)
            .arg("--implementation-work")
            .arg(db_path)
            .env("NOTIFY_SOCKET", &notify_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    );
    let mut ready_buf = [0_u8; 32];
    let n = receiver.recv(&mut ready_buf)?;
    assert_eq!(ready_buf.get(..n), Some(b"READY=1".as_slice()));
    Ok(ServedEnv {
        _service: service,
        addr,
        op_tok: cfg.op_tok,
        wk_tok: cfg.wk_tok,
        vw_tok: cfg.vw_tok,
    })
}
