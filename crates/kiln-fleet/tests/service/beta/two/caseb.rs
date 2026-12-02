fn assert_duplicate_hold_refused(
    fixture: &crate::support::harness::Fixture,
    proxy: &crate::support::relay::RecordingProxy,
    fake_clock: &crate::support::relay::FakeHoldClock,
    sentinel: &std::path::Path,
    claim_id: &kiln_types::ContentId,
) -> crate::support::harness::TestResult {
    let client_two = kiln_fleet::client::ApiClient::new(&proxy.url)?;
    let spec_two = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "same-session".to_owned(),
        purpose: "duplicate holder".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "touch \"$1\"".to_owned(),
            "_".to_owned(),
            sentinel.to_string_lossy().into_owned(),
        ],
    };
    let signals_two = kiln_fleet::hold::HoldSignals::new();
    let exit_two = kiln_fleet::hold::run_with(&client_two, &spec_two, fake_clock, &signals_two);
    assert_eq!(exit_two, 1);
    assert!(
        !sentinel.exists(),
        "second hold with same (scope, tool, session) must not spawn child"
    );

    let reqs_after_two = proxy.log.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.method == "POST" && req.path == "/v1/claims")
            .count(),
        2
    );
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.path.ends_with("/release"))
            .count(),
        0
    );
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count(),
        0
    );

    let state_during = fixture.service.store.open_coordinator()?.fleet_state()?;
    assert_eq!(state_during.claims.claims.len(), 1);
    assert_eq!(
        state_during
            .claims
            .claims
            .get(claim_id)
            .ok_or("missing primary claim after refusal")?
            .state,
        kiln_fleet_core::ClaimState::Open
    );
    Ok(())
}

fn spawn_primary_hold(
    url: &str,
    ready: &std::path::Path,
    stop_file: &std::path::Path,
    clock: &crate::support::relay::FakeHoldClock,
) -> crate::support::harness::TestResult<std::thread::JoinHandle<i32>> {
    let client_one = kiln_fleet::client::ApiClient::new(url)?;
    let spec_one = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "same-session".to_owned(),
        purpose: "primary holder".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "touch \"$1\"; while [ ! -f \"$2\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            ready.to_string_lossy().into_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_one = clock.handle();
    Ok(std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client_one, &spec_one, &clock_one, &signals)
    }))
}

#[test]
fn hold_refuses_existing_same_holder_claim_without_collision_or_release()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let ready = directory.path().join("ready");
    let stop_file = directory.path().join("stop");
    let sentinel = directory.path().join("duplicate-should-not-exist");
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

    let handle_one = spawn_primary_hold(&proxy.url, &ready, &stop_file, &fake_clock)?;
    crate::support::relay::wait_for_path(&ready)?;
    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let initial_state = fixture.service.store.open_coordinator()?.fleet_state()?;
    assert_eq!(initial_state.claims.claims.len(), 1);
    let claim_id = initial_state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing primary claim")?
        .identity
        .clone();

    assert_duplicate_hold_refused(&fixture, &proxy, &fake_clock, &sentinel, &claim_id)?;

    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count()
            >= 1
    })?;
    fake_clock.wait_sleep_advance()?;

    std::fs::write(&stop_file, b"done")?;
    let exit_one = handle_one.join().map_err(|_| "hold one panicked")?;
    drop(proxy);
    assert_eq!(exit_one, 0);

    let final_state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let final_claim = final_state
        .claims
        .claims
        .get(&claim_id)
        .ok_or("missing primary claim at end")?;
    assert!(matches!(
        &final_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}
