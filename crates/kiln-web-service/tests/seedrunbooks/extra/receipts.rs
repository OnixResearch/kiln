struct SymlinkEnv<'a> {
    python3: &'a std::path::Path,
    wt_dir: &'a std::path::Path,
    tmp_path: &'a std::path::Path,
    outside: &'a std::path::Path,
}

struct ScriptCase<'a> {
    name: &'a str,
    rel_script: &'a str,
    default_receipt: &'a str,
    args: &'a [&'a str],
}

fn seed_minimal_repo(repo: &std::path::Path) -> super::super::TestResult {
    std::fs::create_dir_all(repo)?;
    std::fs::write(repo.join("flake.nix"), b"{ outputs = { ... }: {}; }\n")?;
    std::fs::write(
        repo.join("Cargo.toml"),
        b"[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    Ok(())
}

fn verify_case_symlinks(env: &SymlinkEnv<'_>, case: &ScriptCase<'_>) -> super::super::TestResult {
    let script = env.wt_dir.join(case.name).join(case.rel_script);

    let repo_a = env.tmp_path.join(format!("{}-default", case.name));
    seed_minimal_repo(&repo_a)?;
    let escaped_a = env.outside.join(format!("{}-default.json", case.name));
    std::os::unix::fs::symlink(&escaped_a, repo_a.join(case.default_receipt))?;
    let out_a = super::super::hermetic_asset_script_command(
        env.python3.as_os_str(),
        &script,
        &repo_a,
        &env.tmp_path
            .join(format!("cargo-target/{}-default", case.name)),
    )
    .args(case.args)
    .env("PATH", "")
    .output()?;
    assert_eq!(
        out_a.status.code(),
        Some(2),
        "{} default symlink receipt did not exit 2, stderr: {}",
        case.name,
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(!escaped_a.exists());

    let repo_b = env.tmp_path.join(format!("{}-explicit", case.name));
    seed_minimal_repo(&repo_b)?;
    let escaped_b = env.outside.join(format!("{}-explicit.json", case.name));
    let explicit_link = env
        .tmp_path
        .join(format!("{}-explicit-link.json", case.name));
    std::os::unix::fs::symlink(&escaped_b, &explicit_link)?;
    let out_b = super::super::hermetic_asset_script_command(
        env.python3.as_os_str(),
        &script,
        &repo_b,
        &env.tmp_path
            .join(format!("cargo-target/{}-explicit", case.name)),
    )
    .args(case.args)
    .env("KILN_RECEIPT_PATH", &explicit_link)
    .env("PATH", "")
    .output()?;
    assert_eq!(
        out_b.status.code(),
        Some(2),
        "{} explicit symlink receipt did not exit 2, stderr: {}",
        case.name,
        String::from_utf8_lossy(&out_b.stderr)
    );
    assert!(!escaped_b.exists());
    Ok(())
}

pub fn run_output_symlink_refusals() -> super::super::TestResult {
    let python3 = super::super::find_exe("python3")?;
    let wt_dir = super::super::catalog_dir()?.join("packs/kiln-seed-runbooks/workflow-templates");
    let tmp = tempfile::tempdir()?;
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside)?;
    let env = SymlinkEnv {
        python3: &python3,
        wt_dir: &wt_dir,
        tmp_path: tmp.path(),
        outside: &outside,
    };

    let cases = [
        ScriptCase {
            name: "flake-update",
            rel_script: "assets/run-flake-update.py",
            default_receipt: "flake-update-receipt.json",
            args: &[".", "all", "true"],
        },
        ScriptCase {
            name: "security-audit",
            rel_script: "assets/run-security-audit.py",
            default_receipt: "security-audit-receipt.json",
            args: &[".", "all", "false"],
        },
        ScriptCase {
            name: "license-ci-scaffold",
            rel_script: "assets/run-license-ci-scaffold.py",
            default_receipt: "license-ci-scaffold-receipt.json",
            args: &["mit", "rust-cargo", "false"],
        },
        ScriptCase {
            name: "release-cut",
            rel_script: "assets/run-release-cut.py",
            default_receipt: "release-cut-receipt.json",
            args: &["Cargo.toml", "rc", "patch", "false"],
        },
    ];

    for case in &cases {
        verify_case_symlinks(&env, case)?;
    }
    Ok(())
}
