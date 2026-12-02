pub(super) struct IndepCtx<'a> {
    pub(super) service: &'a std::sync::Arc<kiln_fleet::api::Service>,
    pub(super) directory: &'a std::path::Path,
    pub(super) state_dir: &'a std::path::Path,
    pub(super) attempt_id: &'a kiln_types::ContentId,
    pub(super) t0: u64,
}

fn spawn_independent_hold(
    url: &str,
    stop_file: &std::path::Path,
    clock: &crate::support::relay::FakeHoldClock,
) -> crate::support::harness::TestResult<std::thread::JoinHandle<i32>> {
    let client = kiln_fleet::client::ApiClient::new(url)?;
    let spec = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln docs".to_owned(),
        tool: "codex".to_owned(),
        session: "hold-indep".to_owned(),
        purpose: "independent held claim".to_owned(),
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

fn assert_independent_renewals(
    ctx: &IndepCtx<'_>,
    dispatcher: &mut kiln_fleet::dispatch::Dispatcher,
    fake_clock: &crate::support::relay::FakeHoldClock,
    recorded: &crate::support::relay::RecordedRequests,
    pair: (&kiln_fleet_core::FleetClaim, &kiln_fleet_core::FleetClaim),
) -> crate::support::harness::TestResult {
    let (attempt_claim_before, held_claim_before) = pair;
    dispatcher.tick(ctx.t0 + 30_000)?;
    let claims_after_tick = ctx.service.store.open_coordinator()?.fleet_state()?.claims;
    let attempt_claim_after_tick = claims_after_tick
        .claims
        .get(&attempt_claim_before.identity)
        .ok_or("missing attempt claim after tick")?;
    let held_claim_after_tick = claims_after_tick
        .claims
        .get(&held_claim_before.identity)
        .ok_or("missing held claim after tick")?;
    assert!(attempt_claim_after_tick.expires_ms > attempt_claim_before.expires_ms);
    assert_eq!(
        held_claim_after_tick.expires_ms,
        held_claim_before.expires_ms
    );

    fake_clock
        .now_ms
        .store(ctx.t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    crate::support::relay::wait_for_recorded(recorded, |reqs| {
        reqs.iter().any(|r| r.path.ends_with("/renew"))
    })?;
    fake_clock.wait_sleep_advance()?;
    let claims_after_hold_renew = ctx.service.store.open_coordinator()?.fleet_state()?.claims;
    assert_eq!(
        claims_after_hold_renew
            .claims
            .get(&attempt_claim_before.identity)
            .ok_or("missing attempt claim")?
            .expires_ms,
        attempt_claim_after_tick.expires_ms
    );
    assert_eq!(
        claims_after_hold_renew
            .claims
            .get(&held_claim_before.identity)
            .ok_or("missing held claim")?
            .expires_ms,
        ctx.t0 + 60_000 + 180_000
    );
    Ok(())
}

fn assert_stop_and_release(
    ctx: &IndepCtx<'_>,
    dispatcher: &mut kiln_fleet::dispatch::Dispatcher,
    attempt_claim_id: &kiln_types::ContentId,
    held_claim_id: &kiln_types::ContentId,
    stop_file: &std::path::Path,
) -> crate::support::harness::TestResult {
    std::fs::remove_file(ctx.state_dir.join("live"))?;
    dispatcher.tick(ctx.t0 + 65_000)?;
    let claims_after_stop = ctx.service.store.open_coordinator()?.fleet_state()?.claims;
    assert!(matches!(
        claims_after_stop
            .claims
            .get(attempt_claim_id)
            .ok_or("missing attempt claim")?
            .state,
        kiln_fleet_core::ClaimState::Released { .. }
    ));
    assert_eq!(
        claims_after_stop
            .claims
            .get(held_claim_id)
            .ok_or("missing held claim")?
            .state,
        kiln_fleet_core::ClaimState::Open
    );
    std::fs::write(stop_file, b"done")?;
    Ok(())
}

pub(super) fn verify_hold_independence(
    ctx: &IndepCtx<'_>,
    dispatcher: &mut kiln_fleet::dispatch::Dispatcher,
) -> crate::support::harness::TestResult {
    let stop_file = ctx.directory.join("stop-indep");
    let fake_clock = crate::support::relay::FakeHoldClock::new(ctx.t0);
    let mode = std::sync::Arc::new(std::sync::Mutex::new(
        crate::support::relay::ProxyMode::Forward,
    ));
    let proxy = crate::support::relay::spawn_recording_proxy(
        std::sync::Arc::clone(ctx.service),
        std::sync::Arc::clone(&fake_clock.now_ms),
        mode,
    )?;
    let hold_handle = spawn_independent_hold(&proxy.url, &stop_file, &fake_clock)?;

    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter().any(|r| r.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let claims_before = ctx.service.store.open_coordinator()?.fleet_state()?.claims;
    let attempt_claim_before = claims_before
        .claims
        .values()
        .find(|c| c.attempt.as_ref() == Some(ctx.attempt_id))
        .ok_or("missing attempt claim")?
        .clone();
    let held_claim_before = claims_before
        .claims
        .values()
        .find(|c| c.attempt.is_none())
        .ok_or("missing held claim")?
        .clone();
    assert_eq!(held_claim_before.expires_ms, ctx.t0 + 180_000);

    assert_independent_renewals(
        ctx,
        dispatcher,
        &fake_clock,
        &proxy.log,
        (&attempt_claim_before, &held_claim_before),
    )?;
    assert_stop_and_release(
        ctx,
        dispatcher,
        &attempt_claim_before.identity,
        &held_claim_before.identity,
        &stop_file,
    )?;
    assert_eq!(hold_handle.join().map_err(|_| "hold panicked")?, 0);
    drop(proxy);

    let final_claims = ctx.service.store.open_coordinator()?.fleet_state()?.claims;
    assert!(matches!(
        &final_claims
            .claims
            .get(&held_claim_before.identity)
            .ok_or("missing held claim")?
            .state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}
