//! Shell execution probe tests for generated coding-agent Slurm wrapper commands.

use std::os::unix::fs::PermissionsExt;

fn setup_quoted_git_checkout(checkout: &std::path::Path) -> Result<bool, String> {
    let git_init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(checkout)
        .status();
    let is_git_ready = git_init.is_ok_and(|s| s.success());
    if !is_git_ready {
        return Ok(false);
    }
    let is_add_ok = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "add",
            ".",
        ])
        .current_dir(checkout)
        .status()
        .is_ok_and(|s| s.success());
    let is_commit_ok = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ])
        .current_dir(checkout)
        .status()
        .is_ok_and(|s| s.success());
    Ok(is_add_ok && is_commit_ok)
}

fn install_stub_agents(bin_dir: &std::path::Path) -> Result<(), String> {
    for kind in super::super::ALLOWED_CAIRN_AGENT_KINDS {
        let stub = bin_dir.join(kind);
        std::fs::write(
            &stub,
            "#!/bin/sh\nprintf 'CWD=%s\\n' \"$PWD\"\nfor a in \"$@\"; do printf 'ARG=%s\\n' \"$a\"; done\n",
        )
        .map_err(|err| err.to_string())?;
        let mut perms = std::fs::metadata(&stub)
            .map_err(|err| err.to_string())?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).map_err(|err| err.to_string())?;
    }
    Ok(())
}

struct AgentRunEnv<'a> {
    fake_home: &'a std::path::Path,
    wt_root: &'a std::path::Path,
    checkout: &'a std::path::Path,
    is_git_ready: bool,
}

fn run_agent_case(env: &AgentRunEnv<'_>, kind: &str, expected_flag: &str) -> Result<(), String> {
    let argv = super::super::build_cairn_agent_command(
        kind,
        "OnixResearch/Kiln",
        "test-change",
        env.checkout,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(
        argv.iter()
            .all(|a| a.len() <= crate::slurm::MAX_SLURM_ARG_BYTES),
        "command arg exceeds MAX_SLURM_ARG_BYTES"
    );
    let (prog, rest) = argv.split_first().ok_or_else(|| "empty argv".to_owned())?;
    let out = std::process::Command::new(prog)
        .args(rest)
        .env_clear()
        .env("HOME", env.fake_home)
        .env("ONIX_WORKTREE_ROOT", env.wt_root)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .map_err(|err| format!("sh exec failed: {err}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "agent={kind} failed: status={:?} stderr={stderr}",
        out.status
    );
    assert!(
        stdout.contains(&format!("ARG={expected_flag}")),
        "agent={kind} missing {expected_flag} in stdout={stdout}"
    );
    assert!(
        stdout.contains(".cairn/changes/test-change/proposal.md"),
        "agent={kind} missing prompt in stdout={stdout}"
    );
    if env.is_git_ready {
        let expected_wt = env
            .wt_root
            .join("onixresearch")
            .join("kiln")
            .join("test-change-slurm");
        assert!(
            stdout.contains(&format!("CWD={}", expected_wt.display())),
            "agent={kind} did not enter created worktree {}; stdout={stdout}",
            expected_wt.display()
        );
    }
    Ok(())
}

#[test]
fn generated_cairn_agent_shell_script_executes_with_worktree_path_and_flags() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let fake_home = dir.path().join("home");
    let bin_dir = fake_home.join(".local").join("bin");
    let wt_root = dir.path().join("worktrees");
    let checkout = dir.path().join("my 'quoted' repo");
    std::fs::create_dir_all(&bin_dir).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;
    super::write_cairn_change(
        &checkout,
        "test-change",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        false,
    )?;

    let is_git_ready = setup_quoted_git_checkout(&checkout)?;
    install_stub_agents(&bin_dir)?;

    let run_env = AgentRunEnv {
        fake_home: &fake_home,
        wt_root: &wt_root,
        checkout: &checkout,
        is_git_ready,
    };
    for (kind, expected_flag) in [
        ("agy-swarm", "--dangerously-skip-permissions"),
        ("agy", "--dangerously-skip-permissions"),
        ("omp", "--approval-mode=yolo"),
        ("claude", "--dangerously-skip-permissions"),
        ("codex", "workspace-write"),
    ] {
        run_agent_case(&run_env, kind, expected_flag)?;
    }

    let missing = dir.path().join("does-not-exist");
    let argv = super::super::build_cairn_agent_command(
        "omp",
        "nonexistent-offline-org/does-not-exist",
        "test-change",
        &missing,
    )
    .map_err(|err| format!("{err:?}"))?;
    let (prog, rest) = argv.split_first().ok_or_else(|| "empty argv".to_owned())?;
    let out = std::process::Command::new(prog)
        .args(rest)
        .env_clear()
        .env("HOME", &fake_home)
        .env("ONIX_WORKTREE_ROOT", dir.path().join("wt-missing"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .map_err(|err| err.to_string())?;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("checkout directory not found"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}
