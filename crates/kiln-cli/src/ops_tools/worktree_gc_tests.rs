//! Unit and integration tests for `onix-worktree-gc`.

use super::*;
use std::io::{Read, Write as IoWrite};

type TempDir = crate::ops_tools::common::test_helpers::ScopedTempDir;

fn temp_dir(prefix: &str) -> Result<TempDir, String> {
    crate::ops_tools::common::test_helpers::ScopedTempDir::new("kiln-wtgc", prefix)
}

struct MockClaimsServer {
    url: String,
    _server: crate::ops_tools::common::test_helpers::MockTcpServer,
}

impl MockClaimsServer {
    fn start(claims_json: String) -> Result<Self, String> {
        let server = crate::ops_tools::common::test_helpers::MockTcpServer::start(
            10,
            move |stream| {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    claims_json.len(),
                    claims_json
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            },
        )?;
        Ok(Self {
            url: format!("http://{}/v1/claims", server.addr),
            _server: server,
        })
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
    let (b, _) = classify_worktree(
        WorktreeClaimStatus::Claimed,
        WorktreeAdminHealth::MissingOrPrunable,
        Some(false),
        Some(false),
        None,
    );
    assert_eq!(b, BUCKET_CLAIMED_SKIP);

    let (b, _) = classify_worktree(
        WorktreeClaimStatus::Unclaimed,
        WorktreeAdminHealth::MissingOrPrunable,
        None,
        None,
        None,
    );
    assert_eq!(b, BUCKET_BROKEN_ADMIN);

    let (b, _) = classify_worktree(
        WorktreeClaimStatus::Unclaimed,
        WorktreeAdminHealth::Healthy,
        Some(false),
        Some(true),
        None,
    );
    assert_eq!(b, BUCKET_STALE_DIRTY);

    let (b, _) = classify_worktree(
        WorktreeClaimStatus::Unclaimed,
        WorktreeAdminHealth::Healthy,
        Some(true),
        Some(false),
        None,
    );
    assert_eq!(b, BUCKET_UNPUSHED);

    let (b, _) = classify_worktree(
        WorktreeClaimStatus::Unclaimed,
        WorktreeAdminHealth::Healthy,
        Some(true),
        Some(true),
        None,
    );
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
    let td = temp_dir("full")?;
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

fn init_rust_repo(
    tmp: &Path,
    org: &str,
    repo: &str,
    existing_cargo_config: Option<&str>,
) -> Result<(PathBuf, PathBuf), String> {
    let (bare, clone_dir) = init_bare_and_clone(
        tmp,
        org,
        repo,
        Some(&format!("https://github.com/{org}/{repo}.git")),
    )?;
    fs::write(
        clone_dir.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .map_err(|e| format!("write Cargo.toml: {e}"))?;
    git_ok(&clone_dir, &["add", "Cargo.toml"])?;
    if let Some(cfg) = existing_cargo_config {
        let cargo_dir = clone_dir.join(".cargo");
        fs::create_dir_all(&cargo_dir).map_err(|e| format!("mkdir .cargo: {e}"))?;
        fs::write(cargo_dir.join("config.toml"), cfg)
            .map_err(|e| format!("write existing .cargo/config.toml: {e}"))?;
        git_ok(&clone_dir, &["add", ".cargo/config.toml"])?;
    }
    git_ok(&clone_dir, &["commit", "-m", "add cargo manifest"])?;
    git_ok(&clone_dir, &["push", "origin", "main"])?;
    Ok((bare, clone_dir))
}

#[test]
fn new_subcommand_accepts_double_dash_separator_end_to_end() -> Result<(), String> {
    let td = temp_dir("double-dash")?;
    let tmp = &td.path;
    let (_, _repo) = init_bare_and_clone(
        tmp,
        "OnixResearch",
        "kiln",
        Some("https://github.com/OnixResearch/kiln.git"),
    )?;
    let roots_dir = tmp.join("roots");
    let wt_root = tmp.join("wt-root");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("--json"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--"),
            String::from("OnixResearch/kiln"),
            String::from("dash-sep-wt"),
            String::from("origin/main"),
        ],
        |_| None,
        |_| None,
        &mut out,
        &mut err,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let payload: Value =
        serde_json::from_slice(&out).map_err(|e| format!("parse json output: {e}"))?;
    assert_eq!(
        payload.get("status").and_then(Value::as_str),
        Some("created")
    );
    assert_eq!(
        payload.get("base_ref").and_then(Value::as_str),
        Some("origin/main")
    );
    assert_eq!(
        payload.get("rust_cache_status").and_then(Value::as_str),
        Some("skipped_not_rust_repo")
    );
    let expected = wt_root
        .join("OnixResearch")
        .join("kiln")
        .join("dash-sep-wt");
    assert!(expected.join(".git").is_file());
    Ok(())
}

#[test]
fn new_rust_repo_wires_mantle_rust_cache_cleanly_and_respects_opt_out() -> Result<(), String> {
    let td = temp_dir("rust-cache")?;
    let tmp = &td.path;
    let (_, _rust_repo) = init_rust_repo(tmp, "OnixResearch", "demo-crate", None)?;
    let roots_dir = tmp.join("roots");
    let wt_root = tmp.join("wt-root");

    // Fake wrapper binary + fake local daemon socket file + fake policy file.
    let fake_wrapper = tmp.join("bin").join("mantle-rustc-wrapper");
    if let Some(p) = fake_wrapper.parent() {
        fs::create_dir_all(p).map_err(|e| format!("mkdir fake bin: {e}"))?;
    }
    fs::write(&fake_wrapper, "fake wrapper\n").map_err(|e| format!("write fake wrapper: {e}"))?;
    let fake_sock = tmp.join("mantle-rust-cache.sock");
    fs::write(&fake_sock, "").map_err(|e| format!("write fake sock: {e}"))?;
    let fake_policy = tmp.join("mantle-rust-cache-policy.json");
    fs::write(&fake_policy, "{}\n").map_err(|e| format!("write fake policy: {e}"))?;

    let env_lookup = |key: &str| match key {
        "KILN_MANTLE_RUST_CACHE_SOCKET" => Some(fake_sock.as_os_str().to_owned()),
        "MANTLE_RUST_CACHE_POLICY" => Some(fake_policy.as_os_str().to_owned()),
        _ => None,
    };
    let which_lookup = |bin: &str| (bin == RUSTC_WRAPPER_BIN).then(|| fake_wrapper.clone());

    // 1. Default behavior: configures `.cargo/config.toml`, excludes it, and keeps `git status` 100% clean.
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("OnixResearch/demo-crate"),
            String::from("with-cache"),
            String::from("origin/main"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--json"),
        ],
        env_lookup,
        which_lookup,
        &mut out,
        &mut err,
    );
    assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let payload: Value = serde_json::from_slice(&out).map_err(|e| format!("parse json: {e}"))?;
    let wt_path = wt_root
        .join("OnixResearch")
        .join("demo-crate")
        .join("with-cache");
    let cargo_cfg = wt_path.join(".cargo").join("config.toml");
    assert!(
        cargo_cfg.is_file(),
        "expected .cargo/config.toml to be written"
    );

    let cfg_text = fs::read_to_string(&cargo_cfg).map_err(|e| format!("read cargo config: {e}"))?;
    assert!(cfg_text.contains("[build]"));
    assert!(cfg_text.contains(&format!(
        "rustc-wrapper = \"{}\"",
        fake_wrapper.to_string_lossy()
    )));
    assert!(cfg_text.contains("[env]"));
    assert!(cfg_text.contains(&format!(
        "MANTLE_RUST_CACHE_POLICY = \"{}\"",
        fake_policy.to_string_lossy()
    )));
    assert!(cfg_text.contains(&format!(
        "MANTLE_RUST_CACHE_SOCKET = \"{}\"",
        fake_sock.to_string_lossy()
    )));

    // Critical invariant: `git status --porcelain=v1 -uall` MUST stay 100% clean!
    let status_out = git_ok(&wt_path, &["status", "--porcelain=v1", "-uall"])?;
    assert!(
        status_out.is_empty(),
        "expected completely clean git status after wiring rust cache, got: {status_out:?}"
    );

    assert_eq!(
        payload.get("rust_cache_status").and_then(Value::as_str),
        Some("configured")
    );
    let rc_obj = payload
        .get("rust_cache")
        .and_then(Value::as_object)
        .ok_or_else(|| String::from("missing rust_cache object"))?;
    assert_eq!(rc_obj.get("enabled").and_then(Value::as_bool), Some(true));
    assert_eq!(
        rc_obj.get("status").and_then(Value::as_str),
        Some("configured")
    );
    assert_eq!(
        rc_obj.get("wrapper").and_then(Value::as_str),
        Some(fake_wrapper.to_string_lossy().as_ref())
    );
    assert_eq!(
        rc_obj.get("socket").and_then(Value::as_str),
        Some(fake_sock.to_string_lossy().as_ref())
    );
    assert_eq!(
        rc_obj.get("policy").and_then(Value::as_str),
        Some(fake_policy.to_string_lossy().as_ref())
    );
    assert_eq!(
        rc_obj.get("config_path").and_then(Value::as_str),
        Some(cargo_cfg.to_string_lossy().as_ref())
    );

    // Creating a second worktree must NOT duplicate the exclude entry.
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let rc2 = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("OnixResearch/demo-crate"),
            String::from("with-cache-2"),
            String::from("origin/main"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--json"),
        ],
        env_lookup,
        which_lookup,
        &mut out2,
        &mut err2,
    );
    assert_eq!(rc2, 0, "stderr: {}", String::from_utf8_lossy(&err2));
    let exclude_path_str = rc_obj
        .get("exclude_path")
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("missing exclude_path"))?;
    let exclude_text =
        fs::read_to_string(exclude_path_str).map_err(|e| format!("read exclude file: {e}"))?;
    assert_eq!(
        exclude_text
            .lines()
            .filter(|l| l.trim() == "/.cargo/config.toml")
            .count(),
        1,
        "exclude entry must not be duplicated"
    );

    // 2. Opt-out via `--no-rust-cache` must NOT create `.cargo/config.toml`.
    let mut out_no = Vec::new();
    let mut err_no = Vec::new();
    let rc_no = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("OnixResearch/demo-crate"),
            String::from("no-cache"),
            String::from("origin/main"),
            String::from("--no-rust-cache"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--json"),
        ],
        env_lookup,
        which_lookup,
        &mut out_no,
        &mut err_no,
    );
    assert_eq!(rc_no, 0, "stderr: {}", String::from_utf8_lossy(&err_no));
    let payload_no: Value =
        serde_json::from_slice(&out_no).map_err(|e| format!("parse no-cache json: {e}"))?;
    assert_eq!(
        payload_no.get("rust_cache_status").and_then(Value::as_str),
        Some("disabled_by_flag")
    );
    assert_eq!(
        payload_no
            .pointer("/rust_cache/enabled")
            .and_then(Value::as_bool),
        Some(false)
    );
    let no_cache_wt = wt_root
        .join("OnixResearch")
        .join("demo-crate")
        .join("no-cache");
    assert!(!no_cache_wt.join(".cargo").join("config.toml").exists());
    Ok(())
}

#[test]
fn new_rust_repo_preserves_existing_cargo_config_and_emits_env_hints() -> Result<(), String> {
    let td = temp_dir("existing-cargo-cfg")?;
    let tmp = &td.path;
    let tracked_cfg = "[build]\njobs = 4\n";
    let (_, _rust_repo) = init_rust_repo(tmp, "OnixResearch", "has-cfg", Some(tracked_cfg))?;
    let roots_dir = tmp.join("roots");
    let wt_root = tmp.join("wt-root");

    let fake_wrapper = tmp.join("mantle-rustc-wrapper");
    fs::write(&fake_wrapper, "fake\n").map_err(|e| format!("write wrapper: {e}"))?;
    let fake_sock = tmp.join("daemon.sock");
    fs::write(&fake_sock, "").map_err(|e| format!("write sock: {e}"))?;
    let fake_policy = tmp.join("policy.json");
    fs::write(&fake_policy, "{}\n").map_err(|e| format!("write policy: {e}"))?;

    let env_lookup = |key: &str| match key {
        "MANTLE_RUST_CACHE_SOCKET" => Some(fake_sock.as_os_str().to_owned()),
        "MANTLE_RUST_CACHE_POLICY" => Some(fake_policy.as_os_str().to_owned()),
        _ => None,
    };
    let which_lookup = |bin: &str| (bin == RUSTC_WRAPPER_BIN).then(|| fake_wrapper.clone());

    // JSON mode
    let mut out_json = Vec::new();
    let mut err_json = Vec::new();
    let rc_json = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("OnixResearch/has-cfg"),
            String::from("keep-cfg-json"),
            String::from("origin/main"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
            String::from("--json"),
        ],
        env_lookup,
        which_lookup,
        &mut out_json,
        &mut err_json,
    );
    assert_eq!(rc_json, 0, "stderr: {}", String::from_utf8_lossy(&err_json));
    let wt_json = wt_root
        .join("OnixResearch")
        .join("has-cfg")
        .join("keep-cfg-json");
    let preserved = fs::read_to_string(wt_json.join(".cargo").join("config.toml"))
        .map_err(|e| format!("read preserved config: {e}"))?;
    assert_eq!(
        preserved, tracked_cfg,
        "tracked .cargo/config.toml must not be overwritten"
    );
    assert!(git_ok(&wt_json, &["status", "--porcelain=v1", "-uall"])?.is_empty());

    let payload: Value =
        serde_json::from_slice(&out_json).map_err(|e| format!("parse json: {e}"))?;
    assert_eq!(
        payload.get("rust_cache_status").and_then(Value::as_str),
        Some("skipped_existing_cargo_config")
    );
    assert_eq!(
        payload
            .pointer("/rust_cache/enabled")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        payload
            .pointer("/rust_cache/env_hints/RUSTC_WRAPPER")
            .and_then(Value::as_str),
        Some(fake_wrapper.to_string_lossy().as_ref())
    );
    assert_eq!(
        payload
            .pointer("/rust_cache/env_hints/MANTLE_RUST_CACHE_POLICY")
            .and_then(Value::as_str),
        Some(fake_policy.to_string_lossy().as_ref())
    );
    assert_eq!(
        payload
            .pointer("/rust_cache/env_hints/MANTLE_RUST_CACHE_SOCKET")
            .and_then(Value::as_str),
        Some(fake_sock.to_string_lossy().as_ref())
    );

    // Human mode emits worktree path on stdout and export hint on stderr
    let mut out_human = Vec::new();
    let mut err_human = Vec::new();
    let rc_human = run_with_io_and_env(
        &[
            String::from("new"),
            String::from("OnixResearch/has-cfg"),
            String::from("keep-cfg-human"),
            String::from("origin/main"),
            String::from("--worktree-root"),
            wt_root.to_string_lossy().into_owned(),
            String::from("--roots"),
            roots_dir.to_string_lossy().into_owned(),
        ],
        env_lookup,
        which_lookup,
        &mut out_human,
        &mut err_human,
    );
    assert_eq!(rc_human, 0);
    let wt_human = wt_root
        .join("OnixResearch")
        .join("has-cfg")
        .join("keep-cfg-human");
    assert_eq!(
        String::from_utf8_lossy(&out_human).trim(),
        wt_human.to_string_lossy()
    );
    let err_str = String::from_utf8_lossy(&err_human);
    assert!(err_str.contains("skipped_existing_cargo_config"));
    assert!(err_str.contains("RUSTC_WRAPPER="));
    assert!(err_str.contains("MANTLE_RUST_CACHE_POLICY="));
    assert!(err_str.contains("MANTLE_RUST_CACHE_SOCKET="));
    Ok(())
}

#[test]
fn detect_rust_cache_prefers_kiln_then_socket_then_sock_and_requires_policy() -> Result<(), String>
{
    let td = temp_dir("detect-precedence")?;
    let sock_a = td.path.join("a.sock");
    let sock_b = td.path.join("b.sock");
    let sock_c = td.path.join("c.sock");
    let policy = td.path.join("policy.json");
    fs::write(&sock_a, "").map_err(|e| format!("write a.sock: {e}"))?;
    fs::write(&sock_b, "").map_err(|e| format!("write b.sock: {e}"))?;
    fs::write(&sock_c, "").map_err(|e| format!("write c.sock: {e}"))?;
    fs::write(&policy, "{}\n").map_err(|e| format!("write policy: {e}"))?;
    let wrapper = td.path.join("mantle-rustc-wrapper");

    let det_all = detect_rust_cache_with(
        |k| match k {
            "KILN_MANTLE_RUST_CACHE_SOCKET" => Some(sock_a.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_SOCKET" => Some(sock_b.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_SOCK" => Some(sock_c.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_POLICY" => Some(policy.as_os_str().to_owned()),
            _ => None,
        },
        |_| Some(wrapper.clone()),
    );
    assert_eq!(det_all.socket, Some(sock_a.clone()));
    assert_eq!(det_all.policy, Some(policy.clone()));
    assert_eq!(det_all.wrapper, Some(wrapper.clone()));

    // Missing KILN socket falls through to MANTLE_RUST_CACHE_SOCKET, then MANTLE_RUST_CACHE_SOCK.
    let missing = td.path.join("missing.sock");
    let det_mid = detect_rust_cache_with(
        |k| match k {
            "KILN_MANTLE_RUST_CACHE_SOCKET" => Some(missing.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_SOCKET" => Some(sock_b.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_SOCK" => Some(sock_c.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_POLICY" => Some(missing.as_os_str().to_owned()),
            _ => None,
        },
        |_| Some(wrapper.clone()),
    );
    assert_eq!(det_mid.socket, Some(sock_b));
    assert_eq!(det_mid.policy, None);

    let det_legacy = detect_rust_cache_with(
        |k| match k {
            "MANTLE_RUST_CACHE_SOCKET" => Some(missing.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_SOCK" => Some(sock_c.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_POLICY" => Some(policy.as_os_str().to_owned()),
            _ => None,
        },
        |_| Some(wrapper.clone()),
    );
    assert_eq!(det_legacy.socket, Some(sock_c));
    assert_eq!(det_legacy.policy, Some(policy));

    // Missing policy must NOT enable rust cache in a Rust worktree.
    let wt_dir = td.path.join("wt-no-policy");
    fs::create_dir_all(&wt_dir).map_err(|e| format!("mkdir wt-no-policy: {e}"))?;
    fs::write(wt_dir.join("Cargo.toml"), "[package]\nname = \"x\"\n")
        .map_err(|e| format!("write Cargo.toml: {e}"))?;
    let setup = configure_worktree_rust_cache_with(
        &wt_dir,
        RustCacheMode::AutoConfigure,
        |k| match k {
            "MANTLE_RUST_CACHE_SOCKET" => Some(sock_a.as_os_str().to_owned()),
            "MANTLE_RUST_CACHE_POLICY" => Some(missing.as_os_str().to_owned()),
            _ => None,
        },
        |_| Some(wrapper.clone()),
    );
    assert!(!setup.enabled);
    assert_eq!(setup.status, "skipped_missing_policy");
    assert!(!wt_dir.join(".cargo").exists());
    Ok(())
}

#[test]
fn rust_cache_refuses_symlinks_escapes_toml_controls_and_rejects_extra_positionals()
-> Result<(), String> {
    let td = temp_dir("safety")?;
    let tmp = &td.path;
    let (_, clone_dir) = init_rust_repo(tmp, "OnixResearch", "safe-crate", None)?;

    let fake_wrapper = tmp.join("mantle-rustc-wrapper");
    let fake_sock = tmp.join("daemon.sock");
    let fake_policy = tmp.join("policy.json");
    fs::write(&fake_wrapper, "fake").map_err(|e| format!("write wrapper: {e}"))?;
    fs::write(&fake_sock, "").map_err(|e| format!("write sock: {e}"))?;
    fs::write(&fake_policy, "{}").map_err(|e| format!("write policy: {e}"))?;
    let env_lookup = |k: &str| match k {
        "MANTLE_RUST_CACHE_SOCKET" => Some(fake_sock.as_os_str().to_owned()),
        "MANTLE_RUST_CACHE_POLICY" => Some(fake_policy.as_os_str().to_owned()),
        _ => None,
    };
    let which_lookup = |bin: &str| (bin == RUSTC_WRAPPER_BIN).then(|| fake_wrapper.clone());

    let exclude_path = PathBuf::from(git_ok(
        &clone_dir,
        &["rev-parse", "--git-path", "info/exclude"],
    )?);
    let exclude_full = if exclude_path.is_absolute() {
        exclude_path
    } else {
        clone_dir.join(exclude_path)
    };
    let exclude_before = fs::read_to_string(&exclude_full).unwrap_or_default();

    // 1. Symlink `.cargo` directory must be skipped WITHOUT mutating info/exclude.
    let wt_sym_dir = tmp.join("wt-sym-dir");
    git_ok(
        &clone_dir,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_sym_dir.to_string_lossy(),
            "origin/main",
        ],
    )?;
    let external_dir = tmp.join("outside-target");
    fs::create_dir_all(&external_dir).map_err(|e| format!("mkdir outside: {e}"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&external_dir, wt_sym_dir.join(".cargo"))
        .map_err(|e| format!("symlink .cargo: {e}"))?;

    let setup_sym = configure_worktree_rust_cache_with(
        &wt_sym_dir,
        RustCacheMode::AutoConfigure,
        env_lookup,
        which_lookup,
    );
    assert!(!setup_sym.enabled);
    assert_eq!(setup_sym.status, "skipped_unsafe_cargo_dir");
    assert!(!external_dir.join("config.toml").exists());
    assert_eq!(
        fs::read_to_string(&exclude_full).unwrap_or_default(),
        exclude_before,
        "info/exclude must NOT be mutated when .cargo is a symlink"
    );

    // 2. Broken symlink `.cargo/config.toml` must be treated as existing and NOT clobbered.
    let wt_broken = tmp.join("wt-broken-symlink");
    git_ok(
        &clone_dir,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_broken.to_string_lossy(),
            "origin/main",
        ],
    )?;
    fs::create_dir_all(wt_broken.join(".cargo")).map_err(|e| format!("mkdir .cargo: {e}"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        tmp.join("nonexistent-target.toml"),
        wt_broken.join(".cargo").join("config.toml"),
    )
    .map_err(|e| format!("symlink broken config: {e}"))?;

    let setup_broken = configure_worktree_rust_cache_with(
        &wt_broken,
        RustCacheMode::AutoConfigure,
        env_lookup,
        which_lookup,
    );
    assert!(!setup_broken.enabled);
    assert_eq!(setup_broken.status, "skipped_existing_cargo_config");
    assert_eq!(
        fs::read_to_string(&exclude_full).unwrap_or_default(),
        exclude_before,
        "info/exclude must NOT be mutated when .cargo/config.toml is a broken symlink"
    );

    // 3. TOML basic string escaping covers all ASCII control chars (0x00..=0x1F, 0x7F).
    let escaped = format_toml_basic_string("a\x00b\x07c\x08d\x0Ce\x1Bf\x7Fg\"\\");
    assert_eq!(
        escaped,
        "\"a\\u0000b\\u0007c\\bd\\fe\\u001Bf\\u007Fg\\\"\\\\\""
    );

    // 4. Extra trailing positional arguments in `new` are rejected.
    let mut out_extra = Vec::new();
    let mut err_extra = Vec::new();
    let rc_extra = run_with_io(
        &[
            String::from("new"),
            String::from("OnixResearch/safe-crate"),
            String::from("slug-1"),
            String::from("HEAD"),
            String::from("unexpected-extra"),
        ],
        &mut out_extra,
        &mut err_extra,
    );
    assert_eq!(rc_extra, 2);
    assert!(
        String::from_utf8_lossy(&err_extra).contains("unexpected positional"),
        "stderr: {}",
        String::from_utf8_lossy(&err_extra)
    );
    Ok(())
}

#[test]
fn parse_open_claim_repos_supports_kiln2_summary_and_legacy_payloads() -> Result<(), String> {
    // 1. Real kiln2.claims-summary.v1 payload
    let kiln2_payload = serde_json::json!({
        "schema": "kiln2.claims-summary.v1",
        "state_digest": "b3:e6c871c533554d67f8843960473f449c8465b51298602a6605ac4e8f043eb7ef",
        "total_active": 1,
        "by_host_counts": {"britton-desktop": 1},
        "claims": [{
            "claim_id": "claim-000045",
            "session_id": "antigravity-e2bd450e",
            "host": "britton-desktop",
            "fence": 71,
            "renewals": 0,
            "expires_at_ms": 1_798_686_520_248_u64,
            "scopes": [
                "OnixResearch/kiln crates/kiln-cli",
                "OnixResearch/octet cargo-octet",
                "OnixResearch/lattice src/main.rs",
                "britton-desktop system"
            ],
            "touched_units": [],
            "purpose": "Wave 26 tooling fixes"
        }]
    });
    let parsed = parse_open_claim_repos(&kiln2_payload)?;
    assert_eq!(parsed.len(), 3);
    assert!(parsed.contains_key("onixresearch/kiln"));
    assert!(parsed.contains_key("onixresearch/octet"));
    assert!(parsed.contains_key("onixresearch/lattice"));

    let kiln_claims = parsed
        .get("onixresearch/kiln")
        .ok_or_else(|| String::from("missing onixresearch/kiln"))?;
    assert_eq!(kiln_claims.len(), 1);
    assert_eq!(kiln_claims[0].fence, Some(71));
    assert_eq!(
        kiln_claims[0].holder_host.as_deref(),
        Some("britton-desktop")
    );
    assert_eq!(
        kiln_claims[0].holder_session.as_deref(),
        Some("antigravity-e2bd450e")
    );
    assert_eq!(
        kiln_claims[0].scope_path.as_deref(),
        Some("crates/kiln-cli")
    );

    // 2. Empty active kiln2 summary succeeds with zero claimed repos
    let empty_kiln2 = serde_json::json!({
        "schema": "kiln2.claims-summary.v1",
        "total_active": 0,
        "claims": []
    });
    assert!(parse_open_claim_repos(&empty_kiln2)?.is_empty());

    // 3. Legacy nested scope.target.repository compatibility
    let legacy_payload = serde_json::json!({
        "claims": [{
            "state": "open",
            "fence": 42,
            "holder": {"tool": "codex", "host": "aspen3", "session": "s9"},
            "scope": {"path": {"path": "src"}, "target": {"repository": "OnixResearch/octet"}}
        }]
    });
    let legacy = parse_open_claim_repos(&legacy_payload)?;
    assert!(legacy.contains_key("onixresearch/octet"));
    assert_eq!(legacy["onixresearch/octet"][0].fence, Some(42));
    assert_eq!(
        legacy["onixresearch/octet"][0].holder_tool.as_deref(),
        Some("codex")
    );
    assert_eq!(
        legacy["onixresearch/octet"][0].scope_path.as_deref(),
        Some("src")
    );

    // 4. Default claims URL targets live kiln2 :8096
    assert_eq!(DEFAULT_CLAIMS_URL, "http://127.0.0.1:8096/v1/claims");
    Ok(())
}

#[test]
fn parse_open_claim_repos_fails_closed_on_unrecognized_or_malformed_active_claims()
-> Result<(), String> {
    // total_active > 0 with empty claims list must fail closed
    let missing_claims = serde_json::json!({
        "schema": "kiln2.claims-summary.v1",
        "total_active": 1,
        "claims": []
    });
    assert!(parse_open_claim_repos(&missing_claims).is_err());

    // Active claim with unrecognized schema fields must fail closed
    let unknown_schema = serde_json::json!({
        "schema": "kiln3.future-schema.v9",
        "total_active": 1,
        "claims": [{"claim_id": "c-1", "targets": ["OnixResearch/kiln"]}]
    });
    assert!(parse_open_claim_repos(&unknown_schema).is_err());

    // Active claim without total_active but non-empty claims and no parsed repos must fail closed
    let unrecognized_entry = serde_json::json!({
        "claims": [{"claim_id": "c-2", "scopes": ["not-a-valid-repo-scope"]}]
    });
    assert!(parse_open_claim_repos(&unrecognized_entry).is_err());

    // Non-object entry in claims list must fail closed
    let malformed_entry = serde_json::json!({
        "claims": ["unexpected-string"]
    });
    assert!(parse_open_claim_repos(&malformed_entry).is_err());

    // End-to-end: `--apply` refuses to prune when server returns unrecognized active claims
    let td = temp_dir("fail-closed-schema")?;
    let tmp = &td.path;
    let (_, repo) = init_bare_and_clone(
        tmp,
        "OnixResearch",
        "kiln",
        Some("https://github.com/OnixResearch/kiln.git"),
    )?;
    let wt_safe = tmp.join("wt-would-prune");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            &wt_safe.to_string_lossy(),
            "origin/main",
        ],
    )?;

    let srv = MockClaimsServer::start(unknown_schema.to_string())?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let rc = run_with_io(
        &[
            String::from("scan"),
            String::from("--apply"),
            String::from("--json"),
            String::from("--roots"),
            tmp.join("roots").to_string_lossy().into_owned(),
            String::from("--claims-url"),
            srv.url.clone(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(rc, 2, "expected --apply to fail closed with exit 2");
    assert!(
        wt_safe.exists(),
        "worktree must NOT be pruned when active claims fail to parse"
    );
    let report: ScanReport =
        serde_json::from_slice(&out).map_err(|e| format!("parse fail-closed report: {e}"))?;
    assert!(report.claims_error.is_some());
    assert!(report.error.is_some());
    Ok(())
}
