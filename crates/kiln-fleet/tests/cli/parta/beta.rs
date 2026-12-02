fn spawn_sigkill_hold(
    server: &str,
    child_pid_file: &std::path::Path,
) -> crate::fixture::TestResult<std::process::Child> {
    Ok(std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            "hold-sigkill",
            "--purpose",
            "sigkill expiry test",
            "--lease-minutes",
            "1",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "echo $$ > \"$1\"; sleep 60",
            "_",
            &child_pid_file.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?)
}

#[test]
fn hold_sigkill_leaves_claim_open_until_sweep_queues_release_mirror() -> crate::fixture::TestResult
{
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    let child_pid_file = directory.path().join("sigkill-child.pid");

    let mut hold_proc = spawn_sigkill_hold(&server, &child_pid_file)?;
    let child_raw: i32 =
        crate::fixture::wait_for_nonempty_file(&child_pid_file, crate::fixture::POLL_5S_ATTEMPTS)?
            .trim()
            .parse()?;

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(hold_proc.id())?),
        Some(nix::sys::signal::Signal::SIGKILL),
    )?;
    let _exit = crate::fixture::wait_for_child(&mut hold_proc, crate::fixture::POLL_5S_ATTEMPTS)?;
    if let Err(err) = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child_raw),
        Some(nix::sys::signal::Signal::SIGKILL),
    ) {
        assert_eq!(err, nix::errno::Errno::ESRCH);
    }

    let state_before = service.store.open_coordinator()?.fleet_state()?;
    let claim = state_before
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing claim after sigkill")?
        .clone();
    assert_eq!(claim.state, kiln_fleet_core::ClaimState::Open);
    assert_eq!(claim.expires_ms - claim.granted_ms, 60_000);

    let mut dispatcher = kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.tick(claim.expires_ms)?;

    let mut store = service.store.open_coordinator()?;
    let state_after = store.fleet_state()?;
    let expired_claim = state_after
        .claims
        .claims
        .get(&claim.identity)
        .ok_or("missing expired claim")?;
    assert!(matches!(
        expired_claim.state,
        kiln_fleet_core::ClaimState::Expired { .. }
    ));
    assert_eq!(
        expired_claim.release_mirror,
        kiln_fleet_core::MirrorStatus::Pending
    );

    let pending = store.fleet_pending_mirror(crate::fixture::COORDINATOR)?;
    assert!(!pending.iter().any(|effect| matches!(
        effect,
        kiln_fleet_core::ClaimEffect::PostRelease { identity, .. } if identity == &claim.identity
    )));
    Ok(())
}
