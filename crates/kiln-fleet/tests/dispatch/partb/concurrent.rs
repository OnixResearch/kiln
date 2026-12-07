//! Deterministic concurrency tests for [`kiln_fleet::dispatch::Dispatcher::run`]:
//! - Slow host convergence (`DeployDriver::run_deploy` barrier-held) NEVER stalls
//!   claim expiry sweeps, ready work dispatch, or `fleet_watch_log` delta publication
//!   onto `WatchHub`.
//! - Leadership coordination gate fails closed for standby replicas and resumes
//!   immediately upon leadership grant.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

struct BarrierDeployDriver {
    entered_tx: Mutex<Option<mpsc::SyncSender<(String, String)>>>,
    release_rx: Mutex<mpsc::Receiver<()>>,
    completed_tx: Mutex<Option<mpsc::SyncSender<()>>>,
    in_flight: AtomicBool,
    completed: AtomicBool,
}

struct BarrierDeployHandle {
    driver: Arc<BarrierDeployDriver>,
    entered_rx: mpsc::Receiver<(String, String)>,
    release_tx: mpsc::SyncSender<()>,
    completed_rx: mpsc::Receiver<()>,
}

impl BarrierDeployHandle {
    fn new() -> Self {
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let (completed_tx, completed_rx) = mpsc::sync_channel(1);
        let driver = Arc::new(BarrierDeployDriver {
            entered_tx: Mutex::new(Some(entered_tx)),
            release_rx: Mutex::new(release_rx),
            completed_tx: Mutex::new(Some(completed_tx)),
            in_flight: AtomicBool::new(false),
            completed: AtomicBool::new(false),
        });
        Self {
            driver,
            entered_rx,
            release_tx,
            completed_rx,
        }
    }
}

impl BarrierDeployDriver {

    fn is_actively_blocked(&self) -> bool {
        self.in_flight.load(Ordering::Acquire) && !self.completed.load(Ordering::Acquire)
    }
}

impl kiln_fleet::reconcile_exec::DeployDriver for BarrierDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        self.in_flight.store(true, Ordering::Release);
        if let Ok(mut guard) = self.entered_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send((host.to_owned(), target_rev.to_owned()));
        }
        // Bounded 5s safety cap so the worker can never hang indefinitely.
        if let Ok(rx) = self.release_rx.lock() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        self.in_flight.store(false, Ordering::Release);
        self.completed.store(true, Ordering::Release);
        if let Ok(mut guard) = self.completed_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
        Ok(())
    }

    fn cleanup_finalizer(&self, _key: &str, _kind: &str) -> Result<(), String> {
        Ok(())
    }
}

fn build_concurrent_service(
    base_fleet: &crate::setup::Fleet,
    db_name: &str,
    autonomous_reconcile: bool,
) -> crate::fixture::TestResult<Arc<kiln_fleet::api::Service>> {
    let mut doc = base_fleet.document.clone();
    let obj = doc
        .as_object_mut()
        .ok_or("fleet configuration is not an object")?;
    obj.insert("wal_mode".into(), serde_json::json!(true));
    obj.insert(
        "autonomous_reconcile".into(),
        serde_json::json!(autonomous_reconcile),
    );
    obj.insert("policy".into(), serde_json::json!({ "tick_ms": 1_000 }));
    if let Some(implementer) = obj.get_mut("implementer").and_then(|v| v.as_object_mut()) {
        implementer.insert(
            "database".into(),
            serde_json::json!(base_fleet.root.join(db_name)),
        );
    }
    let config = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&doc)?)?;
    Ok(Arc::new(kiln_fleet::api::Service::new_with_wal(
        config, true,
    )?))
}

fn seed_drifted_peer_ready_for_deploy(
    service: &kiln_fleet::api::Service,
    now_ms: u64,
) -> crate::fixture::TestResult<()> {
    let mut store = service.store.open_coordinator()?;
    let _spec = store.fleet_set_machine_spec(
        &kiln_fleet_core::drift::SpecUpdateRequest {
            machine: crate::fixture::PEER.to_owned(),
            target_rev: "rev-concurrent-2".to_owned(),
            target_flake_ref: "github:onixcomputer/onix-core/rev-concurrent-2".to_owned(),
            expected_generation: Some(0),
        },
        None,
        crate::fixture::COORDINATOR,
        true,
        now_ms,
    )?;
    let _status = store.fleet_report_machine_status(
        kiln_fleet_core::drift::MachineObservedStatus {
            machine: crate::fixture::PEER.to_owned(),
            observed_rev: Some("rev-concurrent-1".to_owned()),
            observed_generation: 0,
            system_path: Some("/nix/store/rev-concurrent-1".to_owned()),
            conditions: Vec::new(),
            reported_ms: now_ms,
        },
        now_ms,
    )?;
    let scope = kiln_fleet_core::parse_scope(crate::fixture::PEER, "system")
        .map_err(|error| error.message)?;
    let _claim = store.fleet_claim(
        kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder: kiln_fleet_core::FleetAgent {
                tool: kiln_fleet::reconcile_exec::RECONCILER_HOLDER_TOOL.to_owned(),
                host: crate::fixture::COORDINATOR.to_owned(),
                session: format!("reconciler-{}-gen-1", crate::fixture::PEER),
            },
            purpose: "rolling deploy test setup".to_owned(),
            lease_ms: 600_000,
            attempt: None,
        },
        now_ms,
        crate::fixture::COORDINATOR,
        &[],
    )?;
    let _pause = store.fleet_pause_machine(
        crate::fixture::PEER,
        "rolling-deploy: rev-concurrent-2".to_owned(),
        now_ms.saturating_add(600_000),
        None,
        crate::fixture::COORDINATOR,
        true,
        now_ms,
    )?;
    Ok(())
}

fn drain_watch_events(
    sub: &mut kiln_http_shell::watch_hub::WatchSubscription<String>,
    out: &mut Vec<kiln_fleet_core::watch::WatchEvent>,
) -> crate::fixture::TestResult<()> {
    loop {
        match sub.try_recv() {
            Ok(kiln_http_shell::watch_hub::WatchItem::Event(raw)) => {
                let event: kiln_fleet_core::watch::WatchEvent = serde_json::from_str(&raw)?;
                out.push(event);
            }
            Ok(kiln_http_shell::watch_hub::WatchItem::ResyncRequired { lagged_count }) => {
                return Err(format!("unexpected watch resync (lagged={lagged_count})").into());
            }
            Err(kiln_http_shell::watch_hub::WatchTryRecvError::Empty) => break,
            Err(kiln_http_shell::watch_hub::WatchTryRecvError::Closed) => {
                return Err("watch subscription closed unexpectedly".into());
            }
        }
    }
    Ok(())
}

#[test]
// Local concurrent fast/slow lane isolation test (pre-Aspen/Molten coordination foundation).
fn slow_reconcile_does_not_stall_claim_expiry_or_work_dispatch_or_watch_deltas()
-> crate::fixture::TestResult {
    let base_fleet = crate::setup::fleet(false)?;
    let service = build_concurrent_service(&base_fleet, "concurrent-lanes.sqlite", true)?;
    let now_ms = (service.clock)();
    seed_drifted_peer_ready_for_deploy(&service, now_ms)?;
    // Flush setup events so watch_publish_rv starts cleanly after seed state.
    service.notify_watch();

    let mut sub = service.watch_hub().subscribe()?;
    let BarrierDeployHandle {
        driver,
        entered_rx,
        release_tx,
        completed_rx,
    } = BarrierDeployHandle::new();
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let dispatch_service = Arc::clone(&service);
    let dispatch_driver =
        Arc::clone(&driver) as Arc<dyn kiln_fleet::reconcile_exec::DeployDriver>;
    let dispatch_stop = Arc::clone(&stop);
    let runner = std::thread::spawn(move || {
        match kiln_fleet::dispatch::Dispatcher::new(dispatch_service) {
            Ok(mut dispatcher) => {
                dispatcher.set_pressure_sampling_enabled(false);
                dispatcher.set_fast_lane_interval_ms(20);
                dispatcher.set_reconcile_driver(dispatch_driver);
                dispatcher.set_shutdown_flag(dispatch_stop);
                let _ = ready_tx.send(Ok(()));
                dispatcher.run();
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error));
            }
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "dispatcher thread never signaled startup")??;

    // 1. Wait until autonomous reconcile is actively blocked inside DeployDriver::run_deploy.
    let (reconcile_host, reconcile_rev) = entered_rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "reconcile lane never entered DeployDriver::run_deploy")?;
    assert_eq!(reconcile_host, crate::fixture::PEER);
    assert_eq!(reconcile_rev, "rev-concurrent-2");
    assert!(
        driver.is_actively_blocked(),
        "reconcile driver must be actively blocked at barrier"
    );

    // 2. While reconcile is blocked, create an expired claim AND admit high-priority ready work.
    let mutation_now = (service.clock)();
    let stale_claim_id = {
        let mut store = service.store.open_coordinator()?;
        let stale_scope = kiln_fleet_core::parse_scope(crate::fixture::REPOSITORY, "crates/stale")
            .map_err(|error| error.message)?;
        let (outcome, _) = store.fleet_claim(
            kiln_fleet_core::ClaimCommand::Acquire {
                scope: stale_scope,
                holder: kiln_fleet_core::FleetAgent {
                    tool: "omp".to_owned(),
                    host: crate::fixture::COORDINATOR.to_owned(),
                    session: "stale-holder-session".to_owned(),
                },
                purpose: "stale claim to be swept concurrently".to_owned(),
                lease_ms: 60_000,
                attempt: None,
            },
            mutation_now.saturating_sub(120_000),
            crate::fixture::COORDINATOR,
            &[],
        )?;
        match outcome {
            kiln_fleet_core::ClaimOutcome::Granted(claim) => claim.identity,
            other => return Err(format!("expected Granted stale claim, got {other:?}").into()),
        }
    };

    let mut high_priority_work = base_fleet.work.clone();
    high_priority_work.priority = 250;
    let work_id = high_priority_work
        .identity()
        .map_err(|error| error.message)?;
    {
        let mut store = service.store.open_coordinator()?;
        store.admit(&high_priority_work, None)?;
    }

    // 3. Assert BEFORE releasing reconcile that expiry/sweep + dispatch + WatchHub deltas all fire immediately (< 500ms).
    let start = Instant::now();
    let deadline = Duration::from_millis(500);
    let mut observed_events = Vec::new();
    let mut saw_swept_delta = false;
    let mut saw_dispatched_claim_delta = false;

    while start.elapsed() < deadline {
        drain_watch_events(&mut sub, &mut observed_events)?;
        saw_swept_delta = observed_events.iter().any(|ev| {
            ev.kind == kiln_fleet_core::watch::WatchEventKind::Deleted
                && ev.resource == kiln_fleet_core::watch::WatchResourceKind::Claim
                && ev.key == stale_claim_id.as_str()
        });
        saw_dispatched_claim_delta = observed_events.iter().any(|ev| {
            ev.kind == kiln_fleet_core::watch::WatchEventKind::Added
                && ev.resource == kiln_fleet_core::watch::WatchResourceKind::Claim
                && ev.key != stale_claim_id.as_str()
        });
        if saw_swept_delta && saw_dispatched_claim_delta {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let elapsed = start.elapsed();

    assert!(
        driver.is_actively_blocked(),
        "reconcile must STILL be blocked while expiry/sweep and dispatch completed"
    );
    assert!(
        saw_swept_delta,
        "expected Deleted Claim watch delta for swept stale claim within 500ms (elapsed={elapsed:?}, events={observed_events:?})"
    );
    assert!(
        saw_dispatched_claim_delta,
        "expected Added Claim watch delta for dispatched high-priority work within 500ms (elapsed={elapsed:?}, events={observed_events:?})"
    );
    assert!(
        elapsed < deadline,
        "fast-control watch deltas exceeded 500ms budget: {elapsed:?}"
    );

    // Verify durable SQLite state while reconcile is still blocked.
    {
        let mut store = service.store.open_coordinator()?;
        let check_now = (service.clock)();
        let state = store.fleet_state()?;
        assert!(
            !state
                .claims
                .live(check_now)
                .any(|claim| claim.identity == stale_claim_id),
            "expired stale claim must already be swept in SQLite while reconcile is blocked"
        );
        let views = store.fleet_attempt_views(check_now)?;
        let dispatched_for_work = views.iter().any(|view| {
            store
                .attempt(&view.attempt)
                .ok()
                .flatten()
                .is_some_and(|attempt| attempt.work_identity == work_id)
        });
        assert!(
            dispatched_for_work,
            "high-priority ready work must already be dispatched/claimed in SQLite while reconcile is blocked"
        );
    }

    // 4. Release the slow reconcile barrier and verify clean completion and shutdown.
    let _ = release_tx.send(());
    completed_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| "reconcile lane did not complete after barrier release")?;
    stop.store(true, Ordering::Release);
    runner
        .join()
        .map_err(|_| "dispatcher thread panicked during shutdown")?;
    Ok(())
}

#[test]
// Local coordinator leadership gate test (pre-Aspen/Molten fencing token wiring).
fn leadership_coordination_gate_blocks_standby_mutations_until_granted()
-> crate::fixture::TestResult {
    let base_fleet = crate::setup::fleet(false)?;
    let service = build_concurrent_service(&base_fleet, "concurrent-leader.sqlite", false)?;
    let now_ms = (service.clock)();

    // Seed an already-expired claim.
    let stale_claim_id = {
        let mut store = service.store.open_coordinator()?;
        let scope = kiln_fleet_core::parse_scope(crate::fixture::REPOSITORY, "crates/standby")
            .map_err(|error| error.message)?;
        let (outcome, _) = store.fleet_claim(
            kiln_fleet_core::ClaimCommand::Acquire {
                scope,
                holder: kiln_fleet_core::FleetAgent {
                    tool: "omp".to_owned(),
                    host: crate::fixture::COORDINATOR.to_owned(),
                    session: "standby-session".to_owned(),
                },
                purpose: "verify standby coordinator does not sweep".to_owned(),
                lease_ms: 60_000,
                attempt: None,
            },
            now_ms.saturating_sub(120_000),
            crate::fixture::COORDINATOR,
            &[],
        )?;
        match outcome {
            kiln_fleet_core::ClaimOutcome::Granted(claim) => claim.identity,
            other => return Err(format!("expected Granted claim, got {other:?}").into()),
        }
    };
    service.notify_watch();

    let mut sub = service.watch_hub().subscribe()?;
    let is_leader = Arc::new(AtomicBool::new(false));
    let leader_check = Arc::clone(&is_leader);
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let dispatch_service = Arc::clone(&service);
    let dispatch_stop = Arc::clone(&stop);
    let runner = std::thread::spawn(move || {
        match kiln_fleet::dispatch::Dispatcher::new(dispatch_service) {
            Ok(mut dispatcher) => {
                dispatcher.set_pressure_sampling_enabled(false);
                dispatcher.set_fast_lane_interval_ms(20);
                dispatcher.set_shutdown_flag(dispatch_stop);
                dispatcher.set_leadership_check(move |_lane, _now| {
                    leader_check.load(Ordering::Acquire).then_some(7)
                });
                let _ = ready_tx.send(Ok(()));
                dispatcher.run();
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error));
            }
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "dispatcher thread never signaled startup")??;

    // While standby (`is_leader == false`), expired claim must NOT be swept.
    std::thread::sleep(Duration::from_millis(80));
    let mut events = Vec::new();
    drain_watch_events(&mut sub, &mut events)?;
    assert!(
        !events.iter().any(|ev| {
            ev.kind == kiln_fleet_core::watch::WatchEventKind::Deleted
                && ev.key == stale_claim_id.as_str()
        }),
        "standby coordinator must not sweep claims while leadership lease is absent"
    );

    // Grant leadership lease -> fast-control lane immediately sweeps and publishes watch delta.
    is_leader.store(true, Ordering::Release);
    let start = Instant::now();
    let mut saw_swept = false;
    while start.elapsed() < Duration::from_millis(500) {
        drain_watch_events(&mut sub, &mut events)?;
        if events.iter().any(|ev| {
            ev.kind == kiln_fleet_core::watch::WatchEventKind::Deleted
                && ev.resource == kiln_fleet_core::watch::WatchResourceKind::Claim
                && ev.key == stale_claim_id.as_str()
        }) {
            saw_swept = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        saw_swept,
        "expected claim sweep watch delta promptly after leadership grant (events={events:?})"
    );

    stop.store(true, Ordering::Release);
    runner
        .join()
        .map_err(|_| "dispatcher thread panicked during shutdown")?;
    Ok(())
}
