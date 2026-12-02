struct SignalCase<'a> {
    index: usize,
    signal: nix::sys::signal::Signal,
    expected_code: i32,
    expected_note: &'a str,
}

fn check_hold_signal_case(
    dir: &std::path::Path,
    service: &kiln_fleet::api::Service,
    server: &str,
    case: SignalCase<'_>,
) -> crate::fixture::TestResult {
    let marker = dir.join(format!("ready-{}", case.index));
    let grandchild_pid_file = dir.join(format!("grandchild-{}.pid", case.index));
    let session = format!("hold-sig-{}", case.index);
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            &session,
            "--purpose",
            "signal test",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "sleep 60 & echo $! > \"$1\"; touch \"$2\"; wait",
            "_",
            &grandchild_pid_file.to_string_lossy(),
            &marker.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    crate::fixture::wait_for_file(&marker, crate::fixture::POLL_5S_ATTEMPTS)?;
    let grandchild_raw: i32 = crate::fixture::wait_for_nonempty_file(
        &grandchild_pid_file,
        crate::fixture::POLL_5S_ATTEMPTS,
    )?
    .trim()
    .parse()?;

    let hold_pid = nix::unistd::Pid::from_raw(i32::try_from(child.id())?);
    nix::sys::signal::kill(hold_pid, Some(case.signal))?;

    let status = crate::fixture::wait_for_child(&mut child, crate::fixture::POLL_5S_ATTEMPTS)?;
    assert_eq!(status.code(), Some(case.expected_code), "{session}");

    let state = service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == session)
        .ok_or("missing signal claim")?;
    assert!(matches!(
        &claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == case.expected_note
    ));
    assert!(
        state
            .claims
            .live(kiln_fleet::log::now_ms())
            .next()
            .is_none()
    );

    let grandchild_pid = nix::unistd::Pid::from_raw(grandchild_raw);
    assert!(
        crate::fixture::wait_for_pid_exit(grandchild_pid, crate::fixture::POLL_2S_ATTEMPTS),
        "grandchild {grandchild_raw} survived {}",
        case.expected_note
    );
    Ok(())
}

fn check_trapped_sigterm(
    dir: &std::path::Path,
    service: &kiln_fleet::api::Service,
    server: &str,
) -> crate::fixture::TestResult {
    let trap_marker = dir.join("ready-trap");
    let mut trapped = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            "hold-trap-term",
            "--purpose",
            "trapped term test",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "trap '' TERM; touch \"$1\"; while true; do sleep 1; done",
            "_",
            &trap_marker.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    crate::fixture::wait_for_file(&trap_marker, crate::fixture::POLL_5S_ATTEMPTS)?;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(trapped.id())?),
        Some(nix::sys::signal::Signal::SIGTERM),
    )?;
    let trapped_status =
        crate::fixture::wait_for_child(&mut trapped, crate::fixture::POLL_6S_ATTEMPTS)?;
    assert_eq!(trapped_status.code(), Some(143));
    let state = service.store.open_coordinator()?.fleet_state()?;
    let trapped_claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == "hold-trap-term")
        .ok_or("missing trapped claim")?;
    assert!(matches!(
        &trapped_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "signal SIGTERM"
    ));
    Ok(())
}

#[test]
fn hold_sigint_and_sigterm_release_claim_kill_group_and_exit_130_143() -> crate::fixture::TestResult
{
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;

    for (index, (signal, expected_code, expected_note)) in [
        (nix::sys::signal::Signal::SIGINT, 130, "signal SIGINT"),
        (nix::sys::signal::Signal::SIGTERM, 143, "signal SIGTERM"),
    ]
    .into_iter()
    .enumerate()
    {
        check_hold_signal_case(
            directory.path(),
            &service,
            &server,
            SignalCase {
                index,
                signal,
                expected_code,
                expected_note,
            },
        )?;
    }
    check_trapped_sigterm(directory.path(), &service, &server)?;
    Ok(())
}
