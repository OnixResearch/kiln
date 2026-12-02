//! Bounded per-tick draining of poll updates, pane captures, and terminal events.

use std::io::Write;

const MAX_UPDATES_PER_TICK: usize = 32;
const MAX_EVENTS_PER_TICK: usize = 64;

pub(super) fn drain_poll_updates(
    stdout: &mut std::io::Stdout,
    poller: &super::workers::PollChannels,
    loop_state: &mut super::runner::LoopState,
    config: &super::runner::SessionConfig<'_>,
) {
    for _ in 0..MAX_UPDATES_PER_TICK {
        let Ok(update) = poller.rx.try_recv() else {
            break;
        };
        apply_poll_update(update, &poller.tx, loop_state, config.clock);
        if config.is_osc_enabled {
            emit_status_reports(stdout, &mut loop_state.ui);
        }
        loop_state.is_dirty = true;
    }
}

fn apply_poll_update(
    update: super::workers::PollUpdate,
    poll_tx: &std::sync::mpsc::SyncSender<super::workers::PollRequest>,
    loop_state: &mut super::runner::LoopState,
    clock: crate::runtime::Clock,
) {
    match update {
        super::workers::PollUpdate::FullBundle(snap, drift_map, extras) => {
            apply_full_bundle(loop_state, snap, drift_map, extras, clock);
            if loop_state.ui.notice.as_deref() == Some("Refreshing...") {
                loop_state.ui.notice = None;
            }
        }
        super::workers::PollUpdate::GoneResyncBundle(snap, drift_map, extras) => {
            apply_full_bundle(loop_state, snap, drift_map, extras, clock);
            if loop_state.ui.pending.is_none() {
                loop_state.ui.notice =
                    Some("Watch cursor expired (410); resynced full snapshot.".to_owned());
            }
        }
        super::workers::PollUpdate::WatchBatch(batch) => {
            apply_watch_batch(poll_tx, loop_state, &batch, clock);
        }
    }
}

fn apply_full_bundle(
    loop_state: &mut super::runner::LoopState,
    snap: kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary>,
    extras: crate::cockpit::core::model::TelemetryExtras,
    clock: crate::runtime::Clock,
) {
    loop_state.ui.last_bookmark_rv = snap.head_rv;
    loop_state.ui.snapshot = snap;
    loop_state.ui.machine_drift = drift_map;
    loop_state.ui.extras = extras;
    loop_state.ui.clamp_selection();
    loop_state.is_poll_in_flight = false;
    loop_state.last_poll = clock.instant();
}

fn apply_watch_batch(
    poll_tx: &std::sync::mpsc::SyncSender<super::workers::PollRequest>,
    loop_state: &mut super::runner::LoopState,
    batch: &crate::cockpit::core::model::WatchPollBatch,
    clock: crate::runtime::Clock,
) {
    match crate::cockpit::sync::delta::apply_batch(
        &mut loop_state.ui.snapshot,
        &mut loop_state.ui.machine_drift,
        loop_state.ui.last_bookmark_rv,
        batch,
        clock.unix_now_ms(),
    ) {
        crate::cockpit::core::model::DeltaApplyOutcome::Applied {
            cursor_rv,
            deltas_applied,
            was_bookmark_updated: _,
        } => {
            loop_state.ui.last_bookmark_rv = cursor_rv;
            if deltas_applied > 0 {
                loop_state.ui.clamp_selection();
            }
            loop_state.is_poll_in_flight = false;
            loop_state.last_poll = clock.instant();
        }
        crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { reason: _ } => {
            super::runner::send_poll_request(
                poll_tx,
                super::workers::PollRequest::RefreshFull,
                &mut loop_state.is_poll_in_flight,
            );
        }
    }
}

fn emit_status_reports(
    stdout: &mut std::io::Stdout,
    ui: &mut crate::cockpit::core::store::UiState,
) {
    let (reports, next_alerts) =
        crate::cockpit::render::osc::compute_status_reports(&ui.snapshot, &ui.active_alert_ids);
    ui.active_alert_ids = next_alerts;
    for report in reports {
        match report.encode() {
            Ok(seq) => {
                if let Err(err) = stdout.write_all(seq.as_bytes()) {
                    eprintln!("kiln cockpit: write OSC 7501 status failed: {err}");
                }
            }
            Err(err) => {
                eprintln!("kiln cockpit: encode OSC 7501 status failed: {err}");
            }
        }
    }
}

pub(super) fn drain_capture_updates(
    cap_rx: &std::sync::mpsc::Receiver<super::workers::CaptureUpdate>,
    loop_state: &mut super::runner::LoopState,
) {
    for _ in 0..MAX_UPDATES_PER_TICK {
        let Ok(capture) = cap_rx.try_recv() else {
            break;
        };
        match capture.result {
            Ok(val) => {
                let raw_text = val
                    .get("text")
                    .or_else(|| val.get("output"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let text = if raw_text.trim().is_empty() {
                    "(empty pane capture)".to_owned()
                } else {
                    raw_text.to_owned()
                };
                loop_state.ui.pane_osc_summary =
                    crate::cockpit::render::osc::summarize_pane_status(raw_text);
                loop_state.ui.pane_preview = Some(text);
                if loop_state.ui.pending.is_none() {
                    loop_state.ui.notice = Some(format!(
                        "Captured pane {}:{}",
                        capture.machine, capture.pane_id
                    ));
                }
            }
            Err(err) => {
                if loop_state.ui.pending.is_none() {
                    loop_state.ui.notice = Some(format!("Capture failed: {err}"));
                }
            }
        }
        loop_state.is_dirty = true;
    }
}

pub(super) fn drain_terminal_events(
    stdout: &mut std::io::Stdout,
    loop_state: &mut super::runner::LoopState,
    ctx: &super::runner::EventContext<'_>,
) -> bool {
    for _ in 0..MAX_EVENTS_PER_TICK {
        let event = match crossterm::event::read() {
            Ok(ev) => ev,
            Err(err) => {
                eprintln!("kiln cockpit: read terminal event failed: {err}");
                return false;
            }
        };
        if handle_terminal_event(stdout, loop_state, ctx, event) {
            return true;
        }
        if !crossterm::event::poll(std::time::Duration::ZERO).unwrap_or(false) {
            return false;
        }
    }
    false
}

fn handle_terminal_event(
    stdout: &mut std::io::Stdout,
    loop_state: &mut super::runner::LoopState,
    ctx: &super::runner::EventContext<'_>,
    event: crossterm::event::Event,
) -> bool {
    match event {
        crossterm::event::Event::Key(key)
            if key.kind != crossterm::event::KeyEventKind::Release =>
        {
            handle_key_press(stdout, loop_state, ctx, key)
        }
        crossterm::event::Event::Resize(new_cols, new_rows) => {
            loop_state.size = (new_cols, new_rows);
            loop_state.is_dirty = true;
            false
        }
        crossterm::event::Event::Key(_)
        | crossterm::event::Event::FocusGained
        | crossterm::event::Event::FocusLost
        | crossterm::event::Event::Mouse(_)
        | crossterm::event::Event::Paste(_) => false,
    }
}

fn handle_key_press(
    stdout: &mut std::io::Stdout,
    loop_state: &mut super::runner::LoopState,
    ctx: &super::runner::EventContext<'_>,
    key: crossterm::event::KeyEvent,
) -> bool {
    let prev_view = loop_state.ui.view;
    let prev_filter = loop_state.ui.filter.clone();
    let control = super::super::input::handle_key(ctx.client, &mut loop_state.ui, key, ctx.process);
    let is_quit = apply_loop_control(loop_state, ctx, control);
    if !is_quit && (loop_state.ui.view != prev_view || loop_state.ui.filter != prev_filter) {
        super::runner::send_resume(stdout, &loop_state.ui, ctx.config);
    }
    loop_state.is_dirty = true;
    is_quit
}

fn apply_loop_control(
    loop_state: &mut super::runner::LoopState,
    ctx: &super::runner::EventContext<'_>,
    control: super::super::input::LoopControl,
) -> bool {
    match control {
        super::super::input::LoopControl::Quit => {
            loop_state.is_user_quit = true;
            true
        }
        super::super::input::LoopControl::RefreshNow => {
            super::runner::send_poll_request(
                &ctx.poller.tx,
                super::workers::PollRequest::RefreshFull,
                &mut loop_state.is_poll_in_flight,
            );
            false
        }
        super::super::input::LoopControl::CapturePane { machine, pane_id } => {
            super::workers::send_capture_request(
                &ctx.capturer.tx,
                super::workers::CaptureRequest::Capture { machine, pane_id },
                &mut loop_state.ui,
            );
            false
        }
        super::super::input::LoopControl::Continue => false,
    }
}
