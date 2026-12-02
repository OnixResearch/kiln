fn spawn_term_ignoring_grandchild_hold(
    server: &str,
    pid_file: &std::path::Path,
    marker: &std::path::Path,
) -> crate::fixture::TestResult<std::process::Child> {
    Ok(std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            "hold-grandchild-ignore-term",
            "--purpose",
            "verify SIGTERM-ignoring grandchild cleanup",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "sh -c 'trap \"\" TERM; touch \"$1\"; exec sleep 60' _ \"$2\" & echo $! > \"$1\"; wait",
            "_",
            &pid_file.to_string_lossy(),
            &marker.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?)
}

#[test]
fn hold_sigterm_kills_term_ignoring_grandchild_when_direct_child_exits()
-> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    let marker = directory.path().join("ready-grandchild");
    let pid_file = directory.path().join("grandchild-ignore-term.pid");

    let mut hold_proc = spawn_term_ignoring_grandchild_hold(&server, &pid_file, &marker)?;
    crate::fixture::wait_for_file(&marker, crate::fixture::POLL_5S_ATTEMPTS)?;
    let grandchild_raw: i32 =
        crate::fixture::wait_for_nonempty_file(&pid_file, crate::fixture::POLL_5S_ATTEMPTS)?
            .trim()
            .parse()?;

    let started_ms = kiln_fleet::log::now_ms();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(hold_proc.id())?),
        Some(nix::sys::signal::Signal::SIGTERM),
    )?;
    let status =
        crate::fixture::wait_for_child(&mut hold_proc, crate::fixture::POLL_1500MS_ATTEMPTS)?;
    assert_eq!(status.code(), Some(143));
    assert!(
        kiln_fleet::log::now_ms().saturating_sub(started_ms) < 1_500,
        "expected immediate grandchild SIGKILL without waiting full STOP_GRACE_MS"
    );

    let grandchild_pid = nix::unistd::Pid::from_raw(grandchild_raw);
    assert!(
        crate::fixture::wait_for_pid_exit(grandchild_pid, crate::fixture::POLL_2S_ATTEMPTS),
        "SIGTERM-ignoring grandchild {grandchild_raw} survived direct child exit"
    );

    let state = service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == "hold-grandchild-ignore-term")
        .ok_or("missing grandchild-ignore-term claim")?;
    assert!(matches!(
        &claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "signal SIGTERM"
    ));
    Ok(())
}
