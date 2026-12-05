use std::io::Read as _;

pub(crate) fn is_tls_peer_disconnected(
    stream: &mut rustls::StreamOwned<
        rustls::ServerConnection,
        crate::server::wire::syncio::DeadlineStream,
    >,
) -> bool {
    if stream.get_ref().stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut peek_buf = [0u8; 1];
    let is_disconnected = match stream.get_ref().stream.peek(&mut peek_buf) {
        Ok(0) => true,
        Ok(_) => {
            let mut drain = [0u8; 64];
            match stream.read(&mut drain) {
                Ok(0) => true,
                Ok(_) => false,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    false
                }
                Err(_) => true,
            }
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            ) =>
        {
            false
        }
        Err(_) => true,
    };
    if stream.get_ref().stream.set_nonblocking(false).is_err() {
        return true;
    }
    is_disconnected
}

pub(crate) fn parse_channels(target: &str) -> Result<[bool; 4], ()> {
    let Some((_, query)) = target.split_once('?') else {
        return Ok([true, true, true, true]);
    };
    let value = query.strip_prefix("channels=").ok_or(())?;
    if value.is_empty() || value.contains('&') {
        return Err(());
    }
    let mut channels = [false; 4];
    for item in value.split(',') {
        match item {
            "ci" => channels[super::model::CHANNEL_CI] = true,
            "fleet" => channels[super::model::CHANNEL_FLEET] = true,
            "cairn" => channels[super::model::CHANNEL_CAIRN] = true,
            "attention" => channels[super::model::CHANNEL_ATTENTION] = true,
            _ => return Err(()),
        }
    }
    Ok(channels)
}

pub(crate) fn write_frame<W: std::io::Write>(
    writer: &mut W,
    event: &str,
    data: &[u8],
) -> std::io::Result<()> {
    let text = std::str::from_utf8(data)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "non-utf8 event"))?;
    write!(writer, "event: {event}\ndata: {text}\n\n")
}

pub(crate) fn next_subscription_event(
    sub: &super::fanout::EventSubscription<'_>,
) -> Option<Option<super::model::BroadcastEvent>> {
    let Ok(mut q) = sub.queue.0.lock() else {
        return None;
    };
    if q.events.is_empty() && !q.closed {
        let (guard, _) = sub
            .queue
            .1
            .wait_timeout(q, super::model::SSE_DISCONNECT_POLL_INTERVAL)
            .unwrap_or_else(|e| e.into_inner());
        q = guard;
    }
    if q.closed {
        return None;
    }
    Some(q.events.pop_front())
}

pub(crate) fn event_after(target: &str) -> Result<Option<String>, ()> {
    let Some((_, query)) = target.split_once('?') else {
        return Ok(None);
    };
    let mut after = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').ok_or(())?;
        if name != "after"
            || after.is_some()
            || value.len() != 64
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(());
        }
        after = Some(value.to_owned());
    }
    Ok(after)
}

// r[impl kiln.web.multiplexed_sse_events]
pub(crate) fn events_stream<S: std::io::Read + std::io::Write>(
    stream: &mut S,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    let principal = match crate::server::wire::syncio::authenticate_http(request, context) {
        Ok(Some(principal)) => principal,
        Ok(None) => {
            return crate::server::wire::framing::write_response(
                stream,
                crate::server::wire::framing::error_response(401, "unauthorized"),
            );
        }
        Err(response) => return crate::server::wire::framing::write_response(stream, response),
    };
    if principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                403,
                "events_forbidden",
            ),
        );
    }
    if let Err((status, code)) = crate::server::dispatch::bridge::api_admission(
        request,
        &context.profile.origin,
        Some(&principal),
    ) {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                status,
                code,
            ),
        );
    }
    let Ok(channels) = parse_channels(&request.target) else {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::wire::framing::error_response(400, "events_query_invalid"),
        );
    };
    let Some(hub) = context.events else {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::wire::framing::error_response(503, "events_unavailable"),
        );
    };
    pump_events_stream(stream, context, hub, channels, is_disconnected)
}

fn pump_events_stream<S: std::io::Read + std::io::Write>(
    stream: &mut S,
    context: &crate::server::boot::runtime::Context<'_>,
    hub: &super::fanout::EventHub,
    channels: [bool; 4],
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    let (sub, initial) = hub.subscribe(channels);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n{}\r\n",
        crate::server::boot::runtime::SECURITY_HEADERS
    )?;
    let channel_names: Vec<&'static str> = [
        channels[super::model::CHANNEL_CI].then_some("ci"),
        channels[super::model::CHANNEL_FLEET].then_some("fleet"),
        channels[super::model::CHANNEL_CAIRN].then_some("cairn"),
        channels[super::model::CHANNEL_ATTENTION].then_some("attention"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let ready_payload = serde_json::json!({
        "schema": super::model::EVENT_HUB_SCHEMA,
        "channels": channel_names,
        "fleet_configured": context.fleet.is_some(),
        "cairn_configured": context.implementation_work.is_some(),
        "ci_version": initial.ci_version,
        "fleet_version": initial.fleet_version,
    })
    .to_string()
    .into_bytes();
    write_frame(stream, "ready", &ready_payload)?;
    for event in initial.events {
        write_frame(stream, event.event_name(), event.payload())?;
    }
    stream.flush()?;

    let deadline_ms = crate::host::mono_ms()
        .checked_add(super::model::SSE_STREAM_LIFETIME_MS)
        .ok_or_else(|| std::io::Error::other("stream deadline invalid"))?;
    let mut last_keepalive_ms = crate::host::mono_ms();
    while crate::host::mono_ms() < deadline_ms
        && !context.stop.load(std::sync::atomic::Ordering::Acquire)
    {
        if is_disconnected(stream) {
            break;
        }
        let Some(next_event) = next_subscription_event(&sub) else {
            break;
        };
        if let Some(event) = next_event {
            if write_frame(stream, event.event_name(), event.payload()).is_err()
                || stream.flush().is_err()
            {
                break;
            }
            last_keepalive_ms = crate::host::mono_ms();
        } else if crate::host::mono_ms().saturating_sub(last_keepalive_ms)
            >= super::model::SSE_KEEPALIVE_INTERVAL_MS
        {
            if stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err() {
                break;
            }
            last_keepalive_ms = crate::host::mono_ms();
        }
    }
    Ok(())
}

/// Bounded heartbeat/poll interval for `GET /api/cockpit/events` SSE streams.
pub(crate) const COCKPIT_SSE_HEARTBEAT_INTERVAL_MS: u64 = 5_000;

/// Serialized typed SSE payloads for one cockpit telemetry snapshot.
pub(crate) struct CockpitEventFrames {
    pub(crate) mantle_status: String,
    pub(crate) fleet_summary: String,
    pub(crate) heartbeat: String,
}

/// Builds the typed JSON payloads (`mantle_status`, `fleet_summary`, `heartbeat`) for
/// `GET /api/cockpit/events`.
pub(crate) fn build_cockpit_event_frames(
    mantle: &crate::mantle::core::MantleStatus,
    fleet_configured: bool,
    ci_version: u64,
    fleet_version: Option<&str>,
    observed_at_ms: u64,
) -> CockpitEventFrames {
    let mantle_status = serde_json::to_string(mantle).unwrap_or_else(|_| "{}".to_owned());
    let builders_online = mantle.builder_pool.iter().filter(|b| b.online).count();
    let fleet_summary = serde_json::json!({
        "schema": "kiln.cockpit-fleet-summary.v1",
        "fleet_configured": fleet_configured,
        "ci_version": ci_version,
        "fleet_version": fleet_version,
        "builders_online": builders_online,
        "builders_total": mantle.builder_pool.len(),
        "enrolled_projects": mantle.enrolled_projects.len(),
        "observed_at_ms": observed_at_ms,
    })
    .to_string();
    let heartbeat = serde_json::json!({
        "schema": "kiln.cockpit-heartbeat.v1",
        "observed_at_ms": observed_at_ms,
        "mantle_healthy": mantle.available && mantle.doctor_ok,
    })
    .to_string();
    CockpitEventFrames {
        mantle_status,
        fleet_summary,
        heartbeat,
    }
}

/// Serialize one [`crate::pulse::core::FleetPulseSnapshot`] as a single-line JSON SSE payload.
pub(crate) fn encode_fleet_pulse_payload(pulse: &crate::pulse::core::FleetPulseSnapshot) -> String {
    serde_json::to_string(pulse).unwrap_or_else(|_| "{}".to_owned())
}

/// One-shot / direct-dispatch handler for `GET /api/cockpit/events`.
pub(crate) fn cockpit_events_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            Some(principal),
            403,
            "cockpit_events_forbidden",
        );
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "cockpit_events_get_only");
    }
    let observed_at_ms = crate::host::wall_ms();
    let mantle = context.mantle.status_snapshot(context.fleet);
    let pulse = crate::pulse::collect_pulse_snapshot(context.fleet, &mantle, observed_at_ms);
    let pulse_payload = encode_fleet_pulse_payload(&pulse);
    let (ci_version, fleet_version) = context
        .events
        .map_or((0, None), super::fanout::EventHub::versions_snapshot);
    let frames = build_cockpit_event_frames(
        &mantle,
        context.fleet.is_some(),
        ci_version,
        fleet_version.as_deref(),
        observed_at_ms,
    );
    let mut body = Vec::new();
    let _ = write_frame(&mut body, "mantle_status", frames.mantle_status.as_bytes());
    let _ = write_frame(&mut body, "fleet_summary", frames.fleet_summary.as_bytes());
    let _ = write_frame(
        &mut body,
        crate::pulse::PULSE_SSE_EVENT,
        pulse_payload.as_bytes(),
    );
    let _ = write_frame(&mut body, "heartbeat", frames.heartbeat.as_bytes());
    crate::engine::ApiResponse {
        status: 200,
        content_type: "text/event-stream; charset=utf-8",
        body,
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}

/// Live synchronous TLS SSE stream handler for `GET /api/cockpit/events`.
pub(crate) fn cockpit_events_stream<S: std::io::Read + std::io::Write>(
    stream: &mut S,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    is_disconnected: &mut dyn FnMut(&mut S) -> bool,
) -> std::io::Result<()> {
    let principal = match crate::server::wire::syncio::authenticate_http(request, context) {
        Ok(Some(principal)) => principal,
        Ok(None) => {
            return crate::server::wire::framing::write_response(
                stream,
                crate::server::wire::framing::error_response(401, "unauthorized"),
            );
        }
        Err(response) => return crate::server::wire::framing::write_response(stream, response),
    };
    if principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                403,
                "cockpit_events_forbidden",
            ),
        );
    }
    if let Err((status, code)) = crate::server::dispatch::bridge::api_admission(
        request,
        &context.profile.origin,
        Some(&principal),
    ) {
        return crate::server::wire::framing::write_response(
            stream,
            crate::server::dispatch::bridge::denied(
                request,
                context,
                Some(&principal),
                status,
                code,
            ),
        );
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n{}\r\n",
        crate::server::boot::runtime::SECURITY_HEADERS
    )?;
    let initial_observed_ms = crate::host::wall_ms();
    let initial_mantle = context.mantle.status_snapshot(context.fleet);
    let initial_pulse =
        crate::pulse::collect_pulse_snapshot(context.fleet, &initial_mantle, initial_observed_ms);
    let initial_pulse_payload = encode_fleet_pulse_payload(&initial_pulse);
    let (ci_version, fleet_version) = context
        .events
        .map_or((0, None), super::fanout::EventHub::versions_snapshot);
    let initial_frames = build_cockpit_event_frames(
        &initial_mantle,
        context.fleet.is_some(),
        ci_version,
        fleet_version.as_deref(),
        initial_observed_ms,
    );
    write_frame(
        stream,
        "mantle_status",
        initial_frames.mantle_status.as_bytes(),
    )?;
    write_frame(
        stream,
        "fleet_summary",
        initial_frames.fleet_summary.as_bytes(),
    )?;
    write_frame(
        stream,
        crate::pulse::PULSE_SSE_EVENT,
        initial_pulse_payload.as_bytes(),
    )?;
    write_frame(stream, "heartbeat", initial_frames.heartbeat.as_bytes())?;
    stream.flush()?;

    let mut last_mantle_payload = initial_frames.mantle_status;
    let deadline_ms = crate::host::mono_ms()
        .checked_add(super::model::SSE_STREAM_LIFETIME_MS)
        .ok_or_else(|| std::io::Error::other("stream deadline invalid"))?;
    let mut last_tick_ms = crate::host::mono_ms();
    while crate::host::mono_ms() < deadline_ms
        && !context.stop.load(std::sync::atomic::Ordering::Acquire)
    {
        if is_disconnected(stream) {
            break;
        }
        std::thread::sleep(super::model::SSE_DISCONNECT_POLL_INTERVAL);
        if crate::host::mono_ms().saturating_sub(last_tick_ms) < COCKPIT_SSE_HEARTBEAT_INTERVAL_MS {
            continue;
        }
        last_tick_ms = crate::host::mono_ms();
        let tick_observed_ms = crate::host::wall_ms();
        let mantle = context.mantle.status_snapshot(context.fleet);
        let pulse = crate::pulse::collect_pulse_snapshot(context.fleet, &mantle, tick_observed_ms);
        let pulse_payload = encode_fleet_pulse_payload(&pulse);
        let (ci_ver, fleet_ver) = context
            .events
            .map_or((0, None), super::fanout::EventHub::versions_snapshot);
        let frames = build_cockpit_event_frames(
            &mantle,
            context.fleet.is_some(),
            ci_ver,
            fleet_ver.as_deref(),
            tick_observed_ms,
        );
        if frames.mantle_status != last_mantle_payload {
            if write_frame(stream, "mantle_status", frames.mantle_status.as_bytes()).is_err() {
                break;
            }
            last_mantle_payload = frames.mantle_status;
        }
        if write_frame(stream, "fleet_summary", frames.fleet_summary.as_bytes()).is_err()
            || write_frame(
                stream,
                crate::pulse::PULSE_SSE_EVENT,
                pulse_payload.as_bytes(),
            )
            .is_err()
            || write_frame(stream, "heartbeat", frames.heartbeat.as_bytes()).is_err()
            || stream.flush().is_err()
        {
            break;
        }
    }
    Ok(())
}
