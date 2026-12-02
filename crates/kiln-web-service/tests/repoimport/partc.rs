use std::os::unix::fs::PermissionsExt as _;

const TOKEN_LENGTH: usize = 64;
const COMMIT_TIMESTAMP_SECS: i64 = 1_700_000_000;

pub struct Service(std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        if let Err(err) = self.0.kill() {
            drop(err);
        }
        if let Err(err) = self.0.wait() {
            drop(err);
        }
    }
}

pub struct TestEnv {
    pub _root: tempfile::TempDir,
    pub addr: std::net::SocketAddr,
    pub state_dir: std::path::PathBuf,
    pub ci_repo: std::path::PathBuf,
    pub source_repo: std::path::PathBuf,
    pub scanned_repo: std::path::PathBuf,
    pub scan_root: std::path::PathBuf,
    pub profile_path: std::path::PathBuf,
    pub access_path: std::path::PathBuf,
    pub sources_path: std::path::PathBuf,
    pub fleet_path: std::path::PathBuf,
    pub op_tok: String,
    pub vw_tok: String,
    pub wk_tok: String,
    pub fleet: super::partb::MockFleet,
}

fn init_git_repo(
    path: &std::path::Path,
    remote_url: Option<&str>,
    is_dirty: bool,
    cairn_changes: &[&str],
) -> super::parta::TestResult<String> {
    let repo = git2::Repository::init(path)?;
    std::fs::write(path.join("README.md"), b"kiln repo fixture\n")?;
    let mut index = repo.index()?;
    index.add_path(std::path::Path::new("README.md"))?;
    index.write()?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let sig_time = git2::Time::new(COMMIT_TIMESTAMP_SECS, 0);
    let sig = git2::Signature::new("test", "test@example.invalid", &sig_time)?;
    let commit_id = repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])?;
    repo.set_head("refs/heads/main")?;
    if let Some(url) = remote_url {
        repo.remote("origin", url)?;
    }
    if is_dirty {
        std::fs::write(path.join("untracked.txt"), b"dirty\n")?;
    }
    for change in cairn_changes {
        std::fs::create_dir_all(path.join(".cairn/changes").join(change))?;
    }
    Ok(commit_id.to_string())
}

fn project_json(dir: &std::path::Path, ci_repo: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "id": "kiln",
        "label": "Kiln",
        "repository_path": ci_repo,
        "reference": "refs/heads/main",
        "source_limits": {
            "max_entries": 32, "max_path_bytes": 1024,
            "max_file_bytes": 4096, "max_total_bytes": 16384
        },
        "workflow": {
            "socket_path": dir.join("lattice.sock"),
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
                "adapter_kind": "local", "operation_identity": "a".repeat(64)
            }],
            "edges": [],
            "controls": {"cancel": true, "pause": false, "resume": false},
            "bounds": {
                "max_nodes": 8, "max_edges": 16, "max_log_references": 32,
                "max_log_read_bytes": 4096, "max_total_log_bytes": 65_536
            }
        }
    })
}

fn bounds_json() -> serde_json::Value {
    serde_json::json!({
        "max_request_bytes": 65_536, "max_response_bytes": 1_048_576,
        "max_header_bytes": 4096, "max_connections": 16,
        "timeout_seconds": 5, "poll_interval_ms": 50,
        "max_projects": 2, "max_runs": 8,
        "max_artifact_bytes": 1024, "max_artifacts": 2,
        "max_run_artifact_bytes": 2048, "max_total_artifact_bytes": 4096,
        "max_log_read_bytes": 4096, "max_requests": 32,
        "max_events_per_run": 8, "max_state_bytes": 1_048_576
    })
}

fn write_tokens(
    dir: &std::path::Path,
) -> super::parta::TestResult<[(std::path::PathBuf, String); 3]> {
    let entries = [
        (dir.join("operator.token"), "a".repeat(TOKEN_LENGTH)),
        (dir.join("viewer.token"), "c".repeat(TOKEN_LENGTH)),
        (dir.join("worker.token"), "b".repeat(TOKEN_LENGTH)),
    ];
    for (path, tok) in &entries {
        std::fs::write(path, tok)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    }
    Ok(entries)
}

fn write_auxiliary_configs(
    dir: &std::path::Path,
    vw_tok_path: &std::path::Path,
    source_repo: &std::path::Path,
    fleet_addr: std::net::SocketAddr,
) -> super::parta::TestResult<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    let access_path = dir.join("access.json");
    std::fs::write(
        &access_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{"id": "reader", "label": "Reader", "token_file": vw_tok_path}]
        }))?,
    )?;
    let sources_path = dir.join("sources.json");
    std::fs::write(
        &sources_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-sources.v1",
            "sources": [{"id": "docs", "label": "Docs", "kind": "git", "path": source_repo}]
        }))?,
    )?;
    let fleet_path = dir.join("fleet.json");
    std::fs::write(
        &fleet_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-fleet.v1",
            "address": fleet_addr.to_string(),
            "timeout_ms": 2000,
            "max_response_bytes": 1_048_576
        }))?,
    )?;
    Ok((access_path, sources_path, fleet_path))
}

fn prepare_repos(
    dir: &std::path::Path,
) -> super::parta::TestResult<(
    std::path::PathBuf,
    String,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
)> {
    let ci_repo = dir.join("ci-kiln");
    let commit_a = init_git_repo(
        &ci_repo,
        Some("https://github.com/OnixResearch/kiln.git"),
        false,
        &["c1", "c2"],
    )?;
    let source_repo = dir.join("docs-source");
    let _commit_docs = init_git_repo(
        &source_repo,
        Some("https://gitea.example.org/onix/docs.git"),
        false,
        &[],
    )?;
    let scan_root = dir.join("scan-root");
    let scanned_repo = scan_root.join("org").join("extra-local");
    std::fs::create_dir_all(&scanned_repo)?;
    let _commit_scan = init_git_repo(&scanned_repo, None, true, &["sc1"])?;
    std::fs::create_dir_all(scanned_repo.join(".jj"))?;
    let clean_local_repo = scan_root.join("clean-local");
    std::fs::create_dir_all(&clean_local_repo)?;
    let _commit_clean = init_git_repo(&clean_local_repo, None, false, &[])?;
    Ok((ci_repo, commit_a, source_repo, scan_root, scanned_repo))
}

impl TestEnv {
    pub fn setup() -> super::parta::TestResult<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("svc");
        std::fs::create_dir_all(&dir)?;
        let (ci_repo, commit_a, source_repo, scan_root, scanned_repo) = prepare_repos(&dir)?;
        let fleet = super::partb::start_mock_fleet(commit_a, "b".repeat(40))?;
        let cert_path = dir.join("cert.pem");
        let key_path = dir.join("key.pem");
        std::fs::write(&cert_path, super::parta::tls_fixture_bytes("cert.pem")?)?;
        std::fs::write(&key_path, super::parta::tls_fixture_bytes("key.pem")?)?;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o400))?;

        let [
            (op_tok_path, op_tok),
            (vw_tok_path, vw_tok),
            (wk_tok_path, wk_tok),
        ] = write_tokens(&dir)?;
        let addr = super::parta::free_addr()?;
        let state_dir = dir.join("state");
        let profile_path = dir.join("profile.json");
        let profile = serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "repo-import-test",
            "listen_address": addr.to_string(),
            "origin": format!("https://localhost:{}", addr.port()),
            "tls": {"certificate_path": cert_path, "private_key_path": key_path, "min_version": "TLS1.3"},
            "operator_token_file": op_tok_path,
            "worker_token_file": wk_tok_path,
            "state_directory": state_dir,
            "projects": [project_json(&dir, &ci_repo)],
            "bounds": bounds_json()
        });
        std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
        let (access_path, sources_path, fleet_path) =
            write_auxiliary_configs(&dir, &vw_tok_path, &source_repo, fleet.addr)?;

        Ok(Self {
            _root: root,
            addr,
            state_dir,
            ci_repo,
            source_repo,
            scanned_repo,
            scan_root,
            profile_path,
            access_path,
            sources_path,
            fleet_path,
            op_tok,
            vw_tok,
            wk_tok,
            fleet,
        })
    }

    pub fn spawn_service(&self) -> super::parta::TestResult<Service> {
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args(["serve", "--profile"])
            .arg(&self.profile_path)
            .arg("--access")
            .arg(&self.access_path)
            .arg("--sources")
            .arg(&self.sources_path)
            .arg("--fleet")
            .arg(&self.fleet_path)
            .arg("--repository-root")
            .arg(&self.scan_root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        super::parta::wait_ready(self.addr)?;
        Ok(Service(child))
    }
}
