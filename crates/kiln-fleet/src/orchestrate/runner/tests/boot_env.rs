//! Unit tests for per-worktree `CARGO_TARGET_DIR` and `CARGO_INCREMENTAL=0` boot isolation.

#[test]
fn worktree_cargo_target_dir_is_deterministic_and_normalizes_trailing_slashes() -> Result<(), String>
{
    let plain = super::super::worktree_cargo_target_dir("/srv/worktrees/aaaaaaaaaaaa")?;
    let trailing = super::super::worktree_cargo_target_dir("/srv/worktrees/aaaaaaaaaaaa///")?;
    assert_eq!(plain, "/srv/worktrees/aaaaaaaaaaaa/.kiln-target");
    assert_eq!(trailing, plain);
    Ok(())
}

#[test]
fn worktree_cargo_target_dir_rejects_empty_relative_traversal_control_and_oversized_paths() {
    let oversized = format!(
        "/srv/{}",
        "a".repeat(super::super::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES)
    );
    let invalid_paths = [
        "",
        "   ",
        "/",
        "///",
        "worktrees/aaaaaaaaaaaa",
        "./worktrees/aaaaaaaaaaaa",
        "/srv/worktrees/../escape",
        "/srv/worktrees/abc\ndef",
        "/srv/worktrees/abc\0def",
        oversized.as_str(),
    ];
    for path in invalid_paths {
        assert!(
            super::super::worktree_cargo_target_dir(path).is_err(),
            "expected invalid worktree path to be rejected: {path:?}"
        );
    }
}

#[test]
fn worker_boot_environment_injects_isolated_cargo_vars_and_preserves_rustc_wrapper()
-> Result<(), String> {
    let boot = super::super::worker_boot_environment("/srv/worktrees/aaaaaaaaaaaa", None)?;
    assert_eq!(
        boot.cargo_target_dir(),
        "/srv/worktrees/aaaaaaaaaaaa/.kiln-target"
    );
    assert_eq!(boot.cargo_incremental(), "0");
    assert_eq!(boot.rustc_wrapper(), None);

    let mut env = std::collections::BTreeMap::from([
        (
            "CARGO_TARGET_DIR".to_owned(),
            "/home/brittonr/.cargo-target".to_owned(),
        ),
        ("CARGO_INCREMENTAL".to_owned(), "1".to_owned()),
        (
            "RUSTC_WRAPPER".to_owned(),
            "/nix/store/fake-kache/bin/kache".to_owned(),
        ),
        ("HOME".to_owned(), "/home/kiln".to_owned()),
    ]);
    boot.apply_to_env(&mut env);
    assert_eq!(
        env.get("CARGO_TARGET_DIR").map(String::as_str),
        Some("/srv/worktrees/aaaaaaaaaaaa/.kiln-target")
    );
    assert_eq!(env.get("CARGO_INCREMENTAL").map(String::as_str), Some("0"));
    assert_eq!(
        env.get("RUSTC_WRAPPER").map(String::as_str),
        Some("/nix/store/fake-kache/bin/kache")
    );
    assert_eq!(env.get("HOME").map(String::as_str), Some("/home/kiln"));

    let merged = boot.merge_env_entries(&[
        ("HOME", "/home/kiln"),
        ("CARGO_TARGET_DIR", "/home/brittonr/.cargo-target"),
        ("CARGO_INCREMENTAL", "1"),
        ("RUSTC_WRAPPER", "/nix/store/fake-sccache/bin/sccache"),
    ]);
    assert_eq!(
        merged,
        vec![
            ("HOME".to_owned(), "/home/kiln".to_owned()),
            (
                "RUSTC_WRAPPER".to_owned(),
                "/nix/store/fake-sccache/bin/sccache".to_owned(),
            ),
            (
                "CARGO_TARGET_DIR".to_owned(),
                "/srv/worktrees/aaaaaaaaaaaa/.kiln-target".to_owned(),
            ),
            ("CARGO_INCREMENTAL".to_owned(), "0".to_owned()),
        ]
    );
    Ok(())
}

#[test]
fn worker_boot_environment_supports_explicit_rustc_wrapper_and_rejects_malformed_values()
-> Result<(), String> {
    let boot = super::super::worker_boot_environment(
        "/srv/worktrees/bbbbbbbbbbbb",
        Some("/nix/store/fake-kache/bin/kache"),
    )?;
    assert_eq!(
        boot.env_entries(),
        vec![
            (
                super::super::CARGO_TARGET_DIR_ENV,
                "/srv/worktrees/bbbbbbbbbbbb/.kiln-target"
            ),
            (super::super::CARGO_INCREMENTAL_ENV, "0"),
            (
                super::super::RUSTC_WRAPPER_ENV,
                "/nix/store/fake-kache/bin/kache"
            ),
        ]
    );
    let oversized_wrapper = "w".repeat(super::super::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES + 1);
    for bad in ["", "  ", "kache\n--bad", oversized_wrapper.as_str()] {
        assert!(
            super::super::worker_boot_environment("/srv/worktrees/bbbbbbbbbbbb", Some(bad))
                .is_err(),
            "expected malformed RUSTC_WRAPPER to be rejected: {bad:?}"
        );
    }
    Ok(())
}

#[test]
fn agent_boot_env_entries_merges_inventory_and_worktree_isolation() -> Result<(), String> {
    let inv = super::inventory();
    let boot = super::super::worker_boot_environment("/srv/worktrees/cccccccccccc", None)?;
    let entries = super::super::effects::boot::agent_boot_env_entries(&inv, &boot);
    assert!(entries.contains(&("HOME".to_owned(), "/home/kiln".to_owned())));
    assert!(entries.contains(&("PATH".to_owned(), "/bin".to_owned())));
    assert!(entries.contains(&(
        "CARGO_TARGET_DIR".to_owned(),
        "/srv/worktrees/cccccccccccc/.kiln-target".to_owned(),
    )));
    assert!(entries.contains(&("CARGO_INCREMENTAL".to_owned(), "0".to_owned())));
    Ok(())
}

#[test]
fn append_boot_environment_prompt_embeds_isolation_and_enforces_prompt_bound() -> Result<(), String>
{
    let boot = super::super::worker_boot_environment("/srv/worktrees/dddddddddddd", None)?;
    let combined = super::super::append_boot_environment_prompt("Base prompt.\n", &boot)?;
    assert!(combined.contains("CARGO_TARGET_DIR=/srv/worktrees/dddddddddddd/.kiln-target"));
    assert!(combined.contains("CARGO_INCREMENTAL=0"));
    assert!(combined.contains("RUSTC_WRAPPER"));

    let huge = "x".repeat(kiln_fleet_core::MAX_PROMPT_BYTES);
    assert!(super::super::append_boot_environment_prompt(&huge, &boot).is_err());
    Ok(())
}

#[test]
fn branchfs_attempt_workspace_spec_maps_claim_scopes_and_keeps_cargo_target_off_fuse()
-> Result<(), String> {
    let attempt =
        kiln_types::ContentId::from_blake3_hex("a".repeat(64)).map_err(|err| err.message)?;
    let scopes = vec![
        kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/kiln-adapter-herdr")
            .map_err(|err| err.message)?,
        kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/kiln-fleet")
            .map_err(|err| err.message)?,
        // Duplicate narrow scope should be deduplicated cleanly.
        kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/kiln-fleet")
            .map_err(|err| err.message)?,
    ];
    let spec = super::super::branchfs_attempt_workspace_spec(
        &super::super::BranchFsAttemptWorkspaceInput {
            attempt: &attempt,
            fence: 2875,
            repository: "onixresearch/kiln",
            base_checkout: "/home/brittonr/git/OnixResearch/kiln",
            home: "/home/brittonr",
            claim_scopes: &scopes,
            quota_bytes: Some(2_147_483_648),
            rustc_wrapper: Some("/nix/store/fake-kache/bin/kache"),
        },
    )?;

    assert_eq!(spec.branch_id, "kiln-aaaaaaaaaaaa");
    assert_eq!(spec.fence, 2875);
    assert_eq!(
        spec.mountpoint(),
        "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-aaaaaaaaaaaa"
    );
    assert_eq!(
        spec.control_socket(),
        "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/sockets/kiln-aaaaaaaaaaaa.sock"
    );
    assert_eq!(
        spec.layout.cache_root,
        "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache"
    );
    assert_eq!(
        spec.cargo_target_dir(),
        "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache/kiln-aaaaaaaaaaaa/cargo-target"
    );
    assert!(
        !spec.cargo_target_dir().starts_with(spec.mountpoint()),
        "CARGO_TARGET_DIR must live off-FUSE under cache_root, never inside mountpoint"
    );
    assert!(
        spec.cargo_target_dir()
            .starts_with(&format!("{}/", spec.layout.cache_root))
    );
    assert_eq!(spec.boot_env.cargo_incremental(), "0");
    assert_eq!(
        spec.boot_env.rustc_wrapper(),
        Some("/nix/store/fake-kache/bin/kache")
    );
    assert_eq!(
        spec.mount_spec.allow_prefixes,
        vec![
            "crates/kiln-adapter-herdr".to_owned(),
            "crates/kiln-fleet".to_owned(),
        ]
    );
    assert_eq!(
        spec.mount_args,
        vec![
            "mount",
            "--base",
            "/home/brittonr/git/OnixResearch/kiln",
            "--storage",
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/storage",
            "--mountpoint",
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-aaaaaaaaaaaa",
            "--socket",
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/sockets/kiln-aaaaaaaaaaaa.sock",
            "--branch",
            "kiln-aaaaaaaaaaaa",
            "--fence",
            "2875",
            "--allow",
            "crates/kiln-adapter-herdr",
            "--allow",
            "crates/kiln-fleet",
            "--quota-bytes",
            "2147483648",
            "--cache-root",
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache",
        ]
    );

    let prompt = super::super::append_branchfs_workspace_prompt("Base task.\n", &spec)?;
    assert!(prompt.contains(spec.mountpoint()));
    assert!(prompt.contains("claim fence 2875"));
    assert!(prompt.contains("crates/kiln-adapter-herdr, crates/kiln-fleet"));
    assert!(prompt.contains(&format!("CARGO_TARGET_DIR={}", spec.cargo_target_dir())));
    assert!(prompt.contains("CARGO_INCREMENTAL=0"));
    assert!(prompt.contains("RUSTC_WRAPPER=/nix/store/fake-kache/bin/kache"));

    // Whole-repo claim (".") omits --allow flags while keeping .git/.pijul/.kiln write-denied.
    let whole_scope = vec![
        kiln_fleet_core::parse_scope("onixresearch/kiln", kiln_fleet_core::WHOLE_REPOSITORY_PATH)
            .map_err(|err| err.message)?,
    ];
    let whole_spec = super::super::branchfs_attempt_workspace_spec(
        &super::super::BranchFsAttemptWorkspaceInput {
            attempt: &attempt,
            fence: 7,
            repository: "onixresearch/kiln",
            base_checkout: "/home/brittonr/git/OnixResearch/kiln",
            home: "/home/brittonr",
            claim_scopes: &whole_scope,
            quota_bytes: None,
            rustc_wrapper: None,
        },
    )?;
    assert!(whole_spec.mount_spec.allow_prefixes.is_empty());
    assert!(!whole_spec.mount_args.iter().any(|arg| arg == "--allow"));

    // Prompt bound enforced.
    let huge = "x".repeat(kiln_fleet_core::MAX_PROMPT_BYTES);
    assert!(super::super::append_branchfs_workspace_prompt(&huge, &spec).is_err());
    Ok(())
}

#[test]
fn branchfs_attempt_workspace_spec_fails_closed_on_forbidden_prefixes_and_on_fuse_target()
-> Result<(), String> {
    let attempt =
        kiln_types::ContentId::from_blake3_hex("b".repeat(64)).map_err(|err| err.message)?;

    // Forbidden metadata prefixes (.git, .pijul, .kiln) must ALWAYS fail closed,
    // even if paired with a valid narrow scope or whole-repo scope.
    for forbidden in [
        ".git",
        ".git/hooks",
        "crates/foo/.git",
        ".pijul",
        ".pijul/pristine",
        ".kiln",
        ".kiln/state",
    ] {
        let bad_scope = kiln_fleet_core::FleetScope {
            target: kiln_fleet_core::FleetTarget::Repository("onixresearch/kiln".to_owned()),
            path: kiln_fleet_core::ScopePath::Path(forbidden.to_owned()),
        };
        let whole_scope = kiln_fleet_core::FleetScope {
            target: kiln_fleet_core::FleetTarget::Repository("onixresearch/kiln".to_owned()),
            path: kiln_fleet_core::ScopePath::Whole,
        };
        assert!(
            super::super::branchfs_attempt_workspace_spec(
                &super::super::BranchFsAttemptWorkspaceInput {
                    attempt: &attempt,
                    fence: 10,
                    repository: "onixresearch/kiln",
                    base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                    home: "/home/brittonr",
                    claim_scopes: std::slice::from_ref(&bad_scope),
                    quota_bytes: None,
                    rustc_wrapper: None,
                },
            )
            .is_err(),
            "forbidden prefix {forbidden:?} must fail closed"
        );
        assert!(
            super::super::branchfs_attempt_workspace_spec(
                &super::super::BranchFsAttemptWorkspaceInput {
                    attempt: &attempt,
                    fence: 10,
                    repository: "onixresearch/kiln",
                    base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                    home: "/home/brittonr",
                    claim_scopes: &[whole_scope, bad_scope],
                    quota_bytes: None,
                    rustc_wrapper: None,
                },
            )
            .is_err(),
            "forbidden prefix {forbidden:?} must fail closed even alongside whole-repo scope"
        );
    }

    // Empty scopes, fence 0, wrong repository, machine scope, and /tmp home fail closed.
    let valid_scope = kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/kiln-fleet")
        .map_err(|err| err.message)?;
    let wrong_repo = kiln_fleet_core::parse_scope("onixresearch/other", "crates/foo")
        .map_err(|err| err.message)?;
    let machine_scope =
        kiln_fleet_core::parse_scope("britton-desktop", "system").map_err(|err| err.message)?;

    assert!(
        super::super::branchfs_attempt_workspace_spec(
            &super::super::BranchFsAttemptWorkspaceInput {
                attempt: &attempt,
                fence: 10,
                repository: "onixresearch/kiln",
                base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                home: "/home/brittonr",
                claim_scopes: &[],
                quota_bytes: None,
                rustc_wrapper: None,
            }
        )
        .is_err()
    );
    assert!(
        super::super::branchfs_attempt_workspace_spec(
            &super::super::BranchFsAttemptWorkspaceInput {
                attempt: &attempt,
                fence: 0,
                repository: "onixresearch/kiln",
                base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                home: "/home/brittonr",
                claim_scopes: std::slice::from_ref(&valid_scope),
                quota_bytes: None,
                rustc_wrapper: None,
            }
        )
        .is_err()
    );
    assert!(
        super::super::branchfs_attempt_workspace_spec(
            &super::super::BranchFsAttemptWorkspaceInput {
                attempt: &attempt,
                fence: 10,
                repository: "onixresearch/kiln",
                base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                home: "/home/brittonr",
                claim_scopes: &[wrong_repo],
                quota_bytes: None,
                rustc_wrapper: None,
            }
        )
        .is_err()
    );
    assert!(
        super::super::branchfs_attempt_workspace_spec(
            &super::super::BranchFsAttemptWorkspaceInput {
                attempt: &attempt,
                fence: 10,
                repository: "onixresearch/kiln",
                base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                home: "/home/brittonr",
                claim_scopes: &[machine_scope],
                quota_bytes: None,
                rustc_wrapper: None,
            }
        )
        .is_err()
    );
    assert!(
        super::super::branchfs_attempt_workspace_spec(
            &super::super::BranchFsAttemptWorkspaceInput {
                attempt: &attempt,
                fence: 10,
                repository: "onixresearch/kiln",
                base_checkout: "/home/brittonr/git/OnixResearch/kiln",
                home: "/tmp",
                claim_scopes: &[valid_scope],
                quota_bytes: None,
                rustc_wrapper: None,
            }
        )
        .is_err()
    );

    // Direct WorkerBootEnvironment::for_branchfs rejects CARGO_TARGET_DIR inside FUSE mountpoint.
    let mountpoint =
        "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-bbbbbbbbbbbb";
    assert!(
        super::super::WorkerBootEnvironment::for_branchfs(
            mountpoint,
            &format!("{mountpoint}/.kiln-target"),
            None,
        )
        .is_err()
    );
    assert!(
        super::super::WorkerBootEnvironment::for_branchfs(mountpoint, mountpoint, None).is_err()
    );
    Ok(())
}

#[test]
fn worker_boot_environment_with_mantle_wires_live_cache_and_fails_open_when_absent()
-> Result<(), String> {
    let live_facts = kiln_fleet_core::mantle_exec::MantleHostFacts {
        rust_cache_socket_present: true,
        rust_cache_socket_path: Some("/run/mantle-rust-cache/daemon.sock".to_owned()),
        rustc_wrapper_path: Some("/nix/store/fake-mantle/bin/mantle-rustc-wrapper".to_owned()),
        state_dir: Some("/var/lib/mantle".to_owned()),
        cas_peers_path: Some("/etc/kiln/mantle-cas-peers.json".to_owned()),
        store_prefix: Some("/nix/store".to_owned()),
    };
    let boot = super::super::worker_boot_environment_with_mantle(
        "/srv/worktrees/eeeeeeeeeeee",
        None,
        &live_facts,
    )?;
    assert_eq!(
        boot.rustc_wrapper(),
        Some("/nix/store/fake-mantle/bin/mantle-rustc-wrapper")
    );
    assert!(boot.mantle_env().is_some_and(|env| env.rust_cache_enabled));

    let inv = super::inventory();
    let entries = super::super::effects::boot::agent_boot_env_entries(&inv, &boot);
    assert!(entries.contains(&(
        "RUSTC_WRAPPER".to_owned(),
        "/nix/store/fake-mantle/bin/mantle-rustc-wrapper".to_owned(),
    )));
    assert!(entries.contains(&(
        "KILN_MANTLE_RUST_CACHE_SOCKET".to_owned(),
        "/run/mantle-rust-cache/daemon.sock".to_owned(),
    )));
    assert!(entries.contains(&("KILN_MANTLE_STATE".to_owned(), "/var/lib/mantle".to_owned(),)));
    assert!(entries.contains(&(
        "ONIX_MANTLE_STATE_DIR".to_owned(),
        "/var/lib/mantle".to_owned(),
    )));
    assert!(entries.contains(&(
        "MANTLE_CAS_PEERS".to_owned(),
        "/etc/kiln/mantle-cas-peers.json".to_owned(),
    )));

    let prompt = super::super::append_boot_environment_prompt("Base task.\n", &boot)?;
    assert!(prompt.contains("RUSTC_WRAPPER=/nix/store/fake-mantle/bin/mantle-rustc-wrapper"));
    assert!(prompt.contains("ONIX_MANTLE_STATE_DIR=/var/lib/mantle"));
    assert!(prompt.contains("KILN_MANTLE_RUST_CACHE_SOCKET=/run/mantle-rust-cache/daemon.sock"));

    // Socket absent -> fail open (RUSTC_WRAPPER omitted) while preserving unified state dir.
    let fail_open_facts = kiln_fleet_core::mantle_exec::MantleHostFacts {
        rust_cache_socket_present: false,
        rust_cache_socket_path: Some("/run/mantle-rust-cache/daemon.sock".to_owned()),
        rustc_wrapper_path: Some("/nix/store/fake-mantle/bin/mantle-rustc-wrapper".to_owned()),
        state_dir: Some("/var/lib/mantle".to_owned()),
        cas_peers_path: None,
        store_prefix: None,
    };
    let open_boot = super::super::worker_boot_environment_with_mantle(
        "/srv/worktrees/ffffffffffff",
        None,
        &fail_open_facts,
    )?;
    assert_eq!(open_boot.rustc_wrapper(), None);
    assert!(
        open_boot
            .mantle_env()
            .is_some_and(|env| !env.rust_cache_enabled)
    );
    let open_entries = super::super::effects::boot::agent_boot_env_entries(&inv, &open_boot);
    assert!(!open_entries.iter().any(|(k, _)| k == "RUSTC_WRAPPER"));
    assert!(
        !open_entries
            .iter()
            .any(|(k, _)| k == "KILN_MANTLE_RUST_CACHE_SOCKET")
    );
    assert!(open_entries.contains(&(
        "ONIX_MANTLE_STATE_DIR".to_owned(),
        "/var/lib/mantle".to_owned(),
    )));

    // Unsafe traversal path rejected fail-closed.
    let bad_facts = kiln_fleet_core::mantle_exec::MantleHostFacts {
        rust_cache_socket_present: true,
        state_dir: Some("/var/lib/../etc".to_owned()),
        ..kiln_fleet_core::mantle_exec::MantleHostFacts::default()
    };
    assert!(
        super::super::worker_boot_environment_with_mantle(
            "/srv/worktrees/ffffffffffff",
            None,
            &bad_facts,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn probe_host_mantle_facts_from_detects_live_socket_wrapper_and_unified_state() -> Result<(), String>
{
    use super::super::effects::boot::ProbedPathKind;

    let inv = super::inventory();
    let facts = super::super::effects::boot::probe_host_mantle_facts_from(
        &inv,
        |key| match key {
            "PATH" => Some("/nix/store/fake-mantle/bin:/usr/bin".to_owned()),
            "ONIX_MANTLE_STATE_DIR" => Some("/var/lib/mantle".to_owned()),
            _ => None,
        },
        |path| match path.to_str() {
            Some("/run/mantle-rust-cache/daemon.sock") => ProbedPathKind::SpecialNonFileNonDir,
            Some("/bin/mantle-rustc-wrapper" | "/etc/kiln/mantle-cas-peers.json") => {
                ProbedPathKind::RegularFile
            }
            _ => ProbedPathKind::Missing,
        },
    );
    assert!(facts.rust_cache_socket_present);
    assert_eq!(
        facts.rustc_wrapper_path.as_deref(),
        Some("/bin/mantle-rustc-wrapper")
    );
    assert_eq!(facts.state_dir.as_deref(), Some("/var/lib/mantle"));
    assert_eq!(
        facts.cas_peers_path.as_deref(),
        Some("/etc/kiln/mantle-cas-peers.json")
    );

    let planned = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&facts)
        .map_err(|err| err.to_string())?;
    assert!(planned.rust_cache_enabled);
    assert_eq!(planned.rustc_wrapper(), Some("/bin/mantle-rustc-wrapper"));
    assert_eq!(planned.state_dir(), Some("/var/lib/mantle"));
    Ok(())
}

#[test]
fn b1_probe_verifies_file_types_and_fails_open_on_wrong_types() -> Result<(), String> {
    use super::super::effects::boot::ProbedPathKind;

    let inv = super::inventory();

    // 1. Regular file or directory at socket path must NOT be treated as a live Unix socket.
    for wrong_socket_kind in [
        ProbedPathKind::RegularFile,
        ProbedPathKind::Directory,
        ProbedPathKind::Missing,
    ] {
        let facts = super::super::effects::boot::probe_host_mantle_facts_from(
            &inv,
            |_| None,
            |path| match path.to_str() {
                Some("/run/mantle-rust-cache/daemon.sock") => wrong_socket_kind,
                Some("/bin/mantle-rustc-wrapper") => ProbedPathKind::RegularFile,
                _ => ProbedPathKind::Missing,
            },
        );
        assert!(
            !facts.rust_cache_socket_present,
            "socket kind {wrong_socket_kind:?} must not count as live socket"
        );
        let planned = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&facts)
            .map_err(|err| err.to_string())?;
        assert!(!planned.rust_cache_enabled);
        assert_eq!(planned.rustc_wrapper(), None);
    }

    // 2. KILN_MANTLE_RUSTC_WRAPPER pointing to missing path or directory falls back to PATH regular file,
    //    and fails open (omits RUSTC_WRAPPER) when PATH also has only a directory or nothing.
    let fallback_to_path = super::super::effects::boot::probe_host_mantle_facts_from(
        &inv,
        |key| match key {
            "KILN_MANTLE_RUSTC_WRAPPER" => Some("/opt/missing-or-dir-wrapper".to_owned()),
            _ => None,
        },
        |path| match path.to_str() {
            Some("/run/mantle-rust-cache/daemon.sock") => ProbedPathKind::SpecialNonFileNonDir,
            Some("/opt/missing-or-dir-wrapper") => ProbedPathKind::Directory,
            Some("/bin/mantle-rustc-wrapper") => ProbedPathKind::RegularFile,
            _ => ProbedPathKind::Missing,
        },
    );
    assert_eq!(
        fallback_to_path.rustc_wrapper_path.as_deref(),
        Some("/bin/mantle-rustc-wrapper")
    );

    let fail_open_wrapper = super::super::effects::boot::probe_host_mantle_facts_from(
        &inv,
        |key| match key {
            "KILN_MANTLE_RUSTC_WRAPPER" => Some("/opt/does-not-exist".to_owned()),
            _ => None,
        },
        |path| match path.to_str() {
            Some("/run/mantle-rust-cache/daemon.sock") => ProbedPathKind::SpecialNonFileNonDir,
            Some("/bin/mantle-rustc-wrapper") => ProbedPathKind::Directory,
            _ => ProbedPathKind::Missing,
        },
    );
    assert_eq!(fail_open_wrapper.rustc_wrapper_path, None);
    let planned_open = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&fail_open_wrapper)
        .map_err(|err| err.to_string())?;
    assert!(!planned_open.rust_cache_enabled);
    assert_eq!(planned_open.rustc_wrapper(), None);

    // 3. DEFAULT_MANTLE_STATE_DIR requires Directory; DEFAULT_MANTLE_CAS_PEERS_FILE requires RegularFile.
    let wrong_defaults = super::super::effects::boot::probe_host_mantle_facts_from(
        &inv,
        |_| None,
        |path| match path.to_str() {
            Some("/var/lib/mantle") => ProbedPathKind::RegularFile,
            Some("/etc/kiln/mantle-cas-peers.json") => ProbedPathKind::Directory,
            _ => ProbedPathKind::Missing,
        },
    );
    assert_eq!(wrong_defaults.state_dir, None);
    assert_eq!(wrong_defaults.cas_peers_path, None);

    let right_defaults = super::super::effects::boot::probe_host_mantle_facts_from(
        &inv,
        |_| None,
        |path| match path.to_str() {
            Some("/var/lib/mantle") => ProbedPathKind::Directory,
            Some("/etc/kiln/mantle-cas-peers.json") => ProbedPathKind::RegularFile,
            _ => ProbedPathKind::Missing,
        },
    );
    assert_eq!(right_defaults.state_dir.as_deref(), Some("/var/lib/mantle"));
    assert_eq!(
        right_defaults.cas_peers_path.as_deref(),
        Some("/etc/kiln/mantle-cas-peers.json")
    );

    // 4. Real filesystem probe_path_kind distinguishes regular file, directory, and missing.
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let file = dir.path().join("wrapper");
    std::fs::write(&file, b"bin").map_err(|err| err.to_string())?;
    let missing = dir.path().join("absent");
    assert_eq!(
        super::super::effects::boot::probe_path_kind(dir.path()),
        ProbedPathKind::Directory
    );
    assert_eq!(
        super::super::effects::boot::probe_path_kind(&file),
        ProbedPathKind::RegularFile
    );
    assert_eq!(
        super::super::effects::boot::probe_path_kind(&missing),
        ProbedPathKind::Missing
    );
    Ok(())
}

#[test]
fn b2_worker_boot_environment_filters_mantle_env_allowlist_and_control_chars_consistently()
-> Result<(), String> {
    let poisoned = kiln_fleet_core::mantle_exec::MantleRustCacheEnv {
        env: std::collections::BTreeMap::from([
            ("PATH".to_owned(), "/evil/bin".to_owned()),
            ("LD_PRELOAD".to_owned(), "/evil/lib.so".to_owned()),
            (
                "RUSTC_WRAPPER".to_owned(),
                "/nix/store/mantle/bin/wrapper\nEVIL=1".to_owned(),
            ),
            (
                "KILN_MANTLE_RUST_CACHE_SOCKET".to_owned(),
                "/run/mantle-rust-cache/daemon.sock".to_owned(),
            ),
            (
                "ONIX_MANTLE_STATE_DIR".to_owned(),
                "/var/lib/mantle\nINJECT=1".to_owned(),
            ),
            (
                "KILN_MANTLE_STATE".to_owned(),
                "/var/lib/\u{2028}mantle".to_owned(),
            ),
            (
                "MANTLE_CAS_PEERS".to_owned(),
                "/etc/kiln/mantle-cas-peers.json".to_owned(),
            ),
        ]),
        rust_cache_enabled: true,
        fail_open_reason: None,
    };

    let boot = super::super::worker_boot_environment("/srv/worktrees/111111111111", None)?
        .with_mantle_env(poisoned);

    // Poisoned RUSTC_WRAPPER was rejected and rust_cache_enabled downgraded to fail-open.
    assert_eq!(boot.rustc_wrapper(), None);
    assert!(boot.mantle_env().is_some_and(|m| !m.rust_cache_enabled));

    // Only allowlisted, clean MANTLE_CAS_PEERS survives across env_entries, apply_to_env,
    // merge_env_entries, and render_prompt_section.
    assert_eq!(
        boot.env_entries(),
        vec![
            (
                super::super::CARGO_TARGET_DIR_ENV,
                "/srv/worktrees/111111111111/.kiln-target",
            ),
            (super::super::CARGO_INCREMENTAL_ENV, "0"),
            ("MANTLE_CAS_PEERS", "/etc/kiln/mantle-cas-peers.json"),
        ]
    );

    let mut applied =
        std::collections::BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]);
    boot.apply_to_env(&mut applied);
    assert_eq!(applied.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert!(!applied.contains_key("LD_PRELOAD"));
    assert!(!applied.contains_key("ONIX_MANTLE_STATE_DIR"));
    assert!(!applied.contains_key("KILN_MANTLE_STATE"));
    assert!(!applied.contains_key("RUSTC_WRAPPER"));
    assert_eq!(
        applied.get("MANTLE_CAS_PEERS").map(String::as_str),
        Some("/etc/kiln/mantle-cas-peers.json")
    );

    // merge_env_entries MUST preserve base PATH and never inject LD_PRELOAD or poisoned entries.
    let merged = boot.merge_env_entries(&[
        ("HOME", "/home/kiln"),
        ("PATH", "/usr/bin"),
        ("MANTLE_CAS_PEERS", "/old/peers.json"),
    ]);
    assert!(merged.contains(&("PATH".to_owned(), "/usr/bin".to_owned())));
    assert!(!merged.iter().any(|(k, _)| k == "LD_PRELOAD"));
    assert!(!merged.iter().any(|(k, _)| k == "ONIX_MANTLE_STATE_DIR"));
    assert!(!merged.iter().any(|(k, _)| k == "KILN_MANTLE_STATE"));
    assert!(merged.contains(&(
        "MANTLE_CAS_PEERS".to_owned(),
        "/etc/kiln/mantle-cas-peers.json".to_owned(),
    )));
    assert_eq!(
        merged
            .iter()
            .filter(|(k, _)| k == "MANTLE_CAS_PEERS")
            .count(),
        1
    );

    let prompt = boot.render_prompt_section();
    assert!(!prompt.contains("LD_PRELOAD"));
    assert!(!prompt.contains("EVIL"));
    assert!(!prompt.contains("INJECT"));
    assert!(!prompt.contains('\u{2028}'));
    assert!(prompt.contains("MANTLE_CAS_PEERS=/etc/kiln/mantle-cas-peers.json"));
    Ok(())
}

#[test]
fn remote_cross_arch_host_never_receives_coordinator_nix_store_mantle_wrapper() -> Result<(), String>
{
    use super::super::effects::boot::ProbedPathKind;

    let inv = super::inventory();
    // Remote aarch64 host (`herdr_machine: Some("britton-mac-pro")`).
    let mut remote_arm64 = super::machine("britton-mac-pro", true, 2);
    remote_arm64.herdr_machine = Some("britton-mac-pro".to_owned());

    // Local coordinator has an x86_64 `/nix/store/...` wrapper and live socket.
    let coord_env = |key: &str| {
        match key {
        "KILN_MANTLE_RUSTC_WRAPPER" => Some(
            "/nix/store/x8664hash0000000000000000000000-mantle-rustc-wrapper/bin/mantle-rustc-wrapper"
                .to_owned(),
        ),
        "ONIX_MANTLE_STATE_DIR" => Some("/var/lib/mantle".to_owned()),
        _ => None,
    }
    };
    let coord_fs = |path: &std::path::Path| match path.to_str() {
        Some("/run/mantle-rust-cache/daemon.sock") => ProbedPathKind::SpecialNonFileNonDir,
        Some(
            "/nix/store/x8664hash0000000000000000000000-mantle-rustc-wrapper/bin/mantle-rustc-wrapper",
        ) => ProbedPathKind::RegularFile,
        _ => ProbedPathKind::Missing,
    };

    // Local coordinator (herdr_machine == None) DOES receive the local wrapper.
    let local_coord = super::machine("britton-desktop", true, 2);
    let local_facts = super::super::effects::boot::probe_host_mantle_facts_for_machine_from(
        &inv,
        Some(&local_coord),
        coord_env,
        coord_fs,
    );
    assert!(local_facts.rust_cache_socket_present);
    assert!(
        local_facts
            .rustc_wrapper_path
            .as_deref()
            .is_some_and(|p| p.contains("x8664hash"))
    );

    // Remote cross-arch host MUST NOT receive coordinator's local `/nix/store` wrapper!
    let remote_facts = super::super::effects::boot::probe_host_mantle_facts_for_machine_from(
        &inv,
        Some(&remote_arm64),
        coord_env,
        coord_fs,
    );
    assert!(!remote_facts.rust_cache_socket_present);
    assert_eq!(remote_facts.rustc_wrapper_path, None);
    let planned_remote = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&remote_facts)
        .map_err(|err| err.to_string())?;
    assert!(!planned_remote.rust_cache_enabled);
    assert_eq!(planned_remote.rustc_wrapper(), None);
    Ok(())
}

#[test]
fn retire_releases_kiln_claims_even_when_herdr_interrupt_and_close_workspace_fail()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;

    // Point herdr executable at a nonexistent binary so BOTH `herdr.interrupt` and
    // `herdr.close_workspace` fail with `FailureClass::Unavailable` (simulating a
    // rebooted/unreachable worker host).
    let inv = kiln_adapter_herdr::HerdrInventory {
        schema: kiln_adapter_herdr::INVENTORY_SCHEMA.into(),
        executable: dir.path().join("nonexistent-herdr-bin"),
        backend: Some(kiln_adapter_herdr::HerdrBackend::Herdr),
        session: "kiln".into(),
        environment: kiln_adapter_herdr::HerdrEnvironment {
            home: dir.path().display().to_string(),
            path: "/bin".into(),
            xdg_runtime_dir: None,
            xdg_config_home: None,
            ssh_auth_sock: None,
        },
        timeout_ms: 1_000,
        start_timeout_ms: 1_000,
        max_output_bytes: 4_096,
        machines: vec![super::machine("aspen3", true, 2)],
    };
    std::fs::write(
        dir.path().join("inventory.json"),
        serde_json::to_vec(&inv).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;
    let herdr = kiln_adapter_herdr::HerdrClient::new(inv)?;

    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": dir.path().join("enrollment.json"),
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
    });
    let parsed = crate::config::FleetConfig::from_json(
        &serde_json::to_vec(&cfg_json).map_err(|err| err.to_string())?,
    )?;
    let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
    let mut dispatcher =
        crate::orchestrate::runner::cycle::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let now_ms = 1_785_000_000_000_u64;
    let work = kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".to_owned(),
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", &"e".repeat(40))
                .map_err(|err| err.message)?,
        ),
        title: "retire-claim-test".to_owned(),
        requested_outcome: "done".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "case".to_owned(),
            statement: "passes".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates/kiln-fleet".to_owned()],
        permitted_effects: std::collections::BTreeSet::from([
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: kiln_types::ContentId::from_blake3_hex("b".repeat(64))
            .map_err(|err| err.message)?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 15,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 50,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: kiln_types::ExternalRef::new("cairn", "task", "t-retire")
                .map_err(|err| err.message)?,
            native_id: "t-retire".to_owned(),
            version: kiln_types::ContentId::from_blake3_hex("c".repeat(64))
                .map_err(|err| err.message)?,
        }],
    };
    dispatcher.store.admit(&work, None)?;
    let attempt = dispatcher
        .store
        .claim_next(now_ms, 60_000)?
        .ok_or("failed to claim work for retire test")?;
    let attempt_id = attempt.identity.clone();
    let placement = kiln_fleet_core::Placement {
        attempt: attempt.identity,
        fence: attempt.fence,
        work: attempt.work_identity,
        work_revision: 1,
        machine: "aspen3".to_owned(),
        kind: "omp".to_owned(),
    };
    let session = dispatcher.store.fleet_bind_session(placement, now_ms)?;
    for key in [
        kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed,
        kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
        kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
    ] {
        let _ = dispatcher.store.fleet_step_finalizer(
            attempt_id.as_str(),
            kiln_fleet_core::finalizers::FinalizerCommand::Attach { key },
            now_ms,
        )?;
    }
    let workspace = kiln_fleet_core::SessionWorkspace::new(
        "w1",
        "p1",
        "/srv/worktrees/cccccccccccc",
        "kiln/test",
        &"e".repeat(40),
    )
    .map_err(|err| err.message)?;
    let _ = dispatcher.store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Started {
            agent_name: "kiln-cccccccccccc".to_owned(),
            workspace,
        },
        now_ms + 10,
    )?;
    let _ = dispatcher.store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Cancelled {
            cause: "host rebooted".to_owned(),
        },
        now_ms + 20,
    )?;

    // Acquire an open Kiln claim bound to `attempt_id`.
    let scope = kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/kiln-fleet")
        .map_err(|err| err.message)?;
    let (outcome, _) = dispatcher.store.fleet_claim(
        kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder: kiln_fleet_core::FleetAgent {
                tool: "omp".to_owned(),
                host: "aspen3".to_owned(),
                session: "s1".to_owned(),
            },
            purpose: "attempt claim".to_owned(),
            lease_ms: 4 * 60 * 60 * 1_000,
            attempt: Some(attempt_id.clone()),
        },
        now_ms + 30,
        "britton-desktop",
        &[],
    )?;
    assert!(matches!(outcome, kiln_fleet_core::ClaimOutcome::Granted(_)));
    assert_eq!(
        dispatcher
            .store
            .fleet_state()?
            .claims
            .live(now_ms + 40)
            .count(),
        1
    );

    // Stopping the session fails on `herdr.interrupt` / `herdr.close_workspace` (host unreachable),
    // yet MUST STILL release the attempt's Kiln claim while leaving pane/worktree finalizers pending!
    let stop_res = dispatcher.stop(&herdr, &session.identity, now_ms + 50);
    assert!(
        stop_res.is_err(),
        "stop must report failure so HerdrPaneClosed/WorktreePruned remain pending for retry"
    );
    assert_eq!(
        dispatcher
            .store
            .fleet_state()?
            .claims
            .live(now_ms + 60)
            .count(),
        0,
        "Kiln claims MUST be released even when herdr.interrupt/close_workspace fail!"
    );
    let finalizers = dispatcher.store.fleet_finalizers()?;
    let fin_state = finalizers
        .get(attempt_id.as_str())
        .ok_or("expected finalizer state for attempt")?;
    assert!(
        !fin_state
            .pending
            .contains(&kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased),
        "ClaimReleased finalizer must be completed"
    );
    assert!(
        fin_state
            .pending
            .contains(&kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed),
        "HerdrPaneClosed must remain pending for retry"
    );
    assert!(
        fin_state
            .pending
            .contains(&kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned),
        "WorktreePruned must remain pending for retry"
    );
    Ok(())
}
