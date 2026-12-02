//! Bounded-channel background threads for fleet polling and Herdr pane capture.

pub(super) const POLL_CHANNEL_CAPACITY: usize = 8;
pub(super) const CAPTURE_CHANNEL_CAPACITY: usize = 8;
pub(super) const MAX_COALESCE_STEPS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PollRequest {
    RefreshFull,
    PollTick {
        bookmark_rv: u64,
        has_snapshot: bool,
    },
    Shutdown,
}

#[derive(Debug)]
pub(super) enum PollUpdate {
    FullBundle(
        kiln_ui_core::fleet_snapshot::CockpitSnapshot,
        std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary>,
        crate::cockpit::core::model::TelemetryExtras,
    ),
    GoneResyncBundle(
        kiln_ui_core::fleet_snapshot::CockpitSnapshot,
        std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary>,
        crate::cockpit::core::model::TelemetryExtras,
    ),
    WatchBatch(crate::cockpit::core::model::WatchPollBatch),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum CaptureRequest {
    Capture { machine: String, pane_id: String },
    Shutdown,
}

#[derive(Debug)]
pub(super) struct CaptureUpdate {
    pub(super) machine: String,
    pub(super) pane_id: String,
    pub(super) result: Result<serde_json::Value, String>,
}

#[derive(Debug)]
pub(super) struct PollChannels {
    pub(super) tx: std::sync::mpsc::SyncSender<PollRequest>,
    pub(super) rx: std::sync::mpsc::Receiver<PollUpdate>,
}

#[derive(Debug)]
pub(super) struct CaptureChannels {
    pub(super) tx: std::sync::mpsc::SyncSender<CaptureRequest>,
    pub(super) rx: std::sync::mpsc::Receiver<CaptureUpdate>,
}

pub(super) fn spawn_poller(
    client: ureq::Agent,
    url: String,
    clock: crate::runtime::Clock,
) -> Result<PollChannels, String> {
    let (req_tx, req_rx) = std::sync::mpsc::sync_channel::<PollRequest>(POLL_CHANNEL_CAPACITY);
    let (upd_tx, upd_rx) = std::sync::mpsc::sync_channel::<PollUpdate>(POLL_CHANNEL_CAPACITY);
    let join_handle = std::thread::Builder::new()
        .name("kiln-cockpit-poll".to_owned())
        .spawn(move || poll_loop(&client, &url, clock, &req_rx, &upd_tx))
        .map_err(|err| format!("spawn poller thread: {err}"))?;
    drop(join_handle);
    Ok(PollChannels {
        tx: req_tx,
        rx: upd_rx,
    })
}

pub(super) fn spawn_capturer(client: ureq::Agent, url: String) -> Result<CaptureChannels, String> {
    let (req_tx, req_rx) =
        std::sync::mpsc::sync_channel::<CaptureRequest>(CAPTURE_CHANNEL_CAPACITY);
    let (upd_tx, upd_rx) = std::sync::mpsc::sync_channel::<CaptureUpdate>(CAPTURE_CHANNEL_CAPACITY);
    let join_handle = std::thread::Builder::new()
        .name("kiln-cockpit-capture".to_owned())
        .spawn(move || capture_loop(&client, &url, &req_rx, &upd_tx))
        .map_err(|err| format!("spawn capture thread: {err}"))?;
    drop(join_handle);
    Ok(CaptureChannels {
        tx: req_tx,
        rx: upd_rx,
    })
}

fn poll_loop(
    client: &ureq::Agent,
    url: &str,
    clock: crate::runtime::Clock,
    req_rx: &std::sync::mpsc::Receiver<PollRequest>,
    upd_tx: &std::sync::mpsc::SyncSender<PollUpdate>,
) {
    while let Ok(first) = req_rx.recv() {
        let latest = coalesce_poll_request(first, req_rx);
        let Some(update) = execute_poll_request(client, url, clock, latest) else {
            break;
        };
        if upd_tx.send(update).is_err() {
            break;
        }
    }
}

fn coalesce_poll_request(
    first: PollRequest,
    req_rx: &std::sync::mpsc::Receiver<PollRequest>,
) -> PollRequest {
    let mut latest = first;
    for _ in 0..MAX_COALESCE_STEPS {
        let Ok(next_req) = req_rx.try_recv() else {
            break;
        };
        match next_req {
            PollRequest::Shutdown => return PollRequest::Shutdown,
            PollRequest::RefreshFull => {
                latest = PollRequest::RefreshFull;
            }
            PollRequest::PollTick { .. } => {
                if latest != PollRequest::RefreshFull {
                    latest = next_req;
                }
            }
        }
    }
    latest
}

fn execute_poll_request(
    client: &ureq::Agent,
    url: &str,
    clock: crate::runtime::Clock,
    request: PollRequest,
) -> Option<PollUpdate> {
    match request {
        PollRequest::Shutdown => None,
        PollRequest::RefreshFull => {
            let (snap, drift_map, extras) =
                crate::cockpit::sync::fetch::snapshot_bundle(client, url, clock);
            Some(PollUpdate::FullBundle(snap, drift_map, extras))
        }
        PollRequest::PollTick {
            bookmark_rv,
            has_snapshot,
        } => Some(execute_poll_tick(
            client,
            url,
            clock,
            bookmark_rv,
            has_snapshot,
        )),
    }
}

fn execute_poll_tick(
    client: &ureq::Agent,
    url: &str,
    clock: crate::runtime::Clock,
    bookmark_rv: u64,
    has_snapshot: bool,
) -> PollUpdate {
    if !has_snapshot || bookmark_rv == 0 {
        let (snap, drift_map, extras) =
            crate::cockpit::sync::fetch::snapshot_bundle(client, url, clock);
        return PollUpdate::FullBundle(snap, drift_map, extras);
    }
    match crate::cockpit::sync::watch::poll_http(client, url, bookmark_rv) {
        crate::cockpit::sync::watch::HttpOutcome::Batch(batch) => PollUpdate::WatchBatch(batch),
        crate::cockpit::sync::watch::HttpOutcome::GoneResync => {
            let (snap, drift_map, extras) =
                crate::cockpit::sync::fetch::snapshot_bundle(client, url, clock);
            PollUpdate::GoneResyncBundle(snap, drift_map, extras)
        }
        crate::cockpit::sync::watch::HttpOutcome::Error => {
            let (snap, drift_map, extras) =
                crate::cockpit::sync::fetch::snapshot_bundle(client, url, clock);
            PollUpdate::FullBundle(snap, drift_map, extras)
        }
    }
}

fn capture_loop(
    client: &ureq::Agent,
    url: &str,
    req_rx: &std::sync::mpsc::Receiver<CaptureRequest>,
    upd_tx: &std::sync::mpsc::SyncSender<CaptureUpdate>,
) {
    while let Ok(first) = req_rx.recv() {
        match coalesce_capture_request(first, req_rx) {
            CaptureRequest::Shutdown => break,
            CaptureRequest::Capture { machine, pane_id } => {
                let result = crate::cockpit::sync::http::post_fleet_action(
                    client,
                    url,
                    &format!(
                        "/machines/{machine}/windows/{pane_id}/capture?lines={}",
                        crate::cockpit::core::text::PANE_CAPTURE_LINES
                    ),
                    &serde_json::json!({}),
                );
                if upd_tx
                    .send(CaptureUpdate {
                        machine,
                        pane_id,
                        result,
                    })
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}

fn coalesce_capture_request(
    first: CaptureRequest,
    req_rx: &std::sync::mpsc::Receiver<CaptureRequest>,
) -> CaptureRequest {
    let mut latest = first;
    for _ in 0..MAX_COALESCE_STEPS {
        let Ok(next_req) = req_rx.try_recv() else {
            break;
        };
        latest = next_req;
        if latest == CaptureRequest::Shutdown {
            break;
        }
    }
    latest
}

pub(super) fn send_capture_request(
    tx: &std::sync::mpsc::SyncSender<CaptureRequest>,
    request: CaptureRequest,
    ui: &mut crate::cockpit::core::store::UiState,
) {
    match tx.try_send(request) {
        Ok(()) => {}
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            ui.notice = Some("Capture queue busy; try again shortly.".to_owned());
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
            ui.notice = Some("Capture worker disconnected.".to_owned());
        }
    }
}

pub(super) fn send_shutdown<T>(tx: &std::sync::mpsc::SyncSender<T>, message: T) {
    if let Err(std::sync::mpsc::TrySendError::Full(_)) = tx.try_send(message) {
        eprintln!("kiln cockpit: background worker queue full during shutdown");
    }
}
