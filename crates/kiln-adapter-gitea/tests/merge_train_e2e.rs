//! End-to-end Gitea + Jujutsu Merge Train integration tests.
//!
//! Exercises the full vertical slice with a real bare Git remote, real `jj` binary,
//! dedicated colocated `jj` + Git integrator workspace, and a local loopback mock
//! Gitea HTTP server.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_adapter_gitea::merge_train::{
    GiteaMergeTrainClient, MERGE_TRAIN_LABEL, MergeTrainClientConfig, NEEDS_REBASE_LABEL,
};
use kiln_adapter_gitea::merge_train_driver::{BatchStepOutcome, GiteaJjMergeTrainDriver};
use kiln_adapter_gitea::merge_train_hooks::{
    HookDeliveryReport, HookDeliveryStatus, MergeTrainHookSink,
};
use kiln_adapter_gitea::secret::ResolvedSecret;
use kiln_adapter_jj::fixtures::executable as jj_executable;
use kiln_adapter_jj::staging::{JjMergeTrainConfig, JjMergeTrainShell, RegeneratorCommand};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_review_core::merge_train::{
    AllowlistRule, BatchGroupingMode, MechanicalAllowlist, MergeTrainEvent, MergeTrainEventKind,
    MergeTrainPolicy, MergeTrainState, PathMatchRule,
};
use serde_json::{Value, json};

const OWNER: &str = "OnixResearch";
const REPO: &str = "kiln";
const TOKEN: &str = "fixture-gitea-merge-train-token";
// 2026-11-30T23:00:00Z in Unix seconds / milliseconds.
const NOW_SECS: i64 = 1_796_079_600;
const NOW_MS: u64 = 1_796_079_600_000;
const FRESH_STATUS_AT: &str = "2026-11-30T22:30:00Z";
const STALE_STATUS_AT: &str = "2026-11-30T13:00:00Z";

fn must_ok<T, E: std::fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => unreachable!("{context}: {err:?}"),
    }
}

fn must_some<T>(option: Option<T>, context: &str) -> T {
    match option {
        Some(value) => value,
        None => unreachable!("{context}: expected Some"),
    }
}

fn lock_state<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(_) => unreachable!("mock Gitea mutex poisoned"),
    }
}

fn resolve_on_path(binary: &str) -> PathBuf {
    must_some(
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(binary))
                .find(|candidate| candidate.is_file())
        }),
        &format!("integration test requires `{binary}` on PATH"),
    )
}

fn scratch_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("kiln-gitea-jj-mt-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    must_ok(std::fs::create_dir_all(&base), "create scratch dir");
    base
}

fn domain_code<T: std::fmt::Debug>(result: Result<T, PortFailure>) -> String {
    match result {
        Ok(value) => unreachable!("expected domain failure, got Ok({value:?})"),
        Err(PortFailure::Domain(diag)) => diag.code,
        Err(other) => unreachable!("expected PortFailure::Domain, got {other:?}"),
    }
}

/// Real bare Git remote + author workspace + dedicated colocated integrator workspace.
struct GitJjHarness {
    root: PathBuf,
    remote_bare: PathBuf,
    author_ws: PathBuf,
    integrator_ws: PathBuf,
    jj_exe: PathBuf,
    git_exe: PathBuf,
    cp_exe: PathBuf,
}

impl GitJjHarness {
    fn new(name: &str) -> Self {
        let root = scratch_dir(name);
        let remote_bare = root.join("remote.git");
        let author_ws = root.join("author");
        let integrator_ws = root.join("integrator");
        let jj_exe = jj_executable();
        let git_exe = resolve_on_path("git");
        let cp_exe = resolve_on_path("cp");

        let harness = Self {
            root,
            remote_bare,
            author_ws,
            integrator_ws,
            jj_exe,
            git_exe,
            cp_exe,
        };

        harness.run_git(&harness.root, &["init", "--bare", "remote.git"]);
        harness.run_jj(&harness.root, &["git", "init", "--colocate", "author"]);
        harness.run_jj(
            &harness.author_ws,
            &[
                "git",
                "remote",
                "add",
                "origin",
                &harness.remote_bare.to_string_lossy(),
            ],
        );

        harness.write_author("README.md", "kiln merge train e2e\n");
        harness.write_author(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"base\"\nfooter = true\n",
        );
        harness.write_author(
            "src/lib.rs",
            "// line 1\n// line 2\npub fn value() -> u32 { 0 }\n// line 4\n",
        );
        harness.run_jj(&harness.author_ws, &["describe", "-m", "base dev commit"]);
        harness.run_jj(
            &harness.author_ws,
            &["bookmark", "create", "dev", "-r", "@"],
        );
        harness.run_jj(
            &harness.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", "dev"],
        );

        harness.run_jj(
            &harness.root,
            &[
                "git",
                "clone",
                "--colocate",
                &harness.remote_bare.to_string_lossy(),
                "integrator",
            ],
        );
        harness
    }

    fn run_jj(&self, dir: &Path, args: &[&str]) -> String {
        let git_dir = must_some(self.git_exe.parent(), "git parent dir");
        let output = must_ok(
            Command::new(&self.jj_exe)
                .current_dir(dir)
                .env_clear()
                .env("PATH", git_dir)
                .env("JJ_CONFIG", "/dev/null")
                .env("JJ_USER", "Author")
                .env("JJ_EMAIL", "author@example.org")
                .args(["--no-pager", "--color", "never"])
                .args(args)
                .output(),
            "spawn jj",
        );
        assert!(
            output.status.success(),
            "jj {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        must_ok(String::from_utf8(output.stdout), "jj utf8")
    }

    fn run_git(&self, dir: &Path, args: &[&str]) -> String {
        let output = must_ok(
            Command::new(&self.git_exe)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .args(args)
                .output(),
            "spawn git",
        );
        assert!(
            output.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        must_ok(String::from_utf8(output.stdout), "git utf8")
    }

    fn write_author(&self, rel_path: &str, contents: &str) {
        let full = self.author_ws.join(rel_path);
        if let Some(parent) = full.parent() {
            must_ok(std::fs::create_dir_all(parent), "author subdir");
        }
        must_ok(std::fs::write(full, contents), "author write");
    }

    fn push_pr(&self, bookmark: &str, files: &[(&str, &str)], message: &str) -> String {
        self.run_jj(&self.author_ws, &["new", "dev"]);
        for (path, contents) in files {
            self.write_author(path, contents);
        }
        self.run_jj(&self.author_ws, &["describe", "-m", message]);
        self.run_jj(
            &self.author_ws,
            &["bookmark", "create", bookmark, "-r", "@"],
        );
        self.run_jj(
            &self.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", bookmark],
        );
        self.run_jj(
            &self.author_ws,
            &["log", "--no-graph", "-r", bookmark, "-T", "commit_id"],
        )
        .trim()
        .to_owned()
    }

    fn direct_push_dev(&self, path: &str, contents: &str, message: &str) -> String {
        self.run_jj(&self.author_ws, &["new", "dev"]);
        self.write_author(path, contents);
        self.run_jj(&self.author_ws, &["describe", "-m", message]);
        self.run_jj(&self.author_ws, &["bookmark", "set", "dev", "-r", "@"]);
        self.run_jj(
            &self.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", "dev"],
        );
        self.run_jj(
            &self.author_ws,
            &["log", "--no-graph", "-r", "dev", "-T", "commit_id"],
        )
        .trim()
        .to_owned()
    }

    fn remote_ref_sha(&self, ref_name: &str) -> String {
        self.run_git(&self.remote_bare, &["rev-parse", ref_name])
            .trim()
            .to_owned()
    }

    fn remote_show_file(&self, rev: &str, path: &str) -> String {
        self.run_git(&self.remote_bare, &["show", &format!("{rev}:{path}")])
    }

    fn remote_list_files(&self, rev: &str) -> BTreeSet<String> {
        self.run_git(&self.remote_bare, &["ls-tree", "-r", "--name-only", rev])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn remote_parent_count(&self, rev: &str) -> usize {
        let line = self.run_git(
            &self.remote_bare,
            &["rev-list", "--parents", "-n", "1", rev],
        );
        line.split_whitespace().count().saturating_sub(1)
    }

    fn remote_rev_list_count(&self, range: &str) -> usize {
        must_ok(
            self.run_git(&self.remote_bare, &["rev-list", "--count", range])
                .trim()
                .parse::<usize>(),
            "rev-list count",
        )
    }

    fn jj_config(&self) -> JjMergeTrainConfig {
        JjMergeTrainConfig::new(
            self.integrator_ws.clone(),
            self.jj_exe.clone(),
            self.git_exe.clone(),
        )
    }

    fn write_fixture_file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.root.join(name);
        must_ok(std::fs::write(&path, contents), "write fixture file");
        path
    }
}

#[derive(Clone, Debug)]
struct MockPr {
    number: u64,
    head_ref: String,
    head_sha: String,
    base_ref: String,
    base_sha: String,
    approved: bool,
    status_state: String,
    status_updated_at: String,
    labels: BTreeSet<u64>,
    merged: bool,
    changed_files: Vec<String>,
}

#[derive(Debug)]
struct MockGiteaState {
    label_ids: BTreeMap<String, u64>,
    prs: BTreeMap<u64, MockPr>,
    comments: BTreeMap<u64, Vec<String>>,
    manual_merges: BTreeMap<u64, Value>,
    next_comment_id: u64,
}

impl MockGiteaState {
    fn new() -> Self {
        let mut label_ids = BTreeMap::new();
        label_ids.insert(MERGE_TRAIN_LABEL.to_owned(), 1);
        label_ids.insert(NEEDS_REBASE_LABEL.to_owned(), 2);
        Self {
            label_ids,
            prs: BTreeMap::new(),
            comments: BTreeMap::new(),
            manual_merges: BTreeMap::new(),
            next_comment_id: 100,
        }
    }

    fn label_name(&self, id: u64) -> Option<&str> {
        self.label_ids
            .iter()
            .find_map(|(name, &entry_id)| (entry_id == id).then_some(name.as_str()))
    }

    fn add_pr(&mut self, pr: MockPr) {
        self.prs.insert(pr.number, pr);
    }

    fn add_ready_pr(&mut self, number: u64, head_ref: &str, head_sha: &str, base_sha: &str) {
        self.add_ready_pr_with_files(number, head_ref, head_sha, base_sha, Vec::new());
    }

    fn add_ready_pr_with_files(
        &mut self,
        number: u64,
        head_ref: &str,
        head_sha: &str,
        base_sha: &str,
        changed_files: Vec<String>,
    ) {
        self.add_pr(MockPr {
            number,
            head_ref: head_ref.to_owned(),
            head_sha: head_sha.to_owned(),
            base_ref: "dev".to_owned(),
            base_sha: base_sha.to_owned(),
            approved: true,
            status_state: "success".to_owned(),
            status_updated_at: FRESH_STATUS_AT.to_owned(),
            labels: BTreeSet::from([1]),
            merged: false,
            changed_files,
        });
    }

    fn pr_label_names(&self, pr_number: u64) -> BTreeSet<String> {
        self.prs
            .get(&pr_number)
            .map(|pr| {
                pr.labels
                    .iter()
                    .filter_map(|&id| self.label_name(id).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct MockGiteaServer {
    endpoint: String,
    state: Arc<Mutex<MockGiteaState>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockGiteaServer {
    fn start(state: MockGiteaState) -> Self {
        let listener = must_ok(TcpListener::bind("127.0.0.1:0"), "bind loopback mock Gitea");
        must_ok(listener.set_nonblocking(true), "nonblocking listener");
        let addr = must_ok(listener.local_addr(), "listener addr");
        let endpoint = format!("http://{addr}");
        let state = Arc::new(Mutex::new(state));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        handle_http_connection(&mut stream, &thread_state);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            endpoint,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn client(&self) -> GiteaMergeTrainClient {
        let config = MergeTrainClientConfig {
            api_base: "https://git.example.com/api/v1".to_owned(),
            connect_timeout_ms: 5_000,
            read_timeout_ms: 5_000,
            maximum_response_bytes: 512 * 1024,
            maximum_pages: 5,
        };
        let secret = must_ok(
            ResolvedSecret::from_bytes(TOKEN.as_bytes().to_vec()),
            "fixture secret",
        );
        must_ok(
            GiteaMergeTrainClient::new_fixture(config, secret, &self.endpoint),
            "fixture Gitea client",
        )
    }

    fn state(&self) -> Arc<Mutex<MockGiteaState>> {
        Arc::clone(&self.state)
    }
}

impl Drop for MockGiteaServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_connection(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockGiteaState>>) {
    let mut raw_headers = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        if stream.read_exact(&mut byte).is_err() {
            return;
        }
        raw_headers.extend_from_slice(&byte);
        if raw_headers.len() > 32 * 1024 {
            return;
        }
        if raw_headers.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let headers = String::from_utf8_lossy(&raw_headers);
    let request_line = headers.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path_only = target.split('?').next().unwrap_or(target);

    let content_length = headers
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    let mut body = vec![0u8; content_length];
    if content_length > 0 && stream.read_exact(&mut body).is_err() {
        return;
    }

    let (status, resp_body) = route_mock_gitea(method, path_only, &body, state);
    let reply = format!(
        "HTTP/1.1 {status} MockGitea\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
        resp_body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
}

fn route_mock_gitea(
    method: &str,
    path: &str,
    body: &[u8],
    state: &Arc<Mutex<MockGiteaState>>,
) -> (u16, String) {
    let prefix = format!("/repos/{OWNER}/{REPO}");
    let Some(rest) = path.strip_prefix(&prefix) else {
        return (404, json!({"message": "unknown repo"}).to_string());
    };
    let mut guard = lock_state(state);

    // GET /labels
    if method == "GET" && rest == "/labels" {
        let labels: Vec<Value> = guard
            .label_ids
            .iter()
            .map(|(name, &id)| json!({"id": id, "name": name}))
            .collect();
        return (200, Value::Array(labels).to_string());
    }

    // GET /commits/{sha}/status
    if method == "GET"
        && let Some(tail) = rest.strip_prefix("/commits/")
        && let Some(sha) = tail.strip_suffix("/status")
    {
        if let Some(pr) = guard.prs.values().find(|pr| pr.head_sha == sha) {
            return (
                200,
                json!({
                    "state": pr.status_state,
                    "sha": pr.head_sha,
                    "statuses": [{
                        "id": pr.number * 10 + 1,
                        "status": pr.status_state,
                        "context": "kiln/ci",
                        "description": "merge train readiness status",
                        "updated_at": pr.status_updated_at,
                    }]
                })
                .to_string(),
            );
        }
        return (404, json!({"message": "commit not found"}).to_string());
    }

    // Pull request routes: /pulls/{n}, /pulls/{n}/files, /pulls/{n}/reviews, /pulls/{n}/merge
    if let Some(tail) = rest.strip_prefix("/pulls/") {
        if let Some(num_str) = tail.strip_suffix("/files")
            && method == "GET"
            && let Ok(pr_num) = num_str.parse::<u64>()
        {
            let Some(pr) = guard.prs.get(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            let items: Vec<Value> = pr
                .changed_files
                .iter()
                .map(|filename| json!({"filename": filename}))
                .collect();
            return (200, Value::Array(items).to_string());
        }

        if let Some(num_str) = tail.strip_suffix("/reviews")
            && method == "GET"
            && let Ok(pr_num) = num_str.parse::<u64>()
        {
            let Some(pr) = guard.prs.get(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            let reviews = if pr.approved {
                json!([{
                    "id": pr_num * 100 + 1,
                    "user": {"login": "reviewer"},
                    "state": "APPROVED",
                    "commit_id": pr.head_sha,
                    "stale": false,
                    "dismissed": false,
                    "submitted_at": FRESH_STATUS_AT,
                }])
            } else {
                json!([])
            };
            return (200, reviews.to_string());
        }

        if let Some(num_str) = tail.strip_suffix("/merge")
            && method == "POST"
            && let Ok(pr_num) = num_str.parse::<u64>()
        {
            let Ok(payload) = serde_json::from_slice::<Value>(body) else {
                return (400, json!({"message": "invalid json"}).to_string());
            };
            let Some(pr) = guard.prs.get_mut(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            pr.merged = true;
            guard.manual_merges.insert(pr_num, payload);
            return (200, String::new());
        }

        if method == "GET"
            && let Ok(pr_num) = tail.parse::<u64>()
        {
            let Some(pr) = guard.prs.get(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            let labels: Vec<Value> = pr
                .labels
                .iter()
                .filter_map(|&id| {
                    guard
                        .label_name(id)
                        .map(|name| json!({"id": id, "name": name}))
                })
                .collect();
            return (
                200,
                json!({
                    "number": pr.number,
                    "state": "open",
                    "draft": false,
                    "mergeable": true,
                    "merged": pr.merged,
                    "head": {"ref": pr.head_ref, "sha": pr.head_sha},
                    "base": {"ref": pr.base_ref, "sha": pr.base_sha},
                    "labels": labels,
                })
                .to_string(),
            );
        }
    }

    // Issue routes: /issues/{n}/comments, /issues/{n}/labels, /issues/{n}/labels/{id}
    if let Some(tail) = rest.strip_prefix("/issues/") {
        if let Some(num_str) = tail.strip_suffix("/comments")
            && method == "POST"
            && let Ok(pr_num) = num_str.parse::<u64>()
        {
            let Ok(payload) = serde_json::from_slice::<Value>(body) else {
                return (400, json!({"message": "invalid json"}).to_string());
            };
            let Some(comment_body) = payload.get("body").and_then(Value::as_str) else {
                return (400, json!({"message": "missing body"}).to_string());
            };
            guard.next_comment_id = guard.next_comment_id.saturating_add(1);
            let comment_id = guard.next_comment_id;
            guard
                .comments
                .entry(pr_num)
                .or_default()
                .push(comment_body.to_owned());
            return (201, json!({"id": comment_id}).to_string());
        }

        if let Some(num_str) = tail.strip_suffix("/labels")
            && method == "POST"
            && let Ok(pr_num) = num_str.parse::<u64>()
        {
            let Ok(payload) = serde_json::from_slice::<Value>(body) else {
                return (400, json!({"message": "invalid json"}).to_string());
            };
            let ids: Vec<u64> = payload
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            {
                let Some(pr) = guard.prs.get_mut(&pr_num) else {
                    return (404, json!({"message": "pr not found"}).to_string());
                };
                for id in ids {
                    pr.labels.insert(id);
                }
            }
            let Some(pr) = guard.prs.get(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            let applied: Vec<Value> = pr
                .labels
                .iter()
                .filter_map(|&id| {
                    guard
                        .label_name(id)
                        .map(|name| json!({"id": id, "name": name}))
                })
                .collect();
            return (200, Value::Array(applied).to_string());
        }

        if method == "DELETE"
            && let Some((num_str, label_id_str)) = tail.split_once("/labels/")
            && let (Ok(pr_num), Ok(label_id)) =
                (num_str.parse::<u64>(), label_id_str.parse::<u64>())
        {
            let Some(pr) = guard.prs.get_mut(&pr_num) else {
                return (404, json!({"message": "pr not found"}).to_string());
            };
            pr.labels.remove(&label_id);
            return (204, String::new());
        }
    }

    (
        404,
        json!({"message": format!("unhandled {method} {path}")}).to_string(),
    )
}

fn git_show_file(
    git_exe: &Path,
    workspace: &Path,
    rev: &str,
    path: &str,
) -> Result<String, String> {
    let output = Command::new(git_exe)
        .current_dir(workspace)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["show", &format!("{rev}:{path}")])
        .output()
        .map_err(|err| format!("spawn git show: {err}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    String::from_utf8(output.stdout).map_err(|err| format!("utf8: {err}"))
}

fn git_tree_contains(
    git_exe: &Path,
    workspace: &Path,
    rev: &str,
    path: &str,
) -> Result<bool, String> {
    let output = Command::new(git_exe)
        .current_dir(workspace)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["ls-tree", "-r", "--name-only", rev])
        .output()
        .map_err(|err| format!("spawn git ls-tree: {err}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let text = String::from_utf8(output.stdout).map_err(|err| format!("utf8: {err}"))?;
    Ok(text.lines().any(|entry| entry == path))
}

#[test]
fn e2e_happy_path_fifo_and_mechanical_cargo_lock_regeneration() {
    let harness = GitJjHarness::new("happy-mechanical");
    let initial_dev = harness.remote_ref_sha("refs/heads/dev");

    let pr10_sha = harness.push_pr(
        "pr-10",
        &[
            ("src/a.rs", "pub fn a() -> u32 { 10 }\n"),
            (
                "Cargo.lock",
                "header = 1\nversion = 4\nchecksum = \"pr10\"\nfooter = true\n",
            ),
        ],
        "PR #10: add src/a.rs and update Cargo.lock",
    );
    let pr11_sha = harness.push_pr(
        "pr-11",
        &[
            ("src/b.rs", "pub fn b() -> u32 { 11 }\n"),
            (
                "Cargo.lock",
                "header = 1\nversion = 4\nchecksum = \"pr11\"\nfooter = true\n",
            ),
        ],
        "PR #11: add src/b.rs and update Cargo.lock",
    );

    let resolved_lock = harness.write_fixture_file(
        "resolved-cargo.lock",
        "header = 1\nversion = 4\nchecksum = \"pr10+pr11\"\nfooter = true\n",
    );

    let mut mock_state = MockGiteaState::new();
    mock_state.add_ready_pr(10, "pr-10", &pr10_sha, &initial_dev);
    mock_state.add_ready_pr(11, "pr-11", &pr11_sha, &initial_dev);
    let server = MockGiteaServer::start(mock_state);

    let mut jj_cfg = harness.jj_config();
    jj_cfg.regenerators.insert(
        "cargo-lock".to_owned(),
        RegeneratorCommand {
            program: harness.cp_exe.clone(),
            args: vec![
                resolved_lock.to_string_lossy().into_owned(),
                "Cargo.lock".to_owned(),
            ],
            timeout_ms: None,
            env: BTreeMap::new(),
        },
    );
    let jj_shell = must_ok(JjMergeTrainShell::new(jj_cfg), "jj shell");
    let driver = must_ok(
        GiteaJjMergeTrainDriver::new(OWNER, REPO, server.client(), jj_shell),
        "driver",
    );

    let policy = MergeTrainPolicy {
        mechanical_allowlist: must_ok(
            MechanicalAllowlist::new(vec![AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_owned()),
                regenerator_id: "cargo-lock".to_owned(),
            }]),
            "allowlist",
        ),
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(
        MergeTrainState::with_base(
            format!("{OWNER}/{REPO}"),
            "dev",
            initial_dev.clone(),
            policy,
        ),
        "state",
    );

    // Enqueue PR #10 and PR #11 via Gitea readiness.
    let enq10 = must_ok(
        driver.handle_label_enqueue(&mut state, 10, "alice", NOW_MS),
        "enqueue PR #10",
    );
    assert_eq!(enq10.position, 1);
    assert_eq!(enq10.queue_len, 1);
    assert!(enq10.comment_id.is_some());

    let enq11 = must_ok(
        driver.handle_label_enqueue(&mut state, 11, "bob", NOW_MS + 1_000),
        "enqueue PR #11",
    );
    assert_eq!(enq11.position, 2);
    assert_eq!(enq11.queue_len, 2);
    assert!(enq11.comment_id.is_some());

    let git_exe = harness.git_exe.clone();
    let ci_calls = AtomicUsize::new(0);
    let step = must_ok(
        driver.run_batch_step(&mut state, NOW_MS + 2_000, true, &|ws, tip| {
            ci_calls.fetch_add(1, Ordering::AcqRel);
            let a = git_show_file(&git_exe, ws, tip, "src/a.rs")?;
            let b = git_show_file(&git_exe, ws, tip, "src/b.rs")?;
            let lock = git_show_file(&git_exe, ws, tip, "Cargo.lock")?;
            Ok(a.contains("fn a()")
                && b.contains("fn b()")
                && lock.contains("checksum = \"pr10+pr11\""))
        }),
        "run batch step",
    );

    assert_eq!(ci_calls.load(Ordering::Acquire), 1);
    assert_eq!(step.regenerations.len(), 1);
    assert_eq!(
        step.regenerations
            .first()
            .map(|r| r.modified_paths.as_slice()),
        Some(["Cargo.lock".to_owned()].as_slice())
    );

    let landed_sha = match step.outcome {
        BatchStepOutcome::Landed {
            landed_sha,
            landed_prs,
            ..
        } => {
            assert_eq!(landed_prs, vec![10, 11]);
            landed_sha
        }
        other => unreachable!("expected Landed outcome, got {other:?}"),
    };

    // Bare remote `dev` advanced strictly linearly with both PRs and regenerated Cargo.lock.
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), landed_sha);
    assert_eq!(
        harness.remote_rev_list_count(&format!("{initial_dev}..{landed_sha}")),
        2
    );
    assert_eq!(harness.remote_parent_count(&landed_sha), 1);
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/a.rs"),
        "pub fn a() -> u32 { 10 }\n"
    );
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/b.rs"),
        "pub fn b() -> u32 { 11 }\n"
    );
    assert_eq!(
        harness.remote_show_file(&landed_sha, "Cargo.lock"),
        "header = 1\nversion = 4\nchecksum = \"pr10+pr11\"\nfooter = true\n"
    );

    // Verify mock Gitea received FIFO comments AND exact `manually-merged` payloads for BOTH PRs.
    let gitea_state = server.state();
    let guard = lock_state(&gitea_state);
    assert!(
        guard
            .comments
            .get(&10)
            .and_then(|c| c.first())
            .is_some_and(|body| body.contains("FIFO position **1 of 1**"))
    );
    assert!(
        guard
            .comments
            .get(&11)
            .and_then(|c| c.first())
            .is_some_and(|body| body.contains("FIFO position **2 of 2**"))
    );
    let expected_merge_payload = json!({
        "Do": "manually-merged",
        "merge_commit_id": landed_sha,
    });
    assert_eq!(guard.manual_merges.get(&10), Some(&expected_merge_payload));
    assert_eq!(guard.manual_merges.get(&11), Some(&expected_merge_payload));
    assert_eq!(state.metrics.landed_total, 2);
    assert_eq!(state.metrics.mechanical_autofix_total, 1);
    assert!(state.queued.is_empty());
    assert!(state.active_batch.is_none());
}

#[test]
fn e2e_logic_conflict_kickback_labels_comment_and_preserves_dev() {
    let harness = GitJjHarness::new("logic-kickback");

    // PR #20 modifies line 3 of `src/lib.rs` on the original base.
    let pr20_sha = harness.push_pr(
        "pr-20",
        &[(
            "src/lib.rs",
            "// line 1\n// line 2\npub fn value() -> u32 { 20 }\n// line 4\n",
        )],
        "PR #20: set value to 20",
    );
    // `dev` advances with a conflicting edit on line 3 of `src/lib.rs`.
    let dev_after_conflict = harness.direct_push_dev(
        "src/lib.rs",
        "// line 1\n// line 2\npub fn value() -> u32 { 99 }\n// line 4\n",
        "dev: set value to 99",
    );

    let mut mock_state = MockGiteaState::new();
    mock_state.add_ready_pr(20, "pr-20", &pr20_sha, &dev_after_conflict);
    let server = MockGiteaServer::start(mock_state);
    let jj_shell = must_ok(JjMergeTrainShell::new(harness.jj_config()), "jj shell");
    let driver = must_ok(
        GiteaJjMergeTrainDriver::new(OWNER, REPO, server.client(), jj_shell),
        "driver",
    );

    let mut state = must_ok(
        MergeTrainState::with_base(
            format!("{OWNER}/{REPO}"),
            "dev",
            dev_after_conflict.clone(),
            MergeTrainPolicy::default(),
        ),
        "state",
    );
    let _ = must_ok(
        driver.handle_label_enqueue(&mut state, 20, "alice", NOW_MS),
        "enqueue PR #20",
    );

    let step = must_ok(
        driver.run_batch_step(&mut state, NOW_MS + 1_000, true, &|_ws, _tip| {
            Err("CI runner must not execute on a conflicted logic kickback".to_owned())
        }),
        "run batch step with logic conflict",
    );

    match step.outcome {
        BatchStepOutcome::LogicConflictKickback {
            pr_number,
            locations,
            ..
        } => {
            assert_eq!(pr_number, 20);
            assert!(
                locations
                    .iter()
                    .any(|loc| loc.path == "src/lib.rs" && loc.line == 3),
                "expected exact src/lib.rs:3 conflict, got {locations:?}"
            );
        }
        other => unreachable!("expected LogicConflictKickback, got {other:?}"),
    }

    // `dev` is completely untouched.
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), dev_after_conflict);
    assert_eq!(
        harness.remote_show_file(&dev_after_conflict, "src/lib.rs"),
        "// line 1\n// line 2\npub fn value() -> u32 { 99 }\n// line 4\n"
    );

    // Gitea labels updated (`needs-rebase` added, `merge-train` removed) and exact `src/lib.rs:3` commented.
    let gitea_state = server.state();
    let guard = lock_state(&gitea_state);
    let labels = guard.pr_label_names(20);
    assert!(labels.contains(NEEDS_REBASE_LABEL));
    assert!(!labels.contains(MERGE_TRAIN_LABEL));
    assert!(guard.manual_merges.is_empty());
    let comments = guard.comments.get(&20).cloned().unwrap_or_default();
    assert!(
        comments
            .iter()
            .any(|body| body.contains("`src/lib.rs:3`") && body.contains(NEEDS_REBASE_LABEL)),
        "expected needs-rebase comment with src/lib.rs:3, got {comments:?}"
    );
    assert_eq!(state.metrics.logic_kickback_total, 1);
    assert!(state.queued.is_empty());
    assert!(state.active_batch.is_none());
}

#[test]
fn e2e_red_batch_bisection_isolates_culprit_and_lands_survivors() {
    let harness = GitJjHarness::new("bisect-culprit");
    let initial_dev = harness.remote_ref_sha("refs/heads/dev");

    let pr30_sha = harness.push_pr(
        "pr-30",
        &[("src/ok30.rs", "pub fn ok30() -> u32 { 30 }\n")],
        "PR #30: good feature",
    );
    let pr31_sha = harness.push_pr(
        "pr-31",
        &[("src/broken31.rs", "COMPILE_ERROR_BROKEN_PR_31\n")],
        "PR #31: broken culprit",
    );
    let pr32_sha = harness.push_pr(
        "pr-32",
        &[("src/ok32.rs", "pub fn ok32() -> u32 { 32 }\n")],
        "PR #32: good feature",
    );

    let mut mock_state = MockGiteaState::new();
    for (num, branch, sha) in [
        (30, "pr-30", pr30_sha.as_str()),
        (31, "pr-31", pr31_sha.as_str()),
        (32, "pr-32", pr32_sha.as_str()),
    ] {
        mock_state.add_ready_pr(num, branch, sha, &initial_dev);
    }
    let server = MockGiteaServer::start(mock_state);
    let jj_shell = must_ok(JjMergeTrainShell::new(harness.jj_config()), "jj shell");
    let driver = must_ok(
        GiteaJjMergeTrainDriver::new(OWNER, REPO, server.client(), jj_shell),
        "driver",
    );

    let mut state = must_ok(
        MergeTrainState::with_base(
            format!("{OWNER}/{REPO}"),
            "dev",
            initial_dev.clone(),
            MergeTrainPolicy::default(),
        ),
        "state",
    );

    for (idx, pr_num) in [30_u64, 31, 32].into_iter().enumerate() {
        let enq = must_ok(
            driver.handle_label_enqueue(&mut state, pr_num, "alice", NOW_MS + (idx as u64) * 1_000),
            &format!("enqueue PR #{pr_num}"),
        );
        assert_eq!(enq.position, idx + 1);
    }

    let git_exe = harness.git_exe.clone();
    let ci_runs = AtomicUsize::new(0);
    let steps = must_ok(
        driver.run_until_idle(&mut state, NOW_MS + 5_000, true, 16, &|ws, tip| {
            ci_runs.fetch_add(1, Ordering::AcqRel);
            let has_broken = git_tree_contains(&git_exe, ws, tip, "src/broken31.rs")?;
            Ok(!has_broken)
        }),
        "bisect and drain train",
    );

    // Full batch [30,31,32] -> fail; left [30] -> pass+land; right [31,32] -> fail;
    // pair probe [31] -> fail+eject; surviving [32] -> pass+land.
    assert_eq!(steps.len(), 5);
    assert_eq!(ci_runs.load(Ordering::Acquire), 5);

    let final_dev = harness.remote_ref_sha("refs/heads/dev");
    assert_ne!(final_dev, initial_dev);
    assert_eq!(
        harness.remote_rev_list_count(&format!("{initial_dev}..{final_dev}")),
        2
    );
    assert_eq!(harness.remote_parent_count(&final_dev), 1);

    let files = harness.remote_list_files(&final_dev);
    assert!(files.contains("src/ok30.rs"));
    assert!(files.contains("src/ok32.rs"));
    assert!(!files.contains("src/broken31.rs"));

    let gitea_state = server.state();
    let guard = lock_state(&gitea_state);
    assert_eq!(guard.manual_merges.len(), 2);
    assert!(guard.manual_merges.contains_key(&30));
    assert!(!guard.manual_merges.contains_key(&31));
    assert!(guard.manual_merges.contains_key(&32));
    assert_eq!(
        guard
            .manual_merges
            .get(&30)
            .and_then(|v| v.get("Do"))
            .and_then(Value::as_str),
        Some("manually-merged")
    );
    assert_eq!(
        guard.manual_merges.get(&32),
        Some(&json!({
            "Do": "manually-merged",
            "merge_commit_id": final_dev,
        }))
    );
    // Culprit #31 had `merge-train` label removed.
    assert!(!guard.pr_label_names(31).contains(MERGE_TRAIN_LABEL));

    assert_eq!(state.metrics.landed_total, 2);
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert!(state.queued.is_empty());
    assert!(state.active_batch.is_none());
    assert!(state.bisect.is_none());
}

#[test]
fn e2e_negative_readiness_gates_and_cas_drift_fail_closed_then_recover() {
    let harness = GitJjHarness::new("negative-cas");
    let initial_dev = harness.remote_ref_sha("refs/heads/dev");

    let pr40_sha = harness.push_pr("pr-40", &[("src/p40.rs", "pub fn p40() {}\n")], "PR #40");
    let pr41_sha = harness.push_pr("pr-41", &[("src/p41.rs", "pub fn p41() {}\n")], "PR #41");
    let pr42_sha = harness.push_pr("pr-42", &[("src/p42.rs", "pub fn p42() {}\n")], "PR #42");
    let pr43_sha = harness.push_pr("pr-43", &[("src/p43.rs", "pub fn p43() {}\n")], "PR #43");

    let mut mock_state = MockGiteaState::new();
    // PR #40: unreviewed
    mock_state.add_pr(MockPr {
        number: 40,
        head_ref: "pr-40".to_owned(),
        head_sha: pr40_sha,
        base_ref: "dev".to_owned(),
        base_sha: initial_dev.clone(),
        approved: false,
        status_state: "success".to_owned(),
        status_updated_at: FRESH_STATUS_AT.to_owned(),
        labels: BTreeSet::from([1]),
        merged: false,
        changed_files: Vec::new(),
    });
    // PR #41: stale CI (10h old > 8h green window)
    mock_state.add_pr(MockPr {
        number: 41,
        head_ref: "pr-41".to_owned(),
        head_sha: pr41_sha,
        base_ref: "dev".to_owned(),
        base_sha: initial_dev.clone(),
        approved: true,
        status_state: "success".to_owned(),
        status_updated_at: STALE_STATUS_AT.to_owned(),
        labels: BTreeSet::from([1]),
        merged: false,
        changed_files: Vec::new(),
    });
    // PR #42: targets protected `main` branch
    mock_state.add_pr(MockPr {
        number: 42,
        head_ref: "pr-42".to_owned(),
        head_sha: pr42_sha,
        base_ref: "main".to_owned(),
        base_sha: initial_dev.clone(),
        approved: true,
        status_state: "success".to_owned(),
        status_updated_at: FRESH_STATUS_AT.to_owned(),
        labels: BTreeSet::from([1]),
        merged: false,
        changed_files: Vec::new(),
    });
    // PR #43: valid
    mock_state.add_ready_pr(43, "pr-43", &pr43_sha, &initial_dev);
    let server = MockGiteaServer::start(mock_state);
    let jj_shell = must_ok(JjMergeTrainShell::new(harness.jj_config()), "jj shell");
    let driver = must_ok(
        GiteaJjMergeTrainDriver::new(OWNER, REPO, server.client(), jj_shell),
        "driver",
    );
    let mut state = must_ok(
        MergeTrainState::with_base(
            format!("{OWNER}/{REPO}"),
            "dev",
            initial_dev.clone(),
            MergeTrainPolicy::default(),
        ),
        "state",
    );

    assert_eq!(
        domain_code(driver.handle_label_enqueue(&mut state, 40, "alice", NOW_MS)),
        "merge_train_not_reviewed"
    );
    assert_eq!(
        domain_code(driver.handle_label_enqueue(&mut state, 41, "alice", NOW_MS)),
        "merge_train_stale_green_ci"
    );
    assert_eq!(
        domain_code(driver.handle_label_enqueue(&mut state, 42, "alice", NOW_MS)),
        "merge_train_target_branch_forbidden"
    );
    assert!(state.queued.is_empty());

    // Enqueue valid PR #43.
    let _ = must_ok(
        driver.handle_label_enqueue(&mut state, 43, "alice", NOW_MS),
        "enqueue PR #43",
    );

    // Simulate concurrent direct push to `dev` while CI is running so CAS push fails closed.
    let pushed_hotfix = Arc::new(Mutex::new(Option::<String>::None));
    let pushed_hotfix_cb = Arc::clone(&pushed_hotfix);
    let cas_err = driver.run_batch_step(&mut state, NOW_MS + 1_000, true, &|_ws, _tip| {
        let hotfix_sha =
            harness.direct_push_dev("hotfix.txt", "urgent hotfix\n", "direct hotfix on dev");
        *lock_state(&pushed_hotfix_cb) = Some(hotfix_sha);
        Ok(true)
    });
    assert_eq!(domain_code(cas_err), "cas_base_drift");

    let hotfix_sha = must_some(lock_state(&pushed_hotfix).clone(), "hotfix sha");
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), hotfix_sha);
    {
        let gitea_state = server.state();
        let guard = lock_state(&gitea_state);
        assert!(guard.manual_merges.is_empty());
        assert!(!guard.comments.contains_key(&40));
        assert!(!guard.comments.contains_key(&41));
        assert!(!guard.comments.contains_key(&42));
    }

    // Next step observes `dev` moved (`TargetMoved`), restacks PR #43 onto `hotfix_sha`, and lands cleanly!
    let recovery = must_ok(
        driver.run_batch_step(&mut state, NOW_MS + 2_000, true, &|_ws, _tip| Ok(true)),
        "recovery step after target move",
    );
    assert!(recovery.target_moved);
    assert_eq!(recovery.base_sha, hotfix_sha);
    assert_eq!(state.metrics.target_drift_invalidations_total, 1);

    let landed_sha = match recovery.outcome {
        BatchStepOutcome::Landed {
            landed_sha,
            landed_prs,
            ..
        } => {
            assert_eq!(landed_prs, vec![43]);
            landed_sha
        }
        other => unreachable!("expected Landed on recovery, got {other:?}"),
    };
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), landed_sha);
    assert_eq!(
        harness.remote_show_file(&landed_sha, "hotfix.txt"),
        "urgent hotfix\n"
    );
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/p43.rs"),
        "pub fn p43() {}\n"
    );
    let gitea_state = server.state();
    let guard = lock_state(&gitea_state);
    assert_eq!(
        guard.manual_merges.get(&43),
        Some(&json!({
            "Do": "manually-merged",
            "merge_commit_id": landed_sha,
        }))
    );
    // Sanity check timestamp constant matches 2026-11-30T23:00:00Z.
    assert_eq!(
        kiln_adapter_gitea::merge_train::parse_rfc3339_unix_secs("2026-11-30T23:00:00Z"),
        Some(NOW_SECS)
    );
}

#[derive(Debug)]
struct RecordingHookSink {
    hook_id: String,
    events: Arc<Mutex<Vec<MergeTrainEvent>>>,
}

impl MergeTrainHookSink for RecordingHookSink {
    fn deliver(&self, event: &MergeTrainEvent) -> PortResult<Vec<HookDeliveryReport>> {
        lock_state(&self.events).push(event.clone());
        Ok(vec![HookDeliveryReport {
            hook_id: self.hook_id.clone(),
            event_kind: event.kind,
            status: HookDeliveryStatus::Delivered,
        }])
    }
}

#[test]
fn e2e_conflict_aware_grouping_with_fetch_pr_files_and_hooks() {
    let harness = GitJjHarness::new("conflict-aware-hooks");
    let initial_dev = harness.remote_ref_sha("refs/heads/dev");

    // PR #50 and PR #51 both edit line 3 of `src/lib.rs` (will conflict!).
    // PR #52 edits a completely disjoint file `src/disjoint52.rs`.
    let pr50_sha = harness.push_pr(
        "pr-50",
        &[(
            "src/lib.rs",
            "// line 1\n// line 2\npub fn value() -> u32 { 50 }\n// line 4\n",
        )],
        "PR #50: update src/lib.rs to 50",
    );
    let pr51_sha = harness.push_pr(
        "pr-51",
        &[(
            "src/lib.rs",
            "// line 1\n// line 2\npub fn value() -> u32 { 51 }\n// line 4\n",
        )],
        "PR #51: conflicting update to src/lib.rs",
    );
    let pr52_sha = harness.push_pr(
        "pr-52",
        &[("src/disjoint52.rs", "pub fn disjoint52() -> u32 { 52 }\n")],
        "PR #52: disjoint file",
    );

    let mut mock_state = MockGiteaState::new();
    mock_state.add_ready_pr_with_files(
        50,
        "pr-50",
        &pr50_sha,
        &initial_dev,
        vec!["src/lib.rs".to_owned()],
    );
    mock_state.add_ready_pr_with_files(
        51,
        "pr-51",
        &pr51_sha,
        &initial_dev,
        vec!["src/lib.rs".to_owned()],
    );
    mock_state.add_ready_pr_with_files(
        52,
        "pr-52",
        &pr52_sha,
        &initial_dev,
        vec!["src/disjoint52.rs".to_owned()],
    );
    let server = MockGiteaServer::start(mock_state);

    let recorded_events = Arc::new(Mutex::new(Vec::<MergeTrainEvent>::new()));
    let sink = Arc::new(RecordingHookSink {
        hook_id: "e2e-recorder".to_owned(),
        events: Arc::clone(&recorded_events),
    });

    let jj_shell = must_ok(JjMergeTrainShell::new(harness.jj_config()), "jj shell");
    let driver = must_ok(
        GiteaJjMergeTrainDriver::new(OWNER, REPO, server.client(), jj_shell),
        "driver",
    )
    .with_hook_sink(sink);

    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_fifo_skips: 3,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(
        MergeTrainState::with_base(
            format!("{OWNER}/{REPO}"),
            "dev",
            initial_dev.clone(),
            policy,
        ),
        "state",
    );

    for (idx, pr_num) in [50_u64, 51, 52].into_iter().enumerate() {
        let summary = must_ok(
            driver.handle_label_enqueue(&mut state, pr_num, "alice", NOW_MS + (idx as u64) * 1_000),
            &format!("enqueue PR #{pr_num}"),
        );
        assert_eq!(summary.hook_deliveries.len(), 1);
        assert_eq!(
            summary.hook_deliveries.first().map(|r| r.event_kind),
            Some(MergeTrainEventKind::Enqueued)
        );
    }

    // Verify `fetch_pr_files` populated `touched_paths` on all 3 entries.
    let touched_by_pr: BTreeMap<u64, Vec<String>> = state
        .queued
        .iter()
        .map(|entry| (entry.pr_number, entry.touched_paths.clone()))
        .collect();
    assert_eq!(touched_by_pr.get(&50), Some(&vec!["src/lib.rs".to_owned()]));
    assert_eq!(touched_by_pr.get(&51), Some(&vec!["src/lib.rs".to_owned()]));
    assert_eq!(
        touched_by_pr.get(&52),
        Some(&vec!["src/disjoint52.rs".to_owned()])
    );

    // Step 1: ConflictAware skips PR #51 (overlaps `src/lib.rs` with PR #50) and groups [50, 52]!
    let step1 = must_ok(
        driver.run_batch_step(&mut state, NOW_MS + 4_000, true, &|_ws, _tip| Ok(true)),
        "conflict-aware batch step 1",
    );
    let landed_sha = match step1.outcome {
        BatchStepOutcome::Landed {
            landed_sha,
            landed_prs,
            ..
        } => {
            assert_eq!(landed_prs, vec![50, 52]);
            landed_sha
        }
        other => unreachable!("expected [50, 52] to land, got {other:?}"),
    };
    assert_eq!(state.metrics.conflict_aware_reorders_total, 1);
    assert_eq!(state.queued.len(), 1);
    assert_eq!(state.queued.first().map(|e| e.pr_number), Some(51));
    assert_eq!(state.queued.first().map(|e| e.fifo_skips), Some(1));
    assert_eq!(
        step1
            .hook_deliveries
            .iter()
            .map(|r| r.event_kind)
            .collect::<Vec<_>>(),
        vec![
            MergeTrainEventKind::BatchPlanned,
            MergeTrainEventKind::BatchLanded,
        ]
    );

    // Step 2: PR #51 now conflicts on `src/lib.rs:3` against landed PR #50 -> LogicConflictKickback!
    let step2 = must_ok(
        driver.run_batch_step(&mut state, NOW_MS + 5_000, true, &|_ws, _tip| {
            Err("CI runner must not run on logic conflict".to_owned())
        }),
        "conflict-aware batch step 2",
    );
    match step2.outcome {
        BatchStepOutcome::LogicConflictKickback {
            pr_number,
            locations,
            ..
        } => {
            assert_eq!(pr_number, 51);
            assert!(
                locations
                    .iter()
                    .any(|loc| loc.path == "src/lib.rs" && loc.line == 3),
                "expected src/lib.rs:3 conflict, got {locations:?}"
            );
        }
        other => unreachable!("expected LogicConflictKickback for PR #51, got {other:?}"),
    }
    assert_eq!(
        step2
            .hook_deliveries
            .iter()
            .map(|r| r.event_kind)
            .collect::<Vec<_>>(),
        vec![
            MergeTrainEventKind::BatchPlanned,
            MergeTrainEventKind::LogicConflictKickback,
        ]
    );

    // Inspect all structured events emitted to the hook sink in order.
    let events = lock_state(&recorded_events).clone();
    let kinds: Vec<MergeTrainEventKind> = events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            MergeTrainEventKind::Enqueued,
            MergeTrainEventKind::Enqueued,
            MergeTrainEventKind::Enqueued,
            MergeTrainEventKind::BatchPlanned,
            MergeTrainEventKind::BatchLanded,
            MergeTrainEventKind::BatchPlanned,
            MergeTrainEventKind::LogicConflictKickback,
        ]
    );
    let landed_event = must_some(
        events
            .iter()
            .find(|e| e.kind == MergeTrainEventKind::BatchLanded),
        "BatchLanded event",
    );
    assert_eq!(landed_event.pr_numbers, vec![50, 52]);
    assert_eq!(
        landed_event.landed_sha.as_deref(),
        Some(landed_sha.as_str())
    );

    let kickback_event = must_some(
        events
            .iter()
            .find(|e| e.kind == MergeTrainEventKind::LogicConflictKickback),
        "LogicConflictKickback event",
    );
    assert_eq!(kickback_event.pr_numbers, vec![51]);
    assert!(
        kickback_event
            .conflicts
            .iter()
            .any(|loc| loc.path == "src/lib.rs" && loc.line == Some(3)),
        "expected exact src/lib.rs:3 in hook event conflicts, got {:?}",
        kickback_event.conflicts
    );
}
