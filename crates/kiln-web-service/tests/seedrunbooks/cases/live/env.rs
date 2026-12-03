use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;

const READY_TIMEOUT_SECS: u64 = 8;

pub struct ServiceGuard(pub std::process::Child);

impl Drop for ServiceGuard {
    fn drop(&mut self) {
        match self.0.kill() {
            Ok(()) | Err(_) => {}
        }
        match self.0.wait() {
            Ok(_) | Err(_) => {}
        }
    }
}

pub struct ServerHarness {
    pub _dir: tempfile::TempDir,
    pub _guard: ServiceGuard,
    pub origin: String,
    pub op_token: String,
    pub worker_token: String,
    pub viewer_token: String,
    pub proxy_key: String,
    pub client: reqwest::blocking::Client,
}

fn write_mode_600(path: &std::path::Path, content: &str) -> super::super::super::TestResult {
    std::fs::write(path, content)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn spawn_server(
    dir: &std::path::Path,
    profile_path: &std::path::Path,
    access_path: &std::path::Path,
    runbooks_path: &std::path::Path,
) -> super::super::super::TestResult<ServiceGuard> {
    let notify_path = dir.join("notify.sock");
    let receiver = std::os::unix::net::UnixDatagram::bind(&notify_path)?;
    receiver.set_read_timeout(Some(std::time::Duration::from_secs(READY_TIMEOUT_SECS)))?;
    let mut child = ServiceGuard(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args([
                "serve",
                "--profile",
                &profile_path.to_string_lossy(),
                "--access",
                &access_path.to_string_lossy(),
                "--runbooks",
                &runbooks_path.to_string_lossy(),
                "--runbooks-dir",
                &super::super::super::catalog_dir()?.to_string_lossy(),
            ])
            .env("NOTIFY_SOCKET", &notify_path)
            .env("CARGO_TARGET_DIR", dir.join("cargo-target"))
            .env("CARGO_INCREMENTAL", "0")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut notification = [0; 32];
    match receiver.recv(&mut notification) {
        Ok(n) => {
            assert_eq!(notification.get(..n), Some(b"READY=1".as_slice()));
            Ok(child)
        }
        Err(err) => {
            let exit = child.0.try_wait()?;
            let mut stderr = String::new();
            if let Some(mut pipe) = child.0.stderr.take() {
                match pipe.read_to_string(&mut stderr) {
                    Ok(_) | Err(_) => {}
                }
            }
            Err(format!("serve readiness failed: {err}; exit={exit:?}; stderr={stderr}").into())
        }
    }
}

fn write_access_json(
    dir: &std::path::Path,
    viewer_token_path: &std::path::Path,
    proxy_key_path: &std::path::Path,
) -> super::super::super::TestResult<std::path::PathBuf> {
    let access_path = dir.join("access.json");
    std::fs::write(
        &access_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{ "id": "reader", "label": "Seed reader", "token_file": viewer_token_path }],
            "proxy": {
                "listen_address": "127.0.0.1:8099",
                "credential_file": proxy_key_path,
                "tailscaled_socket_path": dir.join("tailscaled.sock"),
                "principals": [{
                    "user_id": "99999",
                    "login_name": "other@example.invalid",
                    "label": "Ungranted operator",
                    "role": "operator"
                }]
            }
        }))?,
    )?;
    Ok(access_path)
}

fn enroll_server_projects(
    client: &reqwest::blocking::Client,
    origin: &str,
    op_token: &str,
) -> super::super::super::TestResult {
    for project_id in ["kiln-security-audit", "kiln-flake-update"] {
        let enroll = client
            .post(format!("{origin}/api/projects"))
            .header("Authorization", format!("Bearer {op_token}"))
            .header("Origin", origin)
            .json(&serde_json::json!({
                "project_id": project_id,
                "request_id": format!("enroll-live-{project_id}")
            }))
            .send()?;
        assert_eq!(enroll.status().as_u16(), 200);
    }
    Ok(())
}

pub fn start_server_harness() -> super::super::super::TestResult<ServerHarness> {
    let reg = super::super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (mut profile, _backend, _revisions) =
        super::super::super::setup::build_service(dir.path(), &reg)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    profile.listen_address = addr;
    let origin = format!("https://localhost:{}", addr.port());
    profile.origin = origin.clone();

    let op_token = "a".repeat(64);
    let worker_token = "b".repeat(64);
    let viewer_token = "c".repeat(64);
    let proxy_key = "d".repeat(64);
    let viewer_token_path = dir.path().join("viewer.token");
    let proxy_key_path = dir.path().join("proxy.key");
    write_mode_600(&viewer_token_path, &viewer_token)?;
    write_mode_600(&proxy_key_path, &proxy_key)?;

    let profile_path = dir.path().join("service.json");
    std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
    let runbooks_path = dir.path().join("runbooks.json");
    std::fs::write(&runbooks_path, serde_json::to_vec(&reg)?)?;
    let access_path = write_access_json(dir.path(), &viewer_token_path, &proxy_key_path)?;

    let guard = spawn_server(dir.path(), &profile_path, &access_path, &runbooks_path)?;
    let ca_cert = reqwest::Certificate::from_pem(super::super::super::CA_PEM)?;
    let client = reqwest::blocking::Client::builder()
        .add_root_certificate(ca_cert)
        .https_only(true)
        .no_proxy()
        .resolve("localhost", addr)
        .build()?;
    enroll_server_projects(&client, &origin, &op_token)?;
    Ok(ServerHarness {
        _dir: dir,
        _guard: guard,
        origin,
        op_token,
        worker_token,
        viewer_token,
        proxy_key,
        client,
    })
}
