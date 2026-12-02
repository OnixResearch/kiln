fn run_scaffold_expect_exit_2(
    python3: &std::path::Path,
    script: &std::path::Path,
    repo: &std::path::Path,
    overwrite: &str,
    label: &str,
) -> super::super::TestResult {
    let out = std::process::Command::new(python3)
        .arg(script)
        .args(["mit", "rust-cargo", overwrite])
        .env("KILN_WORK_DIR", repo)
        .env("PATH", "")
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 on {label}, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

pub fn run_scaffold_link_refusals() -> super::super::TestResult {
    let python3 = super::super::find_exe("python3")?;
    let scaffold_script = super::super::catalog_dir()?.join(
        "packs/kiln-seed-runbooks/workflow-templates/license-ci-scaffold/assets/run-license-ci-scaffold.py",
    );
    let tmp = tempfile::tempdir()?;
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside)?;

    for (idx, overwrite) in ["false", "true"].into_iter().enumerate() {
        let repo = tmp.path().join(format!("repo-license-{idx}"));
        std::fs::create_dir_all(&repo)?;
        let pwned = outside.join(format!("pwned-license-{idx}"));
        std::os::unix::fs::symlink(&pwned, repo.join("LICENSE"))?;
        run_scaffold_expect_exit_2(
            &python3,
            &scaffold_script,
            &repo,
            overwrite,
            &format!("dangling LICENSE symlink (overwrite={overwrite})"),
        )?;
        assert!(!pwned.exists());
        assert!(!repo.join(".github").exists());
    }

    let repo2 = tmp.path().join("repo-workflows-link");
    std::fs::create_dir_all(repo2.join(".github"))?;
    std::os::unix::fs::symlink(&outside, repo2.join(".github/workflows"))?;
    run_scaffold_expect_exit_2(
        &python3,
        &scaffold_script,
        &repo2,
        "false",
        "workflows symlink",
    )?;
    assert!(!outside.join("ci.yml").exists());
    assert!(!repo2.join("LICENSE").exists());

    let repo3 = tmp.path().join("repo-dot-github-link");
    std::fs::create_dir_all(&repo3)?;
    std::os::unix::fs::symlink(&outside, repo3.join(".github"))?;
    run_scaffold_expect_exit_2(
        &python3,
        &scaffold_script,
        &repo3,
        "false",
        ".github symlink",
    )?;
    assert!(!outside.join("workflows/ci.yml").exists());
    assert!(!repo3.join("LICENSE").exists());

    let repo4 = tmp.path().join("repo-ci-yml-link");
    std::fs::create_dir_all(repo4.join(".github/workflows"))?;
    let pwned_ci = outside.join("pwned-ci.yml");
    std::os::unix::fs::symlink(&pwned_ci, repo4.join(".github/workflows/ci.yml"))?;
    run_scaffold_expect_exit_2(&python3, &scaffold_script, &repo4, "true", "ci.yml symlink")?;
    assert!(!pwned_ci.exists());
    assert!(!repo4.join("LICENSE").exists());
    Ok(())
}
