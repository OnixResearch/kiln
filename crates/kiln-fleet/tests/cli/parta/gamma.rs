fn spawn_holding_cli(
    server: &str,
    ready: &std::path::Path,
    stop_file: &std::path::Path,
) -> crate::fixture::TestResult<std::process::Child> {
    Ok(std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args([
            "hold",
            "--scope",
            "OnixResearch/kiln crates/kiln-fleet",
            "--tool",
            "codex",
            "--session",
            "same-cli-session",
            "--purpose",
            "first cli hold",
            "--server",
            server,
            "--",
            "/bin/sh",
            "-c",
            "touch \"$1\"; i=0; while [ ! -f \"$2\" ] && [ \"$i\" -lt 500 ]; do sleep 0.02; i=$((i + 1)); done",
            "_",
            &ready.to_string_lossy(),
            &stop_file.to_string_lossy(),
        ])
        .env_remove("KILN_FLEET_SERVER")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?)
}

#[test]
fn hold_refuses_existing_same_holder_claim_on_cli() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    let ready = directory.path().join("ready");
    let stop_file = directory.path().join("stop");
    let sentinel = directory.path().join("duplicate-cli-should-not-exist");

    let mut first = spawn_holding_cli(&server, &ready, &stop_file)?;
    crate::fixture::wait_for_file(&ready, crate::fixture::POLL_5S_ATTEMPTS)?;

    let second = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "same-cli-session",
        "--purpose",
        "duplicate cli hold",
        "--server",
        &server,
        "--",
        "/bin/sh",
        "-c",
        "touch \"$1\"",
        "_",
        &sentinel.to_string_lossy(),
    ])?;

    let state_during = service.store.open_coordinator()?.fleet_state()?;
    std::fs::write(&stop_file, b"done")?;
    let first_status =
        crate::fixture::wait_for_child(&mut first, crate::fixture::POLL_5S_ATTEMPTS)?;

    assert_eq!(second.status.code(), Some(1));
    assert!(second.stdout.is_empty());
    assert!(
        !sentinel.exists(),
        "command must not start on existing same-holder claim"
    );
    let err = crate::fixture::json(&second.stderr)?;
    assert_eq!(err.get("status"), Some(&serde_json::Value::from(200)));
    assert_eq!(
        err.pointer("/response/outcome"),
        Some(&serde_json::Value::from("existing"))
    );

    assert_eq!(state_during.claims.claims.len(), 1);
    let during_claim = state_during
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing claim during duplicate refusal")?;
    assert_eq!(during_claim.state, kiln_fleet_core::ClaimState::Open);

    assert_eq!(first_status.code(), Some(0));
    let state_after = service.store.open_coordinator()?.fleet_state()?;
    let final_claim = state_after
        .claims
        .claims
        .get(&during_claim.identity)
        .ok_or("missing claim after first exit")?;
    assert!(matches!(
        &final_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}
