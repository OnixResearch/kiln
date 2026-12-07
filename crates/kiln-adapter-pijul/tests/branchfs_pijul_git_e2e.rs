//! End-to-end qualification of the Kiln + `kiln-workspace-branchfs` +
//! `PijulDeltaBridge` + 1-way Git split-view projection stack.
//!
//! Runs completely offline with zero external `pijul` CLI binary required.

use std::collections::BTreeMap;

use kiln_adapter_pijul::{PijulDeltaBridge, PijulSourceProfile};
use kiln_ci_core::source::PijulEntryKind;
use kiln_provider_api::PortFailure;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, PijulComposeRequest, PijulDeltaPort, SplitViewPolicy, WorkspaceMountPort,
    WriteScopePolicySpec,
};
use kiln_workspace_branchfs::{BranchConfig, BranchManager, BranchVfs, PosixError};
use tempfile::tempdir;

#[test]
fn parallel_branchfs_workers_compose_commutatively_in_pijul_and_project_deterministic_git_view() {
    let pijul_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let base_snapshot_dir = tempdir().unwrap_or_else(|_| unreachable!());
    let branch_storage_dir = tempdir().unwrap_or_else(|_| unreachable!());

    // 1. Initialize a native Pijul monorepo and seed public + private files in
    //    SEPARATE changes so their dependency cones remain cleanly isolated.
    PijulDeltaBridge::init_repository(pijul_dir.path()).unwrap_or_else(|_| unreachable!());
    let profile = PijulSourceProfile::pinned_local();
    let bridge = PijulDeltaBridge::new(pijul_dir.path().to_path_buf(), profile.limits)
        .unwrap_or_else(|_| unreachable!());

    // Seed initial public crate via a workspace branch delta on `main`.
    let seed_storage = tempdir().unwrap_or_else(|_| unreachable!());
    let seed_base = tempdir().unwrap_or_else(|_| unreachable!());
    let mut seed_mgr = BranchManager::new(BranchConfig {
        base_root: seed_base.path().to_path_buf(),
        storage_root: seed_storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    seed_mgr
        .create_branch(BranchCreateRequest {
            branch_id: Some("seed-public".to_string()),
            claim_fence: 1,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/public".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    seed_mgr
        .create_branch(BranchCreateRequest {
            branch_id: Some("seed-private".to_string()),
            claim_fence: 2,
            policy: WriteScopePolicySpec::for_prefixes(vec!["private".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let seed_vfs = BranchVfs::new(seed_mgr);
    seed_vfs
        .write_full(
            "seed-public",
            "crates/public/src/lib.rs",
            b"pub fn version() -> u32 { 1 }\n",
        )
        .unwrap_or_else(|_| unreachable!());
    seed_vfs
        .write_full(
            "seed-private",
            "private/internal.txt",
            b"TOP-SECRET-INTERNAL-SPEC\n",
        )
        .unwrap_or_else(|_| unreachable!());

    let (seed_pub_delta, seed_priv_delta) = {
        let guard = seed_vfs.shared_manager();
        let mgr = guard.lock().unwrap_or_else(|_| unreachable!());
        (
            mgr.export_delta("seed-public")
                .unwrap_or_else(|_| unreachable!()),
            mgr.export_delta("seed-private")
                .unwrap_or_else(|_| unreachable!()),
        )
    };
    bridge
        .record_branch_delta("main", "main", &seed_pub_delta, "seed public crate")
        .unwrap_or_else(|_| unreachable!());
    bridge
        .record_branch_delta("main", "main", &seed_priv_delta, "seed private notes")
        .unwrap_or_else(|_| unreachable!());

    // 2. Materialize immutable base snapshot of `main` for parallel branchfs workers.
    bridge
        .materialize_channel_snapshot("main", base_snapshot_dir.path())
        .unwrap_or_else(|_| unreachable!());

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base_snapshot_dir.path().to_path_buf(),
        storage_root: branch_storage_dir.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: Some(1024 * 1024),
    })
    .unwrap_or_else(|_| unreachable!());

    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-a".to_string()),
            claim_fence: 201,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/public/a".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    manager
        .create_branch(BranchCreateRequest {
            branch_id: Some("worker-b".to_string()),
            claim_fence: 202,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/public/b".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());

    let vfs = BranchVfs::new(manager);

    // Parallel disjoint writes succeed cleanly.
    vfs.write_full(
        "worker-a",
        "crates/public/a/mod.rs",
        b"pub const ALPHA: &str = \"from-worker-a\";\n",
    )
    .unwrap_or_else(|_| unreachable!());
    vfs.write_full(
        "worker-b",
        "crates/public/b/mod.rs",
        b"pub const BETA: &str = \"from-worker-b\";\n",
    )
    .unwrap_or_else(|_| unreachable!());

    // Confirm a third fenced worker trying to escape gets EACCES and cannot record.
    {
        let guard = vfs.shared_manager();
        let mut mgr = guard.lock().unwrap_or_else(|_| unreachable!());
        mgr.create_branch(BranchCreateRequest {
            branch_id: Some("worker-bad".to_string()),
            claim_fence: 203,
            policy: WriteScopePolicySpec::for_prefixes(vec!["crates/public/c".to_string()]),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    }
    assert_eq!(
        vfs.write_full("worker-bad", "private/internal.txt", b"leak"),
        Err(PosixError::PermissionDenied)
    );
    vfs.write_full(
        "worker-bad",
        "crates/public/c/mod.rs",
        b"pub const C: u8 = 1;\n",
    )
    .unwrap_or_else(|_| unreachable!());

    let (delta_a, delta_b, delta_bad) = {
        let guard = vfs.shared_manager();
        let mgr = guard.lock().unwrap_or_else(|_| unreachable!());
        (
            mgr.export_delta("worker-a")
                .unwrap_or_else(|_| unreachable!()),
            mgr.export_delta("worker-b")
                .unwrap_or_else(|_| unreachable!()),
            mgr.export_delta("worker-bad")
                .unwrap_or_else(|_| unreachable!()),
        )
    };

    // Bridge refuses to record a workspace delta with recorded scope violations.
    let bad_record = bridge.record_branch_delta("main", "attempt-bad", &delta_bad, "tainted");
    assert!(matches!(
        bad_record,
        Err(PortFailure::Domain(ref diag)) if diag.code == "pijul_delta_has_scope_violations"
    ));

    // 3. Record worker A and worker B deltas into separate Pijul channels.
    let rec_a = bridge
        .record_branch_delta("main", "attempt-a", &delta_a, "worker A adds alpha")
        .unwrap_or_else(|_| unreachable!());
    let rec_b = bridge
        .record_branch_delta("main", "attempt-b", &delta_b, "worker B adds beta")
        .unwrap_or_else(|_| unreachable!());

    let hash_a = rec_a.change_hash.native_id.as_str().to_string();
    let hash_b = rec_b.change_hash.native_id.as_str().to_string();
    assert_ne!(hash_a, hash_b);

    // 4. Commutative order-invariant staging composition: [A, B] vs [B, A]!
    let obs_ab = bridge
        .compose_staging_channel(&PijulComposeRequest {
            base_channel: "main".to_string(),
            staging_channel: "staging-ab".to_string(),
            change_hashes: vec![hash_a.clone(), hash_b.clone()],
        })
        .unwrap_or_else(|_| unreachable!());

    let obs_ba = bridge
        .compose_staging_channel(&PijulComposeRequest {
            base_channel: "main".to_string(),
            staging_channel: "staging-ba".to_string(),
            change_hashes: vec![hash_b, hash_a],
        })
        .unwrap_or_else(|_| unreachable!());

    assert_eq!(
        obs_ab.state_hash, obs_ba.state_hash,
        "Pijul composition state hash MUST be order-invariant for disjoint changes"
    );

    let files_ab: BTreeMap<String, Vec<u8>> = obs_ab
        .entries
        .iter()
        .filter(|e| e.kind != PijulEntryKind::Directory)
        .map(|e| (e.path.clone(), e.bytes.clone()))
        .collect();
    let files_ba: BTreeMap<String, Vec<u8>> = obs_ba
        .entries
        .iter()
        .filter(|e| e.kind != PijulEntryKind::Directory)
        .map(|e| (e.path.clone(), e.bytes.clone()))
        .collect();
    assert_eq!(files_ab, files_ba);
    assert!(files_ab.contains_key("crates/public/a/mod.rs"));
    assert!(files_ab.contains_key("crates/public/b/mod.rs"));
    assert!(files_ab.contains_key("private/internal.txt"));

    // 5. Deterministic 1-way Git split-view projection (only `crates/public`,
    //    stripped to repo root, zero private files).
    let view_policy = SplitViewPolicy {
        name: "onix-public".to_string(),
        allowed_prefixes: vec!["crates/public".to_string()],
        denied_prefixes: vec!["private".to_string()],
        strip_prefix: Some("crates/public".to_string()),
    };

    let git_repo_1 = tempdir().unwrap_or_else(|_| unreachable!());
    let git_repo_2 = tempdir().unwrap_or_else(|_| unreachable!());

    let proj_1 = bridge
        .project_git_view(
            "staging-ab",
            &view_policy,
            git_repo_1.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|_| unreachable!());
    let proj_2 = bridge
        .project_git_view(
            "staging-ba",
            &view_policy,
            git_repo_2.path(),
            "refs/heads/main",
        )
        .unwrap_or_else(|_| unreachable!());

    assert_eq!(
        proj_1.git_commit_oid, proj_2.git_commit_oid,
        "1-way Git projection must be byte-for-byte deterministic across equivalent Pijul states"
    );
    assert_eq!(
        proj_1.projected_files,
        vec![
            "a/mod.rs".to_string(),
            "b/mod.rs".to_string(),
            "src/lib.rs".to_string(),
        ]
    );
    assert!(
        proj_1
            .projected_files
            .iter()
            .all(|path| !path.contains("private"))
    );

    // 6. Negative leak test: record a single mixed change touching BOTH
    //    `crates/public/leaked.rs` AND `private/secret_dep.txt` on a channel,
    //    and verify `project_git_view` FAILS CLOSED with `pijul_split_view_leak`!
    let leak_storage = tempdir().unwrap_or_else(|_| unreachable!());
    let mut leak_mgr = BranchManager::new(BranchConfig {
        base_root: base_snapshot_dir.path().to_path_buf(),
        storage_root: leak_storage.path().to_path_buf(),
        base_snapshot_blake3: None,
        default_quota_bytes: None,
    })
    .unwrap_or_else(|_| unreachable!());
    leak_mgr
        .create_branch(BranchCreateRequest {
            branch_id: Some("mixed-leak".to_string()),
            claim_fence: 300,
            policy: WriteScopePolicySpec::whole_repository(),
            quota_bytes: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let leak_vfs = BranchVfs::new(leak_mgr);
    leak_vfs
        .write_full(
            "mixed-leak",
            "crates/public/leaked.rs",
            b"pub const LEAK: bool = true;\n",
        )
        .unwrap_or_else(|_| unreachable!());
    leak_vfs
        .write_full(
            "mixed-leak",
            "private/secret_dep.txt",
            b"coupled private payload\n",
        )
        .unwrap_or_else(|_| unreachable!());
    let leak_delta = leak_vfs
        .shared_manager()
        .lock()
        .unwrap_or_else(|_| unreachable!())
        .export_delta("mixed-leak")
        .unwrap_or_else(|_| unreachable!());

    bridge
        .record_branch_delta("main", "leaky-channel", &leak_delta, "mixed public+private")
        .unwrap_or_else(|_| unreachable!());

    let git_repo_leak = tempdir().unwrap_or_else(|_| unreachable!());
    let leak_result = bridge.project_git_view(
        "leaky-channel",
        &view_policy,
        git_repo_leak.path(),
        "refs/heads/main",
    );
    assert!(
        matches!(
            leak_result,
            Err(PortFailure::Domain(ref diag)) if diag.code == "pijul_split_view_leak"
        ),
        "expected pijul_split_view_leak, got {leak_result:?}"
    );
    assert!(
        !git_repo_leak.path().join(".git").exists(),
        "failed split-view projection must never write a Git repository"
    );
}
