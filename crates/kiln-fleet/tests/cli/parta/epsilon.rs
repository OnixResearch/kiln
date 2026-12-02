fn check_control_plane_reads_and_pause(server: &str) -> crate::fixture::TestResult {
    for cmd in [
        "drift",
        "budgets",
        "finalizers",
        "snapshot",
        "events",
        "reconcile-plan",
    ] {
        let out = crate::fixture::kiln_fleet(&[cmd, "--server", server])?;
        assert_eq!(
            out.status.code(),
            Some(0),
            "{cmd} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let paused = crate::fixture::kiln_fleet(&[
        "pause",
        "--machine",
        "aspen3",
        "--reason",
        "cli maintenance",
        "--server",
        server,
    ])?;
    assert_eq!(
        paused.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&paused.stderr)
    );
    let resumed =
        crate::fixture::kiln_fleet(&["resume", "--machine", "aspen3", "--server", server])?;
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );

    let events = crate::fixture::kiln_fleet(&[
        "events",
        "--since",
        "0",
        "--wait-ms",
        "0",
        "--server",
        server,
    ])?;
    assert_eq!(events.status.code(), Some(0));
    let events_json = crate::fixture::json(&events.stdout)?;
    assert!(
        events_json
            .get("head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= 2
    );

    let bad_machine = crate::fixture::kiln_fleet(&[
        "pause",
        "--machine",
        "../etc",
        "--reason",
        "bad",
        "--server",
        server,
    ])?;
    assert_eq!(bad_machine.status.code(), Some(2));
    Ok(())
}

fn acquire_claim_for_renewal(server: &str) -> crate::fixture::TestResult<(u64, u64)> {
    let acquired = crate::fixture::kiln_fleet(&[
        "claim",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "cli-renew-sess",
        "--purpose",
        "cli batch renew test",
        "--lease-minutes",
        "15",
        "--server",
        server,
    ])?;
    assert_eq!(
        acquired.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&acquired.stderr)
    );
    let acq_json = crate::fixture::json(&acquired.stdout)?;
    assert_eq!(
        acq_json
            .get("next_renew_after_ms")
            .and_then(serde_json::Value::as_u64),
        Some(300_000)
    );
    let orig_fence = acq_json
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing claim fence")?;
    let orig_expires = acq_json
        .pointer("/claim/expires_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing claim expires_ms")?;
    Ok((orig_fence, orig_expires))
}

fn check_batch_session_renewal(server: &str) -> crate::fixture::TestResult {
    let (orig_fence, orig_expires) = acquire_claim_for_renewal(server)?;
    let batch = crate::fixture::kiln_fleet(&[
        "renew-session",
        "--session",
        "cli-renew-sess",
        "--tool",
        "codex",
        "--lease-minutes",
        "30",
        "--server",
        server,
    ])?;
    assert_eq!(
        batch.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&batch.stderr)
    );
    let batch_json = crate::fixture::json(&batch.stdout)?;
    let renewed = batch_json
        .get("renewed")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing renewed array")?;
    assert_eq!(renewed.len(), 1);
    assert_eq!(
        renewed
            .first()
            .and_then(|entry| entry.get("previous_fence"))
            .and_then(serde_json::Value::as_u64),
        Some(orig_fence)
    );
    assert!(
        renewed
            .first()
            .and_then(|entry| entry.get("fence"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= orig_fence
    );
    assert!(
        renewed
            .first()
            .and_then(|entry| entry.get("expires_ms"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            > orig_expires
    );
    assert_eq!(
        renewed
            .first()
            .and_then(|entry| entry.get("next_renew_after_ms"))
            .and_then(serde_json::Value::as_u64),
        Some(600_000)
    );
    Ok(())
}

#[test]
fn control_plane_cli_subcommands_round_trip() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (_service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    check_control_plane_reads_and_pause(&server)?;
    check_batch_session_renewal(&server)?;
    Ok(())
}
