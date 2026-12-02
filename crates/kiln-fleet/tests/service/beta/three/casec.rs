fn find_program(name: &str) -> crate::support::harness::TestResult<std::path::PathBuf> {
    let path = option_env!("PATH").ok_or("PATH is unset")?;
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| format!("{name} not found on PATH").into())
}

fn run_git(
    git_bin: &std::path::Path,
    cwd: &std::path::Path,
    args: &[&str],
) -> crate::support::harness::TestResult<String> {
    let out = std::process::Command::new(git_bin)
        .current_dir(cwd)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn setup_git_repo(
    git_bin: &std::path::Path,
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(std::path::PathBuf, String)> {
    let git_repo = root.join("configured-git-repo");
    std::fs::create_dir_all(git_repo.join(".cairn").join("changes").join("change-one"))?;
    std::fs::create_dir_all(git_repo.join(".cairn").join("changes").join("change-two"))?;
    run_git(git_bin, &git_repo, &["init", "-b", "main"])?;
    run_git(git_bin, &git_repo, &["config", "user.name", "Kiln Test"])?;
    run_git(
        git_bin,
        &git_repo,
        &["config", "user.email", "test@kiln.local"],
    )?;
    std::fs::write(git_repo.join("README.md"), b"hello\n")?;
    run_git(git_bin, &git_repo, &["add", "README.md"])?;
    run_git(git_bin, &git_repo, &["commit", "-m", "initial"])?;
    let expected_git_head = run_git(git_bin, &git_repo, &["rev-parse", "HEAD"])?;
    run_git(
        git_bin,
        &git_repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/OnixResearch/kiln.git",
        ],
    )?;
    std::fs::write(git_repo.join("README.md"), b"modified\n")?;
    std::fs::write(git_repo.join("untracked.txt"), b"dirty\n")?;
    Ok((git_repo, expected_git_head))
}

fn setup_scan_root(
    git_bin: &std::path::Path,
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(std::path::PathBuf, std::path::PathBuf)> {
    let scan_root = root.join("scan-root");
    let org_dir = scan_root.join("OnixResearch");
    let jj_repo = org_dir.join("mneme");
    std::fs::create_dir_all(jj_repo.join(".cairn").join("changes").join("jj-cairn"))?;
    run_git(git_bin, &jj_repo, &["init", "-b", "main"])?;
    run_git(git_bin, &jj_repo, &["config", "user.name", "Kiln Test"])?;
    run_git(
        git_bin,
        &jj_repo,
        &["config", "user.email", "test@kiln.local"],
    )?;
    std::fs::write(jj_repo.join("lib.rs"), b"pub fn x() {}\n")?;
    run_git(git_bin, &jj_repo, &["add", "lib.rs"])?;
    run_git(git_bin, &jj_repo, &["commit", "-m", "jj base"])?;
    run_git(
        git_bin,
        &jj_repo,
        &[
            "remote",
            "add",
            "rad",
            "rad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE",
        ],
    )?;
    if let Ok(jj_bin) = find_program("jj") {
        let out = std::process::Command::new(jj_bin)
            .current_dir(&jj_repo)
            .args(["git", "init", "--colocate"])
            .output()?;
        if !out.status.success() {
            std::fs::create_dir_all(jj_repo.join(".jj"))?;
        }
    } else {
        std::fs::create_dir_all(jj_repo.join(".jj"))?;
    }

    let too_deep = org_dir.join("nested").join("too-deep");
    std::fs::create_dir_all(&too_deep)?;
    run_git(git_bin, &too_deep, &["init", "-b", "main"])?;

    let hidden_repo = scan_root.join(".hidden-repo");
    std::fs::create_dir_all(&hidden_repo)?;
    run_git(git_bin, &hidden_repo, &["init", "-b", "main"])?;
    Ok((scan_root, jj_repo))
}

fn build_census_service(
    root: &std::path::Path,
    git_repo: &std::path::Path,
    missing_repo: &std::path::Path,
    scan_root: &std::path::Path,
) -> crate::support::harness::TestResult<kiln_fleet::api::Service> {
    let worktrees = root.join("worktrees");
    std::fs::create_dir_all(&worktrees)?;
    let env_path = option_env!("PATH").unwrap_or("/bin:/usr/bin");
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": "/bin/true",
        "session": "kiln-census-test",
        "environment": { "home": root, "path": env_path },
        "machines": [
            {
                "label": crate::support::harness::COORDINATOR,
                "worktree_root": worktrees,
                "repositories": {
                    "OnixResearch/kiln": git_repo,
                    "OnixResearch/missing": missing_repo
                },
                "agents": [{ "kind": "omp", "slots": 1 }]
            },
            {
                "label": crate::support::harness::PEER,
                "herdr_machine": crate::support::harness::PEER,
                "ssh_target": "brittonr@aspen3",
                "worktree_root": "/home/brittonr/worktrees",
                "repositories": {
                    "OnixResearch/kiln": "/home/brittonr/git/kiln"
                },
                "agents": [{ "kind": "omp", "slots": 1 }]
            }
        ]
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;
    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "repository_scan_roots".into(),
            serde_json::json!([scan_root]),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    Ok(kiln_fleet::api::Service::new(cfg)?)
}

#[test]
// r[verify kiln.fleet.local_copy_census]
// r[verify kiln.fleet.local_copy_census.scenario.offline_host]
fn repositories_census_observes_local_git_and_jj_and_reports_offline_hosts()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    crate::support::harness::write_enrollment(root)?;
    let git_bin = find_program("git")?;
    let (git_repo, expected_git_head) = setup_git_repo(&git_bin, root)?;
    let (scan_root, jj_repo) = setup_scan_root(&git_bin, root)?;
    let missing_repo = root.join("does-not-exist");
    let service = build_census_service(root, &git_repo, &missing_repo, &scan_root)?;
    super::cased::assert_census_response(
        &service,
        &git_repo,
        &jj_repo,
        &missing_repo,
        &expected_git_head,
    )
}
