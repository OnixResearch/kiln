//! Unit tests for repository census parsing and pure assembly.

#[test]
fn parses_git_remotes_status_ahead_behind_and_head() {
    let remote_v = "\
origin\thttps://github.com/OnixResearch/kiln.git (fetch)\n\
origin\thttps://github.com/OnixResearch/kiln.git (push)\n\
rad\trad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE (fetch)\n";
    assert_eq!(
        super::parse_git_remote_v(remote_v),
        vec![
            "https://github.com/OnixResearch/kiln.git",
            "rad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE",
        ]
    );

    let git_config = "\
[core]\n\trepositoryformatversion = 0\n\
[remote \"origin\"]\n\turl = git@github.com:OnixResearch/kiln.git\n\
[remote \"mirror\"]\n\turl = https://git.blr.dev/OnixResearch/kiln.git\n";
    assert_eq!(
        super::parse_git_config_remotes(git_config),
        vec![
            "git@github.com:OnixResearch/kiln.git",
            "https://git.blr.dev/OnixResearch/kiln.git",
        ]
    );

    assert!(!super::parse_git_status_dirty(""));
    assert!(!super::parse_git_status_dirty("\n"));
    assert!(super::parse_git_status_dirty(
        " M crates/kiln-fleet/src/api.rs\n"
    ));
    assert!(super::parse_git_status_dirty("?? untracked.txt\n"));

    assert_eq!(super::parse_git_ahead_behind("2\t5"), (Some(5), Some(2)));
    assert_eq!(super::parse_git_ahead_behind("invalid"), (None, None));

    assert_eq!(
        super::parse_git_head_file("ref: refs/heads/main\n"),
        (None, Some("main".to_owned()))
    );
    let sha = "a".repeat(40);
    assert_eq!(super::parse_git_head_file(&sha), (Some(sha), None));
}

#[test]
fn parses_jj_and_pijul_outputs() {
    let sha = "b".repeat(40);
    let line = format!("{sha}\tfalse\t\tmain,dev");
    assert_eq!(
        super::parse_jj_log_line(&line),
        (Some(sha.clone()), Some("main".to_owned()), Some(true))
    );
    let clean_line = format!("{sha}\ttrue\tfeature\t");
    assert_eq!(
        super::parse_jj_log_line(&clean_line),
        (Some(sha), Some("feature".to_owned()), Some(false))
    );

    assert_eq!(
        super::parse_pijul_channel("  other\n* main\n"),
        Some("main".to_owned())
    );
    assert_eq!(
        super::parse_pijul_log_hash("Change: ABCD1234\nAuthor: test\n"),
        Some("ABCD1234".to_owned())
    );
}

fn fixture_remote_machine() -> kiln_adapter_herdr::HerdrMachine {
    kiln_adapter_herdr::HerdrMachine {
        label: "aspen3".to_owned(),
        herdr_machine: Some("aspen3".to_owned()),
        ssh_target: Some("brittonr@aspen3".to_owned()),
        worktree_root: "/home/brittonr/worktrees".to_owned(),
        repositories: std::collections::BTreeMap::from([(
            "OnixResearch/kiln".to_owned(),
            "/home/brittonr/git/kiln".to_owned(),
        )]),
        agents: Vec::new(),
    }
}

fn fixture_local_copy() -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: "britton-desktop".to_owned(),
        path: "/home/brittonr/git/kiln".to_owned(),
        vcs: Some(kiln_ci_core::repository_catalog::LocalVcs::Jj),
        head_commit: Some("c".repeat(40)),
        branch_or_bookmark: Some("main".to_owned()),
        dirty: Some(false),
        ahead: None,
        behind: None,
        remotes: vec!["https://github.com/OnixResearch/kiln.git".to_owned()],
        cairn_count: Some(2),
        observed_at_ms: Some(1_700_000_000_000),
        health: kiln_ci_core::repository_catalog::CopyHealth::Available,
        error: None,
    }
}

#[test]
// r[verify kiln.fleet.local_copy_census.scenario.offline_host]
fn assemble_census_keeps_offline_hosts_explicit_and_enforces_bounds() -> Result<(), String> {
    let remote_machine = fixture_remote_machine();
    let projection = super::summary::project_remote_host(
        "aspen3",
        Some(&remote_machine),
        None,
        1_700_000_000_000,
    );
    assert!(projection.error.contains("aspen3"));
    assert!(!projection.is_truncated);
    assert_eq!(projection.copies.len(), 1);
    let first_remote = projection
        .copies
        .first()
        .ok_or_else(|| "missing remote copy".to_owned())?;
    assert_eq!(
        first_remote.health,
        kiln_ci_core::repository_catalog::CopyHealth::Unavailable
    );
    assert_eq!(first_remote.dirty, None);

    let census = super::assemble_census(super::CensusAssemblyInput {
        coordinator_machine: "britton-desktop".to_owned(),
        all_machines: std::collections::BTreeSet::from([
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
        ]),
        local_copies: vec![fixture_local_copy()],
        local_error: None,
        is_truncated: false,
        remote_hosts: vec![projection],
        now_ms: 1_700_000_000_000,
    });
    assert_eq!(census.schema, super::REPOSITORIES_SCHEMA);
    assert!(census.is_bounded);
    assert!(!census.is_truncated);
    assert_eq!(census.hosts.len(), 2);
    let aspen = census
        .hosts
        .iter()
        .find(|host| host.machine == "aspen3")
        .ok_or_else(|| "missing aspen3 host census".to_owned())?;
    assert_eq!(aspen.health, super::HostHealth::Unavailable);
    assert!(aspen.error.is_some());
    assert_eq!(aspen.copy_count, 1);
    Ok(())
}

#[test]
fn aspen_cow_workspace_dirty_overlay_flush_and_byte_identical_rematerialization()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let cas_root = tmp.path().join("aspen-cas");
    let backend = super::AspenVcsWorkspaceBackend::open(&cas_root)?;

    let mut initial_files = std::collections::BTreeMap::new();
    initial_files.insert(
        "Cargo.toml".to_owned(),
        b"[package]\nname = \"demo\"\n".to_vec(),
    );
    initial_files.insert(
        "src/lib.rs".to_owned(),
        b"pub fn answer() -> u32 { 41 }\n".to_vec(),
    );
    initial_files.insert("docs/obsolete.md".to_owned(), b"remove me\n".to_vec());

    let (seed_tree, seed_op) = backend.import_tree_from_files(
        "onix-kiln",
        "coordinator",
        &initial_files,
        1_700_000_001,
    )?;
    assert_eq!(seed_tree.entries.len(), 3);
    assert_eq!(
        backend.list_active_op_heads("onix-kiln")?,
        vec![seed_op.op_id.clone()]
    );

    // 1. Spawn clean CoW workspace 1 from Aspen CAS (zero SSH / git-upload-pack).
    let ws1 = tmp.path().join("ws-agent-1");
    let handle_1 = backend.spawn_cow_workspace("onix-kiln", "ws-1", "agent-alpha", None, &ws1)?;
    assert_eq!(handle_1.materialized_file_count, 3);
    assert_eq!(handle_1.base_tree_root, seed_tree.tree_root);
    assert_eq!(handle_1.base_op_head, seed_op.op_id);
    assert!(super::is_aspen_backed_workspace(&ws1));
    assert_eq!(
        super::detect_vcs(&ws1),
        Some(kiln_ci_core::repository_catalog::LocalVcs::Jj)
    );
    assert_eq!(
        std::fs::read(ws1.join("src/lib.rs"))?,
        *initial_files.get("src/lib.rs").ok_or("missing seed lib")?
    );

    // 2. Apply dirty file overlay in workspace 1: modify, add nested file, delete obsolete file.
    let updated_lib = b"pub fn answer() -> u32 { 42 }\n";
    let added_mod = b"pub const ZERO_SSH: bool = true;\n";
    std::fs::write(ws1.join("src/lib.rs"), updated_lib)?;
    std::fs::create_dir_all(ws1.join("src/cow"))?;
    std::fs::write(ws1.join("src/cow/overlay.rs"), added_mod)?;
    std::fs::remove_file(ws1.join("docs/obsolete.md"))?;

    // Original seed CAS blob must remain completely untouched (CoW isolation).
    let original_lib_digest = seed_tree
        .entries
        .get("src/lib.rs")
        .ok_or("missing seed src/lib.rs")?
        .blake3_digest
        .clone();
    assert_eq!(
        backend.read_blob(&original_lib_digest)?,
        *initial_files.get("src/lib.rs").ok_or("missing seed lib")?
    );

    // 3. Flush dirty overlay directly into Aspen CAS as a verifiable BLAKE3 tree root.
    let flush = backend.flush_overlay(&ws1, 1_700_000_010)?;
    assert_ne!(flush.new_tree_root, seed_tree.tree_root);
    assert_eq!(flush.base_op_head, seed_op.op_id);
    assert_ne!(flush.new_op_head, seed_op.op_id);
    assert_eq!(flush.active_op_heads, vec![flush.new_op_head.clone()]);
    assert_eq!(
        flush.overlay.added_paths,
        vec!["src/cow/overlay.rs".to_owned()]
    );
    assert_eq!(flush.overlay.modified_paths, vec!["src/lib.rs".to_owned()]);
    assert_eq!(
        flush.overlay.deleted_paths,
        vec!["docs/obsolete.md".to_owned()]
    );
    assert_eq!(flush.overlay.blobs_written_to_cas, 2);

    // 4. Re-materialize into a second completely clean workspace and verify byte-for-byte equality.
    let ws2 = tmp.path().join("ws-agent-2");
    let handle_2 = backend.spawn_cow_workspace_from_tree(
        "onix-kiln",
        "ws-2",
        "agent-beta",
        &flush.new_tree_root,
        &flush.new_op_head,
        &ws2,
    )?;
    assert_eq!(handle_2.materialized_file_count, 3);
    assert_eq!(
        std::fs::read(ws2.join("Cargo.toml"))?,
        *initial_files
            .get("Cargo.toml")
            .ok_or("missing seed cargo")?
    );
    assert_eq!(std::fs::read(ws2.join("src/lib.rs"))?, updated_lib);
    assert_eq!(std::fs::read(ws2.join("src/cow/overlay.rs"))?, added_mod);
    assert!(!ws2.join("docs/obsolete.md").exists());

    // Read-only probe inspection sees the active shared jj op_head without SSH or git.
    let summary = super::inspect_aspen_workspace(&ws2).ok_or("missing aspen workspace summary")?;
    assert_eq!(summary.repo_id, "onix-kiln");
    assert_eq!(summary.base_tree_root, flush.new_tree_root);
    assert_eq!(summary.active_op_heads, vec![flush.new_op_head]);
    Ok(())
}

#[test]
fn aspen_shared_jj_op_heads_merge_disjoint_agents_and_fail_closed_on_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let backend = super::AspenVcsWorkspaceBackend::open(tmp.path().join("cas"))?;

    let initial = std::collections::BTreeMap::from([
        ("shared.txt".to_owned(), b"base\n".to_vec()),
        ("agent_a.txt".to_owned(), b"a0\n".to_vec()),
        ("agent_b.txt".to_owned(), b"b0\n".to_vec()),
    ]);
    let (_seed_tree, seed_op) =
        backend.import_tree_from_files("liquid-repo", "coord", &initial, 100)?;

    // Two concurrent agents spawn from the exact same seed op_head.
    let ws_a = tmp.path().join("ws-a");
    let ws_b = tmp.path().join("ws-b");
    backend.spawn_cow_workspace(
        "liquid-repo",
        "ws-a",
        "agent-a",
        Some(&seed_op.op_id),
        &ws_a,
    )?;
    backend.spawn_cow_workspace(
        "liquid-repo",
        "ws-b",
        "agent-b",
        Some(&seed_op.op_id),
        &ws_b,
    )?;

    // Disjoint edits flush cleanly into two concurrent jj op_heads.
    std::fs::write(ws_a.join("agent_a.txt"), b"a1-from-agent-a\n")?;
    std::fs::write(ws_b.join("agent_b.txt"), b"b1-from-agent-b\n")?;

    let flush_a = backend.flush_overlay(&ws_a, 200)?;
    let flush_b = backend.flush_overlay(&ws_b, 201)?;
    let active_after_both = backend.list_active_op_heads("liquid-repo")?;
    assert_eq!(active_after_both.len(), 2);
    assert!(active_after_both.contains(&flush_a.new_op_head));
    assert!(active_after_both.contains(&flush_b.new_op_head));

    // Spawning without explicit op_head fails closed while concurrent heads are unmerged.
    assert!(matches!(
        backend.spawn_cow_workspace(
            "liquid-repo",
            "ws-ambiguous",
            "agent-c",
            None,
            &tmp.path().join("ws-ambiguous"),
        ),
        Err(super::AspenVcsError::AmbiguousOpHeads { .. })
    ));

    // Conflict-free 3-way merge collapses both op_heads into one unified op_head + BLAKE3 tree.
    let merged = backend.merge_concurrent_op_heads("liquid-repo", "merger", "ws-merge", 300)?;
    assert_eq!(merged.common_ancestor_op_head, seed_op.op_id);
    assert_eq!(merged.merged_parent_op_heads.len(), 2);
    assert_eq!(
        backend.list_active_op_heads("liquid-repo")?,
        vec![merged.merged_op_head.clone()]
    );

    let ws_merged = tmp.path().join("ws-merged");
    backend.spawn_cow_workspace("liquid-repo", "ws-merged", "verifier", None, &ws_merged)?;
    assert_eq!(std::fs::read(ws_merged.join("shared.txt"))?, b"base\n");
    assert_eq!(
        std::fs::read(ws_merged.join("agent_a.txt"))?,
        b"a1-from-agent-a\n"
    );
    assert_eq!(
        std::fs::read(ws_merged.join("agent_b.txt"))?,
        b"b1-from-agent-b\n"
    );

    // Divergent edits to the same file MUST fail closed with MergeConflict.
    let ws_c1 = tmp.path().join("ws-c1");
    let ws_c2 = tmp.path().join("ws-c2");
    backend.spawn_cow_workspace(
        "liquid-repo",
        "ws-c1",
        "c1",
        Some(&merged.merged_op_head),
        &ws_c1,
    )?;
    backend.spawn_cow_workspace(
        "liquid-repo",
        "ws-c2",
        "c2",
        Some(&merged.merged_op_head),
        &ws_c2,
    )?;
    std::fs::write(ws_c1.join("shared.txt"), b"branch-1\n")?;
    std::fs::write(ws_c2.join("shared.txt"), b"branch-2\n")?;
    backend.flush_overlay(&ws_c1, 400)?;
    backend.flush_overlay(&ws_c2, 401)?;

    assert_eq!(
        backend.merge_concurrent_op_heads("liquid-repo", "merger", "ws-conflict", 500),
        Err(super::AspenVcsError::MergeConflict {
            conflicting_paths: vec!["shared.txt".to_owned()],
        })
    );
    Ok(())
}

#[test]
fn aspen_vcs_fail_closed_path_and_digest_tamper_guards() -> Result<(), Box<dyn std::error::Error>> {
    assert!(matches!(
        super::validate_relative_path("../escape.rs"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path("/etc/passwd"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path("a//b.rs"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path("a/./b.rs"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path("C:/Users/evil.rs"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path("C:evil.rs"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_relative_path(".git/config"),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));
    assert!(matches!(
        super::validate_blake3_hex("tree_root", "NOT_HEX"),
        Err(super::AspenVcsError::InvalidDigest { .. })
    ));

    let tmp = tempfile::tempdir()?;
    let cas_root = tmp.path().join("cas-tamper");
    let backend = super::AspenVcsWorkspaceBackend::open(&cas_root)?;
    let files = std::collections::BTreeMap::from([("hello.txt".to_owned(), b"original".to_vec())]);
    let (tree, op) = backend.import_tree_from_files("tamper-repo", "coord", &files, 1)?;

    // Corrupt CAS blob on disk -> spawn MUST fail closed with BlobDigestMismatch.
    let digest = tree
        .entries
        .get("hello.txt")
        .ok_or("missing hello.txt")?
        .blake3_digest
        .clone();
    let prefix = digest.get(..2).ok_or("missing prefix")?;
    let blob_path = cas_root.join("blobs").join(prefix).join(&digest);
    std::fs::write(&blob_path, b"corrupted-payload")?;

    assert!(matches!(
        backend.spawn_cow_workspace(
            "tamper-repo",
            "ws-tamper",
            "agent",
            Some(&op.op_id),
            &tmp.path().join("ws-tamper"),
        ),
        Err(super::AspenVcsError::BlobDigestMismatch { .. })
    ));
    Ok(())
}

#[test]
fn aspen_merge_detects_file_vs_directory_prefix_conflict() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp = tempfile::tempdir()?;
    let backend = super::AspenVcsWorkspaceBackend::open(tmp.path().join("cas-prefix"))?;

    let initial = std::collections::BTreeMap::from([("README.md".to_owned(), b"root\n".to_vec())]);
    let (_seed_tree, seed_op) =
        backend.import_tree_from_files("prefix-repo", "coord", &initial, 10)?;

    let ws_file = tmp.path().join("ws-file");
    let ws_dir = tmp.path().join("ws-dir");
    backend.spawn_cow_workspace(
        "prefix-repo",
        "ws-file",
        "agent-1",
        Some(&seed_op.op_id),
        &ws_file,
    )?;
    backend.spawn_cow_workspace(
        "prefix-repo",
        "ws-dir",
        "agent-2",
        Some(&seed_op.op_id),
        &ws_dir,
    )?;

    // Agent 1 creates file `foo`; Agent 2 creates `foo/bar.txt`.
    std::fs::write(ws_file.join("foo"), b"file-at-foo\n")?;
    std::fs::create_dir_all(ws_dir.join("foo"))?;
    std::fs::write(ws_dir.join("foo/bar.txt"), b"nested-under-foo\n")?;

    backend.flush_overlay(&ws_file, 20)?;
    backend.flush_overlay(&ws_dir, 21)?;

    assert_eq!(
        backend.merge_concurrent_op_heads("prefix-repo", "merger", "ws-merge", 30),
        Err(super::AspenVcsError::MergeConflict {
            conflicting_paths: vec!["foo".to_owned(), "foo/bar.txt".to_owned()],
        })
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn aspen_vcs_rejects_intermediate_directory_and_metadata_symlinks()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let backend = super::AspenVcsWorkspaceBackend::open(tmp.path().join("cas-sym"))?;
    let files = std::collections::BTreeMap::from([(
        "nested/sub/file.txt".to_owned(),
        b"payload\n".to_vec(),
    )]);
    let (_tree, op) = backend.import_tree_from_files("sym-repo", "coord", &files, 100)?;

    // 1. Pre-planted intermediate directory symlink inside workspace MUST fail closed on spawn.
    let outside = tmp.path().join("outside-target");
    std::fs::create_dir_all(&outside)?;
    let ws_bad_inter = tmp.path().join("ws-bad-inter");
    std::fs::create_dir_all(&ws_bad_inter)?;
    symlink(&outside, ws_bad_inter.join("nested"))?;

    assert!(matches!(
        backend.spawn_cow_workspace(
            "sym-repo",
            "ws-bad-inter",
            "agent",
            Some(&op.op_id),
            &ws_bad_inter,
        ),
        Err(super::AspenVcsError::SymlinkRejected { .. })
    ));
    assert!(!outside.join("sub").exists());

    // 2. Symlinked `.aspen-vcs` metadata dir MUST fail closed on flush, is_aspen_backed, inspect.
    let ws_meta_sym = tmp.path().join("ws-meta-sym");
    let handle = backend.spawn_cow_workspace(
        "sym-repo",
        "ws-meta-sym",
        "agent",
        Some(&op.op_id),
        &ws_meta_sym,
    )?;
    assert_eq!(handle.materialized_file_count, 1);

    let real_meta = tmp.path().join("moved-meta");
    std::fs::rename(ws_meta_sym.join(super::ASPEN_VCS_METADATA_DIR), &real_meta)?;
    symlink(&real_meta, ws_meta_sym.join(super::ASPEN_VCS_METADATA_DIR))?;

    assert!(!super::is_aspen_backed_workspace(&ws_meta_sym));
    assert!(super::inspect_aspen_workspace(&ws_meta_sym).is_none());
    assert!(matches!(
        backend.flush_overlay(&ws_meta_sym, 200),
        Err(super::AspenVcsError::SymlinkRejected { .. })
    ));

    // 3. Symlinked `.jj` dir MUST fail closed on flush, is_aspen_backed, and inspect.
    let ws_jj_sym = tmp.path().join("ws-jj-sym");
    backend.spawn_cow_workspace(
        "sym-repo",
        "ws-jj-sym",
        "agent",
        Some(&op.op_id),
        &ws_jj_sym,
    )?;
    let real_jj = tmp.path().join("moved-jj");
    std::fs::rename(ws_jj_sym.join(".jj"), &real_jj)?;
    symlink(&real_jj, ws_jj_sym.join(".jj"))?;

    assert!(!super::is_aspen_backed_workspace(&ws_jj_sym));
    assert!(super::inspect_aspen_workspace(&ws_jj_sym).is_none());
    assert!(matches!(
        backend.flush_overlay(&ws_jj_sym, 201),
        Err(super::AspenVcsError::SymlinkRejected { .. })
    ));
    Ok(())
}

#[test]
fn dispatch_provisions_aspen_cow_workspace_flushes_dirty_overlay_and_rematerializes_byte_identically()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let cas_root = tmp.path().join("aspen-store");
    let seed_repo = tmp.path().join("seed-repo");
    std::fs::create_dir_all(seed_repo.join("src"))?;
    std::fs::create_dir_all(seed_repo.join("docs"))?;

    let cargo_toml = b"[package]\nname = \"liquid-dispatch\"\nversion = \"0.1.0\"\n";
    let initial_lib = b"pub const VERSION: u32 = 1;\n";
    let obsolete_doc = b"old notes\n";
    std::fs::write(seed_repo.join("Cargo.toml"), cargo_toml)?;
    std::fs::write(seed_repo.join("src/lib.rs"), initial_lib)?;
    std::fs::write(seed_repo.join("docs/obsolete.md"), obsolete_doc)?;

    // 1. Provision agent workspace #1 via `KILN_ASPEN_VCS_STORE_DIR` environment dispatch.
    let ws1 = tmp.path().join("agent-ws-1");
    let env_store = cas_root.clone();
    let provisioned_1 = super::provision_agent_workspace_with_env(
        &super::ProvisionAgentWorkspaceRequest {
            repo_id: "onix-kiln".to_owned(),
            workspace_id: "dispatch-ws-1".to_owned(),
            agent_id: "worker-l6c-1".to_owned(),
            workspace_dir: ws1.clone(),
            source: super::AgentWorkspaceSource::SeedFromDirectory(seed_repo.clone()),
            source_repo_dir: None,
            aspen_config: None,
            now_ms: 1_770_000_100,
        },
        |key| {
            (key == super::ENV_KILN_ASPEN_VCS_STORE_DIR)
                .then(|| env_store.as_os_str().to_os_string())
        },
    )?;
    assert_eq!(
        provisioned_1.backend,
        super::WorkspaceBackendKind::AspenCowCas
    );
    assert!(provisioned_1.zero_ssh_git_upload_pack);
    assert_eq!(provisioned_1.aspen_store_dir, cas_root);
    assert_eq!(provisioned_1.handle.materialized_file_count, 3);
    assert_eq!(
        provisioned_1.active_op_heads,
        vec![provisioned_1.handle.base_op_head.clone()]
    );
    assert!(super::is_aspen_backed_workspace(&ws1));
    assert_eq!(
        super::detect_vcs(&ws1),
        Some(kiln_ci_core::repository_catalog::LocalVcs::Jj)
    );
    assert_eq!(std::fs::read(ws1.join("src/lib.rs"))?, initial_lib);

    // 2. Agent writes dirty files in workspace #1: modify, add nested file, delete obsolete file.
    let modified_lib = b"pub const VERSION: u32 = 2;\npub const DISPATCHED: bool = true;\n";
    let added_file = b"pub fn cow_fast() -> bool { true }\n";
    std::fs::write(ws1.join("src/lib.rs"), modified_lib)?;
    std::fs::create_dir_all(ws1.join("src/aspen"))?;
    std::fs::write(ws1.join("src/aspen/dispatch.rs"), added_file)?;
    std::fs::remove_file(ws1.join("docs/obsolete.md"))?;

    // 3. Flush dirty agent workspace via dispatch entrypoint (auto-discovering store via
    //    `.aspen-vcs/store_dir` marker with empty env and no explicit config!).
    let flushed = super::flush_agent_workspace_with_env(
        &super::FlushAgentWorkspaceRequest {
            workspace_dir: ws1.clone(),
            aspen_config: None,
            now_ms: 1_770_000_200,
        },
        |_| None,
    )?;
    assert_eq!(flushed.backend, super::WorkspaceBackendKind::AspenCowCas);
    assert!(flushed.zero_ssh_git_upload_pack);
    assert_eq!(flushed.aspen_store_dir, cas_root);
    assert_ne!(
        flushed.receipt.new_tree_root,
        provisioned_1.handle.base_tree_root
    );
    assert_ne!(
        flushed.receipt.new_op_head,
        provisioned_1.handle.base_op_head
    );
    super::validate_blake3_hex("new_tree_root", &flushed.receipt.new_tree_root)?;
    super::validate_op_head_id(&flushed.receipt.new_op_head)?;
    assert_eq!(
        flushed.receipt.overlay.added_paths,
        vec!["src/aspen/dispatch.rs".to_owned()]
    );
    assert_eq!(
        flushed.receipt.overlay.modified_paths,
        vec!["src/lib.rs".to_owned()]
    );
    assert_eq!(
        flushed.receipt.overlay.deleted_paths,
        vec!["docs/obsolete.md".to_owned()]
    );
    assert_eq!(flushed.receipt.overlay.blobs_written_to_cas, 2);

    // 4. Provision agent workspace #2 directly from the flushed verifiable BLAKE3 tree root
    //    using explicit `AspenVcsConfig` and assert byte-identical materialization!
    let ws2 = tmp.path().join("agent-ws-2");
    let provisioned_2 = super::provision_agent_workspace(&super::ProvisionAgentWorkspaceRequest {
        repo_id: "onix-kiln".to_owned(),
        workspace_id: "dispatch-ws-2".to_owned(),
        agent_id: "worker-l6c-2".to_owned(),
        workspace_dir: ws2.clone(),
        source: super::AgentWorkspaceSource::TreeRoot {
            tree_root: flushed.receipt.new_tree_root.clone(),
            base_op_head: flushed.receipt.new_op_head.clone(),
        },
        source_repo_dir: None,
        aspen_config: Some(super::AspenVcsConfig::new(&cas_root)?),
        now_ms: 1_770_000_300,
    })?;
    assert_eq!(
        provisioned_2.handle.base_tree_root,
        flushed.receipt.new_tree_root
    );
    assert_eq!(
        provisioned_2.handle.base_op_head,
        flushed.receipt.new_op_head
    );
    assert_eq!(provisioned_2.handle.materialized_file_count, 3);
    assert_eq!(std::fs::read(ws2.join("Cargo.toml"))?, cargo_toml);
    assert_eq!(std::fs::read(ws2.join("src/lib.rs"))?, modified_lib);
    assert_eq!(
        std::fs::read(ws2.join("src/aspen/dispatch.rs"))?,
        added_file
    );
    assert!(!ws2.join("docs/obsolete.md").exists());

    // 5. Provision agent workspace #3 via `.aspen-vcs` marker discovery (`source_repo_dir = ws1`)
    //    using `ActiveOpHead` with neither explicit config nor env var.
    let ws3 = tmp.path().join("agent-ws-3");
    let provisioned_3 = super::provision_agent_workspace_with_env(
        &super::ProvisionAgentWorkspaceRequest {
            repo_id: "onix-kiln".to_owned(),
            workspace_id: "dispatch-ws-3".to_owned(),
            agent_id: "worker-l6c-3".to_owned(),
            workspace_dir: ws3.clone(),
            source: super::AgentWorkspaceSource::ActiveOpHead,
            source_repo_dir: Some(ws1),
            aspen_config: None,
            now_ms: 1_770_000_400,
        },
        |_| None,
    )?;
    assert_eq!(
        provisioned_3.handle.base_tree_root,
        flushed.receipt.new_tree_root
    );
    assert_eq!(std::fs::read(ws3.join("src/lib.rs"))?, modified_lib);
    assert_eq!(
        std::fs::read(ws3.join("src/aspen/dispatch.rs"))?,
        added_file
    );
    assert!(!ws3.join("docs/obsolete.md").exists());
    Ok(())
}

#[test]
fn dispatch_fails_closed_when_aspen_backend_not_configured_or_path_invalid()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().join("unconfigured-ws");

    // 1. Neither explicit config, env var, nor marker -> BackendNotConfigured.
    assert!(matches!(
        super::provision_agent_workspace_with_env(
            &super::ProvisionAgentWorkspaceRequest {
                repo_id: "onix-kiln".to_owned(),
                workspace_id: "ws-none".to_owned(),
                agent_id: "agent".to_owned(),
                workspace_dir: ws.clone(),
                source: super::AgentWorkspaceSource::ActiveOpHead,
                source_repo_dir: None,
                aspen_config: None,
                now_ms: 1,
            },
            |_| None,
        ),
        Err(super::WorkspaceDispatchError::BackendNotConfigured { .. })
    ));

    // 2. Parent-dir traversal in KILN_ASPEN_VCS_STORE_DIR -> InvalidPath.
    assert!(matches!(
        super::provision_agent_workspace_with_env(
            &super::ProvisionAgentWorkspaceRequest {
                repo_id: "onix-kiln".to_owned(),
                workspace_id: "ws-bad".to_owned(),
                agent_id: "agent".to_owned(),
                workspace_dir: ws.clone(),
                source: super::AgentWorkspaceSource::ActiveOpHead,
                source_repo_dir: None,
                aspen_config: None,
                now_ms: 2,
            },
            |key| (key == super::ENV_KILN_ASPEN_VCS_STORE_DIR)
                .then(|| std::ffi::OsString::from("/tmp/aspen/../escape")),
        ),
        Err(super::WorkspaceDispatchError::Aspen(
            super::AspenVcsError::InvalidPath { .. }
        ))
    ));

    // 3. Flushing a plain non-Aspen directory -> BackendNotConfigured.
    std::fs::create_dir_all(&ws)?;
    assert!(matches!(
        super::flush_agent_workspace_with_env(
            &super::FlushAgentWorkspaceRequest {
                workspace_dir: ws,
                aspen_config: None,
                now_ms: 3,
            },
            |_| None,
        ),
        Err(super::WorkspaceDispatchError::BackendNotConfigured { .. })
    ));
    Ok(())
}

#[test]
fn dispatch_config_precedence_and_strict_marker_env_parsing()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let cas_explicit = tmp.path().join("cas-explicit");
    let cas_env = tmp.path().join("cas-env");
    let cas_marker = tmp.path().join("cas-marker");
    let cas_jj = tmp.path().join("cas-jj");

    // Seed a real Aspen workspace backed by `cas_jj` (has `.jj/repo` -> `<cas_jj>/repos/repo`,
    // and NO `.aspen-vcs/store_dir` marker yet).
    let jj_backend = super::AspenVcsWorkspaceBackend::open(&cas_jj)?;
    let files = std::collections::BTreeMap::from([("a.txt".to_owned(), b"hello\n".to_vec())]);
    jj_backend.import_tree_from_files("prec-repo", "coord", &files, 1)?;
    let hint_ws = tmp.path().join("hint-ws");
    jj_backend.spawn_cow_workspace("prec-repo", "ws-jj", "agent", None, &hint_ws)?;

    // Level 4: `.jj/repo` fallback when neither explicit, env, nor `.aspen-vcs/store_dir` exists.
    let resolved_jj = super::resolve_aspen_vcs_config_with_env(None, Some(&hint_ws), |_| None)?;
    assert_eq!(
        resolved_jj,
        Some(super::AspenVcsConfig::new(&cas_jj)?),
        "expected .jj/repo pointer fallback"
    );

    // Level 3: `.aspen-vcs/store_dir` marker overrides `.jj/repo`.
    let marker_path = hint_ws
        .join(super::ASPEN_VCS_METADATA_DIR)
        .join(super::ASPEN_VCS_STORE_DIR_MARKER);
    std::fs::write(&marker_path, format!("{}\n", cas_marker.display()))?;
    let resolved_marker = super::resolve_aspen_vcs_config_with_env(None, Some(&hint_ws), |_| None)?;
    assert_eq!(
        resolved_marker,
        Some(super::AspenVcsConfig::new(&cas_marker)?),
        "expected .aspen-vcs/store_dir to override .jj/repo"
    );

    // Level 2: `KILN_ASPEN_VCS_STORE_DIR` overrides `.aspen-vcs/store_dir` and `.jj/repo`.
    let resolved_env = super::resolve_aspen_vcs_config_with_env(None, Some(&hint_ws), |key| {
        (key == super::ENV_KILN_ASPEN_VCS_STORE_DIR).then(|| cas_env.as_os_str().to_os_string())
    })?;
    assert_eq!(
        resolved_env,
        Some(super::AspenVcsConfig::new(&cas_env)?),
        "expected KILN_ASPEN_VCS_STORE_DIR to override markers"
    );

    // Level 1: Explicit `AspenVcsConfig` overrides env, `.aspen-vcs/store_dir`, and `.jj/repo`.
    let explicit_cfg = super::AspenVcsConfig::new(&cas_explicit)?;
    let resolved_explicit =
        super::resolve_aspen_vcs_config_with_env(Some(&explicit_cfg), Some(&hint_ws), |key| {
            (key == super::ENV_KILN_ASPEN_VCS_STORE_DIR).then(|| cas_env.as_os_str().to_os_string())
        })?;
    assert_eq!(resolved_explicit, Some(explicit_cfg));

    // Env var with leading/trailing newlines or control chars MUST fail closed (never trimmed away).
    for bad_env in [
        format!("{}\n", cas_env.display()),
        format!("\n{}", cas_env.display()),
        format!("{}\r", cas_env.display()),
        format!("{}\t", cas_env.display()),
    ] {
        assert!(
            matches!(
                super::AspenVcsConfig::from_env_lookup(|key| {
                    (key == super::ENV_KILN_ASPEN_VCS_STORE_DIR)
                        .then(|| std::ffi::OsString::from(&bad_env))
                }),
                Err(super::AspenVcsError::InvalidPath { .. })
            ),
            "expected control/newline env value {bad_env:?} to fail closed"
        );
    }

    // Crafted `.aspen-vcs/store_dir` payloads MUST fail closed.
    let crafted_dir = tmp.path().join("crafted");
    let crafted_meta = crafted_dir.join(super::ASPEN_VCS_METADATA_DIR);
    std::fs::create_dir_all(&crafted_meta)?;
    let crafted_marker = crafted_meta.join(super::ASPEN_VCS_STORE_DIR_MARKER);

    // 1. Traversal `../../etc`
    std::fs::write(&crafted_marker, "../../etc\n")?;
    assert!(matches!(
        super::AspenVcsConfig::from_marker_dir(&crafted_dir),
        Err(super::AspenVcsError::InvalidPath { .. })
    ));

    // 2. Leading newline, double trailing newline, embedded newline, control char.
    for bad_marker in [
        format!("\n{}", cas_marker.display()),
        format!("{}\n\n", cas_marker.display()),
        format!("{}\n/extra\n", cas_marker.display()),
        format!("{}\x07\n", cas_marker.display()),
    ] {
        std::fs::write(&crafted_marker, &bad_marker)?;
        assert!(
            matches!(
                super::AspenVcsConfig::from_marker_dir(&crafted_dir),
                Err(super::AspenVcsError::InvalidPath { .. })
            ),
            "expected crafted marker {bad_marker:?} to fail closed"
        );
    }

    // 3. Oversized marker (> MAX_ASPEN_PATH_BYTES + 2) fails closed with BoundExceeded.
    let oversized = format!("/{}\n", "a".repeat(super::MAX_ASPEN_PATH_BYTES + 8));
    std::fs::write(&crafted_marker, oversized)?;
    assert!(matches!(
        super::AspenVcsConfig::from_marker_dir(&crafted_dir),
        Err(super::AspenVcsError::BoundExceeded { .. })
    ));

    // 4. Exact MAX_ASPEN_PATH_BYTES path (using <=64-byte path segments) + single `\n`
    //    (1025 bytes on disk) round-trips cleanly!
    let mut exact_max_path = format!("{}", tmp.path().display());
    while exact_max_path.len() < super::MAX_ASPEN_PATH_BYTES {
        let remaining = super::MAX_ASPEN_PATH_BYTES.saturating_sub(exact_max_path.len());
        if remaining == 1 {
            exact_max_path.push('z');
        } else {
            exact_max_path.push('/');
            let seg_len = remaining.saturating_sub(1).min(63);
            exact_max_path.push_str(&"z".repeat(seg_len));
        }
    }
    assert_eq!(exact_max_path.len(), super::MAX_ASPEN_PATH_BYTES);
    std::fs::write(&crafted_marker, format!("{exact_max_path}\n"))?;
    let parsed_max = super::AspenVcsConfig::from_marker_dir(&crafted_dir)?;
    assert_eq!(
        parsed_max,
        Some(super::AspenVcsConfig {
            store_dir: std::path::PathBuf::from(&exact_max_path),
        })
    );

    // 5. `.aspen-vcs/store_dir` existing as a directory (non-regular file) MUST fail closed.
    std::fs::remove_file(&crafted_marker)?;
    std::fs::create_dir_all(&crafted_marker)?;
    assert!(matches!(
        super::AspenVcsConfig::from_marker_dir(&crafted_dir),
        Err(super::AspenVcsError::WorkspaceManifestInvalid { .. })
    ));

    // 6. `.aspen-vcs` existing as a regular file (non-directory) MUST fail closed.
    let bad_meta_dir = tmp.path().join("non-dir-meta");
    std::fs::create_dir_all(&bad_meta_dir)?;
    std::fs::write(
        bad_meta_dir.join(super::ASPEN_VCS_METADATA_DIR),
        b"not-a-dir",
    )?;
    assert!(matches!(
        super::AspenVcsConfig::from_marker_dir(&bad_meta_dir),
        Err(super::AspenVcsError::WorkspaceManifestInvalid { .. })
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn dispatch_rejects_ancestor_and_leaf_symlinks_before_cas_mutation()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let real_parent = tmp.path().join("real-parent");
    std::fs::create_dir_all(&real_parent)?;
    let link_parent = tmp.path().join("link-parent");
    symlink(&real_parent, &link_parent)?;

    let seed_repo = tmp.path().join("seed");
    std::fs::create_dir_all(&seed_repo)?;
    std::fs::write(seed_repo.join("hello.txt"), b"hi\n")?;

    // 1. Intermediate ancestor symlink in `store_dir` MUST fail closed.
    assert!(matches!(
        super::AspenVcsConfig::new(link_parent.join("nested-cas")),
        Err(super::AspenVcsError::SymlinkRejected { .. })
    ));

    // 2. Intermediate ancestor symlink in `workspace_dir` MUST fail closed BEFORE CAS creation/seeding!
    let uncreated_cas = tmp.path().join("must-not-be-created-cas");
    assert!(matches!(
        super::provision_agent_workspace_with_env(
            &super::ProvisionAgentWorkspaceRequest {
                repo_id: "onix-kiln".to_owned(),
                workspace_id: "ws-anc-sym".to_owned(),
                agent_id: "agent".to_owned(),
                workspace_dir: link_parent.join("ws-child"),
                source: super::AgentWorkspaceSource::SeedFromDirectory(seed_repo.clone()),
                source_repo_dir: None,
                aspen_config: Some(super::AspenVcsConfig::new(&uncreated_cas)?),
                now_ms: 100,
            },
            |_| None,
        ),
        Err(super::WorkspaceDispatchError::Aspen(
            super::AspenVcsError::SymlinkRejected { .. }
        ))
    ));
    assert!(
        !uncreated_cas.exists(),
        "upfront workspace_dir symlink validation must reject before creating or mutating CAS"
    );

    // 3. Intermediate ancestor symlink in `seed_dir` MUST fail closed before CAS mutation!
    assert!(matches!(
        super::provision_agent_workspace_with_env(
            &super::ProvisionAgentWorkspaceRequest {
                repo_id: "onix-kiln".to_owned(),
                workspace_id: "ws-seed-sym".to_owned(),
                agent_id: "agent".to_owned(),
                workspace_dir: tmp.path().join("ws-clean"),
                source: super::AgentWorkspaceSource::SeedFromDirectory(link_parent.join("seed")),
                source_repo_dir: None,
                aspen_config: Some(super::AspenVcsConfig::new(&uncreated_cas)?),
                now_ms: 101,
            },
            |_| None,
        ),
        Err(super::WorkspaceDispatchError::Aspen(
            super::AspenVcsError::SymlinkRejected { .. }
        ))
    ));
    assert!(!uncreated_cas.exists());

    // 4. Symlinked `blobs` dir inside CAS referenced via `.jj/repo` MUST fail closed with SymlinkRejected!
    let cas_sym_blobs = tmp.path().join("cas-sym-blobs");
    let backend = super::AspenVcsWorkspaceBackend::open(&cas_sym_blobs)?;
    let files = std::collections::BTreeMap::from([("f.txt".to_owned(), b"x\n".to_vec())]);
    backend.import_tree_from_files("sym-blobs", "coord", &files, 102)?;
    let ws = tmp.path().join("ws-sym-blobs");
    backend.spawn_cow_workspace("sym-blobs", "ws-1", "agent", None, &ws)?;
    let real_blobs = tmp.path().join("moved-blobs");
    std::fs::rename(cas_sym_blobs.join("blobs"), &real_blobs)?;
    symlink(&real_blobs, cas_sym_blobs.join("blobs"))?;
    assert!(matches!(
        super::AspenVcsConfig::from_marker_dir(&ws),
        Err(super::AspenVcsError::SymlinkRejected { .. })
    ));
    Ok(())
}
