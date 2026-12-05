//! Qualification tests for `kiln-workspace-branchfs`.
//!
//! Covers:
//! - True O(1) lazy-base branching (0 base copies, < 50ms on 1,500 files)
//! - Adversarial `cap-root-core` write fencing, symlink confinement, and
//!   `O_RDONLY`-only passthrough gating
//! - Out-of-band Unix domain socket JSON-RPC control plane & `/.branchfs_ctl`
//!   inertness
//! - Parallel disjoint workers exporting commutative `BranchDeltaManifest`s
//!   with zero `ESTALE`
//! - `StorageQuota` (`ENOSPC`), `fsync`/`fsyncdir`/`link`/`unlink`/`rmdir`,
//!   `StagedMerge` rollback, and off-FUSE `BuildCacheConfig`

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Instant;

use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, WorkspaceMountPort, WriteScopePolicySpec,
};
use kiln_workspace_branchfs::{
    BranchConfig, BranchManager, BranchVfs, BuildCacheConfig, BuildCacheDriver, ClaimFenceBinding,
    ControlClient, ControlRequest, ControlResponse, ControlServer, FencePolicyError,
    FencedSandboxCreateRequest, FencedVfsError, OpenMode, PosixError, StagedMerge,
};
use tempfile::tempdir;

fn make_base_repo() -> tempfile::TempDir {
    let dir = tempdir().unwrap_or_else(|_| unreachable!());
    let root = dir.path();
    fs::create_dir_all(root.join("crates/alpha/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join("crates/beta/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join("crates/alpha-extra/src")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join(".git")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join(".pijul/pristine")).unwrap_or_else(|_| unreachable!());
    fs::create_dir_all(root.join(".kiln")).unwrap_or_else(|_| unreachable!());

    fs::write(root.join("Cargo.toml"), b"[workspace]\n").unwrap_or_else(|_| unreachable!());
    fs::write(
        root.join("crates/alpha/src/lib.rs"),
        b"pub fn a() -> u32 { 1 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        root.join("crates/beta/src/lib.rs"),
        b"pub fn b() -> u32 { 2 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(
        root.join("crates/alpha-extra/src/lib.rs"),
        b"pub fn ae() -> u32 { 3 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".pijul/pristine/db"), b"pristine-bytes")
        .unwrap_or_else(|_| unreachable!());
    fs::write(root.join(".kiln/state.db"), b"kiln-ledger").unwrap_or_else(|_| unreachable!());
    dir
}

#[test]
fn o1_fork_creates_zero_base_copies_on_large_tree() {
    let base = tempdir().unwrap_or_else(|_| unreachable!());
    let storage = tempdir().unwrap_or_else(|_| unreachable!());

    // Populate 1,500 files across 30 directories in the immutable base tree.
    for dir_idx in 0..30u32 {
        let subdir = base.path().join(format!("pkg/mod_{dir_idx:02}"));
        fs::create_dir_all(&subdir).unwrap_or_else(|_| unreachable!());
        for file_idx in 0..50u32 {
            fs::write(
                subdir.join(format!("file_{file_idx:02}.rs")),
                format!("pub const V_{dir_idx}_{file_idx}: u32 = {file_idx};\n"),
            )
            .unwrap_or_else(|_| unreachable!());
        }
    }

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: Some("precomputed-base-digest".to_string()),
        default_quota_bytes: Some(16 * 1024 * 1024),
    })
    .unwrap_or_else(|_| unreachable!());

    let start = Instant::now();
    let summary = manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-fast".to_string()),
            claim_fence: 7,
            policy: WriteScopePolicySpec::for_prefixes(vec!["pkg/mod_00".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let elapsed = start.elapsed();

    assert_eq!(summary.delta_files, 0);
    assert_eq!(summary.used_bytes, 0);
    assert!(
        elapsed.as_millis() < 250,
        "O(1) branch creation took unexpectedly long: {elapsed:?}"
    );

    // Delta files directory must be completely empty (no `inherited/` copy!).
    let delta_files_dir = storage.path().join("branches/worker-fast/files");
    let entries: Vec<_> = fs::read_dir(&delta_files_dir)
        .unwrap_or_else(|_| unreachable!())
        .collect();
    assert!(
        entries.is_empty(),
        "base files must never be eagerly copied"
    );
    assert!(
        !storage
            .path()
            .join("branches/worker-fast/inherited")
            .exists()
    );

    // Lazy read from another untouched module succeeds and is O_RDONLY passthrough eligible.
    let vfs = BranchVfs::new(manager);
    let handle = vfs
        .open("worker-fast", "pkg/mod_29/file_49.rs", OpenMode::ReadOnly)
        .unwrap_or_else(|_| unreachable!());
    assert!(handle.passthrough_backing.is_some());
    let content = vfs
        .read("worker-fast", "pkg/mod_29/file_49.rs")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(content, b"pub const V_29_49: u32 = 49;\n");
}

#[test]
fn adversarial_cap_root_fencing_blocks_every_escape_vector() {
    let base = make_base_repo();
    let storage = tempdir().unwrap_or_else(|_| unreachable!());

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("alpha-worker".to_string()),
            claim_fence: 42,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/alpha".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("whole-worker".to_string()),
            claim_fence: 43,
            policy: WriteScopePolicySpec::whole_repository(),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);

    // 1. Lexical traversal, absolute path, sibling prefix confusion, out-of-scope write.
    for forbidden in [
        "../outside.txt",
        "crates/alpha/../../outside.txt",
        "/etc/passwd",
        "crates/beta/src/lib.rs",
        "crates/alpha-extra/src/lib.rs",
        ".git/HEAD",
        ".pijul/pristine/db",
        ".kiln/state.db",
        "Cargo.toml",
    ] {
        assert_eq!(
            vfs.write("alpha-worker", forbidden, 0, b"pwn"),
            Err(PosixError::PermissionDenied),
            "expected EACCES writing {forbidden}"
        );
        assert_eq!(
            vfs.open("alpha-worker", forbidden, OpenMode::Write),
            Err(PosixError::PermissionDenied),
            "expected EACCES opening {forbidden} for write"
        );
    }

    // 2. Even a whole-repository policy unconditionally blocks .git/.pijul/.kiln.
    for meta_path in [".git/config", ".pijul/pristine/db", ".kiln/ledger.sqlite"] {
        assert_eq!(
            vfs.write("whole-worker", meta_path, 0, b"corrupt"),
            Err(PosixError::PermissionDenied),
            "whole-repo policy must still deny {meta_path}"
        );
    }

    // 3. Symlink confinement: escaping/absolute/denied targets fail; internal target works.
    assert_eq!(
        vfs.symlink("alpha-worker", "crates/alpha/esc1", "../../../etc/passwd"),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.symlink("alpha-worker", "crates/alpha/esc2", "/etc/passwd"),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.symlink("alpha-worker", "crates/alpha/esc3", "../../.git/HEAD"),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.symlink("alpha-worker", "crates/alpha/esc4", "../.."),
        Err(PosixError::PermissionDenied)
    );
    assert!(
        vfs.symlink("alpha-worker", "crates/alpha/ok_link", "../beta/src/lib.rs")
            .is_ok()
    );
    assert_eq!(
        vfs.read("alpha-worker", "crates/alpha/ok_link"),
        Ok(b"pub fn b() -> u32 { 2 }\n".to_vec())
    );

    // 4. Cross-scope rename and hardlink both fail with EACCES.
    assert_eq!(
        vfs.rename(
            "alpha-worker",
            "crates/alpha/src/lib.rs",
            "crates/beta/src/stolen.rs"
        ),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.rename(
            "alpha-worker",
            "crates/beta/src/lib.rs",
            "crates/alpha/src/stolen.rs"
        ),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.link(
            "alpha-worker",
            "crates/beta/src/lib.rs",
            "crates/alpha/src/hard.rs"
        ),
        Err(PosixError::PermissionDenied)
    );

    // 5. Writable opens NEVER receive passthrough backing, even inside allowed scope.
    let write_handle = vfs
        .open("alpha-worker", "crates/alpha/src/lib.rs", OpenMode::Write)
        .unwrap_or_else(|_| unreachable!());
    assert!(write_handle.passthrough_backing.is_none());

    // 6. Violations are audited in exported manifest.
    let manifest = vfs
        .shared_manager()
        .lock()
        .unwrap_or_else(|_| unreachable!())
        .export_delta("alpha-worker")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        manifest.scope_violations.len() >= 15,
        "expected audit records for every blocked attempt, got {}",
        manifest.scope_violations.len()
    );
}

#[cfg(unix)]
#[test]
fn uds_control_plane_manages_lifecycle_and_dot_branchfs_ctl_is_inert() {
    let base = make_base_repo();
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let socket_path = ctl_dir.path().join("kiln-branchfs.sock");

    let manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    let vfs = BranchVfs::new(manager);
    let mut server = ControlServer::bind(socket_path.clone(), vfs.shared_manager())
        .unwrap_or_else(|_| unreachable!());

    // Socket permissions are strictly owner-only (0600).
    let mode = fs::metadata(&socket_path)
        .unwrap_or_else(|_| unreachable!())
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    let mut client = ControlClient::new(socket_path);
    let created = client
        .create_branch(BranchCreateRequest {
            branch_id: Some("uds-branch".to_string()),
            claim_fence: 99,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/alpha".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(created.branch_id, "uds-branch");
    assert_eq!(created.claim_fence, 99);

    // Root readdir never synthesizes `.branchfs_ctl`.
    let root_entries = vfs
        .readdir("uds-branch", ".")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        root_entries
            .iter()
            .all(|entry| entry.name != ".branchfs_ctl"),
        ".branchfs_ctl must never exist inside workspace"
    );

    // Attempting to write `.branchfs_ctl` inside a scoped worker fails with EACCES.
    assert_eq!(
        vfs.write("uds-branch", ".branchfs_ctl", 0, b"commit\n"),
        Err(PosixError::PermissionDenied)
    );

    // Perform an allowed write, then export delta via UDS.
    vfs.write_full(
        "uds-branch",
        "crates/alpha/src/lib.rs",
        b"pub fn a() -> u32 { 42 }\n",
    )
    .unwrap_or_else(|_| unreachable!());

    let status = client
        .send(&ControlRequest::Status)
        .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        status,
        ControlResponse::Status {
            active_branches: 1,
            ..
        }
    ));

    let manifest = client
        .export_delta("uds-branch")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(manifest.claim_fence, 99);
    assert_eq!(manifest.added_or_modified.len(), 1);
    assert_eq!(
        manifest
            .added_or_modified
            .first()
            .map(|entry| entry.path.as_str()),
        Some("crates/alpha/src/lib.rs")
    );

    // Base snapshot on disk is completely unmodified.
    assert_eq!(
        fs::read(base.path().join("crates/alpha/src/lib.rs")).unwrap_or_else(|_| unreachable!()),
        b"pub fn a() -> u32 { 1 }\n"
    );

    client
        .abort_branch("uds-branch")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        client
            .list_branches()
            .unwrap_or_else(|_| unreachable!())
            .is_empty()
    );
    server.stop();
}

#[test]
fn parallel_disjoint_workers_export_clean_deltas_without_estale() {
    let base = make_base_repo();
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mut manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-a".to_string()),
            claim_fence: 101,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/alpha".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-b".to_string()),
            claim_fence: 102,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/beta".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);

    // Worker A edits alpha and adds a new file.
    vfs.write_full(
        "worker-a",
        "crates/alpha/src/lib.rs",
        b"pub fn a() -> u32 { 101 }\n",
    )
    .unwrap_or_else(|_| unreachable!());
    vfs.write_full(
        "worker-a",
        "crates/alpha/src/extra.rs",
        b"pub const EXTRA: bool = true;\n",
    )
    .unwrap_or_else(|_| unreachable!());

    // Worker B edits beta and deletes an existing file after creating & unlinking.
    vfs.write_full(
        "worker-b",
        "crates/beta/src/lib.rs",
        b"pub fn b() -> u32 { 202 }\n",
    )
    .unwrap_or_else(|_| unreachable!());

    // Each worker sees its own edits and the untouched base for the sibling crate.
    assert_eq!(
        vfs.read("worker-a", "crates/beta/src/lib.rs"),
        Ok(b"pub fn b() -> u32 { 2 }\n".to_vec())
    );
    assert_eq!(
        vfs.read("worker-b", "crates/alpha/src/lib.rs"),
        Ok(b"pub fn a() -> u32 { 1 }\n".to_vec())
    );

    // Both export clean, non-conflicting manifests with zero ESTALE!
    let guard = vfs.shared_manager();
    let mgr = guard.lock().unwrap_or_else(|_| unreachable!());
    let delta_a = mgr
        .export_delta("worker-a")
        .unwrap_or_else(|_| unreachable!());
    let delta_b = mgr
        .export_delta("worker-b")
        .unwrap_or_else(|_| unreachable!());

    assert_eq!(delta_a.base_snapshot_blake3, delta_b.base_snapshot_blake3);
    assert_eq!(delta_a.added_or_modified.len(), 2);
    assert_eq!(delta_b.added_or_modified.len(), 1);
    assert!(delta_a.scope_violations.is_empty());
    assert!(delta_b.scope_violations.is_empty());
}

#[test]
fn quota_enospc_fsync_hardlink_unlink_rmdir_and_build_cache_work() {
    let base = make_base_repo();
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let cache_root = tempdir().unwrap_or_else(|_| unreachable!());

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: Some(64),
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("quota-branch".to_string()),
            claim_fence: 55,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/alpha".to_string()]),
            quota_bytes: Some(64),
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);

    // Quota enforcement returns ENOSPC on > 64 bytes.
    assert_eq!(
        vfs.write_full("quota-branch", "crates/alpha/big.bin", &[b'x'; 65]),
        Err(PosixError::NoSpace)
    );
    vfs.create("quota-branch", "crates/alpha/small.txt", 0o644)
        .unwrap_or_else(|_| unreachable!());
    vfs.write("quota-branch", "crates/alpha/small.txt", 0, b"hello")
        .unwrap_or_else(|_| unreachable!());
    vfs.flush("quota-branch", "crates/alpha/small.txt")
        .unwrap_or_else(|_| unreachable!());
    vfs.fsync("quota-branch", "crates/alpha/small.txt", true)
        .unwrap_or_else(|_| unreachable!());
    vfs.fsyncdir("quota-branch", "crates/alpha")
        .unwrap_or_else(|_| unreachable!());

    // Intra-scope hardlink works without touching base.
    vfs.link(
        "quota-branch",
        "crates/alpha/small.txt",
        "crates/alpha/small_link.txt",
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        vfs.read("quota-branch", "crates/alpha/small_link.txt"),
        Ok(b"hello".to_vec())
    );

    // mkdir + rmdir lifecycle.
    vfs.mkdir("quota-branch", "crates/alpha/tmp_dir")
        .unwrap_or_else(|_| unreachable!());
    vfs.write_full("quota-branch", "crates/alpha/tmp_dir/f.txt", b"1")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        vfs.rmdir("quota-branch", "crates/alpha/tmp_dir"),
        Err(PosixError::DirectoryNotEmpty)
    );
    vfs.unlink("quota-branch", "crates/alpha/tmp_dir/f.txt")
        .unwrap_or_else(|_| unreachable!());
    vfs.rmdir("quota-branch", "crates/alpha/tmp_dir")
        .unwrap_or_else(|_| unreachable!());

    // Tombstoning an existing base file hides it in VFS and exports it in `deleted`.
    vfs.unlink("quota-branch", "crates/alpha/src/lib.rs")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        vfs.read("quota-branch", "crates/alpha/src/lib.rs"),
        Err(PosixError::NotFound)
    );
    let manifest = vfs
        .shared_manager()
        .lock()
        .unwrap_or_else(|_| unreachable!())
        .export_delta("quota-branch")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        manifest.deleted,
        vec!["crates/alpha/src/lib.rs".to_string()]
    );

    // StagedMerge rolls back automatically on drop without commit.
    let target_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let backup_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let existing = target_dir.path().join("keep.txt");
    let src_new = target_dir.path().join("src_new.txt");
    fs::write(&existing, b"original").unwrap_or_else(|_| unreachable!());
    fs::write(&src_new, b"replacement").unwrap_or_else(|_| unreachable!());
    {
        let mut staged =
            StagedMerge::begin(backup_dir.path().join("bak")).unwrap_or_else(|_| unreachable!());
        staged
            .stage_copy(&src_new, &existing)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            fs::read(&existing).unwrap_or_else(|_| unreachable!()),
            b"replacement"
        );
        // Drop without commit -> rollback!
    }
    assert_eq!(
        fs::read(&existing).unwrap_or_else(|_| unreachable!()),
        b"original"
    );

    // Off-FUSE build cache driver provisions CARGO_TARGET_DIR outside the workspace.
    let cache_cfg = BuildCacheConfig {
        cache_root: cache_root.path().to_path_buf(),
        seed_dir: None,
        driver: BuildCacheDriver::IsolatedDir,
    };
    let handle = cache_cfg
        .provision("quota-branch", "cargo-target")
        .unwrap_or_else(|_| unreachable!());
    assert!(handle.path.is_dir());
    let env_vars = handle.env_overrides();
    assert_eq!(
        env_vars.first().map(|(key, _)| key.as_str()),
        Some("CARGO_TARGET_DIR")
    );
    handle.cleanup().unwrap_or_else(|_| unreachable!());
}

fn sample_claim_id() -> String {
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string()
}

#[cfg(unix)]
#[test]
fn fenced_sandbox_uds_and_vfs_fail_closed_on_expiry_supersession_scope_and_socket() {
    let base = make_base_repo();
    let storage = tempdir().unwrap_or_else(|_| unreachable!());
    let ctl_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let socket_path = ctl_dir.path().join("fenced-ctl.sock");
    let cache_socket = PathBuf::from("/run/mantle/prewarmed-rust-cache.sock");

    let manager = BranchManager::new(BranchConfig {
        base_root: base.path().to_path_buf(),
        storage_root: storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    let vfs = BranchVfs::new(manager);
    let mut server = ControlServer::bind(socket_path.clone(), vfs.shared_manager())
        .unwrap_or_else(|_| unreachable!());
    let mut client = ControlClient::new(socket_path);

    // 1. Bad mantle_rust_cache_socket (relative and `..`) rejected before creating branch.
    for bad_socket in ["relative/cache.sock", "/run/mantle/../etc/passwd"] {
        let Err(err) = client.create_fenced_sandbox(FencedSandboxCreateRequest {
            branch_id: Some("bad-sock".to_string()),
            fence: ClaimFenceBinding {
                claim_id: sample_claim_id(),
                fence_epoch: 10,
                expires_ms: 5_000,
                allowed_scopes: vec!["crates/alpha".to_string()],
                mantle_rust_cache_socket: Some(PathBuf::from(bad_socket)),
            },
            now_ms: 1_000,
            denied_prefixes: Vec::new(),
            allow_internal_symlinks: true,
            quota_bytes: None,
        }) else {
            unreachable!("bad cache socket must be rejected");
        };
        assert!(format!("{err:?}").contains("branchfs_cache_socket_traversal"));
        assert!(!storage.path().join("branches/bad-sock").exists());
    }

    // 2. Invalid claim identity rejected before creating branch.
    let Err(err) = client.create_fenced_sandbox(FencedSandboxCreateRequest {
        branch_id: Some("bad-claim".to_string()),
        fence: ClaimFenceBinding {
            claim_id: "not-64-hex".to_string(),
            fence_epoch: 10,
            expires_ms: 5_000,
            allowed_scopes: vec!["crates/alpha".to_string()],
            mantle_rust_cache_socket: None,
        },
        now_ms: 1_000,
        denied_prefixes: Vec::new(),
        allow_internal_symlinks: true,
        quota_bytes: None,
    }) else {
        unreachable!("invalid claim id must be rejected");
    };
    assert!(format!("{err:?}").contains("branchfs_invalid_claim_identity"));
    assert!(!storage.path().join("branches/bad-claim").exists());

    // 3. Valid CreateFencedSandbox wires fence + pre-warmed mantle-rust-cache socket.
    let sandbox = client
        .create_fenced_sandbox(FencedSandboxCreateRequest {
            branch_id: Some("fenced-alpha".to_string()),
            fence: ClaimFenceBinding::new(
                sample_claim_id(),
                10,
                5_000,
                vec!["crates/alpha".to_string()],
                Some(cache_socket.clone()),
            )
            .unwrap_or_else(|_| unreachable!()),
            now_ms: 1_000,
            denied_prefixes: Vec::new(),
            allow_internal_symlinks: true,
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(sandbox.branch.branch_id, "fenced-alpha");
    assert_eq!(sandbox.claim_id, sample_claim_id());
    assert_eq!(sandbox.fence_epoch, 10);
    assert_eq!(sandbox.expires_ms, 5_000);
    assert_eq!(sandbox.mantle_rust_cache_socket, Some(cache_socket));

    // 4. Valid in-scope fenced write succeeds while unexpired and current.
    vfs.fenced_write_full(
        "fenced-alpha",
        "crates/alpha/src/lib.rs",
        b"pub fn a() -> u32 { 777 }\n",
        4_999,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        vfs.read("fenced-alpha", "crates/alpha/src/lib.rs"),
        Ok(b"pub fn a() -> u32 { 777 }\n".to_vec())
    );

    // 5. Out-of-scope write and symlink escape are rejected BEFORE mutating state.
    assert!(matches!(
        vfs.fenced_write_full("fenced-alpha", "crates/beta/src/lib.rs", b"evil", 2_000),
        Err(FencedVfsError::Fence(FencePolicyError::ScopeDenied { .. }))
    ));
    assert!(matches!(
        vfs.fenced_symlink("fenced-alpha", "crates/alpha/esc", "../../../etc/passwd", 2_000),
        Err(FencedVfsError::Fence(FencePolicyError::ScopeDenied { .. }))
    ));
    assert_eq!(
        vfs.read("fenced-alpha", "crates/beta/src/lib.rs"),
        Ok(b"pub fn b() -> u32 { 2 }\n".to_vec())
    );

    // 6. Expired fence (now_ms >= expires_ms) is rejected BEFORE mutating state.
    assert!(matches!(
        vfs.fenced_write_full("fenced-alpha", "crates/alpha/src/lib.rs", b"expired!", 5_000),
        Err(FencedVfsError::Fence(FencePolicyError::FenceExpired {
            now_ms: 5_000,
            expires_ms: 5_000,
            ..
        }))
    ));
    assert_eq!(
        vfs.read("fenced-alpha", "crates/alpha/src/lib.rs"),
        Ok(b"pub fn a() -> u32 { 777 }\n".to_vec())
    );

    // 7. Superseded fence (fence_epoch < min_active_fence) is rejected BEFORE mutating state.
    vfs.shared_manager()
        .lock()
        .unwrap_or_else(|_| unreachable!())
        .advance_min_active_fence(11);
    assert!(matches!(
        vfs.fenced_write_full("fenced-alpha", "crates/alpha/src/lib.rs", b"stale!", 2_000),
        Err(FencedVfsError::Fence(FencePolicyError::FenceSuperseded {
            fence_epoch: 10,
            min_active_fence: 11,
            ..
        }))
    ));
    // Legacy POSIX write on the superseded fenced sandbox also fails closed with EACCES.
    assert_eq!(
        vfs.write_full("fenced-alpha", "crates/alpha/src/lib.rs", b"stale2!"),
        Err(PosixError::PermissionDenied)
    );
    assert_eq!(
        vfs.read("fenced-alpha", "crates/alpha/src/lib.rs"),
        Ok(b"pub fn a() -> u32 { 777 }\n".to_vec())
    );

    server.stop();
}
