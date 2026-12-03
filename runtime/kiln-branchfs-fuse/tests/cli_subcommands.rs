//! End-to-end CLI integration tests for `kiln-branchfs-fuse`:
//! - `init-pijul`, `seed-pijul`, `mount` (with `--cache-root` + `--allow`),
//!   `export-delta`, `compose` (commutative 2-branch staging + 1-way Git
//!   projection), `abort`, and negative CLI + write-scope enforcement tests.

#![forbid(unsafe_code)]
#![deny(
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use kiln_adapter_pijul::{PijulDeltaBridge, PijulSourceProfile};
use serde_json::Value;
use tempfile::tempdir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_kiln-branchfs-fuse");

fn run_cli(args: &[&str]) -> Output {
    Command::new(CLI_BIN)
        .args(args)
        .output()
        .unwrap_or_else(|_| unreachable!())
}

fn parse_stdout_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "expected CLI success, got {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status
    );
    serde_json::from_str(stdout.trim()).unwrap_or_else(|_| unreachable!())
}

fn json_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| unreachable!())
}

fn json_u64(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| unreachable!())
}

struct MountedCliChild {
    child: Child,
    mountpoint: PathBuf,
    ready: Value,
    cleaned: bool,
}

impl MountedCliChild {
    fn spawn(args: &[&str], mountpoint: PathBuf) -> Self {
        let mut child = Command::new(CLI_BIN)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|_| unreachable!());

        let stdout = child.stdout.take().unwrap_or_else(|| unreachable!());
        let mut reader = BufReader::new(stdout);
        let mut first_line = String::new();
        let read_bytes = reader
            .read_line(&mut first_line)
            .unwrap_or_else(|_| unreachable!());
        assert!(
            read_bytes > 0,
            "mount process exited before emitting readiness JSON"
        );
        let ready: Value =
            serde_json::from_str(first_line.trim()).unwrap_or_else(|_| unreachable!());

        Self {
            child,
            mountpoint,
            ready,
            cleaned: false,
        }
    }

    fn unmount(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let _ = Command::new("fusermount3")
            .args(["-u", &self.mountpoint.to_string_lossy()])
            .status()
            .or_else(|_| {
                Command::new("fusermount")
                    .args(["-u", &self.mountpoint.to_string_lossy()])
                    .status()
            });
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for MountedCliChild {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn write_seed_source_tree(root: &Path) {
    fs::create_dir_all(root.join("crates/alpha/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join("crates/beta/src")).unwrap_or_else(|_| unreachable!());
    fs::write(
        root.join("crates/alpha/src/lib.rs"),
        b"pub fn alpha() -> u32 { 1 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        root.join("crates/beta/src/lib.rs"),
        b"pub fn beta() -> u32 { 2 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(root.join("README.md"), b"# Kiln BranchFS Pilot\n")
        .unwrap_or_else(|_| unreachable!());

    // Add VCS metadata, build output directories, and symlinks that seed-pijul MUST skip.
    for dir in [
        ".git",
        ".jj",
        ".pijul",
        ".kiln",
        "target/debug",
        ".kiln-target/debug",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap_or_else(|_| unreachable!());
    }
    fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n")
        .unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".jj/repo"), b"jj-meta\n").unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".pijul/config"), b"pijul-meta\n").unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".kiln/state"), b"kiln-meta\n").unwrap_or_else(|_| unreachable!());
    fs::write(root.join("target/debug/bin"), b"artifact\n").unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".kiln-target/debug/bin"), b"artifact\n")
        .unwrap_or_else(|_| unreachable!());
    symlink("README.md", root.join("result")).unwrap_or_else(|_| unreachable!());
    symlink("README.md", root.join("result-bin")).unwrap_or_else(|_| unreachable!());
    symlink("lib.rs", root.join("crates/alpha/src/link.rs")).unwrap_or_else(|_| unreachable!());
}

#[test]
fn cli_init_seed_dual_mount_export_compose_and_git_projection() {
    let src_tree = tempdir().unwrap_or_else(|_| unreachable!());
    let pijul_repo = tempdir().unwrap_or_else(|_| unreachable!());
    let base_snap = tempdir().unwrap_or_else(|_| unreachable!());
    let storage_a = tempdir().unwrap_or_else(|_| unreachable!());
    let storage_b = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_a = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_b = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let cache_root = tempdir().unwrap_or_else(|_| unreachable!());
    let git_ab = tempdir().unwrap_or_else(|_| unreachable!());
    let git_ba = tempdir().unwrap_or_else(|_| unreachable!());

    write_seed_source_tree(src_tree.path());

    let pijul_str = pijul_repo.path().to_string_lossy().into_owned();
    let src_str = src_tree.path().to_string_lossy().into_owned();

    // 1. init-pijul
    let init_json = parse_stdout_json(&run_cli(&["init-pijul", "--repo", &pijul_str]));
    assert_eq!(json_str(&init_json, "status"), "initialized");
    assert_eq!(json_str(&init_json, "repo"), pijul_str);
    assert!(pijul_repo.path().join(".pijul").is_dir());

    // 2. seed-pijul
    let seed_json = parse_stdout_json(&run_cli(&[
        "seed-pijul",
        "--repo",
        &pijul_str,
        "--from",
        &src_str,
        "--message",
        "seed initial repo",
    ]));
    assert_eq!(json_u64(&seed_json, "recorded_files"), 3);
    assert!(!json_str(&seed_json, "change_hash").is_empty());

    // Materialize `main` snapshot and verify skipped metadata/artifacts are absent.
    let bridge = PijulDeltaBridge::new(
        pijul_repo.path().to_path_buf(),
        PijulSourceProfile::pinned_local().limits,
    )
    .unwrap_or_else(|_| unreachable!());
    bridge
        .materialize_channel_snapshot("main", base_snap.path())
        .unwrap_or_else(|_| unreachable!());
    assert!(base_snap.path().join("crates/alpha/src/lib.rs").is_file());
    assert!(base_snap.path().join("crates/beta/src/lib.rs").is_file());
    assert!(base_snap.path().join("README.md").is_file());
    for absent in [
        ".git",
        ".jj",
        ".pijul",
        ".kiln",
        "target",
        ".kiln-target",
        "result",
        "result-bin",
    ] {
        assert!(!base_snap.path().join(absent).exists());
    }

    // 3. Spawn two concurrent capability-fenced FUSE-3 mounts with off-FUSE cache provisioning.
    let base_str = base_snap.path().to_string_lossy().into_owned();
    let storage_a_str = storage_a.path().to_string_lossy().into_owned();
    let storage_b_str = storage_b.path().to_string_lossy().into_owned();
    let mnt_a_str = mnt_a.path().to_string_lossy().into_owned();
    let mnt_b_str = mnt_b.path().to_string_lossy().into_owned();
    let sock_a_path = ctl_dir.path().join("alpha.sock");
    let sock_b_path = ctl_dir.path().join("beta.sock");
    let sock_a_str = sock_a_path.to_string_lossy().into_owned();
    let sock_b_str = sock_b_path.to_string_lossy().into_owned();
    let cache_str = cache_root.path().to_string_lossy().into_owned();

    let mounted_a = MountedCliChild::spawn(
        &[
            "mount",
            "--base",
            &base_str,
            "--storage",
            &storage_a_str,
            "--mountpoint",
            &mnt_a_str,
            "--socket",
            &sock_a_str,
            "--branch",
            "worker-a",
            "--fence",
            "101",
            "--allow",
            "crates/alpha",
            "--quota-bytes",
            "1048576",
            "--cache-root",
            &cache_str,
        ],
        mnt_a.path().to_path_buf(),
    );
    assert_eq!(json_str(&mounted_a.ready, "status"), "mounted");
    assert_eq!(json_str(&mounted_a.ready, "branch_id"), "worker-a");
    assert_eq!(json_u64(&mounted_a.ready, "claim_fence"), 101);
    let cache_a = json_str(&mounted_a.ready, "build_cache_dir");
    assert!(Path::new(cache_a).is_dir());

    let mounted_b = MountedCliChild::spawn(
        &[
            "mount",
            "--base",
            &base_str,
            "--storage",
            &storage_b_str,
            "--mountpoint",
            &mnt_b_str,
            "--socket",
            &sock_b_str,
            "--branch",
            "worker-b",
            "--fence",
            "102",
            "--allow",
            "crates/beta",
            "--cache-root",
            &cache_str,
        ],
        mnt_b.path().to_path_buf(),
    );
    assert_eq!(json_str(&mounted_b.ready, "status"), "mounted");
    assert_eq!(json_str(&mounted_b.ready, "branch_id"), "worker-b");
    assert_eq!(json_u64(&mounted_b.ready, "claim_fence"), 102);
    let cache_b = json_str(&mounted_b.ready, "build_cache_dir");
    assert!(Path::new(cache_b).is_dir());
    assert_ne!(cache_a, cache_b);

    // Edit disjoint claimed crates inside live FUSE-3 mounts.
    fs::write(
        mnt_a.path().join("crates/alpha/src/lib.rs"),
        b"pub fn alpha() -> u32 { 101 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        mnt_a.path().join("crates/alpha/src/extra.rs"),
        b"pub const ALPHA_EXTRA: u32 = 1;\n",
    )
    .unwrap_or_else(|_| unreachable!());

    fs::write(
        mnt_b.path().join("crates/beta/src/lib.rs"),
        b"pub fn beta() -> u32 { 102 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        mnt_b.path().join("crates/beta/src/extra.rs"),
        b"pub const BETA_EXTRA: u32 = 2;\n",
    )
    .unwrap_or_else(|_| unreachable!());

    // Base snapshot remains untouched.
    assert_eq!(
        fs::read_to_string(base_snap.path().join("crates/alpha/src/lib.rs"))
            .unwrap_or_else(|_| unreachable!()),
        "pub fn alpha() -> u32 { 1 }\n"
    );

    // 4. export-delta for both branches via UDS control sockets.
    let exp_a = parse_stdout_json(&run_cli(&[
        "export-delta",
        "--socket",
        &sock_a_str,
        "--branch",
        "worker-a",
        "--pijul-repo",
        &pijul_str,
        "--channel",
        "cand-a",
        "--message",
        "worker a edits",
    ]));
    assert_eq!(json_str(&exp_a, "branch_id"), "worker-a");
    assert_eq!(json_u64(&exp_a, "upserts"), 2);
    assert_eq!(json_u64(&exp_a, "deletes"), 0);
    let hash_a = json_str(&exp_a, "change_hash").to_string();

    let exp_b = parse_stdout_json(&run_cli(&[
        "export-delta",
        "--socket",
        &sock_b_str,
        "--branch",
        "worker-b",
        "--pijul-repo",
        &pijul_str,
        "--channel",
        "cand-b",
        "--message",
        "worker b edits",
    ]));
    assert_eq!(json_str(&exp_b, "branch_id"), "worker-b");
    assert_eq!(json_u64(&exp_b, "upserts"), 2);
    assert_eq!(json_u64(&exp_b, "deletes"), 0);
    let hash_b = json_str(&exp_b, "change_hash").to_string();

    mounted_a.unmount();
    mounted_b.unmount();

    // 5. compose commutatively in BOTH orders + emit deterministic 1-way Git mirrors!
    let changes_ab = format!("{hash_a},{hash_b}");
    let changes_ba = format!("{hash_b},{hash_a}");
    let git_ab_str = git_ab.path().to_string_lossy().into_owned();
    let git_ba_str = git_ba.path().to_string_lossy().into_owned();

    let comp_ab = parse_stdout_json(&run_cli(&[
        "compose",
        "--pijul-repo",
        &pijul_str,
        "--staging",
        "stage-ab",
        "--changes",
        &changes_ab,
        "--project-git",
        &git_ab_str,
    ]));
    let comp_ba = parse_stdout_json(&run_cli(&[
        "compose",
        "--pijul-repo",
        &pijul_str,
        "--staging",
        "stage-ba",
        "--changes",
        &changes_ba,
        "--project-git",
        &git_ba_str,
    ]));

    assert_eq!(json_str(&comp_ab, "staging_channel"), "stage-ab");
    assert_eq!(json_str(&comp_ba, "staging_channel"), "stage-ba");
    assert_eq!(
        json_str(&comp_ab, "state_hash"),
        json_str(&comp_ba, "state_hash")
    );
    let oid_ab = comp_ab
        .get("git_projection")
        .and_then(|proj| proj.get("git_commit_oid"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| unreachable!());
    let oid_ba = comp_ba
        .get("git_projection")
        .and_then(|proj| proj.get("git_commit_oid"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(oid_ab, oid_ba);
    assert!(git_ab.path().join(".git").exists());

    // Verify Git commit contents carry both branches' edits.
    let show_alpha = Command::new("git")
        .args([
            "-C",
            &git_ab_str,
            "show",
            "refs/heads/main:crates/alpha/src/lib.rs",
        ])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(show_alpha.status.success());
    assert_eq!(
        String::from_utf8_lossy(&show_alpha.stdout),
        "pub fn alpha() -> u32 { 101 }\n"
    );

    let show_beta = Command::new("git")
        .args([
            "-C",
            &git_ab_str,
            "show",
            "refs/heads/main:crates/beta/src/lib.rs",
        ])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(show_beta.status.success());
    assert_eq!(
        String::from_utf8_lossy(&show_beta.stdout),
        "pub fn beta() -> u32 { 102 }\n"
    );
}

#[test]
fn cli_abort_discards_branch_and_prevents_export() {
    let base = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl = tempdir().unwrap_or_else(|_| unreachable!());
    let pijul_repo = tempdir().unwrap_or_else(|_| unreachable!());

    fs::create_dir_all(base.path().join("src")).unwrap_or_else(|_| unreachable!());
    fs::write(base.path().join("src/lib.rs"), b"pub const X: u32 = 1;\n")
        .unwrap_or_else(|_| unreachable!());

    let pijul_str = pijul_repo.path().to_string_lossy().into_owned();
    let _ = parse_stdout_json(&run_cli(&["init-pijul", "--repo", &pijul_str]));

    let base_str = base.path().to_string_lossy().into_owned();
    let storage_str = storage.path().to_string_lossy().into_owned();
    let mnt_str = mnt.path().to_string_lossy().into_owned();
    let sock_path = ctl.path().join("abort.sock");
    let sock_str = sock_path.to_string_lossy().into_owned();

    let mounted = MountedCliChild::spawn(
        &[
            "mount",
            "--base",
            &base_str,
            "--storage",
            &storage_str,
            "--mountpoint",
            &mnt_str,
            "--socket",
            &sock_str,
            "--branch",
            "worker-abort",
            "--fence",
            "55",
            "--allow",
            "src",
        ],
        mnt.path().to_path_buf(),
    );

    fs::write(mnt.path().join("src/lib.rs"), b"pub const X: u32 = 999;\n")
        .unwrap_or_else(|_| unreachable!());

    let abort_json = parse_stdout_json(&run_cli(&[
        "abort",
        "--socket",
        &sock_str,
        "--branch",
        "worker-abort",
    ]));
    assert_eq!(json_str(&abort_json, "status"), "aborted");
    assert_eq!(json_str(&abort_json, "branch_id"), "worker-abort");

    // Subsequent export-delta on the aborted branch MUST fail cleanly.
    let export_after_abort = run_cli(&[
        "export-delta",
        "--socket",
        &sock_str,
        "--branch",
        "worker-abort",
        "--pijul-repo",
        &pijul_str,
    ]);
    assert!(!export_after_abort.status.success());
    let stderr = String::from_utf8_lossy(&export_after_abort.stderr);
    assert!(
        stderr.contains("branchfs_branch_missing"),
        "expected branchfs_branch_missing in stderr, got: {stderr}"
    );

    mounted.unmount();
}

#[test]
fn cli_mount_enforces_write_scope_and_refuses_export_after_violation() {
    let base = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl = tempdir().unwrap_or_else(|_| unreachable!());
    let pijul_repo = tempdir().unwrap_or_else(|_| unreachable!());

    fs::create_dir_all(base.path().join("crates/alpha")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(base.path().join("crates/beta")).unwrap_or_else(|_| unreachable!());
    fs::write(base.path().join("crates/alpha/lib.rs"), b"alpha\n")
        .unwrap_or_else(|_| unreachable!());
    fs::write(base.path().join("crates/beta/lib.rs"), b"beta\n")
        .unwrap_or_else(|_| unreachable!());

    let pijul_str = pijul_repo.path().to_string_lossy().into_owned();
    let base_str = base.path().to_string_lossy().into_owned();
    let _ = parse_stdout_json(&run_cli(&["init-pijul", "--repo", &pijul_str]));
    let _ = parse_stdout_json(&run_cli(&[
        "seed-pijul",
        "--repo",
        &pijul_str,
        "--from",
        &base_str,
    ]));

    let storage_str = storage.path().to_string_lossy().into_owned();
    let mnt_str = mnt.path().to_string_lossy().into_owned();
    let sock_path = ctl.path().join("scope.sock");
    let sock_str = sock_path.to_string_lossy().into_owned();

    let mounted = MountedCliChild::spawn(
        &[
            "mount",
            "--base",
            &base_str,
            "--storage",
            &storage_str,
            "--mountpoint",
            &mnt_str,
            "--socket",
            &sock_str,
            "--branch",
            "scoped-worker",
            "--fence",
            "77",
            "--allow",
            "crates/alpha",
        ],
        mnt.path().to_path_buf(),
    );

    // Out-of-scope write MUST fail with EACCES.
    let write_res = fs::write(mnt.path().join("crates/beta/lib.rs"), b"unauthorized\n");
    assert!(
        matches!(write_res, Err(ref err) if err.kind() == ErrorKind::PermissionDenied),
        "expected PermissionDenied for out-of-scope write, got {write_res:?}"
    );

    // Allowed write succeeds, but exporting the violated branch into Pijul MUST be refused.
    fs::write(mnt.path().join("crates/alpha/lib.rs"), b"alpha-v2\n")
        .unwrap_or_else(|_| unreachable!());

    let export_res = run_cli(&[
        "export-delta",
        "--socket",
        &sock_str,
        "--branch",
        "scoped-worker",
        "--pijul-repo",
        &pijul_str,
    ]);
    assert!(!export_res.status.success());
    let stderr = String::from_utf8_lossy(&export_res.stderr);
    assert!(
        stderr.contains("pijul_delta_has_scope_violations"),
        "expected pijul_delta_has_scope_violations in stderr, got: {stderr}"
    );

    mounted.unmount();
}

#[test]
fn cli_negative_arguments_and_invalid_fence_exit_nonzero() {
    let usage_cases: &[&[&str]] = &[
        &["bogus-subcommand"],
        &["init-pijul"],
        &["seed-pijul", "--repo", "/tmp/only-repo"],
        &["mount", "--base", "/tmp/b"],
        &[
            "mount",
            "--base",
            "/tmp/b",
            "--storage",
            "/tmp/s",
            "--mountpoint",
            "/tmp/m",
            "--socket",
            "/tmp/u.sock",
            "--branch",
            "br",
            "--fence",
            "0",
        ],
        &[
            "mount",
            "--base",
            "/tmp/b",
            "--storage",
            "/tmp/s",
            "--mountpoint",
            "/tmp/m",
            "--socket",
            "/tmp/u.sock",
            "--branch",
            "br",
            "--fence",
            "not-a-number",
        ],
        &["export-delta", "--socket", "/tmp/u.sock"],
        &["compose", "--pijul-repo", "/tmp/r", "--staging", "s"],
        &[
            "compose",
            "--pijul-repo",
            "/tmp/r",
            "--staging",
            "s",
            "--changes",
            "H1,,H2",
        ],
        &["abort", "--socket", "/tmp/u.sock"],
    ];

    for args in usage_cases {
        let out = run_cli(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected usage exit code 2 for args {args:?}, got {:?}",
            out.status
        );
    }

    // Runtime failure: non-existent socket on abort -> exit code 1.
    let missing = tempdir().unwrap_or_else(|_| unreachable!());
    let missing_sock = missing.path().join("nope.sock");
    let abort_err = run_cli(&[
        "abort",
        "--socket",
        &missing_sock.to_string_lossy(),
        "--branch",
        "br",
    ]);
    assert_eq!(abort_err.status.code(), Some(1));
}
