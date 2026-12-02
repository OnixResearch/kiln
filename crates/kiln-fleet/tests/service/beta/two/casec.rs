fn run_slow_renew_case(
    label: &str,
    renew_mode: crate::support::relay::ProxyMode,
) -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join(format!("ready-{label}"));
    let pid_file = directory.path().join(format!("child-{label}.pid"));
    let t0: u64 = 10_000_000_000;
    let fake_clock = crate::support::relay::FakeHoldClock::new(t0);
    let mode = std::sync::Arc::new(std::sync::Mutex::new(
        crate::support::relay::ProxyMode::Forward,
    ));
    let proxy = crate::support::relay::spawn_recording_proxy(
        std::sync::Arc::clone(&fixture.service),
        std::sync::Arc::clone(&fake_clock.now_ms),
        std::sync::Arc::clone(&mode),
    )?;
    let client = kiln_fleet::client::ApiClient::new(&proxy.url)?;
    let spec = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: format!("slow-renew-{label}"),
        purpose: "verify post-request clock re-sampling".to_owned(),
        lease_minutes: 1,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
            "_".to_owned(),
            pid_file.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = fake_clock.handle();
    let handle = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client, &spec, &clock_thread, &signals)
    });

    crate::support::relay::wait_for_path(&marker)?;
    let child_pid = crate::support::relay::wait_for_pid_file(&pid_file)?;
    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter()
            .any(|r| r.method == "POST" && r.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    if let Ok(mut guard) = mode.lock() {
        *guard = renew_mode;
    }
    fake_clock
        .now_ms
        .store(t0 + 58_000, std::sync::atomic::Ordering::SeqCst);

    let exit_code = handle.join().map_err(|_| "hold panicked")?;
    let recorded = std::sync::Arc::clone(&proxy.log);
    drop(proxy);
    assert_eq!(exit_code, 1, "{label}");
    crate::support::relay::assert_pid_dead(child_pid)?;

    assert_slow_renew_outcome(&fixture, &recorded, label)
}

fn assert_slow_renew_outcome(
    fixture: &crate::support::harness::Fixture,
    recorded: &crate::support::relay::RecordedRequests,
    label: &str,
) -> crate::support::harness::TestResult {
    let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        reqs.iter().filter(|r| r.path.ends_with("/renew")).count(),
        1,
        "{label}: must not issue a second renew after post-request clock passes lease_deadline_ms"
    );
    assert_eq!(
        reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
        0,
        "{label}: must not release after expired unreachable renew"
    );
    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state.claims.claims.values().next().ok_or("missing claim")?;
    assert_eq!(claim.state, kiln_fleet_core::ClaimState::Open);
    Ok(())
}

#[test]
fn hold_slow_renew_crossing_deadline_stops_child_without_second_renew()
-> crate::support::harness::TestResult {
    for (label, renew_mode) in [
        (
            "delayed-503",
            crate::support::relay::ProxyMode::AdvanceClockOnRenew503(10_000_065_000),
        ),
        (
            "delayed-drop",
            crate::support::relay::ProxyMode::AdvanceClockOnRenewDrop(10_000_065_000),
        ),
    ] {
        run_slow_renew_case(label, renew_mode)?;
    }
    Ok(())
}
