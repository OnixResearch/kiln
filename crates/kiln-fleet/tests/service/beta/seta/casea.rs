fn wait_until_renew_count(
    log: &crate::support::relay::RecordedRequests,
    minimum: usize,
) -> crate::support::harness::TestResult {
    crate::support::relay::wait_for_recorded(log, |reqs| {
        reqs.iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count()
            >= minimum
    })
}

fn assert_part_a_http_records(
    recorded: &crate::support::relay::RecordedRequests,
    initial_fence: u64,
    t0: u64,
) -> crate::support::harness::TestResult {
    let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    let renews: Vec<_> = reqs
        .iter()
        .filter(|req| req.path.ends_with("/renew"))
        .collect();
    assert!(renews.len() >= 2);
    let renew1 = renews.first().ok_or("missing renew 1")?;
    assert!(renew1.at_ms <= t0 + 60_000);
    assert_eq!(
        renew1
            .body
            .as_ref()
            .and_then(|body| body.get("lease_minutes")),
        Some(&serde_json::json!(3))
    );
    assert_eq!(
        renew1.body.as_ref().and_then(|body| body.get("fence")),
        Some(&serde_json::json!(initial_fence))
    );
    let releases: Vec<_> = reqs
        .iter()
        .filter(|req| req.path.ends_with("/release"))
        .collect();
    assert_eq!(releases.len(), 1);
    assert_eq!(
        releases
            .first()
            .and_then(|req| req.body.as_ref())
            .and_then(|body| body.get("note")),
        Some(&serde_json::json!("exit 0"))
    );
    Ok(())
}

fn assert_part_a_final_state(
    fixture: &crate::support::harness::Fixture,
    claim_id: &kiln_types::ContentId,
) -> crate::support::harness::TestResult {
    let mut store = fixture.service.store.open_coordinator()?;
    let final_state = store.fleet_state()?;
    let final_claim = final_state
        .claims
        .claims
        .get(claim_id)
        .ok_or("missing final claim")?;
    assert!(matches!(
        &final_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    assert_eq!(
        final_claim.release_mirror,
        kiln_fleet_core::MirrorStatus::Pending
    );
    let pending = store.fleet_pending_mirror(crate::support::harness::COORDINATOR)?;
    assert_eq!(
        pending
            .iter()
            .filter(|effect| matches!(
                effect,
                kiln_fleet_core::ClaimEffect::PostRelease { identity, .. } if identity == claim_id
            ))
            .count(),
        0,
        "release waits for the claim receipt"
    );
    Ok(())
}

fn spawn_part_a_hold(
    url: &str,
    stop_file: &std::path::Path,
    clock: &crate::support::relay::FakeHoldClock,
) -> crate::support::harness::TestResult<std::thread::JoinHandle<i32>> {
    let client = kiln_fleet::client::ApiClient::new(url)?;
    let spec = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "fake-clock-renew".to_owned(),
        purpose: "verify 1/3 lease renewal".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = clock.handle();
    Ok(std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client, &spec, &clock_thread, &signals)
    }))
}

fn run_part_a(directory: &std::path::Path, t0: u64) -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let stop_file = directory.join("stop-part-a");
    let fake_clock = crate::support::relay::FakeHoldClock::new(t0);
    let mode = std::sync::Arc::new(std::sync::Mutex::new(
        crate::support::relay::ProxyMode::Forward,
    ));
    let proxy = crate::support::relay::spawn_recording_proxy(
        std::sync::Arc::clone(&fixture.service),
        std::sync::Arc::clone(&fake_clock.now_ms),
        mode,
    )?;
    let hold_handle = spawn_part_a_hold(&proxy.url, &stop_file, &fake_clock)?;

    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing claim")?
        .clone();
    assert_eq!(claim.attempt, None);
    assert_eq!(claim.expires_ms, t0 + 180_000);
    let initial_fence = claim.fence;

    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_until_renew_count(&proxy.log, 1)?;
    fake_clock.wait_sleep_advance()?;

    fake_clock
        .now_ms
        .store(t0 + 120_000, std::sync::atomic::Ordering::SeqCst);
    wait_until_renew_count(&proxy.log, 2)?;
    fake_clock.wait_sleep_advance()?;

    std::fs::write(&stop_file, b"done")?;
    let exit_code = hold_handle.join().map_err(|_| "hold thread panicked")?;
    assert_eq!(exit_code, 0);
    let recorded = std::sync::Arc::clone(&proxy.log);
    drop(proxy);

    assert_part_a_http_records(&recorded, initial_fence, t0)?;
    assert_part_a_final_state(&fixture, &claim.identity)
}

#[test]
fn hold_fake_clock_renews_within_one_third_lease_and_tracks_fence()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let t0: u64 = 10_000_000_000;
    run_part_a(directory.path(), t0)?;
    super::caseb::run_scripted_fence_bump(directory.path(), t0)
}
