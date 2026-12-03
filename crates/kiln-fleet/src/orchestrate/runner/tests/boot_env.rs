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
