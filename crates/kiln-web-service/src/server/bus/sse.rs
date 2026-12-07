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
