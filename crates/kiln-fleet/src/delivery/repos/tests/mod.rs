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
