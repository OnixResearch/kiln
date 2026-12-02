use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const TOKEN_LEN: usize = 64;
pub const IO_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

pub type TestResult<T = ()> = Result<T, String>;

pub fn err(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

pub fn run_async<F>(future: F) -> TestResult
where
    F: std::future::Future<Output = TestResult>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .map_err(err)?;
    runtime.block_on(future)
}

pub fn default_limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
    kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
        max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
        max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
        max_connections: kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS,
        header_read_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
        ),
        idle_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
        ),
        request_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
        ),
        graceful_shutdown_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS,
        ),
    }
}

pub fn tight_limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
    let mut limits = default_limits();
    limits.header_read_timeout = std::time::Duration::from_millis(150);
    limits.max_body_bytes = 64;
    limits
}

fn empty_options() -> kiln_web_service::server::Options {
    kiln_web_service::server::Options {
        access: None,
        automation: None,
        cobs: None,
        sources: None,
        reviews: None,
        cache: None,
        workers: None,
        work: None,
        code_review: None,
        inventory: None,
        implementation_work: None,
        artifact_previews: None,
        preview_observations: None,
        campaign_controls: None,
        runbooks: None,
        runbooks_dir: None,
        lattice_authoring: None,
        lattice_drafts: None,
        cairn_authoring: None,
        dispatch_recovery: None,
        native_runtime_evidence: None,
        execution_artifacts: None,
        fleet: None,
        delivery_observations: None,
        repository_roots: Vec::new(),
    }
}

fn init_git_repo(repository_path: &std::path::Path) -> TestResult {
    let repository = git2::Repository::init(repository_path).map_err(err)?;
    std::fs::write(
        repository_path.join("source.txt"),
        b"exact reviewed source\n",
    )
    .map_err(err)?;
    let mut index = repository.index().map_err(err)?;
    index
        .add_path(std::path::Path::new("source.txt"))
        .map_err(err)?;
    let tree_id = index.write_tree().map_err(err)?;
    let tree = repository.find_tree(tree_id).map_err(err)?;
    let signature = git2::Signature::now("test", "test@example.invalid").map_err(err)?;
    let _revision = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "fixture",
            &tree,
            &[],
        )
        .map_err(err)?;
    Ok(())
}

fn write_tokens(
    root: &std::path::Path,
) -> TestResult<(std::path::PathBuf, std::path::PathBuf, String, String)> {
    let operator_token = "a".repeat(TOKEN_LEN);
    let worker_token = "b".repeat(TOKEN_LEN);
    let operator_path = root.join("operator.token");
    let worker_path = root.join("worker.token");
    for (path, token) in [
        (&operator_path, operator_token.as_bytes()),
        (&worker_path, worker_token.as_bytes()),
    ] {
        std::fs::write(path, token).map_err(err)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400)).map_err(err)?;
    }
    Ok((operator_path, worker_path, operator_token, worker_token))
}

fn workflow_json(root: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "socket_path": root.join("lattice.sock"),
        "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
        "transport_limits": {
            "maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65_536,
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
            "max_log_read_bytes": 4096, "max_total_log_bytes": 65_536
        }
    })
}

fn fixture_profile_json(
    root: &std::path::Path,
    repository_path: &std::path::Path,
    operator_path: &std::path::Path,
    worker_path: &std::path::Path,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "async-transport-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": operator_path,
        "worker_token_file": worker_path,
        "state_directory": root.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repository_path,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32, "max_path_bytes": 1024,
                "max_file_bytes": 4096, "max_total_bytes": 16384
            },
            "workflow": workflow_json(root)
        }],
        "bounds": {
            "max_request_bytes": 16_384, "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096, "max_connections": 4,
            "timeout_seconds": 2, "poll_interval_ms": 10,
            "max_projects": 2, "max_runs": 4,
            "max_artifact_bytes": 1024, "max_artifacts": 2,
            "max_run_artifact_bytes": 2048, "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1_048_576
        }
    })
}

pub fn build_service_context() -> TestResult<(
    tempfile::TempDir,
    std::sync::Arc<kiln_web_service::server::ServiceContext>,
    String,
    String,
)> {
    let root = tempfile::tempdir().map_err(err)?;
    let repository_path = root.path().join("repository");
    init_git_repo(&repository_path)?;
    let (operator_path, worker_path, operator_token, worker_token) = write_tokens(root.path())?;
    let profile: kiln_web_service::profile::ServiceProfile = serde_json::from_value(
        fixture_profile_json(root.path(), &repository_path, &operator_path, &worker_path),
    )
    .map_err(err)?;
    let options = empty_options();
    let context =
        kiln_web_service::server::ServiceContext::from_profile(profile, &options).map_err(err)?;
    Ok((
        root,
        std::sync::Arc::new(context),
        operator_token,
        worker_token,
    ))
}

pub async fn send_http(
    addr: std::net::SocketAddr,
    request: &str,
) -> TestResult<(u16, String, String)> {
    let stream_res = tokio::time::timeout(IO_DEADLINE, tokio::net::TcpStream::connect(addr))
        .await
        .map_err(err)?;
    let mut stream = stream_res.map_err(err)?;
    tokio::time::timeout(IO_DEADLINE, stream.write_all(request.as_bytes()))
        .await
        .map_err(|_| String::from("write timeout"))?
        .map_err(err)?;
    let mut raw = Vec::new();
    let _read = tokio::time::timeout(IO_DEADLINE, stream.read_to_end(&mut raw))
        .await
        .map_err(|_| String::from("read timeout"))?
        .map_err(err)?;
    parse_http_response(&raw)
}

pub fn parse_http_response(raw: &[u8]) -> TestResult<(u16, String, String)> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| String::from("missing HTTP header terminator"))?;
    let head = String::from_utf8_lossy(
        raw.get(..split)
            .ok_or_else(|| String::from("missing HTTP head slice"))?,
    )
    .into_owned();
    let body = String::from_utf8_lossy(
        raw.get(split + 4..)
            .ok_or_else(|| String::from("missing HTTP body slice"))?,
    )
    .into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| String::from("missing HTTP status code"))?;
    Ok((status, head, body))
}
