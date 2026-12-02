//! Tests for upgraded `kiln-fleet claim` and `kiln-fleet release --session`.

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn parses_claim_single_and_multi_scope_with_pin_force_whole_and_wait() -> TestResult {
    let single_opts =
        super::super::super::guard::claims::parse_claim_options(&super::super::args(&[
            "--scope",
            "onixresearch/kiln crates/kiln-fleet",
            "--tool",
            "omp",
            "--session",
            "s1",
            "--purpose",
            "fix mcp",
            "--lease-minutes",
            "45",
        ]))
        .map_err(|err| err.0)?;
    let single_req = super::super::super::guard::claims::build_claim_request(
        &single_opts,
        &super::super::super::guard::claims::ClaimDiscovery::default(),
    )
    .map_err(|err| err.0)?;
    assert_eq!(
        single_req.body,
        Some(serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "tool": "omp",
            "session": "s1",
            "purpose": "fix mcp",
            "lease_minutes": 45,
        }))
    );

    let multi_opts =
        super::super::super::guard::claims::parse_claim_options(&super::super::args(&[
            "--scope",
            "onixresearch/kiln crates/kiln-fleet",
            "--scope",
            "onixresearch/kiln crates/kiln-cli",
            "--pin",
            "crates/kiln-cli",
            "--pin",
            "docs",
            "--force-whole",
            "--reason",
            "coordinated refactor",
            "--wait-secs",
            "120",
            "--tool",
            "claude-code",
            "--session",
            "s2",
            "--purpose",
            "multi scope",
            "--server",
            "http://127.0.0.1:8095",
        ]))
        .map_err(|err| err.0)?;
    let multi_req = super::super::super::guard::claims::build_claim_request(
        &multi_opts,
        &super::super::super::guard::claims::ClaimDiscovery::default(),
    )
    .map_err(|err| err.0)?;
    assert_eq!(multi_req.server.as_deref(), Some("http://127.0.0.1:8095"));
    assert_eq!(
        multi_req.body,
        Some(serde_json::json!({
            "scopes": [
                "onixresearch/kiln crates/kiln-fleet",
                "onixresearch/kiln crates/kiln-cli"
            ],
            "pinned": ["crates/kiln-cli", "docs"],
            "force_whole": true,
            "reason": "coordinated refactor",
            "wait_secs": 120,
            "tool": "claude-code",
            "session": "s2",
            "purpose": "multi scope",
        }))
    );
    Ok(())
}

#[test]
fn parses_claim_files_from_diff_and_from_cairn() -> TestResult {
    let opts = super::super::super::guard::claims::parse_claim_options(&super::super::args(&[
        "--file",
        "crates/kiln-fleet/src/lib.rs",
        "--files",
        "crates/kiln-cli/src/main.rs, crates/kiln-fleet/src/lib.rs",
        "--from-diff",
        "--from-cairn",
        "claim-narrowing",
        "--tool",
        "codex",
        "--session",
        "s3",
        "--purpose",
        "auto files",
    ]))
    .map_err(|err| err.0)?;
    assert!(opts.from_diff);
    assert_eq!(opts.from_cairn.as_deref(), Some("claim-narrowing"));

    let discovery = super::super::super::guard::claims::ClaimDiscovery {
        diff_files: super::super::super::guard::vcs::parse_diff_lines(
            "crates/kiln-fleet/src/service/cmd/mod.rs\ncrates/kiln-cli/src/main.rs\n",
        ),
        cairn_files: super::super::super::guard::vcs::extract_cairn_task_paths(
            "- Update `crates/kiln-fleet/src/service/tools/host/catalog/leases.rs:21`\n\
             - See [design](docs/design.md#L10) and https://example.com/skip.rs and ../escape.rs\n\
             - Also edit Cargo.toml\n",
        ),
        inferred_repo: super::super::super::guard::vcs::infer_repo_from_remote_url(
            "git@github.com:OnixResearch/kiln.git",
        ),
    };
    let req = super::super::super::guard::claims::build_claim_request(&opts, &discovery)
        .map_err(|err| err.0)?;
    assert_eq!(
        req.body,
        Some(serde_json::json!({
            "files": [
                "crates/kiln-fleet/src/lib.rs",
                "crates/kiln-cli/src/main.rs",
                "crates/kiln-fleet/src/service/cmd/mod.rs",
                "crates/kiln-fleet/src/service/tools/host/catalog/leases.rs",
                "docs/design.md",
                "Cargo.toml"
            ],
            "repo": "onixresearch/kiln",
            "tool": "codex",
            "session": "s3",
            "purpose": "auto files",
        }))
    );

    let dir = tempfile::tempdir()?;
    let tasks_dir = dir.path().join(".cairn/changes/claim-narrowing");
    std::fs::create_dir_all(&tasks_dir)?;
    std::fs::write(
        tasks_dir.join("tasks.md"),
        "- Edit `crates/kiln-fleet/src/service/cmd/dispatch.rs`\n- Update `scripts/check.sh:12`\n",
    )?;
    let read_paths =
        super::super::super::guard::vcs::read_cairn_task_files(dir.path(), "claim-narrowing")?;
    assert_eq!(
        read_paths,
        vec![
            "crates/kiln-fleet/src/service/cmd/dispatch.rs".to_owned(),
            "scripts/check.sh".to_owned(),
        ]
    );
    Ok(())
}

#[test]
fn infers_repo_from_remote_urls_and_rejects_bad_claim_flags() {
    assert_eq!(
        super::super::super::guard::vcs::infer_repo_from_remote_url(
            "https://github.com/OnixResearch/kiln.git"
        ),
        Some("onixresearch/kiln".to_owned())
    );
    assert_eq!(
        super::super::super::guard::vcs::infer_repo_from_remote_url(
            "ssh://git@github.com:22/brittonr/aspen.git"
        ),
        Some("brittonr/aspen".to_owned())
    );
    assert_eq!(
        super::super::super::guard::vcs::infer_repo_from_remote_url("not-a-remote"),
        None
    );

    for bad in [
        &["--tool", "omp", "--session", "s", "--purpose", "p"][..],
        &[
            "--scope",
            "a/b c",
            "--tool",
            "omp",
            "--session",
            "s",
            "--purpose",
            "p",
            "--wait-secs",
            "0",
        ],
        &[
            "--scope",
            "a/b c",
            "--tool",
            "omp",
            "--session",
            "s",
            "--purpose",
            "p",
            "--wait-secs",
            "301",
        ],
        &[
            "--from-cairn",
            "../escape",
            "--tool",
            "omp",
            "--session",
            "s",
            "--purpose",
            "p",
        ],
        &[
            "--scope",
            "a/b c",
            "--force-whole",
            "--force-whole",
            "--tool",
            "omp",
            "--session",
            "s",
            "--purpose",
            "p",
        ],
    ] {
        assert!(
            super::super::super::guard::claims::parse_claim_options(&super::super::args(bad))
                .is_err(),
            "expected usage error for {bad:?}"
        );
    }
}
