const CHANNEL_CAPACITY: usize = 1;
const ARRIVAL_TIMEOUT_SECS: u64 = 5;
const INGRESS_TIMEOUT_MS: u64 = 500;

fn join_worker(
    handle: std::thread::JoinHandle<crate::support::TestResult>,
    label: &str,
) -> crate::support::TestResult {
    handle
        .join()
        .map_err(|_| format!("{label} thread panicked"))?
}

fn spawn_polling(
    engine: std::sync::Arc<parking_lot::Mutex<kiln_web_service::engine::Engine>>,
) -> std::thread::JoinHandle<crate::support::TestResult> {
    std::thread::spawn(move || -> crate::support::TestResult {
        let notifications = engine.lock().poll().map_err(crate::support::err)?;
        for notification in notifications {
            let completion = notification.deliver().map_err(crate::support::err)?;
            engine
                .lock()
                .record_notification(completion)
                .map_err(crate::support::err)?;
        }
        Ok(())
    })
}

fn spawn_ingress(
    engine: std::sync::Arc<parking_lot::Mutex<kiln_web_service::engine::Engine>>,
    revision: String,
    tx: std::sync::mpsc::SyncSender<(u16, u16)>,
) -> std::thread::JoinHandle<crate::support::TestResult> {
    std::thread::spawn(move || -> crate::support::TestResult {
        let mut guard = engine.lock();
        let worker = crate::support::client::get(
            &mut guard,
            &format!("/api/runs?project_id=fixture&source_revision={revision}"),
            kiln_web_service::engine::Role::Worker,
        )?
        .status;
        let api = crate::support::client::get(
            &mut guard,
            "/api/automation",
            kiln_web_service::engine::Role::Viewer,
        )?
        .status;
        tx.send((worker, api)).map_err(crate::support::err)
    })
}

#[test]
fn receiver_blocked_notification_does_not_block_worker_or_api_ingress() -> crate::support::TestResult
{
    let (root, profile, revision) = crate::support::env::fixture()?;
    let (arrived_tx, arrived_rx) = std::sync::mpsc::sync_channel(CHANNEL_CAPACITY);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(CHANNEL_CAPACITY);
    let (port, receiver) =
        super::super::common::net::receiver_gated(Some(202), Some((arrived_tx, release_rx)))?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .notifications
        .push(super::super::common::net::notification(root.path(), port)?);
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "blocked-receiver")?.status,
        201
    );
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    let engine = std::sync::Arc::new(parking_lot::Mutex::new(engine));
    let polling = spawn_polling(engine.clone());
    arrived_rx
        .recv_timeout(std::time::Duration::from_secs(ARRIVAL_TIMEOUT_SECS))
        .map_err(crate::support::err)?;
    let (ingress_tx, ingress_rx) = std::sync::mpsc::sync_channel(CHANNEL_CAPACITY);
    let ingress = spawn_ingress(engine, revision, ingress_tx);
    let available_while_receiver_blocked =
        ingress_rx.recv_timeout(std::time::Duration::from_millis(INGRESS_TIMEOUT_MS));
    release_tx.send(()).map_err(crate::support::err)?;
    join_worker(polling, "polling")?;
    join_worker(ingress, "ingress")?;
    super::super::common::net::join_receiver(receiver)?;
    assert_eq!(
        available_while_receiver_blocked.map_err(crate::support::err)?,
        (200, 200)
    );
    Ok(())
}
