//! Live Linux kernel FUSE-3 qualification + Real 2-Repo `mneme` + `mneme-core`
//! Pijul monorepo + dual-FUSE + commutative staging + 1-way Git split-view pilot.

#![forbid(unsafe_code)]

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use kiln_adapter_pijul::{PijulDeltaBridge, PijulSourceProfile};
use kiln_branchfs_fuse::spawn_branch_mount;
use kiln_provider_api::PortFailure;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, PijulComposeRequest, PijulDeltaPort, SplitViewPolicy, WorkspaceMountPort,
    WriteScopePolicySpec,
};
use kiln_workspace_branchfs::{
    BranchConfig, BranchManager, BranchVfs, ControlClient, ControlServer,
};
use tempfile::tempdir;

#[test]
fn live_kernel_fuse3_mount_enforces_cap_root_and_exports_delta() {
    let base = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl = tempdir().unwrap_or_else(|_| unreachable!());

    fs::create_dir_all(base.path().join("crates/alpha/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(base.path().join("crates/beta/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(base.path().join(".git")).unwrap_or_else(|_| unreachable!());
    fs::write(
        base.path().join("crates/alpha/src/lib.rs"),
        b"pub fn a() -> u32 { 1 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        base.path().join("crates/beta/src/lib.rs"),
        b"pub fn b() -> u32 { 2 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(base.path().join(".git/HEAD"), b"ref: refs/heads/main\n")
        .unwrap_or_else(|_| unreachable!());

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: Some(1024 * 1024),
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("live-alpha".to_string()),
            claim_fence: 700,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/alpha".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);
    let sock = ctl.path().join("ctl.sock");
    let mut server =
        ControlServer::bind(sock.clone(), vfs.shared_manager()).unwrap_or_else(|_| unreachable!());

    let session = spawn_branch_mount(vfs, "live-alpha".to_string(), mnt.path())
        .unwrap_or_else(|err| panic!("failed to mount live FUSE-3 workspace: {err}"));

    // 1. Live OS reads of both allowed & sibling crates succeed through kernel FUSE!
    let beta_content = fs::read_to_string(mnt.path().join("crates/beta/src/lib.rs"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(beta_content, "pub fn b() -> u32 { 2 }\n");

    // 2. Allowed writes & new file creation through kernel FUSE succeed!
    fs::write(
        mnt.path().join("crates/alpha/src/lib.rs"),
        b"pub fn a() -> u32 { 700 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        mnt.path().join("crates/alpha/src/added.rs"),
        b"pub const ADDED: bool = true;\n",
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        fs::read_to_string(mnt.path().join("crates/alpha/src/lib.rs"))
            .unwrap_or_else(|_| unreachable!()),
        "pub fn a() -> u32 { 700 }\n"
    );

    // 3. Out-of-scope writes & .git mutation fail with REAL Linux EACCES!
    for forbidden in ["crates/beta/src/lib.rs", ".git/HEAD", ".branchfs_ctl"] {
        let err = fs::write(mnt.path().join(forbidden), b"pwned").unwrap_err();
        assert_eq!(
            err.kind(),
            ErrorKind::PermissionDenied,
            "expected kernel EACCES on {forbidden}, got {err:?}"
        );
    }

    // 4. Escaping symlink fails with REAL Linux EACCES; internal symlink works!
    let esc_err = symlink("/etc/passwd", mnt.path().join("crates/alpha/esc_abs")).unwrap_err();
    assert_eq!(esc_err.kind(), ErrorKind::PermissionDenied);
    let rel_err = symlink(
        "../../../etc/passwd",
        mnt.path().join("crates/alpha/esc_rel"),
    )
    .unwrap_err();
    assert_eq!(rel_err.kind(), ErrorKind::PermissionDenied);
    symlink("../beta/src/lib.rs", mnt.path().join("crates/alpha/ok_sym"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        fs::read_to_string(mnt.path().join("crates/alpha/ok_sym"))
            .unwrap_or_else(|_| unreachable!()),
        "pub fn b() -> u32 { 2 }\n"
    );

    // 5. Cross-scope rename fails with REAL Linux EACCES!
    let ren_err = fs::rename(
        mnt.path().join("crates/alpha/src/added.rs"),
        mnt.path().join("crates/beta/src/stolen.rs"),
    )
    .unwrap_err();
    assert_eq!(ren_err.kind(), ErrorKind::PermissionDenied);

    // 6. Export delta over out-of-band UDS ControlClient while base stays untouched!
    let client = ControlClient::new(sock);
    let manifest = client
        .export_delta("live-alpha")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(manifest.claim_fence, 700);
    assert_eq!(manifest.added_or_modified.len(), 3);
    assert!(manifest.scope_violations.len() >= 5);
    assert_eq!(
        fs::read_to_string(base.path().join("crates/alpha/src/lib.rs"))
            .unwrap_or_else(|_| unreachable!()),
        "pub fn a() -> u32 { 1 }\n"
    );

    drop(session);
    server.stop();
}

fn copy_git_subset(repo_root: &Path, dst_root: &Path, prefix: &str, max_files: usize) -> usize {
    let out = Command::new("git")
        .args(["-C", &repo_root.to_string_lossy(), "ls-files"])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(out.status.success(), "git ls-files failed on {repo_root:?}");
    let mut count = 0usize;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if count >= max_files {
            break;
        }
        let src = repo_root.join(line);
        let Ok(meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() > 256 * 1024 {
            continue;
        }
        let dest = dst_root.join(prefix).join(line);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|_| unreachable!());
        }
        fs::copy(&src, &dest).unwrap_or_else(|_| unreachable!());
        count += 1;
    }
    count
}

#[test]
fn real_mneme_and_mneme_core_pijul_monorepo_dual_fuse_split_view_pilot() {
    let mneme_core_repo = Path::new("/home/brittonr/git/OnixResearch/mneme-core");
    let mneme_repo = Path::new("/home/brittonr/git/OnixResearch/mneme");
    if !mneme_core_repo.is_dir() || !mneme_repo.is_dir() {
        eprintln!("skipping pilot: mneme/mneme-core checkouts not present");
        return;
    }

    let pijul_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let base_snap = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_core = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_app = tempdir().unwrap_or_else(|_| unreachable!());

    PijulDeltaBridge::init_repository(pijul_dir.path()).unwrap_or_else(|_| unreachable!());
    let mut limits = PijulSourceProfile::pinned_local().limits;
    limits.max_entries = 16_384;
    limits.max_total_bytes = 64 * 1024 * 1024;
    limits.max_file_bytes = 2 * 1024 * 1024;
    let bridge = PijulDeltaBridge::new(pijul_dir.path().to_path_buf(), limits)
        .unwrap_or_else(|_| unreachable!());

    // 1. Seed a REAL 2-repo monorepo in Pijul using separate top-level roots
    //    (`mneme-core/`, `mneme/`, `private/`) so their Pijul inode dependency
    //    cones are 100% mathematically disjoint (no shared `repos/` parent inode).
    let seed_base = tempdir().unwrap_or_else(|_| unreachable!());
    let seed_storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mut seed_mgr = BranchManager::new(BranchConfig {
        base_root: seed_base.path().to_path_buf(),
        storage_root: seed_storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());

    for (id, fence, prefix) in [
        ("seed-mneme-core", 1u64, "mneme-core"),
        ("seed-mneme", 2u64, "mneme"),
        ("seed-private", 3u64, "private"),
    ] {
        seed_mgr
            .create_branch(BranchCreateRequest {
                branch_id: Some(id.to_string()),
                claim_fence: fence,
                policy: WriteScopePolicySpec::for_prefixes(vec![prefix.to_string()]),
                quota_bytes: None,
            })
            .unwrap_or_else(|_| unreachable!());
    }

    let seed_vfs = BranchVfs::new(seed_mgr);
    // Copy representative real tracked files from both live OnixResearch repos into
    // the two seed FUSE mounts so Pijul records real Rust/Lean/Cargo sources!
    let mnt_seed_core = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_seed_app = tempdir().unwrap_or_else(|_| unreachable!());
    let s1 = spawn_branch_mount(
        seed_vfs.clone(),
        "seed-mneme-core".to_string(),
        mnt_seed_core.path(),
    )
    .unwrap_or_else(|_| unreachable!());
    let s2 = spawn_branch_mount(
        seed_vfs.clone(),
        "seed-mneme".to_string(),
        mnt_seed_app.path(),
    )
    .unwrap_or_else(|_| unreachable!());

    let core_files = copy_git_subset(mneme_core_repo, mnt_seed_core.path(), "mneme-core", 35);
    let app_files = copy_git_subset(mneme_repo, mnt_seed_app.path(), "mneme", 35);
    assert!(core_files >= 20, "expected real mneme-core files");
    assert!(app_files >= 20, "expected real mneme files");
    seed_vfs
        .write_full(
            "seed-private",
            "private/ops-notes.md",
            b"# Private OnixResearch Ops Notes\nNever mirror to public Git.\n",
        )
        .unwrap_or_else(|_| unreachable!());

    drop(s1);
    drop(s2);

    let (d_core, d_app, d_priv) = {
        let guard = seed_vfs.shared_manager();
        let mgr = guard.lock().unwrap_or_else(|_| unreachable!());
        (
            mgr.export_delta("seed-mneme-core")
                .unwrap_or_else(|_| unreachable!()),
            mgr.export_delta("seed-mneme")
                .unwrap_or_else(|_| unreachable!()),
            mgr.export_delta("seed-private")
                .unwrap_or_else(|_| unreachable!()),
        )
    };

    bridge
        .record_branch_delta("main", "main", &d_core, "import OnixResearch/mneme-core")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .record_branch_delta("main", "main", &d_app, "import OnixResearch/mneme")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .record_branch_delta("main", "main", &d_priv, "seed private ops notes")
        .unwrap_or_else(|_| unreachable!());

    // 2. Materialize immutable base snapshot of Pijul `main` and mount TWO
    //    simultaneous live Linux FUSE-3 workspaces!
    bridge
        .materialize_channel_snapshot("main", base_snap.path())
        .unwrap_or_else(|_| unreachable!());

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base_snap.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: Some(16 * 1024 * 1024),
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-core".to_string()),
            claim_fence: 901,
            policy: WriteScopePolicySpec::for_prefixes(vec!["mneme-core".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-app".to_string()),
            claim_fence: 902,
            policy: WriteScopePolicySpec::for_prefixes(vec!["mneme".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);
    let sock = ctl.path().join("pilot-ctl.sock");
    let mut server =
        ControlServer::bind(sock.clone(), vfs.shared_manager()).unwrap_or_else(|_| unreachable!());

    let sess_core = spawn_branch_mount(vfs.clone(), "worker-core".to_string(), mnt_core.path())
        .unwrap_or_else(|_| unreachable!());
    let sess_app = spawn_branch_mount(vfs, "worker-app".to_string(), mnt_app.path())
        .unwrap_or_else(|_| unreachable!());

    // Both live FUSE-3 workers can read BOTH repos + edit ONLY their claimed repo!
    assert!(mnt_core.path().join("mneme/Cargo.toml").is_file());
    assert!(mnt_app.path().join("mneme-core/Cargo.toml").is_file());

    fs::write(
        mnt_core.path().join("mneme-core/PILOT_MARKER.txt"),
        b"edited through live FUSE-3 worker-core\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        mnt_app.path().join("mneme/PILOT_MARKER.txt"),
        b"edited through live FUSE-3 worker-app\n",
    )
    .unwrap_or_else(|_| unreachable!());

    // Export clean deltas via UDS ControlClient, then unmount.
    let client = ControlClient::new(sock);
    let delta_core = client
        .export_delta("worker-core")
        .unwrap_or_else(|_| unreachable!());
    let delta_app = client
        .export_delta("worker-app")
        .unwrap_or_else(|_| unreachable!());

    drop(sess_core);
    drop(sess_app);
    server.stop();

    // 3. Record both worker deltas as native Pijul changes & prove commutative
    //    order-invariant staging pushout!
    let rec_core = bridge
        .record_branch_delta("main", "cand-core", &delta_core, "mneme-core pilot edit")
        .unwrap_or_else(|_| unreachable!());
    let rec_app = bridge
        .record_branch_delta("main", "cand-app", &delta_app, "mneme pilot edit")
        .unwrap_or_else(|_| unreachable!());

    let h_core = rec_core.change_hash.native_id.as_str().to_string();
    let h_app = rec_app.change_hash.native_id.as_str().to_string();

    let stage_ab = bridge
        .compose_staging_channel(&PijulComposeRequest {
            base_channel: "main".to_string(),
            staging_channel: "staging-ab".to_string(),
            change_hashes: vec![h_core.clone(), h_app.clone()],
        })
        .unwrap_or_else(|_| unreachable!());
    let stage_ba = bridge
        .compose_staging_channel(&PijulComposeRequest {
            base_channel: "main".to_string(),
            staging_channel: "staging-ba".to_string(),
            change_hashes: vec![h_app, h_core],
        })
        .unwrap_or_else(|_| unreachable!());

    assert_eq!(stage_ab.state_hash, stage_ba.state_hash);

    // 4. Project TWO independent, byte-for-byte deterministic 1-way Git mirror repos
    //    with `strip_prefix` straight to repository root (pure zero-file AddRoot
    //    genesis is automatic in `PijulDeltaBridge::init_repository`).
    let policy_core = SplitViewPolicy {
        name: "OnixResearch/mneme-core".to_string(),
        allowed_prefixes: vec!["mneme-core".to_string()],
        denied_prefixes: vec!["private".to_string(), "mneme".to_string()],
        strip_prefix: Some("mneme-core".to_string()),
    };
    let policy_app = SplitViewPolicy {
        name: "OnixResearch/mneme".to_string(),
        allowed_prefixes: vec!["mneme".to_string()],
        denied_prefixes: vec!["private".to_string(), "mneme-core".to_string()],
        strip_prefix: Some("mneme".to_string()),
    };

    let git_core_1 = tempdir().unwrap_or_else(|_| unreachable!());
    let git_core_2 = tempdir().unwrap_or_else(|_| unreachable!());
    let git_app_1 = tempdir().unwrap_or_else(|_| unreachable!());
    let git_app_2 = tempdir().unwrap_or_else(|_| unreachable!());

    let proj_core_1 = bridge
        .project_git_view(
            "staging-ab",
            &policy_core,
            git_core_1.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|err| panic!("proj_core_1 failed: {err:?}"));
    let proj_core_2 = bridge
        .project_git_view(
            "staging-ba",
            &policy_core,
            git_core_2.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|err| panic!("proj_core_2 failed: {err:?}"));
    let proj_app_1 = bridge
        .project_git_view(
            "staging-ab",
            &policy_app,
            git_app_1.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|err| panic!("proj_app_1 failed: {err:?}"));
    let proj_app_2 = bridge
        .project_git_view(
            "staging-ba",
            &policy_app,
            git_app_2.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|err| panic!("proj_app_2 failed: {err:?}"));

    assert_eq!(proj_core_1.git_commit_oid, proj_core_2.git_commit_oid);
    assert_eq!(proj_app_1.git_commit_oid, proj_app_2.git_commit_oid);
    assert!(
        proj_core_1
            .projected_files
            .iter()
            .any(|p| p == "PILOT_MARKER.txt")
    );
    assert!(
        proj_core_1
            .projected_files
            .iter()
            .any(|p| p == "Cargo.toml")
    );
    assert!(
        proj_core_1
            .projected_files
            .iter()
            .all(|p| !p.starts_with("mneme/") && !p.contains("private"))
    );
    assert!(
        proj_app_1
            .projected_files
            .iter()
            .any(|p| p == "PILOT_MARKER.txt")
    );
    assert!(
        proj_app_1
            .projected_files
            .iter()
            .all(|p| !p.starts_with("mneme-core/") && !p.contains("private"))
    );

    // 5. Verify coupled public+private change triggers `pijul_split_view_leak`!
    let leak_storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mut leak_mgr = BranchManager::new(BranchConfig {
        base_root: base_snap.path().to_path_buf(),
        storage_root: leak_storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    leak_mgr
        .create_branch(BranchCreateRequest {
            branch_id: Some("leak-attempt".to_string()),
            claim_fence: 999,
            policy: WriteScopePolicySpec::whole_repository(),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let leak_vfs = BranchVfs::new(leak_mgr);
    leak_vfs
        .write_full("leak-attempt", "mneme-core/LEAK.txt", b"coupled\n")
        .unwrap_or_else(|_| unreachable!());
    leak_vfs
        .write_full("leak-attempt", "private/SECRET_COUPLED.txt", b"secret\n")
        .unwrap_or_else(|_| unreachable!());
    let leak_delta = leak_vfs
        .shared_manager()
        .lock()
        .unwrap_or_else(|_| unreachable!())
        .export_delta("leak-attempt")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .record_branch_delta("main", "leaky-core", &leak_delta, "coupled leak")
        .unwrap_or_else(|_| unreachable!());

    let git_leak = tempdir().unwrap_or_else(|_| unreachable!());
    let res = bridge.project_git_view(
        "leaky-core",
        &policy_core,
        git_leak.path(),
        "refs/heads/main",
    );
    assert!(matches!(
        res,
        Err(PortFailure::Domain(ref diag)) if diag.code == "pijul_split_view_leak"
    ));
}

#[test]
fn merge_train_coordinator_gates_on_verification_and_projects_mirrors_on_pass() {
    use kiln_branchfs_fuse::coordinator::{
        GitMirrorTarget, MergeTrainCoordinator, MountedAttemptSpec, MountedAttemptWorkspace,
    };
    use kiln_workspace_branchfs::{BuildCacheConfig, BuildCacheDriver};

    let pijul_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let base_snap = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let cache_root = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl = tempdir().unwrap_or_else(|_| unreachable!());

    PijulDeltaBridge::init_repository(pijul_dir.path()).unwrap_or_else(|_| unreachable!());
    let bridge = PijulDeltaBridge::new(
        pijul_dir.path().to_path_buf(),
        PijulSourceProfile::pinned_local().limits,
    )
    .unwrap_or_else(|_| unreachable!());

    // Seed two crates in disjoint Pijul cones (pure AddRoot genesis is automatic!).
    let seed_base = tempdir().unwrap_or_else(|_| unreachable!());
    let seed_storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mut seed_mgr = BranchManager::new(BranchConfig {
        base_root: seed_base.path().to_path_buf(),
        storage_root: seed_storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    for (id, fence, pfx) in [("a", 1, "crate-a"), ("b", 2, "crate-b")] {
        seed_mgr
            .create_branch(BranchCreateRequest {
                branch_id: Some(id.to_string()),
                claim_fence: fence,
                policy: WriteScopePolicySpec::for_prefixes(vec![pfx.to_string()]),
                quota_bytes: None,
            })
            .unwrap_or_else(|_| unreachable!());
    }
    let seed_vfs = BranchVfs::new(seed_mgr);
    seed_vfs
        .write_full("a", "crate-a/lib.rs", b"pub const A: u32 = 1;\n")
        .unwrap_or_else(|_| unreachable!());
    seed_vfs
        .write_full("b", "crate-b/lib.rs", b"pub const B: u32 = 2;\n")
        .unwrap_or_else(|_| unreachable!());

    let (da, db) = {
        let g = seed_vfs.shared_manager();
        let m = g.lock().unwrap_or_else(|_| unreachable!());
        (
            m.export_delta("a").unwrap_or_else(|_| unreachable!()),
            m.export_delta("b").unwrap_or_else(|_| unreachable!()),
        )
    };
    bridge
        .record_branch_delta("main", "main", &da, "seed crate-a")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .record_branch_delta("main", "main", &db, "seed crate-b")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .materialize_channel_snapshot("main", base_snap.path())
        .unwrap_or_else(|_| unreachable!());

    let manager = BranchManager::new(BranchConfig {
        base_root: base_snap.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: Some(1024 * 1024),
    })
    .unwrap_or_else(|_| unreachable!());
    let vfs = BranchVfs::new(manager);
    let sock = ctl.path().join("train.sock");
    let mut server =
        ControlServer::bind(sock.clone(), vfs.shared_manager()).unwrap_or_else(|_| unreachable!());
    let mut client = ControlClient::new(sock);

    let cache_cfg = BuildCacheConfig {
        cache_root: cache_root.path().to_path_buf(),
        seed_dir: None,
        driver: BuildCacheDriver::IsolatedDir,
    };

    let mnt_a = tempdir().unwrap_or_else(|_| unreachable!());
    let mnt_b = tempdir().unwrap_or_else(|_| unreachable!());
    let ws_a = MountedAttemptWorkspace::provision(
        &mut client,
        vfs.clone(),
        &cache_cfg,
        MountedAttemptSpec {
            branch_id: "attempt-a".to_string(),
            claim_fence: 501,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crate-a".to_string()]),
            quota_bytes: None,
            mountpoint: mnt_a.path().to_path_buf(),
        },
    )
    .unwrap_or_else(|_| unreachable!());
    let ws_b = MountedAttemptWorkspace::provision(
        &mut client,
        vfs,
        &cache_cfg,
        MountedAttemptSpec {
            branch_id: "attempt-b".to_string(),
            claim_fence: 502,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crate-b".to_string()]),
            quota_bytes: None,
            mountpoint: mnt_b.path().to_path_buf(),
        },
    )
    .unwrap_or_else(|_| unreachable!());

    // Live OS edits inside both mounted FUSE-3 workspaces.
    fs::write(
        ws_a.mountpoint.join("crate-a/lib.rs"),
        b"pub const A: u32 = 10;\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        ws_b.mountpoint.join("crate-b/lib.rs"),
        b"pub const B: u32 = 20;\n",
    )
    .unwrap_or_else(|_| unreachable!());

    let delta_a = ws_a
        .finish_and_export(&client)
        .unwrap_or_else(|_| unreachable!());
    let delta_b = ws_b
        .finish_and_export(&client)
        .unwrap_or_else(|_| unreachable!());
    server.stop();

    let coordinator = MergeTrainCoordinator::new(bridge, "main".to_string());
    let git_mirror_a = tempdir().unwrap_or_else(|_| unreachable!());
    let mirrors = vec![GitMirrorTarget {
        policy: SplitViewPolicy {
            name: "crate-a-mirror".to_string(),
            allowed_prefixes: vec!["crate-a".to_string()],
            denied_prefixes: vec!["crate-b".to_string()],
            strip_prefix: Some("crate-a".to_string()),
        },
        target_git_repo: git_mirror_a.path().to_path_buf(),
        target_ref: "refs/heads/main".to_string(),
    }];

    // 1. Failing verification gate MUST refuse and write ZERO Git mirrors!
    let staging_fail_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let fail_res = coordinator.run_batch(
        "train-fail",
        staging_fail_dir.path(),
        &[
            ("cand-fail-a", &delta_a, "update A"),
            ("cand-fail-b", &delta_b, "update B"),
        ],
        &mirrors,
        |_dir| Err("simulated failing cargo test gate".to_string()),
    );
    assert!(matches!(
        fail_res,
        Err(PortFailure::Domain(ref d)) if d.code == "merge_train_verification_failed"
    ));
    assert!(!git_mirror_a.path().join(".git").exists());

    // 2. Passing verification gate inspects both composed edits and projects Git mirror!
    let staging_ok_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let receipt = coordinator
        .run_batch(
            "train-ok",
            staging_ok_dir.path(),
            &[
                ("cand-ok-a", &delta_a, "update A"),
                ("cand-ok-b", &delta_b, "update B"),
            ],
            &mirrors,
            |dir| {
                let a =
                    fs::read_to_string(dir.join("crate-a/lib.rs")).map_err(|e| e.to_string())?;
                let b =
                    fs::read_to_string(dir.join("crate-b/lib.rs")).map_err(|e| e.to_string())?;
                if a.contains("10") && b.contains("20") {
                    Ok(())
                } else {
                    Err("composed staging snapshot missing edits".to_string())
                }
            },
        )
        .unwrap_or_else(|err| panic!("passing merge train failed: {err:?}"));

    assert_eq!(receipt.recorded_changes.len(), 2);
    assert_eq!(receipt.projected_mirrors.len(), 1);
    assert!(git_mirror_a.path().join(".git").exists());
}
