use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use kiln_core::ci_scheduler::StepEffectKind;
use kiln_core::failure_triage::FailureClass;
use kiln_core::mneme_recall::{MnemeRepairMemoryEntry, RecallMatchKind, build_recall_query};
use kiln_core::monorepo::{BuildGraph, Package};

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct ConcurrentMockServer {
    origin: String,
    stop: Arc<AtomicBool>,
    recorded: Arc<Mutex<Vec<(String, Vec<u8>)>>>,
    thread: std::thread::JoinHandle<Result<(), String>>,
}

impl ConcurrentMockServer {
    fn start(binding: crate::jobrunner::rpc::http::RunBinding) -> TestResult<Self> {
        match rustls::crypto::ring::default_provider().install_default() {
            Ok(()) | Err(_) => {}
        }
        let certificates = rustls_pemfile::certs(&mut std::io::Cursor::new(include_bytes!(
            concat!(
                env!("KILN_WORKSPACE_ROOT"),
                "/fixtures/http-observation/tls/cert.pem"
            )
        )))
        .collect::<Result<Vec<_>, _>>()?;
        let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(include_bytes!(concat!(
            env!("KILN_WORKSPACE_ROOT"),
            "/fixtures/http-observation/tls/key.pem"
        ))))?
        .ok_or("TLS key missing")?;
        let config = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(certificates, key)?,
        );

        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("https://localhost:{}", listener.local_addr()?.port());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = recorded.clone();
        let binding_json = serde_json::to_value(binding)?;

        let thread = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let cfg = config.clone();
                        let rec = recorded_clone.clone();
                        let bind_val = binding_json.clone();
                        workers.push(std::thread::spawn(move || {
                            handle_mock_connection(socket, &cfg, &rec, &bind_val)
                        }));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(err) => return Err(format!("mock accept failed: {err}")),
                }
            }
            for handle in workers {
                if let Err(err) = handle.join().map_err(|_| "mock worker panicked".to_owned())? {
                    return Err(err);
                }
            }
            Ok(())
        });

        Ok(Self {
            origin,
            stop,
            recorded,
            thread,
        })
    }

    fn finish(self) -> TestResult<Vec<(String, Vec<u8>)>> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread
            .join()
            .map_err(|_| "mock server thread panicked")??;
        let entries = self
            .recorded
            .lock()
            .map_err(|_| "mock recorded lock poisoned")?
            .clone();
        Ok(entries)
    }
}

fn handle_mock_connection(
    socket: std::net::TcpStream,
    config: &Arc<rustls::ServerConfig>,
    recorded: &Arc<Mutex<Vec<(String, Vec<u8>)>>>,
    binding_json: &serde_json::Value,
) -> Result<(), String> {
    socket
        .set_nonblocking(false)
        .map_err(|err| format!("blocking mode failed: {err}"))?;
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .map_err(|err| format!("read timeout failed: {err}"))?;
    socket
        .set_write_timeout(Some(std::time::Duration::from_secs(5)))
        .map_err(|err| format!("write timeout failed: {err}"))?;
    let connection =
        rustls::ServerConnection::new(config.clone()).map_err(|err| format!("TLS failed: {err}"))?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let (request_line, request_body) = read_http_request(&mut stream)?;

    if let Ok(mut guard) = recorded.lock() {
        guard.push((request_line.clone(), request_body.clone()));
    }

    let target = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/");
    let reply = if target.starts_with("/api/runs?") || target == "/api/runs" {
        serde_json::json!({ "runs": [binding_json] })
    } else if target.ends_with("/logs") {
        let parsed: serde_json::Value = serde_json::from_slice(&request_body)
            .map_err(|err| format!("log chunk JSON invalid: {err}"))?;
        let cursor = parsed
            .get("cursor")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let b64 = parsed
            .get("body_base64")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let decoded_len = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map(|bytes| bytes.len())
            .unwrap_or(0);
        let next_cursor = cursor.saturating_add(u64::try_from(decoded_len).unwrap_or(0));
        serde_json::json!({ "next_cursor": next_cursor })
    } else if target == "/v1/work/admit" {
        serde_json::json!({ "status": "admitted" })
    } else {
        serde_json::json!({ "ok": true })
    };

    let bytes = serde_json::to_vec(&reply).map_err(|err| format!("encode reply: {err}"))?;
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ignored = stream.write_all(headers.as_bytes());
    let _ignored = stream.write_all(&bytes);
    let _ignored = stream.flush();
    Ok(())
}

fn read_http_request(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
) -> Result<(String, Vec<u8>), String> {
    let mut reader = std::io::BufReader::new(stream);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|err| format!("read request line: {err}"))?;
    let mut line = String::new();
    let mut length = 0usize;
    for _ in 0..64 {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| format!("read header: {err}"))?;
        if read == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value
                .trim()
                .parse::<usize>()
                .map_err(|err| format!("parse content-length: {err}"))?;
        }
    }
    let mut request_body = vec![0u8; length];
    reader
        .read_exact(&mut request_body)
        .map_err(|err| format!("read body: {err}"))?;
    Ok((request_line, request_body))
}

struct TestFixture {
    _root: tempfile::TempDir,
    root_path: PathBuf,
    profile: crate::jobrunner::exec::cfg::WorkerProfile,
    context: crate::jobrunner::exec::cfg::SourceContext,
    binding: crate::jobrunner::rpc::http::RunBinding,
    sync_dir: PathBuf,
}

fn make_step(node_id: &str, script: &str, depends_on: Vec<&str>) -> crate::jobrunner::exec::cfg::Step {
    crate::jobrunner::exec::cfg::Step {
        node_id: node_id.to_owned(),
        program: PathBuf::from("/bin/sh"),
        argv: vec!["-c".to_owned(), script.to_owned()],
        environment: BTreeMap::new(),
        artifacts: Vec::new(),
        reports: Vec::new(),
        cache: None,
        depends_on: depends_on.into_iter().map(str::to_owned).collect(),
        target_id: None,
        effect: None,
        retry_limit: 0,
    }
}

fn init_cargo_workspace_repo(repo_path: &Path) -> TestResult<(String, String)> {
    std::fs::create_dir_all(repo_path.join("crates/a/src"))?;
    std::fs::create_dir_all(repo_path.join("crates/b/src"))?;
    std::fs::write(
        repo_path.join("Cargo.toml"),
        b"[workspace]\nmembers = [\"crates/a\", \"crates/b\"]\n",
    )?;
    std::fs::write(
        repo_path.join("crates/a/Cargo.toml"),
        b"[package]\nname = \"crate-a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    std::fs::write(
        repo_path.join("crates/a/src/lib.rs"),
        b"pub fn a() -> u32 { 1 }\n",
    )?;
    std::fs::write(
        repo_path.join("crates/b/Cargo.toml"),
        b"[package]\nname = \"crate-b\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    std::fs::write(
        repo_path.join("crates/b/src/lib.rs"),
        b"pub fn b() -> u32 { 2 }\n",
    )?;

    let repo = git2::Repository::init(repo_path)?;
    let sig = git2::Signature::new(
        "Jobrunner Test",
        "jobrunner@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let mut index = repo.index()?;
    index.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
    let tree_id = index.write_tree()?;
    let tree = repo.find_tree(tree_id)?;
    let base_oid = repo.commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])?;

    std::fs::write(
        repo_path.join("crates/a/src/lib.rs"),
        b"pub fn a() -> u32 { 42 }\n",
    )?;
    let mut index2 = repo.index()?;
    index2.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
    let tree_id_2 = index2.write_tree()?;
    let tree_2 = repo.find_tree(tree_id_2)?;
    let base_commit = repo.find_commit(base_oid)?;
    let head_oid = repo.commit(
        Some("HEAD"),
        &sig,
        &sig,
        "touch crate-a only",
        &tree_2,
        &[&base_commit],
    )?;
    Ok((base_oid.to_string(), head_oid.to_string()))
}

fn setup_fixture(
    steps: Vec<crate::jobrunner::exec::cfg::Step>,
    build_graph: Option<BuildGraph>,
) -> TestResult<TestFixture> {
    let root = tempfile::tempdir()?;
    let root_path = root.path().to_path_buf();
    let repo_path = root_path.join("repository");
    std::fs::create_dir_all(&repo_path)?;
    let repo = git2::Repository::init(&repo_path)?;
    std::fs::write(repo_path.join("README.md"), b"fixture\n")?;
    let mut index = repo.index()?;
    index.add_path(Path::new("README.md"))?;
    let tree_id = index.write_tree()?;
    let tree = repo.find_tree(tree_id)?;
    let sig = git2::Signature::new(
        "Jobrunner Test",
        "jobrunner@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let commit = repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])?;

    let work_root = root_path.join("work");
    std::fs::create_dir_all(&work_root)?;
    std::fs::set_permissions(&work_root, std::fs::Permissions::from_mode(0o700))?;
    let state_dir = root_path.join("state");
    let sync_dir = root_path.join("sync");
    std::fs::create_dir_all(&sync_dir)?;

    let mut profile: crate::jobrunner::exec::cfg::WorkerProfile =
        serde_json::from_slice(include_bytes!(concat!(
            env!("KILN_WORKSPACE_ROOT"),
            "/fixtures/web-worker/profile.json"
        )))?;
    profile.repository_path = repo_path.clone();
    profile.work_root = work_root;
    profile.state_dir = Some(state_dir);
    profile.token_file = root_path.join("worker.token");
    profile.tls_ca_path = root_path.join("ca.pem");
    profile.build_graph = build_graph;
    profile.steps = steps;
    profile.command_timeout_ms = 5000;
    profile.http_timeout_ms = 3000;
    profile.lookup_timeout_ms = 3000;

    std::fs::write(&profile.token_file, "ab".repeat(32))?;
    std::fs::set_permissions(&profile.token_file, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(
        &profile.tls_ca_path,
        include_bytes!(concat!(
            env!("KILN_WORKSPACE_ROOT"),
            "/fixtures/http-observation/tls/ca-cert.pem"
        )),
    )?;

    let provider = kiln_core::types::ProviderProfileId::new("test-git")
        .map_err(|err| format!("{err:?}"))?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        repo_path,
        commit.to_string(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            provider.clone(),
            profile.snapshot_limits.clone(),
        ),
    )
    .map_err(|err| format!("{err:?}"))?;
    let source = kiln_adapter_git::resolve_and_acquire(&adapter, provider)
        .map_err(|err| format!("{err:?}"))?;
    profile.source_repository = source.repository.native_id.as_str().into();

    let context = crate::jobrunner::exec::cfg::SourceContext {
        provider: "git".to_owned(),
        repository: profile.source_repository.clone(),
        revision: commit.to_string(),
    };

    let execution = kiln_core::types::ExternalRef::new("lattice", "execution", "native-exec-1")
        .map_err(|err| format!("{err:?}"))?;
    let nodes = profile
        .steps
        .iter()
        .map(|s| crate::jobrunner::rpc::http::Node {
            id: s.node_id.clone(),
        })
        .collect();
    let binding = crate::jobrunner::rpc::http::RunBinding {
        id: "cand-jobrunner-1".to_owned(),
        project_id: profile.project_id.clone(),
        repository: serde_json::to_value(&source.repository)?,
        source_revision: source.exact_revision.native_id.as_str().to_owned(),
        canonical_tree: source.canonical_tree.as_str().to_owned(),
        attempt_id: "attempt-1".to_owned(),
        execution: serde_json::to_value(execution)?,
        outcome: "Pending".to_owned(),
        nodes,
        log_bounds: crate::jobrunner::rpc::LogBounds {
            maximum_chunk_bytes: 4096,
            maximum_total_bytes: 262_144,
            maximum_chunks: 128,
        },
        project_root: None,
        untrusted: None,
        runbook: None,
    };

    Ok(TestFixture {
        _root: root,
        root_path,
        profile,
        context,
        binding,
        sync_dir,
    })
}

fn sample_diamond_graph() -> BuildGraph {
    BuildGraph {
        packages: vec![
            Package {
                id: "step-a".into(),
                dir: "crates/a".into(),
            },
            Package {
                id: "step-b".into(),
                dir: "crates/b".into(),
            },
            Package {
                id: "step-c".into(),
                dir: "crates/c".into(),
            },
            Package {
                id: "step-d".into(),
                dir: "crates/d".into(),
            },
        ],
        edges: vec![
            ("crates/c".into(), "crates/a".into()),
            ("crates/c".into(), "crates/b".into()),
        ],
        roots_touching_all: vec!["Cargo.toml".into(), "Cargo.lock".into()],
    }
}

// r[verify kiln.ci.jobrunner.slice_dag]
#[test]
fn affected_slice_skips_unaffected_steps_and_root_change_runs_full_rebuild() -> TestResult {
    let dummy_steps = vec![make_step("step-a", "exit 0", vec![])];
    let mut fix = setup_fixture(dummy_steps, Some(sample_diamond_graph()))?;
    let sync = fix.sync_dir.display().to_string();
    fix.profile.steps = vec![
        make_step("step-a", &format!(": > \"{sync}/ran-a\""), vec![]),
        make_step("step-b", &format!(": > \"{sync}/ran-b\""), vec![]),
        make_step(
            "step-c",
            &format!(": > \"{sync}/ran-c\""),
            vec!["step-a", "step-b"],
        ),
        make_step("step-d", &format!(": > \"{sync}/ran-d\""), vec![]),
    ];
    fix.binding.nodes = fix
        .profile
        .steps
        .iter()
        .map(|s| crate::jobrunner::rpc::http::Node {
            id: s.node_id.clone(),
        })
        .collect();
    fix.profile.changed_paths = vec!["crates/a/src/lib.rs".into()];

    let server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server.origin.clone();

    let slice = super::slice_and_triage::resolve_job_slice_plan(&fix.profile, &fix.context, &[], None)?;
    assert!(matches!(
        slice,
        Some(JobSlicePlan::Scoped { ref targets, .. })
            if targets.contains("step-a")
                && targets.contains("step-c")
                && !targets.contains("step-b")
                && !targets.contains("step-d")
    ));

    let code = run_job(&fix.profile, &fix.context, &AtomicBool::new(false))?;
    assert_eq!(code, 0);
    let _requests = server.finish()?;

    assert!(fix.sync_dir.join("ran-a").exists());
    assert!(fix.sync_dir.join("ran-c").exists());
    assert!(!fix.sync_dir.join("ran-b").exists());
    assert!(!fix.sync_dir.join("ran-d").exists());

    // Root invalidator triggers FullRebuild across all steps.
    fix.profile.changed_paths = vec!["Cargo.lock".into()];
    let full_slice = super::slice_and_triage::resolve_job_slice_plan(&fix.profile, &fix.context, &[], None)?;
    assert!(matches!(full_slice, Some(JobSlicePlan::FullRebuild { .. })));
    let server_full = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server_full.origin.clone();
    let full_code = run_job(&fix.profile, &fix.context, &AtomicBool::new(false))?;
    assert_eq!(full_code, 0);
    let _full_reqs = server_full.finish()?;
    assert!(fix.sync_dir.join("ran-b").exists());
    assert!(fix.sync_dir.join("ran-d").exists());

    // Absent changed paths + base revision preserves exact full-run fallback (None).
    fix.profile.changed_paths.clear();
    assert_eq!(
        super::slice_and_triage::resolve_job_slice_plan(&fix.profile, &fix.context, &[], None)?,
        None
    );
    Ok(())
}

// r[verify kiln.ci.jobrunner.slice_dag]
#[test]
fn base_revision_git_diff_discovers_cargo_graph_and_rejects_escaping_paths() -> TestResult {
    let mut fix = setup_fixture(vec![make_step("crate-a", "exit 0", vec![])], None)?;
    let cargo_repo = fix.root_path.join("cargo-repo");
    let (base_rev, head_rev) = init_cargo_workspace_repo(&cargo_repo)?;
    let sync = fix.sync_dir.display().to_string();

    let provider = kiln_core::types::ProviderProfileId::new("cargo-git")
        .map_err(|err| format!("{err:?}"))?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        cargo_repo.clone(),
        head_rev.clone(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            provider.clone(),
            fix.profile.snapshot_limits.clone(),
        ),
    )
    .map_err(|err| format!("{err:?}"))?;
    let source = kiln_adapter_git::resolve_and_acquire(&adapter, provider)
        .map_err(|err| format!("{err:?}"))?;

    fix.profile.repository_path = cargo_repo;
    fix.profile.source_repository = source.repository.native_id.as_str().into();
    fix.profile.base_revision = Some(base_rev);
    fix.profile.steps = vec![
        make_step("crate-a", &format!(": > \"{sync}/ran-crate-a\""), vec![]),
        make_step("crate-b", &format!(": > \"{sync}/ran-crate-b\""), vec![]),
    ];
    fix.context.repository = fix.profile.source_repository.clone();
    fix.context.revision = head_rev.clone();
    fix.binding.repository = serde_json::to_value(&source.repository)?;
    fix.binding.source_revision = head_rev;
    fix.binding.canonical_tree = source.canonical_tree.as_str().into();
    fix.binding.nodes = fix
        .profile
        .steps
        .iter()
        .map(|s| crate::jobrunner::rpc::http::Node {
            id: s.node_id.clone(),
        })
        .collect();

    let server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server.origin.clone();

    let code = run_job(&fix.profile, &fix.context, &AtomicBool::new(false))?;
    assert_eq!(code, 0);
    let _requests = server.finish()?;

    assert!(fix.sync_dir.join("ran-crate-a").exists());
    assert!(!fix.sync_dir.join("ran-crate-b").exists());

    // Escaping changed path fails closed before executing any steps.
    let err = run_job_with_launch(
        &fix.profile,
        &fix.context,
        &AtomicBool::new(false),
        &["../escape/file.rs".to_owned()],
        None,
    );
    assert!(err.is_err());
    Ok(())
}

// r[verify kiln.ci.jobrunner.slice_dag]
// r[verify kiln.ci.jobrunner.slice_dag.scenario]
#[test]
fn independent_dag_steps_execute_in_parallel_while_dependents_wait() -> TestResult {
    let mut fix = setup_fixture(
        vec![make_step("step-a", "exit 0", vec![])],
        Some(sample_diamond_graph()),
    )?;
    let sync = fix.sync_dir.display().to_string();

    // A and B cross-synchronize on `.started` markers before finishing.
    // Under serial execution this barrier would deadlock/timeout; only true
    // parallel execution in Wave 1 succeeds!
    let script_a = format!(
        ": > \"{sync}/a.started\"; \
         i=0; while [ ! -f \"{sync}/b.started\" ]; do i=$((i+1)); if [ \"$i\" -gt 50000 ]; then exit 41; fi; done; \
         : > \"{sync}/a.done\""
    );
    let script_b = format!(
        ": > \"{sync}/b.started\"; \
         i=0; while [ ! -f \"{sync}/a.started\" ]; do i=$((i+1)); if [ \"$i\" -gt 50000 ]; then exit 42; fi; done; \
         : > \"{sync}/b.done\""
    );
    let script_c = format!(
        "test -f \"{sync}/a.done\" && test -f \"{sync}/b.done\" || exit 43; \
         : > \"{sync}/c.done\""
    );
    let script_d = format!(": > \"{sync}/d.done\"");

    fix.profile.max_step_concurrency = Some(2);
    fix.profile.steps = vec![
        make_step("step-a", &script_a, vec![]),
        make_step("step-b", &script_b, vec![]),
        make_step("step-c", &script_c, vec!["step-a", "step-b"]),
        make_step("step-d", &script_d, vec![]),
    ];
    fix.binding.nodes = fix
        .profile
        .steps
        .iter()
        .map(|s| crate::jobrunner::rpc::http::Node {
            id: s.node_id.clone(),
        })
        .collect();

    let slice = super::plan_job_affected_slice(
        &sample_diamond_graph(),
        ["crates/a/src/lib.rs", "crates/b/src/lib.rs"],
    )
    .map_err(|err| format!("slice failed: {err}"))?;

    let server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server.origin.clone();

    let report = super::runner::run_job_detailed(
        &fix.profile,
        &fix.context,
        &AtomicBool::new(false),
        Some(&slice),
    )?;
    let _requests = server.finish()?;

    assert_eq!(report.exit_code, 0);
    assert!(fix.sync_dir.join("a.done").exists());
    assert!(fix.sync_dir.join("b.done").exists());
    assert!(fix.sync_dir.join("c.done").exists());
    assert!(!fix.sync_dir.join("d.done").exists());
    assert_eq!(report.skipped_steps, vec!["step-d".to_owned()]);
    assert_eq!(report.executed_steps.len(), 3);
    assert_eq!(report.executed_steps.last().map(String::as_str), Some("step-c"));
    Ok(())
}

// r[verify kiln.ci.jobrunner.slice_dag]
#[test]
fn cyclic_step_dag_and_untrusted_secret_step_fail_closed() -> TestResult {
    let mut fix = setup_fixture(
        vec![
            make_step("step-a", "exit 0", vec!["step-b"]),
            make_step("step-b", "exit 0", vec!["step-a"]),
        ],
        None,
    )?;
    let server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server.origin.clone();

    let cycle_res = run_job(&fix.profile, &fix.context, &AtomicBool::new(false));
    let _reqs = server.finish()?;
    assert!(
        cycle_res.is_err(),
        "cyclic step DAG must fail closed before executing steps"
    );

    // Untrusted run rejecting SecretAccess step effect.
    let mut priv_step = make_step("step-a", "exit 0", vec![]);
    priv_step.effect = Some(StepEffectKind::SecretAccess);
    fix.profile.steps = vec![priv_step];
    fix.profile.untrusted_capable = true;
    fix.binding.untrusted = Some(serde_json::json!({ "pr": 7 }));
    fix.binding.nodes = vec![crate::jobrunner::rpc::http::Node {
        id: "step-a".to_owned(),
    }];

    let server2 = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server2.origin.clone();
    let cap_res = run_job(&fix.profile, &fix.context, &AtomicBool::new(false));
    let _reqs2 = server2.finish()?;
    assert!(
        cap_res.is_err(),
        "untrusted run must reject SecretAccess capability step"
    );
    Ok(())
}

// r[verify kiln.ci.jobrunner.triage_mneme]
// r[verify kiln.ci.jobrunner.triage_mneme.scenario]
#[test]
fn transient_infra_flake_triggers_bounded_auto_retry_and_persists_history() -> TestResult {
    let mut fix = setup_fixture(vec![make_step("build", "exit 0", vec![])], None)?;
    let sync = fix.sync_dir.display().to_string();
    let flaky_script = format!(
        "if [ ! -f \"{sync}/attempt-1-failed\" ]; then \
         : > \"{sync}/attempt-1-failed\"; \
         printf 'error: 503 Service Unavailable\\n' >&2; \
         exit 1; \
         fi; \
         exit 0"
    );
    fix.profile.steps = vec![make_step("build", &flaky_script, vec![])];

    let server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = server.origin.clone();

    let report = super::runner::run_job_detailed(&fix.profile, &fix.context, &AtomicBool::new(false), None)?;
    let _requests = server.finish()?;

    assert_eq!(report.exit_code, 0);
    assert_eq!(report.auto_retries, 1);
    assert!(report.handoffs.is_empty());
    assert_eq!(report.executed_steps, vec!["build".to_owned()]);

    let state_dir = fix
        .profile
        .state_dir
        .as_ref()
        .ok_or("state_dir missing")?;
    let ledger_raw = std::fs::read_to_string(state_dir.join("retry-history.json"))?;
    let ledger: serde_json::Value = serde_json::from_str(&ledger_raw)?;
    let entries = ledger
        .get("entries")
        .and_then(serde_json::Value::as_object)
        .ok_or("retry-history entries missing")?;
    assert_eq!(entries.len(), 1);
    let entry = entries.values().next().ok_or("missing retry entry")?;
    assert_eq!(
        entry
            .get("history")
            .and_then(|h| h.get("prior_attempts"))
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        entry
            .get("history")
            .and_then(|h| h.get("previously_passed_on_same_snapshot"))
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );

    // Verify retry budget exhaustion escalates and preserves attempt lineage.
    let mut fix_exhaust = setup_fixture(vec![make_step("build", "exit 0", vec![])], None)?;
    let mut always_flake = make_step(
        "build",
        "printf 'error: connection reset by peer\\n' >&2; exit 1",
        vec![],
    );
    always_flake.retry_limit = 2;
    fix_exhaust.profile.steps = vec![always_flake];

    let server_exhaust = ConcurrentMockServer::start(fix_exhaust.binding.clone())?;
    fix_exhaust.profile.service_origin = server_exhaust.origin.clone();
    let exhaust_report = super::runner::run_job_detailed(
        &fix_exhaust.profile,
        &fix_exhaust.context,
        &AtomicBool::new(false),
        None,
    )?;
    let _reqs_exhaust = server_exhaust.finish()?;

    assert_eq!(exhaust_report.exit_code, 1);
    assert_eq!(exhaust_report.auto_retries, 2);
    assert_eq!(exhaust_report.handoffs.len(), 1);
    let handoff = exhaust_report.handoffs.first().ok_or("handoff missing")?;
    assert_eq!(handoff.action_kind, "escalate");
    assert_eq!(handoff.failure_class, FailureClass::InfraFlake);
    assert_eq!(handoff.attempt_lineage.len(), 3);
    assert_eq!(handoff.retry_history.prior_attempts, 2);
    Ok(())
}

// r[verify kiln.ci.jobrunner.triage_mneme]
// r[verify kiln.ci.jobrunner.triage_mneme.scenario]
#[test]
fn deterministic_failure_invokes_mneme_recall_and_submits_fleet_handoff() -> TestResult {
    let stderr_msg = "assertion `left == right` failed: left: 1, right: 2";
    let mut fix = setup_fixture(vec![make_step("build", "exit 0", vec![])], None)?;
    let failing_step = make_step(
        "build",
        &format!("printf '{stderr_msg}\\n' >&2; exit 1"),
        vec![],
    );
    fix.profile.steps = vec![failing_step.clone()];

    // Pre-compute the exact failure signature so we can seed a matching Mneme precedent.
    let stack_id =
        crate::jobrunner::slice_and_triage::job_step_stack_identity(&fix.binding, "build", None);
    let mut excerpt = crate::jobrunner::slice_and_triage::BoundedStderrExcerpt::new();
    excerpt.push_bytes(format!("{stderr_msg}\n").as_bytes());
    let base_action = crate::jobrunner::slice_and_triage::triage_step_failure_with_mneme(
        &fix.binding,
        &failing_step,
        1,
        &excerpt,
        &stack_id,
        &kiln_core::failure_triage::RetryHistory::default(),
        &[],
    )
    .map_err(|err| format!("base triage failed: {err}"))?;
    let query = build_recall_query(base_action.spec(), &excerpt.to_lossy_bounded_string())
        .map_err(|err| format!("query failed: {err}"))?;

    let exact_memory = MnemeRepairMemoryEntry {
        memory_id: "33".repeat(32),
        failure_class: FailureClass::DeterministicRegression,
        failure_signature_blake3: query.failure_signature_blake3,
        claim_unit: "build".to_owned(),
        winning_commit_sha: "deadbeef0123456789abcdef0123456789abcdef".to_owned(),
        fix_summary: "Fix arithmetic bound in build step".to_owned(),
        confidence_bps: 9500,
        verified_by_chaos: true,
    };
    fix.profile.mneme_memories = vec![exact_memory];

    let job_server = ConcurrentMockServer::start(fix.binding.clone())?;
    let fleet_server = ConcurrentMockServer::start(fix.binding.clone())?;
    fix.profile.service_origin = job_server.origin.clone();
    fix.profile.fleet_origin = Some(fleet_server.origin.clone());

    let report = super::runner::run_job_detailed(&fix.profile, &fix.context, &AtomicBool::new(false), None)?;
    let _job_reqs = job_server.finish()?;
    let fleet_reqs = fleet_server.finish()?;

    assert_eq!(report.exit_code, 1);
    assert_eq!(report.auto_retries, 0);
    assert_eq!(report.handoffs.len(), 1);

    let handoff = report.handoffs.first().ok_or("missing handoff record")?;
    assert_eq!(handoff.action_kind, "dispatch_enriched_repair");
    assert_eq!(handoff.failure_class, FailureClass::DeterministicRegression);
    let dispatch_digest = handoff
        .dispatch_digest
        .as_ref()
        .ok_or("dispatch_digest missing")?;
    assert_eq!(dispatch_digest.as_str().len(), 64);

    let enriched = handoff
        .enriched_dispatch
        .as_ref()
        .ok_or("enriched_dispatch missing")?;
    assert_eq!(enriched.recalled_precedents.len(), 1);
    let top = enriched
        .recalled_precedents
        .first()
        .ok_or("missing recalled precedent")?;
    assert_eq!(top.match_kind, RecallMatchKind::ExactSignature);
    assert_eq!(top.entry.memory_id, "33".repeat(32));

    assert_eq!(
        handoff.fleet_submission,
        crate::jobrunner::triage_store::FleetSubmissionStatus::Submitted { status_code: 200 }
    );
    assert_eq!(fleet_reqs.len(), 1);
    let (req_line, req_body) = fleet_reqs.first().ok_or("missing fleet request")?;
    assert!(req_line.starts_with("POST /v1/work/admit "));
    let submitted_json: serde_json::Value = serde_json::from_slice(req_body)?;
    assert!(
        submitted_json
            .get("requested_outcome")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| text.contains(dispatch_digest.as_str())
                && text.contains("Fix arithmetic bound in build step"))
    );

    let state_dir = fix
        .profile
        .state_dir
        .as_ref()
        .ok_or("state_dir missing")?;
    let persisted_path = state_dir
        .join("repair-handoffs")
        .join(format!("{}.json", dispatch_digest.as_str()));
    assert!(persisted_path.exists());
    let persisted: crate::jobrunner::JobFailureHandoffRecord =
        serde_json::from_slice(&std::fs::read(&persisted_path)?)?;
    assert_eq!(persisted.dispatch_digest, handoff.dispatch_digest);
    Ok(())
}
