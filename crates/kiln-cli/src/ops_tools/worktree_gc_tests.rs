//! Unit and integration tests for `onix-worktree-gc`.

use super::*;
use std::io::{Read, Write as IoWrite};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

static NEXT_TMP_ID: AtomicUsize = AtomicUsize::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, String> {
        let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "kiln-wtgc-{prefix}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|e| format!("create tempdir: {e}"))?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct MockClaimsServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockClaimsServer {
    fn start(claims_json: String) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind mock server: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("local_addr: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            claims_json.len(),
                            claims_json
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            url: format!("http://{addr}/v1/claims"),
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for MockClaimsServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn git_ok(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .map_err(|e| format!("spawn git {args:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn init_bare_and_clone(
    tmp: &Path,
    org: &str,
    repo: &str,
    github_url_remote: Option<&str>,
) -> Result<(PathBuf, PathBuf), String> {
    let bare = tmp.join("remotes").join(org).join(format!("{repo}.git"));
    if let Some(p) = bare.parent() {
        fs::create_dir_all(p).map_err(|e| format!("mkdir bare parent: {e}"))?;
    }
    let status = Command::new("git")
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(&bare)
        .output()
        .map_err(|e| format!("git init bare: {e}"))?;
    if !status.status.success() {
        return Err(String::from("git init bare failed"));
    }

    let seed = tmp.join("seed").join(repo);
    fs::create_dir_all(&seed).map_err(|e| format!("mkdir seed: {e}"))?;
    let status = Command::new("git")
        .args(["init", "--initial-branch=main"])
        .arg(&seed)
        .output()
        .map_err(|e| format!("git init seed: {e}"))?;
    if !status.status.success() {
        return Err(String::from("git init seed failed"));
    }
    git_ok(&seed, &["config", "user.email", "test@onix.invalid"])?;
    git_ok(&seed, &["config", "user.name", "Onix Test"])?;
    fs::write(seed.join("README.md"), format!("# {org}/{repo}\n"))
        .map_err(|e| format!("write README: {e}"))?;
    git_ok(&seed, &["add", "README.md"])?;
    git_ok(&seed, &["commit", "-m", "initial"])?;
    let bare_str = bare.to_string_lossy().into_owned();
    git_ok(&seed, &["remote", "add", "origin", &bare_str])?;
    git_ok(&seed, &["push", "-u", "origin", "main"])?;

    let clone_dir = tmp.join("roots").join(repo);
    if let Some(p) = clone_dir.parent() {
        fs::create_dir_all(p).map_err(|e| format!("mkdir clone parent: {e}"))?;
    }
    let status = Command::new("git")
        .arg("clone")
        .arg(&bare)
        .arg(&clone_dir)
        .output()
        .map_err(|e| format!("git clone: {e}"))?;
    if !status.status.success() {
        return Err(String::from("git clone failed"));
    }
    git_ok(&clone_dir, &["config", "user.email", "test@onix.invalid"])?;
    git_ok(&clone_dir, &["config", "user.name", "Onix Test"])?;
    if let Some(gh) = github_url_remote {
        git_ok(&clone_dir, &["remote", "add", "github", gh])?;
    }
    Ok((bare, clone_dir))
}

#[test]
fn parse_remote_repo_slug_handles_transports() {
    assert_eq!(
        parse_remote_repo_slug("git@github.com:OnixResearch/kiln.git").as_deref(),
        Some("onixresearch/kiln")
    );
    assert_eq!(
        parse_remote_repo_slug("https://github.com/brittonr/aspen.git").as_deref(),
        Some("brittonr/aspen")
    );
    assert_eq!(
        parse_remote_repo_slug("ssh://git@github.com/onixcomputer/onix-core").as_deref(),
        Some("onixcomputer/onix-core")
    );
    assert_eq!(parse_remote_repo_slug("aspen://aspenv2/123"), None);
    assert_eq!(
        parse_remote_repo_slug("rad://z3ogVWyrqsLrgPNCFtS9R72e98yoh"),
        None
    );
    assert_eq!(parse_remote_repo_slug("/tmp/local-bare.git"), None);
}

#[test]
fn classify_worktree_enforces_exact_precedence() {
    let (b, _) = classify_worktree(true, true, Some(false), Some(false), None);
    assert_eq!(b, BUCKET_CLAIMED_SKIP);

    let (b, _) = classify_worktree(false, true, None, None, None);
    assert_eq!(b, BUCKET_BROKEN_ADMIN);

    let (b, _) = classify_worktree(false, false, Some(false), Some(true), None);
    assert_eq!(b, BUCKET_STALE_DIRTY);

    let (b, _) = classify_worktree(false, false, Some(true), Some(false), None);
    assert_eq!(b, BUCKET_UNPUSHED);

    let (b, _) = classify_worktree(false, false, Some(true), Some(true), None);
    assert_eq!(b, BUCKET_SAFE_PRUNE);
}

#[test]
fn stray_worktree_names_match_expected_patterns() {
    assert!(is_stray_worktree_name("aspen-w1"));
    assert!(is_stray_worktree_name("aspen-foo-20261205"));
    assert!(is_stray_worktree_name("chaoscontrol-run"));
    assert!(is_stray_worktree_name("octet-check"));
    assert!(is_stray_worktree_name("kiln-wt-abc"));
    assert!(is_stray_worktree_name("anything-20261205"));
    assert!(!is_stray_worktree_name("kiln"));
    assert!(!is_stray_worktree_name("aspen-work"));
}

#[test]
fn integration_classification_apply_fail_closed_and_new() -> Result<(), String> {
    let td = TempDir::new("full")?;
    let tmp = &td.path;
    let (_, aspen_repo) = init_bare_and_clone(
        tmp,
        "brittonr",
        "aspen",
        Some("git@github.com:brittonr/aspen.git"),
    )?;
    let (_, claimed_repo) = init_bare_and_clone(
        tmp,
        "OnixResearch",
        "kiln",
        Some("https://github.com/OnixResearch/kiln.git"),
    )?;

    let roots_dir = tmp.join("roots");
    let wt_base = tmp.join("worktrees");
    fs::create_dir_all(&wt_base).map_err(|e| format!("mkdir wt_base: {e}"))?;

    let wt_safe_stray = roots_dir.join("aspen-w1");
    git_ok(
        &aspen_repo,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_safe_stray.to_string_lossy(),
            "origin/main",
        ],
    )?;

    let wt_safe_branch = wt_base.join("aspen-clean");
    git_ok(
        &aspen_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/clean",
            &wt_safe_branch.to_string_lossy(),
            "origin/main",
        ],
    )?;

    let wt_dirty_untracked = wt_base.join("aspen-dirty-untracked");
    git_ok(
        &aspen_repo,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_dirty_untracked.to_string_lossy(),
            "origin/main",
        ],
    )?;
    fs::write(wt_dirty_untracked.join("scratch.txt"), "keep me\n")
        .map_err(|e| format!("write scratch: {e}"))?;

    let wt_unpushed = wt_base.join("aspen-unpushed");
    git_ok(
        &aspen_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/unpushed",
            &wt_unpushed.to_string_lossy(),
            "origin/main",
        ],
    )?;
    fs::write(wt_unpushed.join("new.txt"), "unpushed\n")
        .map_err(|e| format!("write new.txt: {e}"))?;
    git_ok(&wt_unpushed, &["add", "new.txt"])?;
    git_ok(&wt_unpushed, &["commit", "-m", "local unpushed work"])?;

    let wt_broken = wt_base.join("aspen-broken");
    git_ok(
        &aspen_repo,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_broken.to_string_lossy(),
            "origin/main",
        ],
    )?;
    fs::remove_dir_all(&wt_broken).map_err(|e| format!("rm broken: {e}"))?;

    let wt_claimed = wt_base.join("kiln-claimed");
    git_ok(
        &claimed_repo,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_claimed.to_string_lossy(),
            "origin/main",
        ],
    )?;

    let claims_payload = serde_json::json!({
        "claims": [{
            "state": "open",
            "fence": 1255,
            "holder": {"tool": "antigravity", "host": "britton-desktop", "session": "s1"},
            "scope": {"path": {"path": "tools"}, "target": {"repository": "onixresearch/kiln"}}
        }]
    })
    .to_string();

    let srv = MockClaimsServer::start(claims_payload)?;

    // Dry-run scan
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_io(
        &[
            String::from("--json"),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--claims-url"),
            srv.url.clone(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let report: ScanReport =
        serde_json::from_slice(&out).map_err(|e| format!("parse json: {e}"))?;
    assert!(!report.apply);
    assert_eq!(report.claims_status, "loaded");
    assert_eq!(report.counts.get(BUCKET_SAFE_PRUNE), Some(&2));
    assert_eq!(report.counts.get(BUCKET_STALE_DIRTY), Some(&1));
    assert_eq!(report.counts.get(BUCKET_UNPUSHED), Some(&1));
    assert_eq!(report.counts.get(BUCKET_BROKEN_ADMIN), Some(&1));
    assert_eq!(report.counts.get(BUCKET_CLAIMED_SKIP), Some(&1));
    assert!(wt_safe_stray.exists());

    // Fail-closed when claims server unreachable
    let mut out_fc = Vec::new();
    let mut err_fc = Vec::new();
    let rc_fc = run_with_io(
        &[
            String::from("scan"),
            String::from("--apply"),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--claims-url"),
            String::from("http://127.0.0.1:1/v1/claims"),
        ],
        &mut out_fc,
        &mut err_fc,
    );
    assert_eq!(rc_fc, 2);
    assert!(String::from_utf8_lossy(&err_fc).contains("--ignore-claims"));
    assert!(wt_safe_stray.exists());

    // Apply removes SAFE_PRUNE and prunes BROKEN_ADMIN while keeping dirty/unpushed/claimed
    let mut out_ap = Vec::new();
    let mut err_ap = Vec::new();
    let rc_ap = run_with_io(
        &[
            String::from("scan"),
            String::from("--apply"),
            String::from("--json"),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--claims-url"),
            srv.url.clone(),
        ],
        &mut out_ap,
        &mut err_ap,
    );
    assert_eq!(rc_ap, 0, "stderr: {}", String::from_utf8_lossy(&err_ap));
    assert!(!wt_safe_stray.exists());
    assert!(!wt_safe_branch.exists());
    assert!(wt_dirty_untracked.exists());
    assert!(wt_unpushed.exists());
    assert!(wt_claimed.exists());
    let aspen_list = git_ok(&aspen_repo, &["worktree", "list", "--porcelain"])?;
    assert!(!aspen_list.contains(&wt_broken.to_string_lossy().into_owned()));

    // `new` subcommand creates ephemeral worktree under custom root and rejects traversal
    let custom_root = tmp.join("custom-wt-root");
    let mut out_new = Vec::new();
    let mut err_new = Vec::new();
    let rc_new = run_with_io(
        &[
            String::from("new"),
            String::from("OnixResearch/kiln"),
            String::from("fix-hygiene"),
            String::from("origin/main"),
            String::from("--worktree-root"),
            custom_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--json"),
        ],
        &mut out_new,
        &mut err_new,
    );
    assert_eq!(rc_new, 0, "stderr: {}", String::from_utf8_lossy(&err_new));
    let expected = custom_root
        .join("OnixResearch")
        .join("kiln")
        .join("fix-hygiene");
    assert!(expected.exists());
    assert!(expected.join(".git").is_file());

    // Path traversal rejected
    let mut out_bad = Vec::new();
    let mut err_bad = Vec::new();
    let rc_bad = run_with_io(
        &[
            String::from("new"),
            String::from("OnixResearch/kiln"),
            String::from("../escape"),
            String::from("--worktree-root"),
            custom_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
        ],
        &mut out_bad,
        &mut err_bad,
    );
    assert_ne!(rc_bad, 0);
    Ok(())
}
