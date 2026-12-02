use std::os::unix::fs::PermissionsExt as _;

const READY_TIMEOUT_SECS: u64 = 8;

pub struct LiveFixture {
    pub _root: tempfile::TempDir,
    pub _service: super::tls::Service,
    pub addr: std::net::SocketAddr,
    pub origin: String,
    pub op_token: String,
    pub queue_path: std::path::PathBuf,
    pub routing_path: std::path::PathBuf,
}

fn init_repo(repository_path: &std::path::Path) -> super::TestResult {
    let repository = git2::Repository::init(repository_path)?;
    std::fs::write(repository_path.join("source.txt"), b"runbook source\n")?;
    let mut index = repository.index()?;
    index.add_path(std::path::Path::new("source.txt"))?;
    let tree_id = index.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let signature = git2::Signature::now("test", "test@example.invalid")?;
    repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "fixture",
        &tree,
        &[],
    )?;
    Ok(())
}

fn write_secret_file(path: &std::path::Path, bytes: &[u8]) -> super::TestResult {
    std::fs::write(path, bytes)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    Ok(())
}

fn build_profile(
    root: &std::path::Path,
    repository_path: &std::path::Path,
    addr: std::net::SocketAddr,
    origin: &str,
) -> super::TestResult<kiln_web_service::profile::ServiceProfile> {
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "github-routing-tests",
            "listen_address": addr,
            "origin": origin,
            "tls": {
                "certificate_path": root.join("cert.pem"),
                "private_key_path": root.join("key.pem"),
                "min_version": "TLS1.3"
            },
            "operator_token_file": root.join("operator.token"),
            "worker_token_file": root.join("worker.token"),
            "state_directory": root.join("state"),
            "projects": [project_json(root, repository_path)],
            "bounds": bounds_json()
        }))?;
    Ok(profile)
}

fn project_json(root: &std::path::Path, repository_path: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "id": "kiln",
        "label": "Kiln",
        "repository_path": repository_path,
        "reference": "refs/heads/main",
        "source_limits": {
            "max_entries": 32,
            "max_path_bytes": 1024,
            "max_file_bytes": 4096,
            "max_total_bytes": 16384
        },
        "workflow": {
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
    })
}

fn bounds_json() -> serde_json::Value {
    serde_json::json!({
        "max_request_bytes": 16384,
        "max_response_bytes": 1_048_576,
        "max_header_bytes": 4096,
        "max_connections": 8,
        "timeout_seconds": 2,
        "poll_interval_ms": 10,
        "max_projects": 2,
        "max_runs": 16,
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

fn spawn_service(
    root: &std::path::Path,
    profile_path: &std::path::Path,
    runbooks_path: &std::path::Path,
) -> super::TestResult<super::tls::Service> {
    let notify_path = root.join("notify.sock");
    let receiver = std::os::unix::net::UnixDatagram::bind(&notify_path)?;
    receiver.set_read_timeout(Some(std::time::Duration::from_secs(READY_TIMEOUT_SECS)))?;
    let mut child = super::tls::Service(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args(["serve", "--profile"])
            .arg(profile_path)
            .arg("--runbooks")
            .arg(runbooks_path)
            .env("NOTIFY_SOCKET", &notify_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    );
    let mut notification = [0; 32];
    match receiver.recv(&mut notification) {
        Ok(n) => {
            assert_eq!(notification.get(..n), Some(b"READY=1".as_slice()));
            Ok(child)
        }
        Err(error) => {
            let exit = child.0.try_wait()?;
            Err(format!("serve readiness failed: {error}; exit={exit:?}").into())
        }
    }
}

pub fn start_live_fixture() -> super::TestResult<LiveFixture> {
    let root = tempfile::tempdir()?;
    let repository_path = root.path().join("repository");
    init_repo(&repository_path)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    let origin = format!("https://localhost:{}", addr.port());
    std::fs::write(root.path().join("cert.pem"), super::tls::CERT)?;
    write_secret_file(&root.path().join("key.pem"), super::tls::KEY)?;
    let op_token = "a".repeat(super::TOKEN_LENGTH);
    let wk_token = "b".repeat(super::TOKEN_LENGTH);
    write_secret_file(&root.path().join("operator.token"), op_token.as_bytes())?;
    write_secret_file(&root.path().join("worker.token"), wk_token.as_bytes())?;
    let profile = build_profile(root.path(), &repository_path, addr, &origin)?;
    let profile_path = root.path().join("service.json");
    std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
    let runbooks_path = root.path().join("runbooks.json");
    std::fs::write(
        &runbooks_path,
        serde_json::to_vec(&super::registry::build_registry())?,
    )?;
    let service = spawn_service(root.path(), &profile_path, &runbooks_path)?;
    let (status, _) = super::tls::http_post(
        addr,
        "/api/projects",
        &op_token,
        &serde_json::json!({"project_id": "kiln", "request_id": "enroll-1"}),
    )?;
    assert_eq!(status, 200);
    let queue_path = root.path().join("delivery-queue.sqlite");
    let routing_path = root.path().join("routing-store.sqlite");
    Ok(LiveFixture {
        _root: root,
        _service: service,
        addr,
        origin,
        op_token,
        queue_path,
        routing_path,
    })
}
