fn drive_transient_outage(
    fake_clock: &crate::support::relay::FakeHoldClock,
    mode: &std::sync::Mutex<crate::support::relay::ProxyMode>,
    recorded: &crate::support::relay::RecordedRequests,
    handle: &std::thread::JoinHandle<i32>,
    t0: u64,
) -> crate::support::harness::TestResult {
    if let Ok(mut guard) = mode.lock() {
        *guard = crate::support::relay::ProxyMode::Return503;
    }
    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    crate::support::relay::wait_for_recorded(recorded, |reqs| {
        reqs.iter().filter(|r| r.path.ends_with("/renew")).count() >= 1
    })?;
    fake_clock.wait_sleep_advance()?;
    assert!(
        !handle.is_finished(),
        "child must keep running before expires_ms"
    );

    if let Ok(mut guard) = mode.lock() {
        *guard = crate::support::relay::ProxyMode::DropConnection;
    }
    fake_clock
        .now_ms
        .store(t0 + 65_000, std::sync::atomic::Ordering::SeqCst);
    fake_clock.wait_sleep_advance()?;
    fake_clock.wait_sleep_advance()?;
    assert!(
        !handle.is_finished(),
        "child must keep running on transport error before expires_ms"
    );

    if let Ok(mut guard) = mode.lock() {
        *guard = crate::support::relay::ProxyMode::Forward;
    }
    fake_clock
        .now_ms
        .store(t0 + 70_000, std::sync::atomic::Ordering::SeqCst);
    crate::support::relay::wait_for_recorded(recorded, |reqs| {
        reqs.iter().filter(|r| r.path.ends_with("/renew")).count() >= 2
    })?;
    fake_clock.wait_sleep_advance()
}

fn run_transient_outage_case() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let stop_file = directory.path().join("stop-recover");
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
        session: "unreachable-recover".to_owned(),
        purpose: "transient partition".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = fake_clock.handle();
    let handle = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client, &spec, &clock_thread, &signals)
    });

    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter().any(|r| r.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;
    drive_transient_outage(&fake_clock, &mode, &proxy.log, &handle, t0)?;

    std::fs::write(&stop_file, b"done")?;
    let exit_code = handle.join().map_err(|_| "hold panicked")?;
    drop(proxy);
    assert_eq!(exit_code, 0);

    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing recovered claim")?;
    assert!(matches!(
        &claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}

fn spawn_prolonged_outage_hold(
    url: &str,
    pid_file: &std::path::Path,
    marker: &std::path::Path,
    clock: &crate::support::relay::FakeHoldClock,
) -> crate::support::harness::TestResult<std::thread::JoinHandle<i32>> {
    let client = kiln_fleet::client::ApiClient::new(url)?;
    let spec = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln docs".to_owned(),
        tool: "codex".to_owned(),
        session: "unreachable-expire".to_owned(),
        purpose: "prolonged partition".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
            "_".to_owned(),
            pid_file.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = clock.handle();
    Ok(std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client, &spec, &clock_thread, &signals)
    }))
}

fn run_prolonged_outage_case() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join("ready-unreach");
    let pid_file = directory.path().join("child-unreach.pid");
    let t0: u64 = 10_000_000_000;
    let fake_clock = crate::support::relay::FakeHoldClock::new(t0);
    let mode = std::sync::Arc::new(std::sync::Mutex::new(
        crate::support::relay::ProxyMode::Forward,
    ));
    let proxy = crate::support::relay::spawn_recording_proxy(
        std::sync::Arc::clone(&fixture.service),
        std::sync::Arc::clone(&fake_clock.now_ms),
        mode,
    )?;
    let handle = spawn_prolonged_outage_hold(&proxy.url, &pid_file, &marker, &fake_clock)?;

    crate::support::relay::wait_for_path(&marker)?;
    let child_pid = crate::support::relay::wait_for_pid_file(&pid_file)?;
    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter().any(|r| r.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    drop(proxy);
    std::thread::sleep(std::time::Duration::from_millis(30));

    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    fake_clock.wait_sleep_advance()?;
    fake_clock.wait_sleep_advance()?;
    assert!(
        !handle.is_finished(),
        "child must keep running before expires_ms"
    );

    fake_clock
        .now_ms
        .store(t0 + 180_000, std::sync::atomic::Ordering::SeqCst);
    let exit_code = handle.join().map_err(|_| "hold panicked")?;
    assert_eq!(exit_code, 1);
    crate::support::relay::assert_pid_dead(child_pid)?;

    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing expired-unreachable claim")?;
    assert_eq!(claim.state, kiln_fleet_core::ClaimState::Open);
    Ok(())
}

#[test]
fn hold_unreachable_coordinator_keeps_running_and_warns_until_lease_expires()
-> crate::support::harness::TestResult {
    run_transient_outage_case()?;
    run_prolonged_outage_case()
}
