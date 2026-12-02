fn assert_signal_claim_released(
    service: &kiln_fleet::api::Service,
    session: &str,
    expected_note: &str,
) -> crate::fixture::TestResult {
    let mut store = service.store.open_coordinator()?;
    let state = store.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == session)
        .ok_or("missing signal claim")?
        .clone();
    assert!(matches!(
        &claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == expected_note
    ));
    assert_eq!(claim.release_mirror, kiln_fleet_core::MirrorStatus::Pending);
    let pending = store.fleet_pending_mirror(crate::fixture::COORDINATOR)?;
    assert!(!pending.iter().any(|effect| matches!(
        effect,
        kiln_fleet_core::ClaimEffect::PostRelease { identity, .. } if identity == &claim.identity
    )));
    Ok(())
}

fn check_child_sigkill_case(
    dir: &std::path::Path,
    service: &kiln_fleet::api::Service,
    server: &str,
) -> crate::fixture::TestResult {
    let marker = dir.join("ready-child-sigkill");
    let pid_file = dir.join("child-sigkill.pid");
    let mut hold_proc = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            "hold-child-sigkill",
            "--purpose",
            "verify child sigkill exit",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "echo $$ > \"$1\"; touch \"$2\"; exec sleep 60",
            "_",
            &pid_file.to_string_lossy(),
            &marker.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    crate::fixture::wait_for_file(&marker, crate::fixture::POLL_5S_ATTEMPTS)?;
    let child_raw: i32 =
        crate::fixture::wait_for_nonempty_file(&pid_file, crate::fixture::POLL_5S_ATTEMPTS)?
            .trim()
            .parse()?;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child_raw),
        Some(nix::sys::signal::Signal::SIGKILL),
    )?;

    let status = crate::fixture::wait_for_child(&mut hold_proc, crate::fixture::POLL_5S_ATTEMPTS)?;
    assert_eq!(status.code(), Some(137));
    assert_signal_claim_released(service, "hold-child-sigkill", "signal 9")
}

#[test]
fn hold_child_killed_by_signal_exits_128_plus_sig_and_releases_claim() -> crate::fixture::TestResult
{
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;

    let sigterm = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "hold-child-sigterm",
        "--purpose",
        "verify child sigterm exit",
        "--server",
        &server,
        "--",
        "/bin/sh",
        "-c",
        "kill -TERM $$",
    ])?;
    assert_eq!(
        sigterm.status.code(),
        Some(143),
        "{}",
        String::from_utf8_lossy(&sigterm.stderr)
    );
    assert_signal_claim_released(&service, "hold-child-sigterm", "signal 15")?;
    check_child_sigkill_case(directory.path(), &service, &server)?;
    Ok(())
}
