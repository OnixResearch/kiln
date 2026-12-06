//! Unit and integration tests for `onix-deploy`.

use super::*;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write as IoWrite};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;

static NEXT_TMP: AtomicUsize = AtomicUsize::new(1);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Result<Self, String> {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!("kiln-deploy-{tag}-{}-{id}", std::process::id()));
        fs::create_dir_all(&p).map_err(|e| format!("mkdir temp: {e}"))?;
        Ok(Self(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_temp_git_repo(tmp: &Path, branch: &str, dirty: bool) -> Result<String, String> {
    let repo = tmp.join("onix-core");
    fs::create_dir_all(&repo).map_err(|e| format!("mkdir repo: {e}"))?;
    let git = |args: &[&str]| -> Result<(), String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .map_err(|e| format!("git {args:?}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    };
    let init = Command::new("git")
        .args(["init", "-b", "main"])
        .arg(&repo)
        .output()
        .map_err(|e| format!("git init: {e}"))?;
    if !init.status.success() {
        return Err(String::from("git init failed"));
    }
    git(&["config", "user.name", "Test"])?;
    git(&["config", "user.email", "test@example.com"])?;
    fs::write(repo.join("flake.nix"), "{ outputs = { ... }: {}; }\n")
        .map_err(|e| format!("write flake.nix: {e}"))?;
    git(&["add", "flake.nix"])?;
    git(&["commit", "-m", "init"])?;
    if branch != "main" {
        git(&["checkout", "-b", branch])?;
    }
    if dirty {
        fs::write(repo.join("dirty.txt"), "uncommitted\n")
            .map_err(|e| format!("write dirty.txt: {e}"))?;
    }
    Ok(repo.to_string_lossy().into_owned())
}

struct MockKilnState {
    conflict_payload: Option<Value>,
    enable_control_plane: bool,
    strict_fence: bool,
    slo_status: u16,
    identity: String,
    fence: i64,
    acquire_requests: Vec<Value>,
    renew_requests: Vec<(String, Value)>,
    release_requests: Vec<(String, Value)>,
    pause_requests: Vec<String>,
    resume_requests: Vec<String>,
    status_reports: Vec<String>,
    slo_requests: Vec<String>,
    successful_renewals: usize,
}

impl MockKilnState {
    fn new() -> Self {
        Self {
            conflict_payload: None,
            enable_control_plane: false,
            strict_fence: false,
            slo_status: 200,
            identity: "a".repeat(64),
            fence: 42,
            acquire_requests: Vec::new(),
            renew_requests: Vec::new(),
            release_requests: Vec::new(),
            pause_requests: Vec::new(),
            resume_requests: Vec::new(),
            status_reports: Vec::new(),
            slo_requests: Vec::new(),
            successful_renewals: 0,
        }
    }
}

struct MockKilnServer {
    url: String,
    state: Arc<(Mutex<MockKilnState>, Condvar)>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockKilnServer {
    fn start(initial: MockKilnState) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind mock kiln: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("local_addr: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("nonblocking: {e}"))?;
        let state = Arc::new((Mutex::new(initial), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        handle_http_conn(&mut stream, &st_bg);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            url: format!("http://{addr}"),
            state,
            stop,
            handle: Some(handle),
        })
    }

    fn wait_for_renewals(&self, target: usize, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let Ok(mut guard) = self.state.0.lock() else {
            return false;
        };
        while guard.successful_renewals < target {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = deadline.saturating_duration_since(now);
            let Ok((g, _)) = self.state.1.wait_timeout(guard, wait) else {
                return false;
            };
            guard = g;
        }
        true
    }
}

impl Drop for MockKilnServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_http_conn(
    stream: &mut std::net::TcpStream,
    shared: &Arc<(Mutex<MockKilnState>, Condvar)>,
) {
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).is_err() {
        return;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut content_len = 0usize;
    loop {
        let mut hline = String::new();
        if reader.read_line(&mut hline).is_err() {
            return;
        }
        let trimmed = hline.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse::<usize>().unwrap_or(0);
        }
    }
    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
        return;
    }
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));

    let (status, resp_val) = {
        let Ok(mut st) = shared.0.lock() else {
            return;
        };
        if method == "GET" && path == "/healthz" {
            st.slo_requests.push(path);
            let code = st.slo_status;
            (code, json!({"ok": code == 200}))
        } else if method == "POST" && path == "/v1/claims" {
            st.acquire_requests.push(body.clone());
            if let Some(ref conflict) = st.conflict_payload {
                (409, conflict.clone())
            } else {
                let scope = body
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                (
                    201,
                    json!({
                        "outcome": "granted",
                        "claim": {
                            "identity": st.identity,
                            "fence": st.fence,
                            "scope": scope,
                            "expires_ms": 9_999_999_999_000i64
                        }
                    }),
                )
            }
        } else if method == "POST"
            && path.starts_with("/v1/claims/")
            && path.ends_with("/renew")
        {
            let cid = path
                .strip_prefix("/v1/claims/")
                .and_then(|p| p.strip_suffix("/renew"))
                .unwrap_or("")
                .to_owned();
            st.renew_requests.push((cid.clone(), body.clone()));
            if st.strict_fence && body.get("fence").and_then(Value::as_i64) != Some(st.fence) {
                (
                    409,
                    json!({"code": "fleet_claim_stale_fence", "error": "stale fence"}),
                )
            } else {
                st.fence = st.fence.saturating_add(1);
                st.successful_renewals = st.successful_renewals.saturating_add(1);
                shared.1.notify_all();
                (
                    200,
                    json!({
                        "outcome": "renewed",
                        "claim": {
                            "identity": cid,
                            "fence": st.fence,
                            "expires_ms": 9_999_999_999_000i64
                        }
                    }),
                )
            }
        } else if method == "POST"
            && path.starts_with("/v1/claims/")
            && path.ends_with("/release")
        {
            let cid = path
                .strip_prefix("/v1/claims/")
                .and_then(|p| p.strip_suffix("/release"))
                .unwrap_or("")
                .to_owned();
            st.release_requests.push((cid.clone(), body.clone()));
            if st.strict_fence && body.get("fence").and_then(Value::as_i64) != Some(st.fence) {
                (
                    409,
                    json!({"code": "fleet_claim_stale_fence", "error": "stale release fence"}),
                )
            } else {
                (
                    200,
                    json!({"outcome": "released", "claim": {"identity": cid, "fence": st.fence}}),
                )
            }
        } else if st.enable_control_plane
            && method == "POST"
            && path.starts_with("/v1/machines/")
        {
            if let Some(h) = path
                .strip_prefix("/v1/machines/")
                .and_then(|p| p.strip_suffix("/pause"))
            {
                st.pause_requests.push(h.to_owned());
                (200, json!({"machine": h, "pause": "Paused"}))
            } else if let Some(h) = path
                .strip_prefix("/v1/machines/")
                .and_then(|p| p.strip_suffix("/resume"))
            {
                st.resume_requests.push(h.to_owned());
                (200, json!({"machine": h, "pause": "Active"}))
            } else if let Some(h) = path
                .strip_prefix("/v1/machines/")
                .and_then(|p| p.strip_suffix("/status"))
            {
                st.status_reports.push(h.to_owned());
                (200, json!({"report": {"machine": h}}))
            } else {
                (404, json!({"error": "not found"}))
            }
        } else {
            (404, json!({"error": "not found"}))
        }
    };

    let encoded = resp_val.to_string();
    let status_text = match status {
        200 => "OK",
        201 => "Created",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        encoded.len(),
        encoded
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

struct FakeRunner {
    build_rc: i32,
    build_stdout: String,
    prev_gen: String,
    pre_failed: Vec<String>,
    post_failed: Vec<String>,
    switch_rc: i32,
    smoke_rc: i32,
    slo_rc: i32,
    microvm_gate_rc: i32,
    on_build: Option<Box<dyn FnMut()>>,
    calls: Vec<(Vec<String>, Option<String>)>,
}

impl FakeRunner {
    fn new() -> Self {
        Self {
            build_rc: 0,
            build_stdout: String::from("/nix/store/new-gen-nixos-system-britton-desktop\n"),
            prev_gen: String::from("/nix/store/prev-gen-nixos-system-britton-desktop"),
            pre_failed: Vec::new(),
            post_failed: Vec::new(),
            switch_rc: 0,
            smoke_rc: 0,
            slo_rc: 0,
            microvm_gate_rc: 0,
            on_build: None,
            calls: Vec::new(),
        }
    }
}

impl CommandRunner for FakeRunner {
    fn run(&mut self, cmd: &[String], input_text: Option<&str>) -> CmdResult {
        self.calls
            .push((cmd.to_vec(), input_text.map(ToOwned::to_owned)));
        let first = cmd.first().map(String::as_str).unwrap_or("");
        if first == "git" {
            return DefaultRunner.run(cmd, input_text);
        }
        if first == "nix" && cmd.get(1).map(String::as_str) == Some("build") {
            if let Some(ref mut cb) = self.on_build {
                cb();
            }
            return CmdResult {
                code: self.build_rc,
                stdout: self.build_stdout.clone(),
                stderr: if self.build_rc == 0 {
                    String::new()
                } else {
                    String::from("nix build error\n")
                },
            };
        }
        if first == "nix" && cmd.get(1).map(String::as_str) == Some("copy") {
            return CmdResult {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            };
        }
        if first == "ssh" {
            let script = input_text.unwrap_or("");
            if script.contains("readlink -f /nix/var/nix/profiles/system")
                && script.contains("POST_FAILED:")
            {
                let mut lines = vec![self.build_stdout.trim().to_owned()];
                for u in &self.post_failed {
                    lines.push(format!("POST_FAILED:{u}"));
                }
                return CmdResult {
                    code: 0,
                    stdout: format!("{}\n", lines.join("\n")),
                    stderr: String::new(),
                };
            }
            if script.contains("readlink -f /nix/var/nix/profiles/system") {
                let mut lines = vec![self.prev_gen.clone()];
                for u in &self.pre_failed {
                    lines.push(format!("PRE_FAILED:{u}"));
                }
                return CmdResult {
                    code: 0,
                    stdout: format!("{}\n", lines.join("\n")),
                    stderr: String::new(),
                };
            }
            if script.contains("PREV_GEN=") && script.contains("switch-to-configuration") {
                return CmdResult {
                    code: 0,
                    stdout: String::from("rolled back\n"),
                    stderr: String::new(),
                };
            }
            if script.contains("TARGET=") && script.contains("switch-to-configuration") {
                return CmdResult {
                    code: self.switch_rc,
                    stdout: String::from("switched\n"),
                    stderr: String::new(),
                };
            }
            if script.contains("EOF_SLO") {
                return CmdResult {
                    code: self.slo_rc,
                    stdout: if self.slo_rc == 0 {
                        String::from("OK canary SLO\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.slo_rc == 0 {
                        String::new()
                    } else {
                        String::from("ERROR: canary SLO check failed\n")
                    },
                };
            }
            if script.contains("systemctl --failed") {
                return CmdResult {
                    code: self.smoke_rc,
                    stdout: if self.smoke_rc == 0 {
                        String::from("ALL CHECKS PASSED\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.smoke_rc == 0 {
                        String::new()
                    } else {
                        String::from("smoke failed\n")
                    },
                };
            }
            if script.contains("GUARD_CONFIRM_BIN=") {
                return CmdResult {
                    code: 0,
                    stdout: String::from("CONFIRMED\n"),
                    stderr: String::new(),
                };
            }
        }
        if cmd.get(1).map(String::as_str) == Some("microvm-gate") {
            return CmdResult {
                code: self.microvm_gate_rc,
                stdout: String::from("{\"verdict\":\"pass\"}\n"),
                stderr: String::new(),
            };
        }
        CmdResult {
            code: 1,
            stdout: String::new(),
            stderr: format!("unexpected command: {cmd:?}"),
        }
    }
}

fn no_which(_: &str) -> Option<PathBuf> {
    None
}

fn make_env<'a>(which_fn: &'a dyn Fn(&str) -> Option<PathBuf>) -> DeployEnv<'a> {
    DeployEnv {
        local_hostname: String::from("britton-desktop"),
        install_signals: false,
        stderr_is_tty: false,
        which_fn,
        renew_interval_seconds: None,
        renew_retry_seconds: None,
    }
}

#[test]
fn dirty_and_non_main_preflight_and_flag_aliases() -> Result<(), String> {
    let td = TempDir::new("preflight")?;
    let repo = make_temp_git_repo(&td.0, "feature/x", true)?;
    let denv = make_env(&no_which);
    let mut runner = FakeRunner::new();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_ne!(rc, 0);
    assert!(String::from_utf8_lossy(&err).contains("feature/x"));

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo,
            String::from("--allow-non-main"),
            String::from("--allow-dirty"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out2,
        &mut err2,
        &denv,
    );
    assert_eq!(rc2, 0, "stderr: {}", String::from_utf8_lossy(&err2));
    assert!(String::from_utf8_lossy(&out2).contains("DRY-RUN DEPLOY PLAN"));
    Ok(())
}

#[test]
fn happy_path_claim_renew_switch_smoke_receipt_and_release() -> Result<(), String> {
    let td = TempDir::new("happy")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");

    let mut initial = MockKilnState::new();
    initial.strict_fence = true;
    initial.enable_control_plane = true;
    let srv = MockKilnServer::start(initial)?;
    let srv_state = Arc::clone(&srv.state);

    let mut runner = FakeRunner::new();
    runner.on_build = Some(Box::new(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        if let Ok(mut guard) = srv_state.0.lock() {
            while guard.successful_renewals < 2 {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                if let Ok((g, _)) =
                    srv_state
                        .1
                        .wait_timeout(guard, deadline.saturating_duration_since(now))
                {
                    guard = g;
                } else {
                    break;
                }
            }
        }
    }));

    let mut denv = make_env(&no_which);
    denv.renew_interval_seconds = Some(0.02);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--osc7501"),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(srv.wait_for_renewals(2, Duration::from_secs(1)));

    let out_str = String::from_utf8_lossy(&out);
    assert!(out_str.contains("CLAIMED britton-desktop system"));
    assert!(out_str.contains("RENEWED britton-desktop system"));
    assert!(out_str.contains("RELEASED britton-desktop system"));
    assert!(out_str.contains("RECEIPT "));

    let guard = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.acquire_requests.len(), 1);
    assert!(guard.successful_renewals >= 2);
    assert_eq!(guard.release_requests.len(), 1);
    assert_eq!(
        guard
            .release_requests
            .first()
            .and_then(|(_, b)| b.get("fence"))
            .and_then(Value::as_i64),
        Some(guard.fence)
    );
    assert_eq!(guard.pause_requests, vec!["britton-desktop"]);
    assert_eq!(guard.resume_requests, vec!["britton-desktop"]);
    Ok(())
}

#[test]
fn smoke_failure_triggers_auto_rollback_and_releases_claim() -> Result<(), String> {
    let td = TempDir::new("rollback")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;

    let mut runner = FakeRunner::new();
    runner.smoke_rc = 1;
    let denv = make_env(&no_which);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 1);
    assert!(runner.calls.iter().any(|(cmd, inp)| {
        cmd.first().map(String::as_str) == Some("ssh")
            && inp
                .as_deref()
                .is_some_and(|s| s.contains("PREV_GEN=") && s.contains("switch-to-configuration"))
    }));
    assert!(!receipt_dir.exists());

    let guard = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.release_requests.len(), 1);
    Ok(())
}

#[test]
fn fleet_canary_lockstep_and_slo_halt() -> Result<(), String> {
    let td = TempDir::new("canary")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");

    let mut st_bad = MockKilnState::new();
    st_bad.slo_status = 503;
    let srv_bad = MockKilnServer::start(st_bad)?;
    let mut runner_bad = FakeRunner::new();
    let denv = make_env(&no_which);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_bad.url.clone(),
            String::from("--fleet"),
            String::from("--slo-url"),
            format!("{}/healthz", srv_bad.url),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_bad,
        &mut out,
        &mut err,
        &denv,
    );
    assert_ne!(rc, 0);
    assert!(String::from_utf8_lossy(&err).contains("HTTP 503"));
    {
        let guard = srv_bad
            .state
            .0
            .lock()
            .map_err(|_| String::from("lock poisoned"))?;
        assert_eq!(guard.acquire_requests.len(), 1);
    }

    let srv_ok = MockKilnServer::start(MockKilnState::new())?;
    let mut runner_ok = FakeRunner::new();
    let mut out_ok = Vec::new();
    let mut err_ok = Vec::new();
    let rc_ok = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_ok.url.clone(),
            String::from("--fleet-canary"),
            String::from("--slo-url"),
            format!("{}/healthz", srv_ok.url),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_ok,
        &mut out_ok,
        &mut err_ok,
        &denv,
    );
    assert_eq!(rc_ok, 0, "stderr: {}", String::from_utf8_lossy(&err_ok));
    assert!(
        String::from_utf8_lossy(&out_ok)
            .contains("FLEET_CANARY_COMPLETE primary=britton-desktop secondaries=aspen3")
    );
    let guard = srv_ok
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.acquire_requests.len(), 2);
    assert_eq!(guard.release_requests.len(), 2);
    Ok(())
}

#[test]
fn switch_exit_4_evaluation_contracts() {
    let target = "/nix/store/new-gen";
    let ok = evaluate_switch_exit_4(
        Some(target),
        target,
        &[String::from("old-backup.service")],
        &[String::from("old-backup.service")],
    );
    assert!(ok.ok);

    let kiln_fail = evaluate_switch_exit_4(
        Some(target),
        target,
        &[String::from("kiln-fleet.service")],
        &[String::from("kiln-fleet.service")],
    );
    assert!(!kiln_fail.ok);

    let new_fail = evaluate_switch_exit_4(
        Some(target),
        target,
        &[String::from("old.service")],
        &[String::from("old.service"), String::from("new-broken.service")],
    );
    assert!(!new_fail.ok);
}
