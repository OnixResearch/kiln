struct FleetStreamState<'a> {
    stop: &'a std::sync::atomic::AtomicBool,
    after: Option<String>,
    deadline_ms: u64,
}

// r[impl kiln.web.network.boundaries]
// r[impl kiln.web.multiplexed_sse_events] Consumes the single shared watcher.
pub(crate) fn fleet_stream<S: std::io::Read + std::io::Write>(
    writer: &mut S,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    let principal = match crate::server::wire::syncio::authenticate_http(request, context) {
        Ok(Some(principal)) => principal,
        Ok(None) => {
            return crate::server::wire::framing::write_response(
                writer,
                crate::server::wire::framing::error_response(401, "unauthorized"),
            );
        }
        Err(response) => return crate::server::wire::framing::write_response(writer, response),
    };
    if principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::write_response(
            writer,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                403,
                "fleet_read_only",
            ),
        );
    }
    if let Err((status, code)) = crate::server::dispatch::bridge::api_admission(
        request,
        &context.profile.origin,
        Some(&principal),
    ) {
        return crate::server::wire::framing::write_response(
            writer,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                status,
                code,
            ),
        );
    }
    let Some(client) = context.fleet else {
        return crate::server::wire::framing::write_response(
            writer,
            crate::server::wire::framing::error_response(503, "fleet_unavailable"),
        );
    };
    let Ok(after) = super::sse::event_after(&request.target) else {
        return crate::server::wire::framing::write_response(
            writer,
            crate::server::wire::framing::error_response(400, "fleet_after_invalid"),
        );
    };
    write!(
        writer,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n{}\r\n",
        crate::server::boot::runtime::SECURITY_HEADERS
    )?;
    writer.flush()?;
    let deadline_ms = crate::host::mono_ms()
        .checked_add(super::model::SSE_STREAM_LIFETIME_MS)
        .ok_or_else(|| std::io::Error::other("stream deadline invalid"))?;
    let state = FleetStreamState {
        stop: context.stop,
        after,
        deadline_ms,
    };
    if let Some(hub) = context.events {
        return pump_fleet_hub(writer, hub, state, is_disconnected);
    }
    pump_fleet_direct(writer, client, state, is_disconnected)
}

fn write_unavailable_comment<W: std::io::Write>(writer: &mut W) {
    if writer.write_all(b": unavailable\n\n").is_ok() && writer.flush().is_err() {
        // Peer closed while flushing unavailable comment.
    }
}

fn pump_fleet_hub<S: std::io::Read + std::io::Write>(
    writer: &mut S,
    hub: &super::fanout::EventHub,
    mut state: FleetStreamState<'_>,
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    let (sub, initial) = hub.subscribe([false, true, false, false]);
    for event in initial.events {
        match event {
            super::model::BroadcastEvent::Fleet { version, data }
                if state.after.as_deref() != Some(version.as_str()) =>
            {
                state.after = Some(version);
                if super::sse::write_frame(writer, "snapshot", &data).is_err()
                    || writer.flush().is_err()
                {
                    return Ok(());
                }
            }
            super::model::BroadcastEvent::FleetUnavailable { .. } => {
                write_unavailable_comment(writer);
                return Ok(());
            }
            _ => {}
        }
    }
    let mut last_heartbeat_ms = crate::host::mono_ms();
    while crate::host::mono_ms() < state.deadline_ms
        && !state.stop.load(std::sync::atomic::Ordering::Acquire)
    {
        if is_disconnected(writer) {
            break;
        }
        let Some(next_event) = super::sse::next_subscription_event(&sub) else {
            break;
        };
        if !handle_fleet_event(writer, next_event, &mut state.after, &mut last_heartbeat_ms) {
            break;
        }
    }
    Ok(())
}

fn handle_fleet_event<W: std::io::Write>(
    writer: &mut W,
    next_event: Option<super::model::BroadcastEvent>,
    after: &mut Option<String>,
    last_heartbeat_ms: &mut u64,
) -> bool {
    match next_event {
        Some(super::model::BroadcastEvent::Fleet { version, data }) => {
            if after.as_deref() == Some(version.as_str()) {
                return true;
            }
            *after = Some(version);
            if super::sse::write_frame(writer, "snapshot", &data).is_err()
                || writer.flush().is_err()
            {
                return false;
            }
            *last_heartbeat_ms = crate::host::mono_ms();
            true
        }
        Some(super::model::BroadcastEvent::FleetUnavailable { .. }) => {
            write_unavailable_comment(writer);
            false
        }
        _ => {
            if crate::host::mono_ms().saturating_sub(*last_heartbeat_ms)
                < super::model::FLEET_HEARTBEAT_INTERVAL_MS
            {
                return true;
            }
            if writer.write_all(b": heartbeat\n\n").is_err() || writer.flush().is_err() {
                return false;
            }
            *last_heartbeat_ms = crate::host::mono_ms();
            true
        }
    }
}

fn pump_fleet_direct<S: std::io::Read + std::io::Write>(
    writer: &mut S,
    client: &crate::fleet::Client,
    mut state: FleetStreamState<'_>,
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    while crate::host::mono_ms() < state.deadline_ms
        && !state.stop.load(std::sync::atomic::Ordering::Acquire)
    {
        if is_disconnected(writer) {
            break;
        }
        let (wrote, is_failed) = match client.events(state.after.clone()) {
            Ok(crate::fleet::EventFrame::Snapshot { version, data }) => {
                let Ok(data) = String::from_utf8(data) else {
                    break;
                };
                state.after = Some(version);
                (write!(writer, "event: snapshot\ndata: {data}\n\n"), false)
            }
            Ok(crate::fleet::EventFrame::Heartbeat) => (write!(writer, ": heartbeat\n\n"), false),
            Err(()) => (write!(writer, ": unavailable\n\n"), true),
        };
        if wrote.is_err() || writer.flush().is_err() || is_failed {
            break;
        }
    }
    Ok(())
}
