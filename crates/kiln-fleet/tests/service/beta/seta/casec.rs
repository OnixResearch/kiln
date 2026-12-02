struct SleepHoldCfg<'a> {
    url: &'a str,
    scope: &'a str,
    session: &'a str,
    purpose: &'a str,
    pid_file: &'a std::path::Path,
    marker: &'a std::path::Path,
}

fn spawn_sleeping_hold(
    cfg: &SleepHoldCfg<'_>,
    clock: &crate::support::relay::FakeHoldClock,
) -> crate::support::harness::TestResult<std::thread::JoinHandle<i32>> {
    let client = kiln_fleet::client::ApiClient::new(cfg.url)?;
    let spec = kiln_fleet::hold::HoldSpec {
        scope: cfg.scope.to_owned(),
        tool: "codex".to_owned(),
        session: cfg.session.to_owned(),
        purpose: cfg.purpose.to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
            "_".to_owned(),
            cfg.pid_file.to_string_lossy().into_owned(),
            cfg.marker.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = clock.handle();
    Ok(std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client, &spec, &clock_thread, &signals)
    }))
}

fn assert_stale_fence_outcome(
    fixture: &crate::support::harness::Fixture,
    recorded: &crate::support::relay::RecordedRequests,
    claim_id: &kiln_types::ContentId,
) -> crate::support::harness::TestResult {
    let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        reqs.iter().filter(|r| r.path.ends_with("/renew")).count(),
        1
    );
    assert_eq!(
        reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
        0
    );
    let final_state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let final_claim = final_state
        .claims
        .claims
        .get(claim_id)
        .ok_or("missing claim")?;
    assert!(matches!(
        &final_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "operator revoked"
    ));
    Ok(())
}

fn run_stale_fence_case() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join("ready-a");
    let pid_file = directory.path().join("child-a.pid");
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

    let cfg = SleepHoldCfg {
        url: &proxy.url,
        scope: "OnixResearch/kiln crates/kiln-fleet",
        session: "stale-fence",
        purpose: "stale fence stop",
        pid_file: &pid_file,
        marker: &marker,
    };
    let handle = spawn_sleeping_hold(&cfg, &fake_clock)?;

    crate::support::relay::wait_for_path(&marker)?;
    let child_pid = crate::support::relay::wait_for_pid_file(&pid_file)?;
    fake_clock.wait_sleep_advance()?;
    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing claim")?
        .clone();

    let external_release = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{}/release", claim.identity.as_str()),
            Some(serde_json::json!({ "fence": claim.fence, "note": "operator revoked" })),
        ),
        t0 + 1_000,
    );
    assert_eq!(external_release.status, 200);

    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    let exit_code = handle.join().map_err(|_| "hold panicked")?;
    let recorded = std::sync::Arc::clone(&proxy.log);
    drop(proxy);
    assert_eq!(exit_code, 1);
    crate::support::relay::assert_pid_dead(child_pid)?;
    assert_stale_fence_outcome(&fixture, &recorded, &claim.identity)
}

fn run_expired_renew_case() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join("ready-b");
    let pid_file = directory.path().join("child-b.pid");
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

    let cfg = SleepHoldCfg {
        url: &proxy.url,
        scope: "OnixResearch/kiln docs",
        session: "expired-renew",
        purpose: "expired renew stop",
        pid_file: &pid_file,
        marker: &marker,
    };
    let handle = spawn_sleeping_hold(&cfg, &fake_clock)?;

    crate::support::relay::wait_for_path(&marker)?;
    let child_pid = crate::support::relay::wait_for_pid_file(&pid_file)?;
    fake_clock.wait_sleep_advance()?;
    fake_clock
        .now_ms
        .store(t0 + 180_001, std::sync::atomic::Ordering::SeqCst);
    let exit_code = handle.join().map_err(|_| "hold panicked")?;
    let recorded = std::sync::Arc::clone(&proxy.log);
    drop(proxy);
    assert_eq!(exit_code, 1);
    crate::support::relay::assert_pid_dead(child_pid)?;

    let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
        0
    );
    Ok(())
}

#[test]
fn hold_stale_fence_or_expired_renew_kills_child_and_exits_one_without_release()
-> crate::support::harness::TestResult {
    run_stale_fence_case()?;
    run_expired_renew_case()
}
