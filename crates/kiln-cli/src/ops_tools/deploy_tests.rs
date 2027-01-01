//! Unit and integration tests for `onix-deploy`.

use super::super::deploy_cli;
use super::super::deploy_scripts;
use super::*;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write as IoWrite};
use std::path::Path;
use std::process::Command;
use std::sync::{Condvar, Mutex};

struct TempDir(crate::ops_tools::common::test_helpers::ScopedTempDir);
impl TempDir {
    fn new(tag: &str) -> Result<Self, String> {
        crate::ops_tools::common::test_helpers::ScopedTempDir::new("kiln-deploy", tag).map(Self)
    }
}
impl std::ops::Deref for TempDir {
    type Target = PathBuf;
    fn deref(&self) -> &Self::Target {
        &self.0.path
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
    health_responses: std::collections::VecDeque<Value>,
    default_health_response: Option<Value>,
    machines_responses: std::collections::VecDeque<Value>,
    default_machines_response: Option<Value>,
    health_request_count: usize,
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
            health_responses: std::collections::VecDeque::new(),
            default_health_response: None,
            machines_responses: std::collections::VecDeque::new(),
            default_machines_response: None,
            health_request_count: 0,
        }
    }
}

struct MockKilnServer {
    url: String,
    state: Arc<(Mutex<MockKilnState>, Condvar)>,
    _server: crate::ops_tools::common::test_helpers::MockTcpServer,
}

impl MockKilnServer {
    fn start(initial: MockKilnState) -> Result<Self, String> {
        let state = Arc::new((Mutex::new(initial), Condvar::new()));
        let st_bg = Arc::clone(&state);
        let server =
            crate::ops_tools::common::test_helpers::MockTcpServer::start(5, move |stream| {
                handle_http_conn(stream, &st_bg);
            })?;
        Ok(Self {
            url: format!("http://{}", server.addr),
            state,
            _server: server,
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
        } else if method == "GET" && path == "/v1/health" {
            st.health_request_count = st.health_request_count.saturating_add(1);
            if let Some(resp) = st
                .health_responses
                .pop_front()
                .or_else(|| st.default_health_response.clone())
            {
                (200, resp)
            } else {
                (404, json!({"error": "not found"}))
            }
        } else if method == "GET" && path == "/v1/machines" {
            if let Some(resp) = st
                .machines_responses
                .pop_front()
                .or_else(|| st.default_machines_response.clone())
            {
                (200, resp)
            } else {
                (404, json!({"error": "not found"}))
            }
        } else if method == "POST" && path == "/v1/claims/acquire" {
            st.acquire_requests.push(body.clone());
            if let Some(ref conflict) = st.conflict_payload {
                (409, conflict.clone())
            } else {
                let scopes = body.get("scopes").cloned().unwrap_or_else(|| json!([]));
                (
                    200,
                    json!({
                        "lease": {
                            "id": st.identity,
                            "fence": st.fence,
                            "scopes": scopes,
                            "expires_at_ms": 9_999_999_999_000i64
                        }
                    }),
                )
            }
        } else if method == "POST" && path == "/v1/claims/renew" {
            let cid = body
                .get("claim_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            st.renew_requests.push((cid.clone(), body.clone()));
            if st.strict_fence && body.get("fence").and_then(Value::as_i64) != Some(st.fence) {
                (409, json!({"error": "stale fence"}))
            } else {
                st.fence = st.fence.saturating_add(1);
                st.successful_renewals = st.successful_renewals.saturating_add(1);
                shared.1.notify_all();
                (
                    200,
                    json!({
                        "lease": {
                            "id": cid,
                            "fence": st.fence,
                            "expires_at_ms": 9_999_999_999_000i64
                        }
                    }),
                )
            }
        } else if method == "POST" && path == "/v1/claims/release" {
            let cid = body
                .get("claim_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            st.release_requests.push((cid.clone(), body.clone()));
            if st.strict_fence && body.get("fence").and_then(Value::as_i64) != Some(st.fence) {
                (409, json!({"error": "stale release fence"}))
            } else {
                (200, json!({"lease": {"id": cid, "fence": st.fence}}))
            }
        } else if st.enable_control_plane && method == "POST" && path.starts_with("/v1/machines/") {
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
    copy_rc: i32,
    copy_stderr: String,
    onix_rc: i32,
    onix_stdout: String,
    onix_stderr: String,
    prev_gen: String,
    pre_failed: Vec<String>,
    post_failed: Vec<String>,
    lint_rc: i32,
    lint_stderr: String,
    arm_timer_rc: i32,
    disarm_timer_rc: i32,
    rollback_rc: i32,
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
            copy_rc: 0,
            copy_stderr: String::new(),
            onix_rc: 0,
            onix_stdout: String::from("activated OnixOS generation\n"),
            onix_stderr: String::new(),
            prev_gen: String::from("/nix/store/prev-gen-nixos-system-britton-desktop"),
            pre_failed: Vec::new(),
            post_failed: Vec::new(),
            lint_rc: 0,
            lint_stderr: String::new(),
            arm_timer_rc: 0,
            disarm_timer_rc: 0,
            rollback_rc: 0,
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
                code: self.copy_rc,
                stdout: String::new(),
                stderr: self.copy_stderr.clone(),
            };
        }
        if cmd.get(1).map(String::as_str) == Some("deploy") {
            return CmdResult {
                code: self.onix_rc,
                stdout: self.onix_stdout.clone(),
                stderr: self.onix_stderr.clone(),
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
            if script.contains("SUICIDE_LINT_FAIL:") {
                return CmdResult {
                    code: self.lint_rc,
                    stdout: if self.lint_rc == 0 {
                        String::from("OK   session/transport suicide lint passed\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.lint_rc == 0 {
                        String::new()
                    } else if self.lint_stderr.is_empty() {
                        String::from(
                            "SUICIDE_LINT_FAIL:etc/systemd/user/rex.service\nERROR: critical session/transport unit rex.service changed without X-RestartIfChanged=false\n",
                        )
                    } else {
                        self.lint_stderr.clone()
                    },
                };
            }
            if script.contains("onix-deploy-rollback-") && script.contains("--on-active=") {
                return CmdResult {
                    code: self.arm_timer_rc,
                    stdout: if self.arm_timer_rc == 0 {
                        String::from("ARMED rollback timer\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.arm_timer_rc == 0 {
                        String::new()
                    } else {
                        String::from("failed to arm timer\n")
                    },
                };
            }
            if script.contains("systemctl stop onix-deploy-rollback-")
                && !script.contains("--on-active=")
            {
                return CmdResult {
                    code: self.disarm_timer_rc,
                    stdout: if self.disarm_timer_rc == 0 {
                        String::from("DISARMED rollback timer\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.disarm_timer_rc == 0 {
                        String::new()
                    } else {
                        String::from("failed to disarm timer\n")
                    },
                };
            }
            if script.contains("PREV_GEN=") && script.contains("switch-to-configuration") {
                return CmdResult {
                    code: self.rollback_rc,
                    stdout: if self.rollback_rc == 0 {
                        String::from("rolled back\n")
                    } else {
                        String::new()
                    },
                    stderr: if self.rollback_rc == 0 {
                        String::new()
                    } else {
                        String::from("rollback failed\n")
                    },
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
        raft_gate_attempts: Some(1),
        raft_gate_delay_ms: Some(0),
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
                if let Ok((g, _)) = srv_state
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
        &[String::from("kiln2.service")],
        &[String::from("kiln2.service")],
    );
    assert!(!kiln_fail.ok);

    let transient_switch_ok = evaluate_switch_exit_4(
        Some(target),
        target,
        &[String::from("old-backup.service")],
        &[
            String::from("old-backup.service"),
            String::from("onix-deploy-switch-britton-desktop-42.service"),
        ],
    );
    assert!(transient_switch_ok.ok);
    assert!(transient_switch_ok.new_failed.is_empty());

    let new_fail = evaluate_switch_exit_4(
        Some(target),
        target,
        &[String::from("old.service")],
        &[
            String::from("old.service"),
            String::from("new-broken.service"),
        ],
    );
    assert!(!new_fail.ok);
}

#[test]
fn detached_switch_script_uses_journal_unit_receipt_polling_and_fallback() -> Result<(), String> {
    let script = build_switch_script("/nix/store/new-gen-system", "britton-desktop-42");

    assert!(script.contains("systemd-run --unit=onix-deploy-switch-britton-desktop-42"));
    assert!(script.contains("--property=StandardInput=null"));
    assert!(script.contains("--property=StandardOutput=journal"));
    assert!(script.contains("--property=StandardError=journal"));
    assert!(!script.contains(" --pipe"));
    assert!(!script.contains(" --pty"));
    assert!(!script.contains(" --wait"));
    assert!(script.contains("/run/onix-deploy/britton-desktop-42.rc"));
    assert!(script.contains("journalctl -u onix-deploy-switch-britton-desktop-42"));
    assert!(script.contains("while [ ! -f \"$RC_FILE\" ]; do"));
    assert!(script.contains("if ! command -v systemd-run >/dev/null 2>&1"));

    // Verify graceful fallback executes cleanly under POSIX sh when systemd-run is absent.
    let td = TempDir::new("detached-fallback")?;
    let fake_bin = td.0.join("bin");
    let fake_target = td.0.join("target-gen");
    let fake_target_bin = fake_target.join("bin");
    fs::create_dir_all(&fake_bin).map_err(|e| format!("mkdir bin: {e}"))?;
    fs::create_dir_all(&fake_target_bin).map_err(|e| format!("mkdir target bin: {e}"))?;

    let marker = td.0.join("invocations.log");
    let nix_env_path = fake_bin.join("nix-env");
    fs::write(
        &nix_env_path,
        format!("#!/bin/sh\necho \"nix-env $*\" >> {}\n", marker.display()),
    )
    .map_err(|e| format!("write nix-env: {e}"))?;
    let switch_bin_path = fake_target_bin.join("switch-to-configuration");
    fs::write(
        &switch_bin_path,
        format!("#!/bin/sh\necho \"switch $*\" >> {}\n", marker.display()),
    )
    .map_err(|e| format!("write switch-to-configuration: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&nix_env_path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod nix-env: {e}"))?;
        fs::set_permissions(&switch_bin_path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod switch: {e}"))?;
    }

    let fallback_script = build_switch_script(&fake_target.to_string_lossy(), "fallback-1");
    let out = Command::new("sh")
        .arg("-c")
        .arg(&fallback_script)
        .env("PATH", format!("{}:/bin:/usr/bin", fake_bin.display()))
        .output()
        .map_err(|e| format!("run fallback sh: {e}"))?;
    assert!(
        out.status.success(),
        "fallback stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let logged = fs::read_to_string(&marker).map_err(|e| format!("read log: {e}"))?;
    assert!(logged.contains("nix-env -p /nix/var/nix/profiles/system --set"));
    assert!(logged.contains("switch switch"));

    // Verify detached execution path end-to-end when /run/systemd/system is present.
    if Path::new("/run/systemd/system").is_dir() {
        let mock_bin = td.0.join("mock-systemd-bin");
        fs::create_dir_all(&mock_bin).map_err(|e| format!("mkdir mock-systemd-bin: {e}"))?;
        let rc_file = td.0.join("detached-test.rc");
        let sr_log = td.0.join("systemd-run.log");

        // Mock systemd-run writes the receipt file with exit code 4 (partial failure) and logs args.
        let mock_sr = mock_bin.join("systemd-run");
        fs::write(
            &mock_sr,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > {}\nprintf '4\\n' > {}\n",
                sr_log.display(),
                rc_file.display()
            ),
        )
        .map_err(|e| format!("write mock systemd-run: {e}"))?;
        let mock_sc = mock_bin.join("systemctl");
        fs::write(&mock_sc, "#!/bin/sh\necho active\n")
            .map_err(|e| format!("write mock systemctl: {e}"))?;
        let mock_jc = mock_bin.join("journalctl");
        fs::write(
            &mock_jc,
            "#!/bin/sh\necho 'warning: the following units failed: foo.service'\n",
        )
        .map_err(|e| format!("write mock journalctl: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&mock_sr, &mock_sc, &mock_jc] {
                fs::set_permissions(p, fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("chmod {}: {e}", p.display()))?;
            }
        }

        let base_path = env::var("PATH").unwrap_or_else(|_| String::from("/bin:/usr/bin"));
        let detached_out = Command::new("sh")
            .arg("-c")
            .arg(&script)
            .env("PATH", format!("{}:{base_path}", mock_bin.display()))
            .env("ONIX_DEPLOY_RC_FILE", &rc_file)
            .output()
            .map_err(|e| format!("run detached mock sh: {e}"))?;
        assert_eq!(
            detached_out.status.code(),
            Some(4),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&detached_out.stdout),
            String::from_utf8_lossy(&detached_out.stderr)
        );
        let stdout_str = String::from_utf8_lossy(&detached_out.stdout);
        assert!(stdout_str.contains("warning: the following units failed: foo.service"));
        assert!(
            !rc_file.exists(),
            "receipt file should be cleaned up after read"
        );
        let sr_args = fs::read_to_string(&sr_log).map_err(|e| format!("read sr_log: {e}"))?;
        assert!(sr_args.contains("--unit=onix-deploy-switch-britton-desktop-42"));
        assert!(sr_args.contains("--property=StandardOutput=journal"));
        assert!(sr_args.contains("--property=StandardError=journal"));
    }

    Ok(())
}

#[test]
fn rollback_timer_arm_disarm_scripts_and_cli_env_options() -> Result<(), String> {
    let arm = build_rollback_timer_arm_script("/nix/store/prev-gen-system", "aspen3-99", 240);
    assert!(arm.contains("systemd-run --on-active=240s --unit=onix-deploy-rollback-aspen3-99"));
    assert!(arm.contains("--property=StandardOutput=journal"));
    assert!(arm.contains("--property=StandardError=journal"));
    assert!(arm.contains("ROLLBACK_GEN=/nix/store/prev-gen-system"));
    assert!(arm.contains("nix-env -p /nix/var/nix/profiles/system --set \"$ROLLBACK_GEN\""));
    assert!(arm.contains("\"$ROLLBACK_GEN/bin/switch-to-configuration\" switch"));

    let disarm = build_rollback_timer_disarm_script("aspen3-99");
    assert!(disarm.contains("systemctl stop onix-deploy-rollback-aspen3-99.timer"));
    assert!(disarm.contains(
        "systemctl reset-failed onix-deploy-rollback-aspen3-99.timer onix-deploy-rollback-aspen3-99.service"
    ));

    // CLI + env parsing for rollback timer and --allow-session-restart
    let parsed_env = deploy_cli::parse_args_with_env(&[String::from("aspen3")], |k| {
        (k == "ONIX_DEPLOY_ROLLBACK_SECS").then(|| String::from("300"))
    })
    .map_err(|e| e.message)?;
    let ParseOutcome::Args(env_args) = parsed_env else {
        return Err(String::from("expected parsed args"));
    };
    assert_eq!(env_args.rollback_timer_secs, 300);
    assert!(!env_args.allow_session_restart);

    let parsed_cli = deploy_cli::parse_args_with_env(
        &[
            String::from("aspen3"),
            String::from("--rollback-timer-secs=120"),
            String::from("--allow-session-restart"),
        ],
        |_| None,
    )
    .map_err(|e| e.message)?;
    let ParseOutcome::Args(cli_args) = parsed_cli else {
        return Err(String::from("expected parsed args"));
    };
    assert_eq!(cli_args.rollback_timer_secs, 120);
    assert!(cli_args.allow_session_restart);

    assert_eq!(validate_rollback_timer_secs(0).map_err(|e| e.message)?, 0);
    assert_eq!(
        validate_rollback_timer_secs(180).map_err(|e| e.message)?,
        180
    );
    assert!(validate_rollback_timer_secs(5).is_err());
    assert!(validate_rollback_timer_secs(4000).is_err());
    Ok(())
}

#[test]
fn rollback_timer_armed_before_switch_and_disarmed_on_success_and_rollback() -> Result<(), String> {
    let td = TempDir::new("timer-flow")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;
    let denv = make_env(&no_which);

    // 1. Happy path: lint -> prev_gen -> arm timer -> detached switch -> smoke -> disarm timer
    let mut runner = FakeRunner::new();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--rollback-timer-secs"),
            String::from("210"),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let ssh_scripts: Vec<&str> = runner
        .calls
        .iter()
        .filter(|(cmd, _)| cmd.first().map(String::as_str) == Some("ssh"))
        .filter_map(|(_, inp)| inp.as_deref())
        .collect();
    let lint_idx = ssh_scripts
        .iter()
        .position(|s| s.contains("SUICIDE_LINT_FAIL:"))
        .ok_or_else(|| String::from("missing suicide lint call"))?;
    let arm_idx = ssh_scripts
        .iter()
        .position(|s| s.contains("--on-active=210s") && s.contains("onix-deploy-rollback-"))
        .ok_or_else(|| String::from("missing rollback timer arm call"))?;
    let switch_idx = ssh_scripts
        .iter()
        .position(|s| s.contains("onix-deploy-switch-") && s.contains("StandardOutput=journal"))
        .ok_or_else(|| String::from("missing detached switch call"))?;
    let smoke_idx = ssh_scripts
        .iter()
        .position(|s| s.contains("systemctl --failed") && !s.contains("PRE_FAILED:"))
        .ok_or_else(|| String::from("missing smoke call"))?;
    let disarm_idx = ssh_scripts
        .iter()
        .position(|s| {
            s.contains("systemctl stop onix-deploy-rollback-") && !s.contains("--on-active=")
        })
        .ok_or_else(|| String::from("missing rollback timer disarm call"))?;

    assert!(lint_idx < arm_idx, "lint must precede timer arm");
    assert!(
        arm_idx < switch_idx,
        "timer arm must precede detached switch"
    );
    assert!(switch_idx < smoke_idx, "detached switch must precede smoke");
    assert!(smoke_idx < disarm_idx, "smoke must precede timer disarm");

    // 2. Smoke failure + explicit rollback failure: timer must NOT be disarmed so host auto-recovers.
    let mut fail_runner = FakeRunner::new();
    fail_runner.smoke_rc = 1;
    fail_runner.rollback_rc = 255;
    let mut out_f = Vec::new();
    let mut err_f = Vec::new();
    let rc_f = run_with_env(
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
        &mut fail_runner,
        &mut out_f,
        &mut err_f,
        &denv,
    );
    assert_eq!(rc_f, 255);
    assert!(
        String::from_utf8_lossy(&err_f).contains("remains armed"),
        "stderr should note timer remains armed: {}",
        String::from_utf8_lossy(&err_f)
    );
    let disarmed_after_rb_fail = fail_runner.calls.iter().any(|(cmd, inp)| {
        cmd.first().map(String::as_str) == Some("ssh")
            && inp.as_deref().is_some_and(|s| {
                s.contains("systemctl stop onix-deploy-rollback-") && !s.contains("--on-active=")
            })
    });
    assert!(
        !disarmed_after_rb_fail,
        "rollback timer must stay armed when explicit rollback fails"
    );
    Ok(())
}

fn write_unit_file(root: &Path, rel: &str, content: &str) -> Result<(), String> {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    fs::write(&full, content).map_err(|e| format!("write {}: {e}", full.display()))
}

#[test]
fn suicide_lint_catches_unsafe_session_restarts_and_allows_safe_configs() -> Result<(), String> {
    let td = TempDir::new("suicide-lint")?;

    // Case 1 (positive): changed rex.service without X-RestartIfChanged=false MUST fail closed.
    let cur1 = td.0.join("cur1");
    let tgt1 = td.0.join("tgt1");
    write_unit_file(
        &cur1,
        "etc/systemd/user/rex.service",
        "[Service]\nExecStart=/nix/store/aaa-rex/bin/rex server run\n",
    )?;
    write_unit_file(
        &tgt1,
        "etc/systemd/user/rex.service",
        "[Service]\nExecStart=/nix/store/bbb-rex/bin/rex server run\n",
    )?;
    let err1 = deploy_scripts::lint_session_restart_units(&cur1, &tgt1)
        .err()
        .ok_or_else(|| String::from("expected rex.service violation"))?;
    assert_eq!(err1.len(), 1);
    let diag1 = err1.first().map(|v| v.diagnostic()).unwrap_or_default();
    assert!(diag1.contains("rex.service"));
    assert!(diag1.contains("--allow-session-restart"));
    assert!(diag1.contains("restartIfChanged = false;"));

    let sh1 = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_session_restart_lint_script_with_current(
                &cur1.to_string_lossy(),
                &tgt1.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run sh1: {e}"))?;
    assert!(
        !sh1.status.success(),
        "shell lint must fail for unsafe rex.service"
    );
    let sh1_err = String::from_utf8_lossy(&sh1.stderr);
    assert!(sh1_err.contains("rex.service"));
    assert!(sh1_err.contains("--allow-session-restart"));
    assert!(sh1_err.contains("restartIfChanged = false;"));

    // Case 2 (positive): rex.service with ONLY X-StopIfChanged=false still fails closed.
    let tgt1_stop = td.0.join("tgt1-stop");
    write_unit_file(
        &tgt1_stop,
        "etc/systemd/user/rex.service",
        "[Service]\nX-StopIfChanged=false\nExecStart=/nix/store/bbb-rex/bin/rex server run\n",
    )?;
    assert!(deploy_scripts::lint_session_restart_units(&cur1, &tgt1_stop).is_err());

    // Case 3 (negative): rex.service changed WITH X-RestartIfChanged=false passes.
    let tgt2 = td.0.join("tgt2");
    write_unit_file(
        &tgt2,
        "etc/systemd/user/rex.service",
        "[Unit]\nX-RestartIfChanged=false\n[Service]\nExecStart=/nix/store/bbb-rex/bin/rex server run\n",
    )?;
    assert!(deploy_scripts::lint_session_restart_units(&cur1, &tgt2).is_ok());
    let sh2 = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_session_restart_lint_script_with_current(
                &cur1.to_string_lossy(),
                &tgt2.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run sh2: {e}"))?;
    assert!(
        sh2.status.success(),
        "shell lint should pass with X-RestartIfChanged=false: {}",
        String::from_utf8_lossy(&sh2.stderr)
    );

    // Case 4 (negative): rex.service unchanged without X-RestartIfChanged=false passes.
    let tgt3 = td.0.join("tgt3");
    write_unit_file(
        &tgt3,
        "etc/systemd/user/rex.service",
        "[Service]\nExecStart=/nix/store/aaa-rex/bin/rex server run\n",
    )?;
    assert!(deploy_scripts::lint_session_restart_units(&cur1, &tgt3).is_ok());
    let sh3 = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_session_restart_lint_script_with_current(
                &cur1.to_string_lossy(),
                &tgt3.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run sh3: {e}"))?;
    assert!(sh3.status.success(), "unchanged rex.service must pass");

    // Case 5 (negative + drop-in): sshd.service and tailscaled.service pass with X-StopIfChanged=false
    // including via NixOS drop-in overrides.conf; without it they fail closed.
    let cur_net = td.0.join("cur-net");
    let tgt_net_safe = td.0.join("tgt-net-safe");
    let tgt_net_unsafe = td.0.join("tgt-net-unsafe");
    write_unit_file(
        &cur_net,
        "etc/systemd/system/sshd.service",
        "[Service]\nExecStart=/nix/store/old-ssh/bin/sshd\n",
    )?;
    write_unit_file(
        &cur_net,
        "etc/systemd/system/tailscaled.service",
        "[Service]\nExecStart=/nix/store/old-ts/bin/tailscaled\n",
    )?;
    write_unit_file(
        &tgt_net_safe,
        "etc/systemd/system/sshd.service",
        "[Service]\nX-StopIfChanged=false\nExecStart=/nix/store/new-ssh/bin/sshd\n",
    )?;
    write_unit_file(
        &tgt_net_safe,
        "etc/systemd/system/tailscaled.service",
        "[Service]\nExecStart=/nix/store/new-ts/bin/tailscaled\n",
    )?;
    write_unit_file(
        &tgt_net_safe,
        "etc/systemd/system/tailscaled.service.d/overrides.conf",
        "[Service]\nX-StopIfChanged=false\n",
    )?;
    assert!(deploy_scripts::lint_session_restart_units(&cur_net, &tgt_net_safe).is_ok());
    let sh_safe = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_session_restart_lint_script_with_current(
                &cur_net.to_string_lossy(),
                &tgt_net_safe.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run sh_safe: {e}"))?;
    assert!(
        sh_safe.status.success(),
        "sshd/tailscaled with X-StopIfChanged=false must pass: {}",
        String::from_utf8_lossy(&sh_safe.stderr)
    );

    write_unit_file(
        &tgt_net_unsafe,
        "etc/systemd/system/sshd.service",
        "[Service]\nExecStart=/nix/store/new-ssh/bin/sshd\n",
    )?;
    write_unit_file(
        &tgt_net_unsafe,
        "etc/systemd/system/tailscaled.service",
        "[Service]\nExecStart=/nix/store/new-ts/bin/tailscaled\n",
    )?;
    let net_errs = deploy_scripts::lint_session_restart_units(&cur_net, &tgt_net_unsafe)
        .err()
        .ok_or_else(|| String::from("expected sshd + tailscaled violations"))?;
    assert_eq!(net_errs.len(), 2);
    let sh_unsafe = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_session_restart_lint_script_with_current(
                &cur_net.to_string_lossy(),
                &tgt_net_unsafe.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run sh_unsafe: {e}"))?;
    assert!(!sh_unsafe.status.success());
    let sh_unsafe_err = String::from_utf8_lossy(&sh_unsafe.stderr);
    assert!(sh_unsafe_err.contains("sshd.service"));
    assert!(sh_unsafe_err.contains("tailscaled.service"));

    Ok(())
}

#[test]
fn suicide_lint_blocks_switch_and_respects_allow_session_restart_override() -> Result<(), String> {
    let td = TempDir::new("lint-override")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;
    let denv = make_env(&no_which);

    // Without --allow-session-restart, failing suicide lint aborts BEFORE arming timer or switching.
    let mut runner_block = FakeRunner::new();
    runner_block.lint_rc = 1;
    let mut out_b = Vec::new();
    let mut err_b = Vec::new();
    let rc_b = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_block,
        &mut out_b,
        &mut err_b,
        &denv,
    );
    assert_eq!(rc_b, 1);
    let err_b_str = String::from_utf8_lossy(&err_b);
    assert!(err_b_str.contains("rex.service"));
    assert!(err_b_str.contains("--allow-session-restart"));
    assert!(err_b_str.contains("restartIfChanged = false;"));
    let touched_switch_or_timer = runner_block.calls.iter().any(|(cmd, inp)| {
        cmd.first().map(String::as_str) == Some("ssh")
            && inp.as_deref().is_some_and(|s| {
                s.contains("switch-to-configuration") || s.contains("onix-deploy-rollback-")
            })
    });
    assert!(
        !touched_switch_or_timer,
        "suicide lint failure must abort before arming rollback timer or switching"
    );

    // With --allow-session-restart, suicide lint is skipped and deploy succeeds.
    let mut runner_allow = FakeRunner::new();
    runner_allow.lint_rc = 1;
    let mut out_a = Vec::new();
    let mut err_a = Vec::new();
    let rc_a = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--allow-session-restart"),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_allow,
        &mut out_a,
        &mut err_a,
        &denv,
    );
    assert_eq!(rc_a, 0, "stderr: {}", String::from_utf8_lossy(&err_a));
    assert!(
        String::from_utf8_lossy(&err_a)
            .contains("skipping pre-switch session/transport suicide lint")
    );
    let ran_lint = runner_allow.calls.iter().any(|(cmd, inp)| {
        cmd.first().map(String::as_str) == Some("ssh")
            && inp
                .as_deref()
                .is_some_and(|s| s.contains("SUICIDE_LINT_FAIL:"))
    });
    assert!(!ran_lint, "--allow-session-restart must skip suicide lint");

    let guard = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.release_requests.len(), 2);
    Ok(())
}

fn add_onixos_inventory(repo: &str) -> Result<PathBuf, String> {
    let inv = Path::new(repo).join("onixos").join("inventory.ncl");
    if let Some(parent) = inv.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir onixos: {e}"))?;
    }
    fs::write(&inv, "{ machines = {} }\n").map_err(|e| format!("write inventory.ncl: {e}"))?;
    let add = Command::new("git")
        .args(["-C", repo, "add", "onixos/inventory.ncl"])
        .output()
        .map_err(|e| format!("git add inventory.ncl: {e}"))?;
    if !add.status.success() {
        return Err(format!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr)
        ));
    }
    let commit = Command::new("git")
        .args(["-C", repo, "commit", "-m", "add onixos inventory"])
        .output()
        .map_err(|e| format!("git commit inventory.ncl: {e}"))?;
    if !commit.status.success() {
        return Err(format!(
            "git commit failed: {}",
            String::from_utf8_lossy(&commit.stderr)
        ));
    }
    Ok(inv)
}

#[test]
fn onix_backend_dry_run_plan_and_cmd_args_with_and_without_ssh_target() -> Result<(), String> {
    let td = TempDir::new("onix-dry-run")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let inv = add_onixos_inventory(&repo)?;
    let inv_str = inv.to_string_lossy().into_owned();

    // Direct command builder checks
    assert_eq!(
        build_onix_deploy_cmd(&repo, "spark-1", "/usr/bin/onix", None),
        vec![
            String::from("/usr/bin/onix"),
            String::from("deploy"),
            String::from("--inventory"),
            inv_str.clone(),
            String::from("-y"),
            String::from("spark-1"),
        ]
    );
    assert_eq!(
        build_onix_deploy_cmd(&repo, "spark-1", "/usr/bin/onix", Some("root@10.0.0.9")),
        vec![
            String::from("/usr/bin/onix"),
            String::from("deploy"),
            String::from("--inventory"),
            inv_str.clone(),
            String::from("-y"),
            String::from("--target-host"),
            String::from("root@10.0.0.9"),
            String::from("spark-1"),
        ]
    );

    // Help text advertises auto|clan|raw|onix and --onix-bin
    let help = deploy_cli::parse_args_with_env(&[String::from("--help")], |_| None)
        .map_err(|e| e.message)?;
    let ParseOutcome::Help(help_text) = help else {
        return Err(String::from("expected help outcome"));
    };
    assert!(help_text.contains("auto|clan|raw|onix"));
    assert!(help_text.contains("--onix-bin"));

    let which_onix = |bin: &str| {
        if bin == "onix" || bin == "/opt/bin/onix" {
            Some(PathBuf::from("/opt/bin/onix"))
        } else {
            None
        }
    };
    let denv = make_env(&which_onix);
    let mut runner = FakeRunner::new();

    // Without --ssh-target
    let mut out1 = Vec::new();
    let mut err1 = Vec::new();
    let rc1 = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("onix"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out1,
        &mut err1,
        &denv,
    );
    assert_eq!(rc1, 0, "stderr: {}", String::from_utf8_lossy(&err1));
    let plan1 = String::from_utf8_lossy(&out1);
    assert!(plan1.contains("DRY-RUN DEPLOY PLAN for host=spark-1 (backend=onix)"));
    assert!(plan1.contains("pre-switch suicide lint via"));
    assert!(plan1.contains("capture PREV_GEN & baseline failed units"));
    assert!(plan1.contains(&format!(
        "onix deploy (build + transfer + activate): /opt/bin/onix deploy --inventory {inv_str} -y spark-1"
    )));
    assert!(!plan1.contains("--target-host"));
    assert!(!plan1.contains("nix-env -p /nix/var/nix/profiles/system"));
    assert!(plan1.contains("smoke via"));

    // With --ssh-target and explicit --onix-bin
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo,
            String::from("--backend=onix"),
            String::from("--onix-bin=/opt/bin/onix"),
            String::from("--ssh-target"),
            String::from("root@10.0.0.9"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out2,
        &mut err2,
        &denv,
    );
    assert_eq!(rc2, 0, "stderr: {}", String::from_utf8_lossy(&err2));
    let plan2 = String::from_utf8_lossy(&out2);
    assert!(plan2.contains(&format!(
        "onix deploy (build + transfer + activate): /opt/bin/onix deploy --inventory {inv_str} -y --target-host root@10.0.0.9 spark-1"
    )));
    assert!(plan2.contains("ssh -o BatchMode=yes root@10.0.0.9 sh -s"));
    Ok(())
}

#[test]
fn onix_backend_live_execution_preserves_claim_lint_smoke_and_receipt_lifecycle()
-> Result<(), String> {
    let td = TempDir::new("onix-live")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let inv = add_onixos_inventory(&repo)?;
    let receipt_dir = td.0.join("receipts");

    let mut initial = MockKilnState::new();
    initial.enable_control_plane = true;
    let srv = MockKilnServer::start(initial)?;

    let which_onix = |bin: &str| {
        if bin == "onix" {
            Some(PathBuf::from("/usr/local/bin/onix"))
        } else {
            None
        }
    };
    let denv = make_env(&which_onix);

    let mut runner = FakeRunner::new();
    runner.prev_gen = String::from("/var/lib/onixos/generations/41");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("onix"),
            String::from("--ssh-target"),
            String::from("root@10.0.0.9"),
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
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let out_str = String::from_utf8_lossy(&out);
    assert!(out_str.contains("CLAIMED spark-1 system"));
    assert!(out_str.contains("PAUSED spark-1"));
    assert!(out_str.contains("PREV_GEN /var/lib/onixos/generations/41"));
    assert!(out_str.contains("activated OnixOS generation"));
    assert!(out_str.contains("ALL CHECKS PASSED"));
    assert!(out_str.contains("RESUMED spark-1"));
    assert!(out_str.contains("RECEIPT "));
    assert!(out_str.contains("RELEASED spark-1 system"));

    // Verify exact ordering: suicide lint -> prev_gen -> onix deploy -> smoke
    let lint_idx = runner
        .calls
        .iter()
        .position(|(cmd, inp)| {
            cmd.first().map(String::as_str) == Some("ssh")
                && inp
                    .as_deref()
                    .is_some_and(|s| s.contains("SUICIDE_LINT_FAIL:"))
        })
        .ok_or_else(|| String::from("missing pre-switch suicide lint call"))?;
    let prev_idx = runner
        .calls
        .iter()
        .position(|(cmd, inp)| {
            cmd.first().map(String::as_str) == Some("ssh")
                && inp.as_deref().is_some_and(|s| s.contains("PRE_FAILED:"))
        })
        .ok_or_else(|| String::from("missing prev_gen call"))?;
    let deploy_idx = runner
        .calls
        .iter()
        .position(|(cmd, _)| {
            cmd == &[
                String::from("/usr/local/bin/onix"),
                String::from("deploy"),
                String::from("--inventory"),
                inv.to_string_lossy().into_owned(),
                String::from("-y"),
                String::from("--target-host"),
                String::from("root@10.0.0.9"),
                String::from("spark-1"),
            ]
        })
        .ok_or_else(|| format!("missing onix deploy call in {:?}", runner.calls))?;
    let smoke_idx = runner
        .calls
        .iter()
        .position(|(cmd, inp)| {
            cmd.first().map(String::as_str) == Some("ssh")
                && inp
                    .as_deref()
                    .is_some_and(|s| s.contains("systemctl --failed") && !s.contains("PRE_FAILED:"))
        })
        .ok_or_else(|| String::from("missing smoke call"))?;
    assert!(lint_idx < prev_idx);
    assert!(prev_idx < deploy_idx);
    assert!(deploy_idx < smoke_idx);

    // Ensure no NixOS nix-env/switch-to-configuration calls were made
    let ran_nix_cmd = runner.calls.iter().any(|(cmd, inp)| {
        cmd.first().map(String::as_str) == Some("nix")
            || inp
                .as_deref()
                .is_some_and(|s| s.contains("switch-to-configuration"))
    });
    assert!(
        !ran_nix_cmd,
        "onix backend must not run nix or switch-to-configuration"
    );

    // Verify receipt was written with OnixOS prev_gen
    let receipt_entries: Vec<PathBuf> = fs::read_dir(&receipt_dir)
        .map_err(|e| format!("read_dir receipts: {e}"))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    assert_eq!(receipt_entries.len(), 1);
    let receipt_path = receipt_entries
        .first()
        .ok_or_else(|| String::from("missing receipt file"))?;
    let receipt_json: Value = serde_json::from_str(
        &fs::read_to_string(receipt_path).map_err(|e| format!("read receipt: {e}"))?,
    )
    .map_err(|e| format!("parse receipt: {e}"))?;
    assert_eq!(
        receipt_json.get("host").and_then(Value::as_str),
        Some("spark-1")
    );
    assert_eq!(
        receipt_json.get("prev_gen").and_then(Value::as_str),
        Some("/var/lib/onixos/generations/41")
    );
    assert_eq!(
        receipt_json.get("smoke_passed").and_then(Value::as_bool),
        Some(true)
    );

    // Verify Kiln claim lifecycle
    let guard = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.acquire_requests.len(), 1);
    assert_eq!(guard.pause_requests, vec!["spark-1"]);
    assert_eq!(guard.resume_requests, vec!["spark-1"]);
    assert_eq!(guard.release_requests.len(), 1);
    drop(guard);

    // Verify suicide lint failure blocks onix deploy and releases claim
    let mut lint_fail_runner = FakeRunner::new();
    lint_fail_runner.lint_rc = 1;
    let mut out_lf = Vec::new();
    let mut err_lf = Vec::new();
    let rc_lf = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("onix"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut lint_fail_runner,
        &mut out_lf,
        &mut err_lf,
        &denv,
    );
    assert_eq!(rc_lf, 1);
    assert!(
        !lint_fail_runner
            .calls
            .iter()
            .any(|(cmd, _)| cmd.get(1).map(String::as_str) == Some("deploy")),
        "suicide lint failure must abort before invoking onix deploy"
    );
    let guard2 = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard2.release_requests.len(), 2);
    Ok(())
}

#[test]
fn onix_backend_fails_closed_when_binary_or_inventory_missing() -> Result<(), String> {
    let td = TempDir::new("onix-fail-closed")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let mut runner = FakeRunner::new();

    // 1. Missing `onix` binary -> exit 2
    let denv_missing_bin = make_env(&no_which);
    let mut out1 = Vec::new();
    let mut err1 = Vec::new();
    let rc1 = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("onix"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out1,
        &mut err1,
        &denv_missing_bin,
    );
    assert_eq!(rc1, 2);
    let err1_str = String::from_utf8_lossy(&err1);
    assert!(err1_str.contains("--backend onix requested"));
    assert!(err1_str.contains("\"onix\""));

    // 2. Present `onix` binary, missing `<repo>/onixos/inventory.ncl` -> exit 2
    let which_onix = |bin: &str| (bin == "onix").then(|| PathBuf::from("/usr/bin/onix"));
    let denv_present_bin = make_env(&which_onix);
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_env(
        &[
            String::from("spark-1"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("onix"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out2,
        &mut err2,
        &denv_present_bin,
    );
    assert_eq!(rc2, 2);
    let err2_str = String::from_utf8_lossy(&err2);
    assert!(err2_str.contains("inventory.ncl"));
    Ok(())
}

#[test]
fn raw_backend_nix_copy_missing_nix_store_emits_onixos_hint() -> Result<(), String> {
    let td = TempDir::new("raw-onixos-hint")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;
    let denv = make_env(&no_which);

    let mut runner = FakeRunner::new();
    runner.copy_rc = 1;
    runner.copy_stderr = String::from(
        "sh: line 1: nix-store: command not found\nerror: cannot connect to 'root@spark-1'\n",
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("spark-1"),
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
    let err_str = String::from_utf8_lossy(&err);
    assert!(
        err_str.contains("Nix-free OnixOS host"),
        "expected OnixOS hint in stderr: {err_str}"
    );
    assert!(
        err_str.contains("--backend onix"),
        "expected --backend onix hint in stderr: {err_str}"
    );

    let guard = srv
        .state
        .0
        .lock()
        .map_err(|_| String::from("lock poisoned"))?;
    assert_eq!(guard.release_requests.len(), 1);
    Ok(())
}

#[test]
fn onix_session_restart_lint_script_checks_active_host_units() -> Result<(), String> {
    let td = TempDir::new("onix-lint-sh")?;
    let unsafe_root = td.0.join("unsafe");
    let safe_root = td.0.join("safe");
    write_unit_file(
        &unsafe_root,
        "etc/systemd/user/rex.service",
        "[Service]\nExecStart=/usr/bin/rex server run\n",
    )?;
    let out_bad = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_onix_session_restart_lint_script_with_current(
                &unsafe_root.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run onix lint bad: {e}"))?;
    assert!(!out_bad.status.success());
    let bad_err = String::from_utf8_lossy(&out_bad.stderr);
    assert!(bad_err.contains("SUICIDE_LINT_FAIL:etc/systemd/user/rex.service"));
    assert!(bad_err.contains("--allow-session-restart"));

    write_unit_file(
        &safe_root,
        "etc/systemd/user/rex.service",
        "[Unit]\nX-RestartIfChanged=false\n[Service]\nExecStart=/usr/bin/rex server run\n",
    )?;
    write_unit_file(
        &safe_root,
        "etc/systemd/system/sshd.service",
        "[Service]\nX-StopIfChanged=false\nExecStart=/usr/sbin/sshd\n",
    )?;
    let out_good = Command::new("sh")
        .arg("-c")
        .arg(
            deploy_scripts::build_onix_session_restart_lint_script_with_current(
                &safe_root.to_string_lossy(),
            ),
        )
        .output()
        .map_err(|e| format!("run onix lint good: {e}"))?;
    assert!(
        out_good.status.success(),
        "expected safe OnixOS units to pass: {}",
        String::from_utf8_lossy(&out_good.stderr)
    );
    Ok(())
}

#[test]
fn parse_systemd_exec_start_path_handles_structured_plain_quotes_and_path_flags()
-> Result<(), String> {
    // Regression: argv[] flags containing `path=` (--config-path=...) must NOT overwrite header `path=`.
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path(
            "{ path=/nix/store/abc-vault/bin/aspen-vault ; argv[]=/nix/store/abc-vault/bin/aspen-vault serve --config-path=/etc/vault.toml ; ignore_errors=no ; pid=1234 }"
        )
        .as_deref(),
        Some("/nix/store/abc-vault/bin/aspen-vault")
    );
    // Regression: plain ExecStart with `--socket-path=...` must return the binary, not the flag value.
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path(
            "-+/nix/store/xyz-agent/bin/onix-creds-agent --socket-path=/run/foo.sock"
        )
        .as_deref(),
        Some("/nix/store/xyz-agent/bin/onix-creds-agent")
    );
    // Quoted paths (both plain and structured) have surrounding quotes stripped.
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path(
            "\"/nix/store/abc/bin/my daemon\" --config-path=/etc/a.toml"
        )
        .as_deref(),
        Some("/nix/store/abc/bin/my daemon")
    );
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path("-'/nix/store/abc/bin/single-quoted' --flag")
            .as_deref(),
        Some("/nix/store/abc/bin/single-quoted")
    );
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path(
            "{ path=\"/nix/store/abc/bin/quoted-struct\" ; argv[]=/nix/store/abc/bin/quoted-struct --config-path=/etc/x }"
        )
        .as_deref(),
        Some("/nix/store/abc/bin/quoted-struct")
    );
    assert_eq!(
        deploy_scripts::parse_systemd_exec_start_path("   \n  "),
        None
    );

    // Verify shell `parse_exec_start_path` matches the exact same regressions under POSIX sh.
    let helper_script = deploy_scripts::build_live_binary_identity_script(&[], 1, false, true);
    let check_shell = |input: &str, expected: &str| -> Result<(), String> {
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "{helper_script}\nparse_exec_start_path \"$TEST_INPUT\"\n"
            ))
            .env("TEST_INPUT", input)
            .output()
            .map_err(|e| format!("run parse_exec_start_path: {e}"))?;
        assert!(
            out.status.success(),
            "shell parser failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
        Ok(())
    };
    check_shell(
        "{ path=/nix/store/abc-vault/bin/aspen-vault ; argv[]=/nix/store/abc-vault/bin/aspen-vault --config-path=/etc/vault.toml ; }",
        "/nix/store/abc-vault/bin/aspen-vault",
    )?;
    check_shell(
        "-+/nix/store/xyz-agent/bin/onix-creds-agent --socket-path=/run/foo.sock",
        "/nix/store/xyz-agent/bin/onix-creds-agent",
    )?;
    check_shell(
        "\"/nix/store/abc/bin/my daemon\" --config-path=/etc/a.toml",
        "/nix/store/abc/bin/my daemon",
    )?;
    check_shell(
        "-'/nix/store/abc/bin/single-quoted' --flag",
        "/nix/store/abc/bin/single-quoted",
    )?;
    Ok(())
}

#[test]
fn smoke_script_verifies_live_binary_identity_restarts_once_and_fails_closed() -> Result<(), String>
{
    let smoke_post = build_smoke_script("aspen3", &[], false, true);
    let smoke_ro = build_smoke_script("aspen3", &[], false, false);
    for unit in deploy_scripts::LIVE_BINARY_IDENTITY_UNITS {
        assert!(
            smoke_post.contains(unit),
            "smoke script must check live binary identity for {unit}"
        );
    }
    assert!(smoke_post.contains("BIN_VERIFY_ALLOW_RESTART=1"));
    assert!(smoke_ro.contains("BIN_VERIFY_ALLOW_RESTART=0"));
    assert!(smoke_post.contains("systemctl show -p LoadState -p ActiveState --value --"));
    assert!(smoke_post.contains("systemctl show -p ExecStart --value --"));
    assert!(smoke_post.contains("systemctl show -p MainPID --value --"));
    assert!(smoke_post.contains("systemctl restart --"));
    assert!(smoke_post.contains("readlink -e --"));

    let td = TempDir::new("bin-identity")?;
    let mock_bin = td.0.join("bin");
    let proc_root = td.0.join("proc");
    let bins_dir = td.0.join("store");
    fs::create_dir_all(&mock_bin).map_err(|e| format!("mkdir bin: {e}"))?;
    fs::create_dir_all(&bins_dir).map_err(|e| format!("mkdir store: {e}"))?;

    let old_bin = bins_dir.join("kiln2-old");
    let new_bin = bins_dir.join("kiln2-new");
    let wrapper_bin = bins_dir.join("kiln2-wrapper");
    fs::write(&old_bin, b"\x7fELF-old").map_err(|e| format!("write old_bin: {e}"))?;
    fs::write(&new_bin, b"\x7fELF-new").map_err(|e| format!("write new_bin: {e}"))?;
    fs::write(&wrapper_bin, "#!/bin/sh\necho custom wrapper\n")
        .map_err(|e| format!("write wrapper_bin: {e}"))?;

    let pid_old_dir = proc_root.join("1001");
    let pid_new_dir = proc_root.join("2002");
    let pid_unreadable_dir = proc_root.join("3003");
    fs::create_dir_all(&pid_old_dir).map_err(|e| format!("mkdir proc 1001: {e}"))?;
    fs::create_dir_all(&pid_new_dir).map_err(|e| format!("mkdir proc 2002: {e}"))?;
    fs::create_dir_all(&pid_unreadable_dir).map_err(|e| format!("mkdir proc 3003: {e}"))?;

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&old_bin, pid_old_dir.join("exe"))
            .map_err(|e| format!("symlink old exe: {e}"))?;
        std::os::unix::fs::symlink(&new_bin, pid_new_dir.join("exe"))
            .map_err(|e| format!("symlink new exe: {e}"))?;
    }

    let state_file = td.0.join("restarted.count");
    let poll_file = td.0.join("poll.count");
    let mode_file = td.0.join("mock.mode");
    let mock_sc = mock_bin.join("systemctl");
    let mock_script = format!(
        "#!/bin/sh\n\
         STATE_FILE=\"{}\"\n\
         POLL_FILE=\"{}\"\n\
         MODE=\"$(cat \"{}\" 2>/dev/null || echo match)\"\n\
         cmd=\"$1\"; shift\n\
         case \"$cmd\" in\n\
           is-active)\n\
             # Expect --quiet -- <unit>\n\
             unit=\"$3\"\n\
             if [ \"$unit\" = \"kiln2.service\" ]; then exit 0; fi\n\
             exit 3\n\
             ;;\n\
           show)\n\
             # Extract last argument (after `--`) as unit name\n\
             unit=\"\"; for a in \"$@\"; do unit=\"$a\"; done\n\
             case \"$*\" in\n\
               *LoadState*ActiveState*)\n\
                 if [ \"$unit\" != \"kiln2.service\" ]; then\n\
                   printf 'not-found\\ninactive\\n'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"$MODE\" = \"failed\" ]; then\n\
                   printf 'loaded\\nfailed\\n'\n\
                 elif [ \"$MODE\" = \"activating\" ]; then\n\
                   p=\"$(cat \"$POLL_FILE\" 2>/dev/null || echo 0)\"\n\
                   echo $((p + 1)) > \"$POLL_FILE\"\n\
                   if [ \"$p\" -ge 1 ]; then printf 'loaded\\nactive\\n'; else printf 'loaded\\nactivating\\n'; fi\n\
                 else\n\
                   printf 'loaded\\nactive\\n'\n\
                 fi\n\
                 exit 0\n\
                 ;;\n\
               *ExecStart*)\n\
                 if [ \"$MODE\" = \"wrapper\" ]; then\n\
                   printf '{{ path={} ; argv[]={} --config-path=/etc/x ; ignore_errors=no }}\\n'\n\
                 else\n\
                   printf '{{ path={} ; argv[]={} run --config-path=/etc/kiln.toml ; ignore_errors=no }}\\n'\n\
                 fi\n\
                 exit 0\n\
                 ;;\n\
               *MainPID*)\n\
                 restarts=\"$(cat \"$STATE_FILE\" 2>/dev/null || echo 0)\"\n\
                 if [ \"$MODE\" = \"match\" ] || [ \"$MODE\" = \"activating\" ]; then\n\
                   echo 2002\n\
                 elif [ \"$MODE\" = \"unreadable\" ]; then\n\
                   echo 3003\n\
                 elif [ \"$MODE\" = \"recover\" ]; then\n\
                   if [ \"$restarts\" -ge 1 ]; then echo 2002; else echo 1001; fi\n\
                 else\n\
                   echo 1001\n\
                 fi\n\
                 exit 0\n\
                 ;;\n\
             esac\n\
             ;;\n\
           restart)\n\
             n=\"$(cat \"$STATE_FILE\" 2>/dev/null || echo 0)\"\n\
             echo $((n + 1)) > \"$STATE_FILE\"\n\
             exit 0\n\
             ;;\n\
         esac\n\
         exit 0\n",
        state_file.display(),
        poll_file.display(),
        mode_file.display(),
        wrapper_bin.display(),
        wrapper_bin.display(),
        new_bin.display(),
        new_bin.display(),
    );
    fs::write(&mock_sc, mock_script).map_err(|e| format!("write mock systemctl: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_sc, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod mock systemctl: {e}"))?;
    }

    let verify_script = deploy_scripts::build_live_binary_identity_script(
        deploy_scripts::LIVE_BINARY_IDENTITY_UNITS,
        2,
        true,
        true,
    );
    let verify_script_readonly = deploy_scripts::build_live_binary_identity_script(
        deploy_scripts::LIVE_BINARY_IDENTITY_UNITS,
        2,
        false,
        true,
    );
    let base_path = env::var("PATH").unwrap_or_else(|_| String::from("/bin:/usr/bin"));
    let test_path = format!("{}:{base_path}", mock_bin.display());

    // Case 1: Matching live binary -> passes with zero restarts (and inactive units skipped).
    fs::write(&mode_file, "match").map_err(|e| format!("write mode match: {e}"))?;
    let _ = fs::remove_file(&state_file);
    let out1 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run match case: {e}"))?;
    assert!(
        out1.status.success(),
        "expected match pass: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(!state_file.exists(), "must not restart when binary matches");
    assert!(
        String::from_utf8_lossy(&out1.stdout)
            .contains("OK   live binary identity verified for kiln2.service")
    );

    // Case 2: Mismatched binary recovers after single restart -> passes, restart count == 1.
    fs::write(&mode_file, "recover").map_err(|e| format!("write mode recover: {e}"))?;
    let _ = fs::remove_file(&state_file);
    let out2 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run recover case: {e}"))?;
    assert!(
        out2.status.success(),
        "expected recovery pass: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        fs::read_to_string(&state_file)
            .map_err(|e| format!("read restart count: {e}"))?
            .trim(),
        "1",
        "must restart exactly once"
    );
    assert!(String::from_utf8_lossy(&out2.stderr).contains("restarting kiln2.service once"));
    assert!(
        String::from_utf8_lossy(&out2.stdout)
            .contains("OK   live binary identity verified for kiln2.service after restart")
    );

    // Case 3: Persistent mismatch after restart -> fails closed (exit 1 -> triggers rollback).
    fs::write(&mode_file, "persist").map_err(|e| format!("write mode persist: {e}"))?;
    let _ = fs::remove_file(&state_file);
    let out3 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run persist case: {e}"))?;
    assert!(
        !out3.status.success(),
        "persistent mismatch must fail closed"
    );
    assert_eq!(
        fs::read_to_string(&state_file)
            .map_err(|e| format!("read persist restart count: {e}"))?
            .trim(),
        "1",
        "must restart at most once before failing closed"
    );
    assert!(
        String::from_utf8_lossy(&out3.stderr)
            .contains("binary-identity mismatch persisted for kiln2.service")
    );

    // Case 4 (Regression #3): Read-only `--smoke-only` mode MUST fail closed WITHOUT restarting.
    fs::write(&mode_file, "recover").map_err(|e| format!("write mode ro: {e}"))?;
    let _ = fs::remove_file(&state_file);
    let out4 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script_readonly)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run readonly case: {e}"))?;
    assert!(
        !out4.status.success(),
        "read-only smoke must fail on mismatch"
    );
    assert!(
        !state_file.exists(),
        "read-only --smoke-only MUST NOT call systemctl restart"
    );
    assert!(
        String::from_utf8_lossy(&out4.stderr).contains("read-only smoke mode; restart suppressed")
    );

    // Case 5 (Regression #3): Unreadable `/proc/<pid>/exe` reports explicit diagnostic without restart.
    fs::write(&mode_file, "unreadable").map_err(|e| format!("write mode unreadable: {e}"))?;
    let _ = fs::remove_file(&state_file);
    let out5 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run unreadable case: {e}"))?;
    assert!(!out5.status.success());
    assert!(
        !state_file.exists(),
        "must not restart when /proc/pid/exe is unreadable"
    );
    assert!(String::from_utf8_lossy(&out5.stderr).contains("cannot read"));

    // Case 6 (Regression #6): `failed` unit fails closed; `activating` waits and passes; `#!` wrapper skips cleanly.
    fs::write(&mode_file, "failed").map_err(|e| format!("write mode failed: {e}"))?;
    let out6 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run failed case: {e}"))?;
    assert!(!out6.status.success());
    assert!(String::from_utf8_lossy(&out6.stderr).contains("failed state"));

    fs::write(&mode_file, "activating").map_err(|e| format!("write mode activating: {e}"))?;
    let _ = fs::remove_file(&poll_file);
    let out7 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run activating case: {e}"))?;
    assert!(
        out7.status.success(),
        "activating unit should settle to active and pass: {}",
        String::from_utf8_lossy(&out7.stderr)
    );

    fs::write(&mode_file, "wrapper").map_err(|e| format!("write mode wrapper: {e}"))?;
    let out8 = Command::new("sh")
        .arg("-c")
        .arg(&verify_script)
        .env("PATH", &test_path)
        .env("ONIX_DEPLOY_PROC_ROOT", &proc_root)
        .output()
        .map_err(|e| format!("run wrapper case: {e}"))?;
    assert!(
        out8.status.success(),
        "#! wrapper script should warn and skip instead of falsely failing: {}",
        String::from_utf8_lossy(&out8.stderr)
    );
    assert!(String::from_utf8_lossy(&out8.stderr).contains("#! wrapper script"));
    Ok(())
}

fn sample_healthy_raft_snapshot() -> deploy_scripts::RaftClusterSnapshot {
    let mut health = std::collections::BTreeMap::new();
    health.insert(
        String::from("aspen1"),
        deploy_scripts::RaftHostHealth::healthy(),
    );
    health.insert(
        String::from("aspen3"),
        deploy_scripts::RaftHostHealth::healthy(),
    );
    health.insert(
        String::from("britton-desktop"),
        deploy_scripts::RaftHostHealth::healthy(),
    );
    deploy_scripts::RaftClusterSnapshot {
        leader: Some(String::from("britton-desktop")),
        ambiguous_leaders: Vec::new(),
        voters: vec![
            String::from("britton-desktop"),
            String::from("aspen3"),
            String::from("aspen1"),
        ],
        has_quorum: true,
        leader_ready: true,
        control_plane_healthy: Some(true),
        isolated: false,
        apply_halted: None,
        per_host_health: health,
    }
}

#[test]
fn raft_rolling_planner_orders_followers_first_leader_last_and_fails_closed() -> Result<(), String>
{
    let snap = sample_healthy_raft_snapshot();

    // Followers-first, leader-last even when caller lists leader first.
    let plan = plan_raft_rolling_deploy(
        &[
            String::from("britton-desktop"),
            String::from("aspen3"),
            String::from("aspen1"),
        ],
        &snap,
    )
    .map_err(|e| e.message)?;
    assert_eq!(plan.leader, "britton-desktop");
    assert_eq!(
        plan.steps,
        vec![
            deploy_scripts::RaftRollStep {
                host: String::from("aspen1"),
                role: deploy_scripts::RaftRollRole::Follower,
            },
            deploy_scripts::RaftRollStep {
                host: String::from("aspen3"),
                role: deploy_scripts::RaftRollRole::Follower,
            },
            deploy_scripts::RaftRollStep {
                host: String::from("britton-desktop"),
                role: deploy_scripts::RaftRollRole::Leader,
            },
        ]
    );

    // Empty target list defaults to all voters in followers-first, leader-last order.
    let default_plan = plan_raft_rolling_deploy(&[], &snap).map_err(|e| e.message)?;
    assert_eq!(default_plan.steps, plan.steps);

    // Single-host leader check: allowed when quorum holds & all voters healthy.
    let single_leader = plan_raft_rolling_deploy(&[String::from("britton-desktop")], &snap)
        .map_err(|e| e.message)?;
    assert_eq!(
        single_leader.steps,
        vec![deploy_scripts::RaftRollStep {
            host: String::from("britton-desktop"),
            role: deploy_scripts::RaftRollRole::Leader,
        }]
    );

    // Single-host leader check FAILS CLOSED if any follower voter is degraded!
    let mut degraded_follower = snap.clone();
    degraded_follower.per_host_health.insert(
        String::from("aspen1"),
        deploy_scripts::RaftHostHealth::unhealthy("unreachable"),
    );
    let err_deg = plan_raft_rolling_deploy(&[String::from("britton-desktop")], &degraded_follower)
        .err()
        .ok_or_else(|| String::from("expected degraded voter abort"))?;
    assert!(err_deg.message.contains("aspen1"));
    assert!(err_deg.message.contains("unhealthy"));

    // Quorum loss aborts fail closed.
    let mut no_quorum = snap.clone();
    no_quorum.has_quorum = false;
    let err_q = plan_raft_rolling_deploy(&[], &no_quorum)
        .err()
        .ok_or_else(|| String::from("expected quorum loss abort"))?;
    assert!(err_q.message.contains("has_quorum=false"));

    // Missing leader aborts fail closed.
    let mut no_leader = snap.clone();
    no_leader.leader = None;
    let err_nl = plan_raft_rolling_deploy(&[], &no_leader)
        .err()
        .ok_or_else(|| String::from("expected missing leader abort"))?;
    assert!(err_nl.message.contains("no elected leader"));

    // Ambiguous leaders abort fail closed.
    let mut split = snap.clone();
    split.ambiguous_leaders = vec![String::from("britton-desktop"), String::from("aspen3")];
    let err_amb = plan_raft_rolling_deploy(&[], &split)
        .err()
        .ok_or_else(|| String::from("expected ambiguous leader abort"))?;
    assert!(err_amb.message.contains("ambiguous"));

    // Inter-step gate checks quorum + upgraded host health.
    assert!(check_raft_rolling_step_gate("aspen1", &snap).is_ok());
    assert!(check_raft_rolling_step_gate("aspen1", &no_quorum).is_err());
    assert!(check_raft_rolling_step_gate("aspen1", &degraded_follower).is_err());
    let mut missing_host = snap;
    missing_host.per_host_health.remove("aspen1");
    assert!(check_raft_rolling_step_gate("aspen1", &missing_host).is_err());
    Ok(())
}

#[test]
fn raft_rolling_dry_run_live_order_and_inter_step_quorum_gate_abort() -> Result<(), String> {
    let td = TempDir::new("raft-rolling")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");

    let healthy_cluster = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    });
    let healthy_machines = json!({
        "machines": [
            {"machine": "britton-desktop", "health": "available"},
            {"machine": "aspen3", "health": "available"},
            {"machine": "aspen1", "health": "available"}
        ]
    });

    // 1. Dry-run prints deterministic followers-first, leader-last rolling plan.
    let mut st_ok = MockKilnState::new();
    st_ok.default_health_response = Some(healthy_cluster.clone());
    st_ok.default_machines_response = Some(healthy_machines.clone());
    let srv_ok = MockKilnServer::start(st_ok)?;

    let mut runner_dry = FakeRunner::new();
    let denv = make_env(&no_which);
    let mut out_dry = Vec::new();
    let mut err_dry = Vec::new();
    let rc_dry = run_with_env(
        &[
            String::from("--raft-rolling"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_ok.url.clone(),
            String::from("--dry-run"),
        ],
        &mut runner_dry,
        &mut out_dry,
        &mut err_dry,
        &denv,
    );
    assert_eq!(rc_dry, 0, "stderr: {}", String::from_utf8_lossy(&err_dry));
    let dry_str = String::from_utf8_lossy(&out_dry);
    assert!(dry_str.contains("DRY-RUN RAFT-ROLLING DEPLOY PLAN"));
    assert!(dry_str.contains("aspen1 -> aspen3 -> britton-desktop"));
    assert!(dry_str.contains("1. deploy aspen1 [role=follower]"));
    assert!(dry_str.contains("2. deploy aspen3 [role=follower]"));
    assert!(dry_str.contains("3. deploy britton-desktop [role=leader]"));

    // 2. Live execution deploys followers first, leader last, gating quorum between each host.
    let mut runner_live = FakeRunner::new();
    let mut out_live = Vec::new();
    let mut err_live = Vec::new();
    let rc_live = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--raft-rolling"),
            String::from("--raft-hosts"),
            String::from("aspen3,aspen1"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_ok.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_live,
        &mut out_live,
        &mut err_live,
        &denv,
    );
    assert_eq!(rc_live, 0, "stderr: {}", String::from_utf8_lossy(&err_live));
    let live_str = String::from_utf8_lossy(&out_live);
    assert!(live_str.contains("RAFT_ROLLING_COMPLETE order=aspen1,aspen3,britton-desktop"));
    {
        let guard = srv_ok
            .state
            .0
            .lock()
            .map_err(|_| String::from("lock poisoned"))?;
        let scopes: Vec<String> = guard
            .acquire_requests
            .iter()
            .filter_map(|v| {
                let first = v.get("scopes")?.as_array()?.first()?.as_object()?;
                Some(format!(
                    "{} {}",
                    first.get("target")?.as_str()?,
                    first.get("unit")?.as_str()?
                ))
            })
            .collect();
        assert_eq!(
            scopes,
            vec![
                String::from("aspen1 system"),
                String::from("aspen3 system"),
                String::from("britton-desktop system"),
            ],
            "hosts must be claimed and deployed strictly followers-first, leader-last"
        );
    }

    // 3. Inter-step quorum loss after first follower HALTS before touching second follower or leader.
    let mut st_halt = MockKilnState::new();
    // 1st health check (initial plan) succeeds; 2nd health check (after aspen1) loses quorum.
    st_halt.health_responses.push_back(healthy_cluster);
    st_halt.health_responses.push_back(json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": false,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    }));
    st_halt.default_machines_response = Some(healthy_machines);
    let srv_halt = MockKilnServer::start(st_halt)?;

    let mut runner_halt = FakeRunner::new();
    let mut out_halt = Vec::new();
    let mut err_halt = Vec::new();
    let rc_halt = run_with_env(
        &[
            String::from("--raft-rolling"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_halt.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_halt,
        &mut out_halt,
        &mut err_halt,
        &denv,
    );
    assert_ne!(rc_halt, 0, "quorum loss after step 1 must halt rollout");
    assert!(
        String::from_utf8_lossy(&err_halt).contains("has_quorum=false"),
        "stderr should cite quorum loss: {}",
        String::from_utf8_lossy(&err_halt)
    );
    {
        let guard = srv_halt
            .state
            .0
            .lock()
            .map_err(|_| String::from("lock poisoned"))?;
        let scopes: Vec<String> = guard
            .acquire_requests
            .iter()
            .filter_map(|v| {
                let first = v.get("scopes")?.as_array()?.first()?.as_object()?;
                Some(format!(
                    "{} {}",
                    first.get("target")?.as_str()?,
                    first.get("unit")?.as_str()?
                ))
            })
            .collect();
        assert_eq!(
            scopes,
            vec![String::from("aspen1 system")],
            "must NOT advance to aspen3 or leader britton-desktop after quorum loss"
        );
    }

    // 4. Combining --raft-rolling with --fleet-canary fails closed (exit 2).
    let mut out_conflict = Vec::new();
    let mut err_conflict = Vec::new();
    let rc_conflict = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--raft-rolling"),
            String::from("--fleet-canary"),
            String::from("--repo"),
            repo.clone(),
        ],
        &mut runner_halt,
        &mut out_conflict,
        &mut err_conflict,
        &denv,
    );
    assert_eq!(rc_conflict, 2);

    // 5. Explicit empty `--raft-hosts ""` or `" , "` MUST fail closed with exit 2 (never expand to all voters).
    for bad_hosts in ["", " , "] {
        let mut out_empty = Vec::new();
        let mut err_empty = Vec::new();
        let rc_empty = run_with_env(
            &[
                String::from("--raft-rolling"),
                String::from("--raft-hosts"),
                String::from(bad_hosts),
                String::from("--repo"),
                repo.clone(),
                String::from("--claims-url"),
                srv_ok.url.clone(),
                String::from("--dry-run"),
            ],
            &mut runner_halt,
            &mut out_empty,
            &mut err_empty,
            &denv,
        );
        assert_eq!(
            rc_empty,
            2,
            "expected exit 2 for --raft-hosts {bad_hosts:?}, stderr: {}",
            String::from_utf8_lossy(&err_empty)
        );
        assert!(String::from_utf8_lossy(&err_empty).contains("invalid --raft-hosts"));
    }

    // 6. Mid-rollout leadership transfer re-plans remaining hosts (followers first, NEW leader last).
    let mut st_xfer = MockKilnState::new();
    let leader_bd = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    });
    let leader_aspen3 = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "follower",
                "leader_id": "aspen3",
                "leader_ready": false,
                "has_quorum": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    });
    // Initial plan sees britton-desktop as leader; after upgrading aspen1, leadership transfers to aspen3.
    st_xfer.health_responses.push_back(leader_bd);
    st_xfer.default_health_response = Some(leader_aspen3);
    st_xfer.default_machines_response = Some(json!({
        "machines": [
            {"machine": "britton-desktop", "health": "available"},
            {"machine": "aspen3", "health": "available"},
            {"machine": "aspen1", "health": "available"}
        ]
    }));
    let srv_xfer = MockKilnServer::start(st_xfer)?;
    let mut runner_xfer = FakeRunner::new();
    let mut out_xfer = Vec::new();
    let mut err_xfer = Vec::new();
    let rc_xfer = run_with_env(
        &[
            String::from("--raft-rolling"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv_xfer.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut runner_xfer,
        &mut out_xfer,
        &mut err_xfer,
        &denv,
    );
    assert_eq!(rc_xfer, 0, "stderr: {}", String::from_utf8_lossy(&err_xfer));
    let xfer_out = String::from_utf8_lossy(&out_xfer);
    assert!(xfer_out.contains(
        "RAFT_ROLLING_REPLAN previous_leader=britton-desktop new_leader=aspen3 remaining=britton-desktop,aspen3"
    ));
    assert!(xfer_out.contains("RAFT_ROLLING_COMPLETE order=aspen1,britton-desktop,aspen3"));
    {
        let guard = srv_xfer
            .state
            .0
            .lock()
            .map_err(|_| String::from("lock poisoned"))?;
        let scopes: Vec<String> = guard
            .acquire_requests
            .iter()
            .filter_map(|v| {
                let first = v.get("scopes")?.as_array()?.first()?.as_object()?;
                Some(format!(
                    "{} {}",
                    first.get("target")?.as_str()?,
                    first.get("unit")?.as_str()?
                ))
            })
            .collect();
        assert_eq!(
            scopes,
            vec![
                String::from("aspen1 system"),
                String::from("britton-desktop system"),
                String::from("aspen3 system"),
            ],
            "after leadership transfer to aspen3, britton-desktop (now follower) must deploy before new leader aspen3"
        );
    }
    Ok(())
}

#[test]
fn raft_snapshot_fails_closed_on_unhealthy_cp_isolated_and_merges_health_with_and()
-> Result<(), String> {
    let machines_all_ok = json!({
        "machines": [
            {"machine": "britton-desktop", "health": "available"},
            {"machine": "aspen3", "health": "available"},
            {"machine": "aspen1", "health": "available"}
        ]
    });

    // 1. control_plane.healthy = false MUST fail closed even when /v1/machines lists self_node as available.
    let cp_unhealthy = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": false,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    });
    let snap_cp = parse_raft_cluster_snapshot(&cp_unhealthy, Some(&machines_all_ok))
        .map_err(|e| e.message)?;
    assert_eq!(snap_cp.control_plane_healthy, Some(false));
    assert_eq!(
        snap_cp
            .per_host_health
            .get("britton-desktop")
            .map(|h| h.healthy),
        Some(false),
        "self_node health must be logical-AND merged with control_plane.healthy"
    );
    let err_cp = plan_raft_rolling_deploy(&[], &snap_cp)
        .err()
        .ok_or_else(|| String::from("expected control_plane.healthy=false to fail closed"))?;
    assert!(err_cp.message.contains("control_plane.healthy=false"));

    // 2. cluster.isolated = true MUST fail closed even when /v1/machines lists self_node as available.
    let isolated_health = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": true,
                "isolated": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"]
            }
        }
    });
    let snap_iso = parse_raft_cluster_snapshot(&isolated_health, Some(&machines_all_ok))
        .map_err(|e| e.message)?;
    assert!(snap_iso.isolated);
    let err_iso = plan_raft_rolling_deploy(&[], &snap_iso)
        .err()
        .ok_or_else(|| String::from("expected cluster.isolated=true to fail closed"))?;
    assert!(err_iso.message.contains("isolated"));

    // 3. Logical AND merging: unhealthy in per_host_health must NEVER be overwritten by /v1/machines available.
    let mixed_health = json!({
        "machine": "britton-desktop",
        "control_plane": {
            "healthy": true,
            "cluster": {
                "enabled": true,
                "node_id": "britton-desktop",
                "role": "leader",
                "leader_id": "britton-desktop",
                "leader_ready": true,
                "has_quorum": true,
                "voters": ["britton-desktop", "aspen3", "aspen1"],
                "per_host_health": {
                    "aspen1": { "healthy": false, "detail": "raft_lag" }
                }
            }
        }
    });
    let snap_mixed = parse_raft_cluster_snapshot(&mixed_health, Some(&machines_all_ok))
        .map_err(|e| e.message)?;
    assert_eq!(
        snap_mixed.per_host_health.get("aspen1").map(|h| h.healthy),
        Some(false)
    );
    let err_mixed = plan_raft_rolling_deploy(&[], &snap_mixed)
        .err()
        .ok_or_else(|| String::from("expected unhealthy aspen1 to remain unhealthy after merge"))?;
    assert!(err_mixed.message.contains("aspen1"));
    assert!(err_mixed.message.contains("raft_lag"));
    Ok(())
}

#[test]
fn test_validate_mantle_substituter_url_accepts_loopback_and_rejects_remote() -> Result<(), String>
{
    let v4 = deploy_scripts::validate_mantle_substituter_url("http://127.0.0.1:8787")
        .map_err(|e| e.message)?;
    assert_eq!(v4.as_str(), "http://127.0.0.1:8787");

    let local = deploy_scripts::validate_mantle_substituter_url("http://localhost:9001/")
        .map_err(|e| e.message)?;
    assert_eq!(local.as_str(), "http://localhost:9001");

    let v6 = deploy_scripts::validate_mantle_substituter_url("http://[::1]:8787")
        .map_err(|e| e.message)?;
    assert_eq!(v6.as_str(), "http://[::1]:8787");

    for bad in [
        "",
        "http://10.0.0.1:8787",
        "http://aspen2:8787",
        "http://127.0.0.2:8787",
        "http://127.0.0.1.evil.example:8787",
        "http://127.0.0.1:8787@evil.example:8787",
        "https://127.0.0.1:8787",
        "file:///tmp/cache",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:70000",
        "http://127.0.0.1:8787/extra",
        "http://127.0.0.1:8787?foo=bar",
        "http://127.0.0.1:8787#frag",
        "http://127.0.0.1:8787 --option",
    ] {
        let err = deploy_scripts::validate_mantle_substituter_url(bad)
            .err()
            .ok_or_else(|| format!("expected invalid substituter URL to fail closed: {bad:?}"))?;
        assert_eq!(err.exit_code, 2, "bad URL {bad:?} should exit 2");
    }
    Ok(())
}

#[test]
fn test_parse_and_build_cmds_with_mantle_substituter() -> Result<(), String> {
    let from_env = deploy_cli::parse_args_with_env(&[String::from("aspen2")], |k| {
        (k == "MANTLE_SUBSTITUTER_URL").then(|| String::from("http://127.0.0.1:8787"))
    })
    .map_err(|e| e.message)?;
    let ParseOutcome::Args(env_args) = from_env else {
        return Err(String::from("expected parsed DeployArgs"));
    };
    assert_eq!(
        env_args.mantle_substituter.as_deref(),
        Some("http://127.0.0.1:8787")
    );

    let disabled = deploy_cli::parse_args_with_env(
        &[
            String::from("aspen2"),
            String::from("--no-mantle-substituter"),
        ],
        |k| (k == "MANTLE_SUBSTITUTER_URL").then(|| String::from("http://127.0.0.1:8787")),
    )
    .map_err(|e| e.message)?;
    let ParseOutcome::Args(disabled_args) = disabled else {
        return Err(String::from("expected parsed DeployArgs"));
    };
    assert_eq!(disabled_args.mantle_substituter, None);

    let sub = deploy_scripts::validate_mantle_substituter_url("http://127.0.0.1:8787/")
        .map_err(|e| e.message)?;
    let nix_cmd = deploy_scripts::build_nix_build_cmd("/repo", "aspen2", false, Some(&sub));
    assert_eq!(
        nix_cmd,
        vec![
            "nix",
            "build",
            "--no-link",
            "--print-out-paths",
            "--option",
            "builders",
            "",
            "--option",
            "extra-substituters",
            "http://127.0.0.1:8787",
            "--option",
            "fallback",
            "true",
            "/repo#nixosConfigurations.aspen2.config.system.build.toplevel",
        ]
    );

    let clan_cmd = deploy_scripts::build_clan_update_cmd(
        "/repo",
        "aspen2",
        "clan",
        false,
        None,
        false,
        Some(&sub),
    );
    assert!(
        clan_cmd
            .windows(3)
            .any(|w| w == ["--option", "extra-substituters", "http://127.0.0.1:8787"])
    );
    assert!(
        clan_cmd
            .windows(3)
            .any(|w| w == ["--option", "fallback", "true"])
    );
    Ok(())
}

#[test]
fn test_dry_run_wires_mantle_substituter_and_rejects_non_loopback() -> Result<(), String> {
    let tmp = TempDir::new("mantle-sub-dry-run")?;
    let repo = make_temp_git_repo(&tmp, "main", false)?;
    let mut runner = DefaultRunner;
    let denv = make_env(&no_which);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--mantle-substituter"),
            String::from("http://127.0.0.1:8787"),
            String::from("--dry-run"),
            String::from("--no-claim"),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let stdout = String::from_utf8_lossy(&out);
    assert!(
        stdout.contains("extra-substituters") && stdout.contains("http://127.0.0.1:8787"),
        "expected dry-run plan to show loopback mantle substituter, got:\n{stdout}"
    );

    let mut bad_out = Vec::new();
    let mut bad_err = Vec::new();
    let bad_rc = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo,
            String::from("--mantle-substituter=http://evil.example:8787"),
            String::from("--dry-run"),
            String::from("--no-claim"),
        ],
        &mut runner,
        &mut bad_out,
        &mut bad_err,
        &denv,
    );
    assert_eq!(bad_rc, 2);
    assert!(
        String::from_utf8_lossy(&bad_err).contains("must be a loopback HTTP URL"),
        "expected loopback rejection error, got: {}",
        String::from_utf8_lossy(&bad_err)
    );
    Ok(())
}

fn commit_repo_file(repo: &str, rel_path: &str, contents: &str) -> Result<PathBuf, String> {
    let full = Path::new(repo).join(rel_path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    fs::write(&full, contents).map_err(|e| format!("write {rel_path}: {e}"))?;
    let add = Command::new("git")
        .args(["-C", repo, "add", rel_path])
        .output()
        .map_err(|e| format!("git add {rel_path}: {e}"))?;
    if !add.status.success() {
        return Err(format!(
            "git add {rel_path} failed: {}",
            String::from_utf8_lossy(&add.stderr)
        ));
    }
    let commit = Command::new("git")
        .args(["-C", repo, "commit", "-m", &format!("add {rel_path}")])
        .output()
        .map_err(|e| format!("git commit {rel_path}: {e}"))?;
    if !commit.status.success() {
        return Err(format!(
            "git commit {rel_path} failed: {}",
            String::from_utf8_lossy(&commit.stderr)
        ));
    }
    Ok(full)
}

#[test]
fn auto_backend_selects_onix_first_when_converged_catalog_and_onix_present_even_with_clan()
-> Result<(), String> {
    let td = TempDir::new("auto-onix-first")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let inv = add_onixos_inventory(&repo)?;
    let inv_str = inv.to_string_lossy().into_owned();
    let _catalog = commit_repo_file(
        &repo,
        "onixos/host/aspen2-catalog.lock.ncl",
        "{ schema_version = 1, system = 'X86_64Linux, packages = {} }\n",
    )?;

    assert!(deploy_scripts::has_onixos_host_catalog(&repo, "aspen2"));
    assert!(deploy_scripts::has_converged_onixos_host(&repo, "aspen2"));
    assert!(!deploy_scripts::has_onixos_host_catalog(&repo, "../escape"));

    // Both `onix` AND `clan` are on PATH: Mantle OnixOS-first must pick `onix`.
    let which_both = |bin: &str| match bin {
        "onix" => Some(PathBuf::from("/opt/mantle/bin/onix")),
        "clan" => Some(PathBuf::from("/usr/bin/clan")),
        _ => None,
    };
    let denv = make_env(&which_both);
    let mut runner = FakeRunner::new();

    // 1. Dry-run with implicit `--backend auto` selects `onix` over `clan`.
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let plan = String::from_utf8_lossy(&out);
    assert!(
        plan.contains("DRY-RUN DEPLOY PLAN for host=aspen2 (backend=onix)"),
        "expected backend=onix in dry-run plan, got:\n{plan}"
    );
    assert!(
        plan.contains(&format!(
            "onix deploy (build + transfer + activate): /opt/mantle/bin/onix deploy --inventory {inv_str} -y aspen2"
        )),
        "expected onix deploy command in plan, got:\n{plan}"
    );
    assert!(!plan.contains("clan deploy"));

    // 2. Live execution with `--backend auto` runs `onix deploy` and zero `nix`/`clan` commands.
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;
    let mut live_runner = FakeRunner::new();
    live_runner.prev_gen = String::from("/var/lib/onixos/generations/99");
    let mut live_out = Vec::new();
    let mut live_err = Vec::new();
    let live_rc = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("auto"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut live_runner,
        &mut live_out,
        &mut live_err,
        &denv,
    );
    assert_eq!(live_rc, 0, "stderr: {}", String::from_utf8_lossy(&live_err));
    assert!(
        live_runner.calls.iter().any(|(cmd, _)| {
            cmd == &[
                String::from("/opt/mantle/bin/onix"),
                String::from("deploy"),
                String::from("--inventory"),
                inv_str.clone(),
                String::from("-y"),
                String::from("aspen2"),
            ]
        }),
        "expected live --backend auto to invoke onix deploy: {:?}",
        live_runner.calls
    );
    assert!(
        !live_runner.calls.iter().any(|(cmd, _)| {
            matches!(
                cmd.first().map(String::as_str),
                Some("nix" | "clan" | "/usr/bin/clan")
            )
        }),
        "converged OnixOS auto-deploy must not run nix or clan"
    );
    Ok(())
}

#[test]
fn auto_backend_falls_back_to_clan_or_raw_without_catalog_or_when_nixos_pinned()
-> Result<(), String> {
    let td = TempDir::new("auto-fallback")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let _inv = add_onixos_inventory(&repo)?;
    let mut runner = FakeRunner::new();

    let which_both = |bin: &str| match bin {
        "onix" => Some(PathBuf::from("/opt/mantle/bin/onix")),
        "clan" => Some(PathBuf::from("/usr/bin/clan")),
        _ => None,
    };
    let which_onix_only =
        |bin: &str| (bin == "onix").then(|| PathBuf::from("/opt/mantle/bin/onix"));

    // 1. No catalog lock for aspen3 -> falls back to `clan` when `clan` is on PATH.
    assert!(!deploy_scripts::has_converged_onixos_host(&repo, "aspen3"));
    let denv_both = make_env(&which_both);
    let mut out1 = Vec::new();
    let mut err1 = Vec::new();
    let rc1 = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out1,
        &mut err1,
        &denv_both,
    );
    assert_eq!(rc1, 0, "stderr: {}", String::from_utf8_lossy(&err1));
    assert!(
        String::from_utf8_lossy(&out1)
            .contains("DRY-RUN DEPLOY PLAN for host=aspen3 (backend=clan)")
    );

    // 2. No catalog lock AND no `clan` -> falls back to `raw`.
    let denv_onix_only = make_env(&which_onix_only);
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out2,
        &mut err2,
        &denv_onix_only,
    );
    assert_eq!(rc2, 0, "stderr: {}", String::from_utf8_lossy(&err2));
    assert!(
        String::from_utf8_lossy(&out2)
            .contains("DRY-RUN DEPLOY PLAN for host=aspen3 (backend=raw)")
    );

    // 3. `britton-desktop` with a catalog lock stays NixOS under `--backend auto` until converged marker exists.
    let _bd_cat = commit_repo_file(
        &repo,
        "onixos/host/britton-desktop-catalog.lock.ncl",
        "{ schema_version = 1, system = 'X86_64Linux, packages = {} }\n",
    )?;
    assert!(deploy_scripts::has_onixos_host_catalog(
        &repo,
        "britton-desktop"
    ));
    assert!(!deploy_scripts::has_converged_onixos_host(
        &repo,
        "britton-desktop"
    ));
    let mut out3 = Vec::new();
    let mut err3 = Vec::new();
    let rc3 = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out3,
        &mut err3,
        &denv_both,
    );
    assert_eq!(rc3, 0, "stderr: {}", String::from_utf8_lossy(&err3));
    assert!(
        String::from_utf8_lossy(&out3)
            .contains("DRY-RUN DEPLOY PLAN for host=britton-desktop (backend=clan)")
    );

    // 4. Adding `britton-desktop.onixos-converged` promotes `britton-desktop` to `onix` under `--backend auto`.
    let _bd_conv = commit_repo_file(&repo, "onixos/host/britton-desktop.onixos-converged", "1\n")?;
    assert!(deploy_scripts::has_converged_onixos_host(
        &repo,
        "britton-desktop"
    ));
    let mut out4 = Vec::new();
    let mut err4 = Vec::new();
    let rc4 = run_with_env(
        &[
            String::from("britton-desktop"),
            String::from("--repo"),
            repo.clone(),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out4,
        &mut err4,
        &denv_both,
    );
    assert_eq!(rc4, 0, "stderr: {}", String::from_utf8_lossy(&err4));
    assert!(
        String::from_utf8_lossy(&out4)
            .contains("DRY-RUN DEPLOY PLAN for host=britton-desktop (backend=onix)")
    );

    // 5. Explicit `<host>.nixos-pin` guard overrides catalog lock and forces NixOS fallback.
    let _a2_cat = commit_repo_file(
        &repo,
        "onixos/host/aspen2-catalog.lock.ncl",
        "{ schema_version = 1, system = 'X86_64Linux, packages = {} }\n",
    )?;
    let _a2_pin = commit_repo_file(&repo, "onixos/host/aspen2.nixos-pin", "pinned\n")?;
    assert!(!deploy_scripts::has_converged_onixos_host(&repo, "aspen2"));
    let mut out5 = Vec::new();
    let mut err5 = Vec::new();
    let rc5 = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo,
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out5,
        &mut err5,
        &denv_both,
    );
    assert_eq!(rc5, 0, "stderr: {}", String::from_utf8_lossy(&err5));
    assert!(
        String::from_utf8_lossy(&out5)
            .contains("DRY-RUN DEPLOY PLAN for host=aspen2 (backend=clan)")
    );
    Ok(())
}

#[test]
fn explicit_raw_and_clan_backend_overrides_still_work_for_converged_onixos_host()
-> Result<(), String> {
    let td = TempDir::new("explicit-overrides")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let _inv = add_onixos_inventory(&repo)?;
    let _cat = commit_repo_file(
        &repo,
        "onixos/host/aspen2-catalog.lock.ncl",
        "{ schema_version = 1, system = 'X86_64Linux, packages = {} }\n",
    )?;
    assert!(deploy_scripts::has_converged_onixos_host(&repo, "aspen2"));

    let which_both = |bin: &str| match bin {
        "onix" => Some(PathBuf::from("/opt/mantle/bin/onix")),
        "clan" => Some(PathBuf::from("/usr/bin/clan")),
        _ => None,
    };
    let denv = make_env(&which_both);
    let mut runner = FakeRunner::new();

    // Explicit `--backend raw` overrides OnixOS-first auto-selection.
    let mut out_raw = Vec::new();
    let mut err_raw = Vec::new();
    let rc_raw = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out_raw,
        &mut err_raw,
        &denv,
    );
    assert_eq!(rc_raw, 0, "stderr: {}", String::from_utf8_lossy(&err_raw));
    assert!(
        String::from_utf8_lossy(&out_raw)
            .contains("DRY-RUN DEPLOY PLAN for host=aspen2 (backend=raw)")
    );

    // Explicit `--backend clan` overrides OnixOS-first auto-selection.
    let mut out_clan = Vec::new();
    let mut err_clan = Vec::new();
    let rc_clan = run_with_env(
        &[
            String::from("aspen2"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("clan"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out_clan,
        &mut err_clan,
        &denv,
    );
    assert_eq!(rc_clan, 0, "stderr: {}", String::from_utf8_lossy(&err_clan));
    assert!(
        String::from_utf8_lossy(&out_clan)
            .contains("DRY-RUN DEPLOY PLAN for host=aspen2 (backend=clan)")
    );
    Ok(())
}

#[test]
fn onix_deploy_drain_dry_run_includes_evacuate_pre_step_and_refuses_missing_kiln()
-> Result<(), String> {
    let td = TempDir::new("drain-dry-run")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let which_kiln = |bin: &str| {
        if bin == "kiln" {
            Some(PathBuf::from("/usr/local/bin/kiln"))
        } else {
            None
        }
    };
    let denv = make_env(&which_kiln);
    let mut runner = FakeRunner::new();
    let mut out = Vec::new();
    let mut err = Vec::new();

    let rc = run_with_env(
        &[
            String::from("aspen1"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--drain"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let plan = String::from_utf8_lossy(&out);
    assert!(
        plan.contains(
            "pre-deploy drain: /usr/local/bin/kiln machine drain aspen1 --evacuate --json"
        ),
        "expected drain pre-step in plan:\n{plan}"
    );
    assert!(
        plan.contains("--dry-run"),
        "expected dry-run flag on drain command:\n{plan}"
    );

    // Missing `kiln` binary on PATH fails closed with exit code 2.
    let no_kiln_env = make_env(&no_which);
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_env(
        &[
            String::from("aspen1"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--drain"),
            String::from("--dry-run"),
        ],
        &mut runner,
        &mut out2,
        &mut err2,
        &no_kiln_env,
    );
    assert_eq!(rc2, 2);
    assert!(String::from_utf8_lossy(&err2).contains("--drain requested, but 'kiln' was not found"));
    Ok(())
}

#[test]
fn onix_deploy_drain_pre_step_executes_before_switch_and_aborts_fail_closed_on_error()
-> Result<(), String> {
    struct DrainAwareRunner {
        inner: FakeRunner,
        drain_rc: i32,
        drain_calls: Vec<Vec<String>>,
    }

    impl CommandRunner for DrainAwareRunner {
        fn run(&mut self, cmd: &[String], input_text: Option<&str>) -> CmdResult {
            if cmd.get(1).map(String::as_str) == Some("machine")
                && cmd.get(2).map(String::as_str) == Some("drain")
            {
                self.drain_calls.push(cmd.to_vec());
                return CmdResult {
                    code: self.drain_rc,
                    stdout: String::from("{\"ok\":true}"),
                    stderr: if self.drain_rc == 0 {
                        String::new()
                    } else {
                        String::from("{\"code\":\"host_drain_quorum_loss\"}")
                    },
                };
            }
            self.inner.run(cmd, input_text)
        }
    }

    let td = TempDir::new("drain-exec")?;
    let repo = make_temp_git_repo(&td.0, "main", false)?;
    let receipt_dir = td.0.join("receipts");
    let srv = MockKilnServer::start(MockKilnState::new())?;
    let which_kiln = |bin: &str| {
        if bin == "kiln" {
            Some(PathBuf::from("/usr/local/bin/kiln"))
        } else {
            None
        }
    };
    let denv = make_env(&which_kiln);

    // 1. Happy path: drain runs and succeeds before switch.
    let mut ok_runner = DrainAwareRunner {
        inner: FakeRunner::new(),
        drain_rc: 0,
        drain_calls: Vec::new(),
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo.clone(),
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--drain"),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut ok_runner,
        &mut out,
        &mut err,
        &denv,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert_eq!(ok_runner.drain_calls.len(), 1);
    assert!(String::from_utf8_lossy(&out).contains("DRAINED aspen3"));

    // 2. Failing drain aborts fail-closed BEFORE any nix build or SSH switch!
    let mut fail_runner = DrainAwareRunner {
        inner: FakeRunner::new(),
        drain_rc: 1,
        drain_calls: Vec::new(),
    };
    let mut out_f = Vec::new();
    let mut err_f = Vec::new();
    let rc_f = run_with_env(
        &[
            String::from("aspen3"),
            String::from("--repo"),
            repo,
            String::from("--backend"),
            String::from("raw"),
            String::from("--claims-url"),
            srv.url.clone(),
            String::from("--drain"),
            String::from("--receipt-dir"),
            receipt_dir.to_string_lossy().into_owned(),
        ],
        &mut fail_runner,
        &mut out_f,
        &mut err_f,
        &denv,
    );
    assert_eq!(rc_f, 1);
    assert_eq!(fail_runner.drain_calls.len(), 1);
    assert!(
        !fail_runner
            .inner
            .calls
            .iter()
            .any(|(cmd, _)| cmd.first().map(String::as_str) == Some("ssh")),
        "failed drain must abort before any SSH activation calls"
    );
    assert!(
        String::from_utf8_lossy(&err_f).contains("pre-deploy zero-downtime drain failed"),
        "stderr: {}",
        String::from_utf8_lossy(&err_f)
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn claims_client_communicates_with_kiln2_over_unix_domain_socket() -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let td = TempDir::new("kiln2-uds")?;
    let sock_path = td.0.join("kiln2.sock");
    let listener = UnixListener::bind(&sock_path).map_err(|e| format!("bind uds: {e}"))?;

    let server_handle = std::thread::spawn(move || {
        let mut seen_paths = Vec::new();
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 8192];
            let Ok(n) = stream.read(&mut buf) else {
                break;
            };
            let raw = String::from_utf8_lossy(&buf[..n]);
            let path = raw
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("")
                .to_owned();
            seen_paths.push(path.clone());
            let body = match path.as_str() {
                "/v1/claims/acquire" => json!({
                    "lease": {
                        "id": "claim-uds-1",
                        "fence": 10,
                        "scopes": [{"target": "aspen3", "unit": "system"}],
                        "expires_at_ms": 9_999_999_999_000i64
                    }
                })
                .to_string(),
                "/v1/claims/renew" => json!({
                    "lease": {
                        "id": "claim-uds-1",
                        "fence": 11,
                        "scopes": [{"target": "aspen3", "unit": "system"}],
                        "expires_at_ms": 9_999_999_999_500i64
                    }
                })
                .to_string(),
                "/v1/claims/release" => json!({
                    "lease": {
                        "id": "claim-uds-1",
                        "fence": 11
                    }
                })
                .to_string(),
                _ => json!({"error": "unexpected route"}).to_string(),
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
        seen_paths
    });

    let client = crate::ops_tools::deploy_claims::ClaimsClient::with_uds_socket(
        "http://127.0.0.1:8096",
        sock_path,
        std::time::Duration::from_secs(5),
    );
    let payload = crate::ops_tools::deploy_claims::build_claim_payload(
        "aspen3",
        "test-uds",
        15,
        Some(1_700_000_000),
    );
    let acquired = client
        .acquire(&payload)
        .map_err(|e| format!("uds acquire: {e}"))?;
    assert_eq!(acquired.identity, "claim-uds-1");
    assert_eq!(acquired.fence, 10);
    assert_eq!(acquired.scope.as_deref(), Some("aspen3 system"));

    let renewed = client
        .renew(&acquired, 15)
        .map_err(|e| format!("uds renew: {e}"))?;
    assert_eq!(renewed.fence, 11);

    client
        .release(&renewed, "done")
        .map_err(|e| format!("uds release: {e}"))?;

    let seen = server_handle
        .join()
        .map_err(|_| String::from("uds server thread panicked"))?;
    assert_eq!(
        seen,
        vec![
            "/v1/claims/acquire",
            "/v1/claims/renew",
            "/v1/claims/release",
        ]
    );
    Ok(())
}
