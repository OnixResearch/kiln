//! Server-Sent Events framing, connection loop, and loopback TCP listener.

use std::io::Write;

const ACCEPT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);
const DISCONNECT_POLL_MS: u64 = 200;
const DISCONNECT_POLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(DISCONNECT_POLL_MS);
const KEEPALIVE_MS: u64 = 15_000;
const FLEET_HEARTBEAT_MS: u64 = 4_000;
const MAX_STREAMS: usize = 32;

struct StreamSpec<'a> {
    initial_bytes: &'a [u8],
    keepalive_comment: &'a [u8],
    keepalive_interval_ms: u64,
    stop: &'a std::sync::atomic::AtomicBool,
}

fn ci_live_snapshot_payload(
    ci: &mut crate::pipeline::seed::Bundle,
    principal: &kiln_web_service::access::Principal,
) -> crate::app::Result<(u64, String)> {
    ci.poll()?;
    let resp = ci
        .engine
        .api_as("GET", "/api/live?after=0", &[], principal)?;
    if !(200..300).contains(&resp.status) {
        return Err("CI live snapshot unavailable".into());
    }
    let text = String::from_utf8(resp.body)?;
    let data = text
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .ok_or("CI live snapshot lacked data frame")?
        .to_owned();
    let parsed: serde_json::Value = serde_json::from_str(&data)?;
    let version = parsed
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Ok((version, data))
}

pub(crate) fn build_events_initial_frames(
    workspace: &mut crate::app::runtime::Workspace,
    channels: crate::app::net::query::EventChannels,
    principal: &kiln_web_service::access::Principal,
) -> crate::app::Result<Vec<(&'static str, String)>> {
    let now = crate::app::now_ms()?;
    let (ci_version, ci_data) = ci_live_snapshot_payload(&mut workspace.ci, principal)?;
    let fleet_version = crate::data::fleet::nodes::version();
    let channel_names: Vec<&'static str> = [
        channels.is_ci.then_some("ci"),
        channels.is_fleet.then_some("fleet"),
        channels.is_cairn.then_some("cairn"),
        channels.is_attention.then_some("attention"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let ready = serde_json::json!({
        "synthetic": true,
        "schema": crate::data::EVENT_HUB_SCHEMA,
        "channels": channel_names,
        "fleet_configured": true,
        "cairn_configured": true,
        "ci_version": ci_version,
        "fleet_version": fleet_version,
    })
    .to_string();
    let mut frames = Vec::with_capacity(4);
    frames.push(("ready", ready));
    if channels.is_ci {
        frames.push(("ci", ci_data));
    }
    if channels.is_fleet {
        frames.push((
            "fleet",
            crate::data::fleet::nodes::snapshot_json(now).to_string(),
        ));
    }
    if channels.is_ci {
        let repos_event = serde_json::json!({
            "synthetic": true,
            "invalidated": false,
            "version": crate::data::repos::digest(now),
        })
        .to_string();
        frames.push(("repositories", repos_event));
    }
    Ok(frames)
}

pub(crate) fn format_frames(frames: &[(&'static str, String)]) -> Vec<u8> {
    let chunks: Vec<String> = frames
        .iter()
        .map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"))
        .collect();
    chunks.concat().into_bytes()
}

fn is_tcp_peer_disconnected(stream: &std::net::TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut peek_buf = [0u8; 1];
    let is_disconnected = match stream.peek(&mut peek_buf) {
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
    };
    if let Err(cause) = stream.set_nonblocking(false) {
        eprintln!("Example stream blocking reset failed: {cause}");
        return true;
    }
    is_disconnected
}

fn stream_events(mut stream: std::net::TcpStream, spec: &StreamSpec<'_>) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(crate::app::net::http::REQUEST_DEADLINE))?;
    write!(
        stream,
        "HTTP/1.1 200 Example\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'\r\n\r\n"
    )?;
    stream.write_all(spec.initial_bytes)?;
    stream.flush()?;

    let mut elapsed_ms: u64 = 0;
    while !spec.stop.load(std::sync::atomic::Ordering::Acquire) {
        if is_tcp_peer_disconnected(&stream) {
            break;
        }
        if elapsed_ms >= spec.keepalive_interval_ms {
            if stream
                .set_write_timeout(Some(crate::app::net::http::REQUEST_DEADLINE))
                .is_err()
                || stream.write_all(spec.keepalive_comment).is_err()
                || stream.flush().is_err()
            {
                break;
            }
            elapsed_ms = 0;
        }
        std::thread::sleep(DISCONNECT_POLL_INTERVAL);
        elapsed_ms = elapsed_ms.saturating_add(DISCONNECT_POLL_MS);
    }
    Ok(())
}

fn send_or_log(stream: &mut std::net::TcpStream, response: kiln_web_service::engine::ApiResponse) {
    if let Err(cause) = crate::app::net::http::respond(stream, response) {
        eprintln!("Example response disconnected: {cause}");
    }
}

struct StreamPool {
    handles: Vec<std::thread::JoinHandle<()>>,
}

fn spawn_stream(
    mut stream: std::net::TcpStream,
    req_path: &str,
    initial: Vec<u8>,
    pool: &mut StreamPool,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    pool.handles.retain(|handle| !handle.is_finished());
    if pool.handles.len() >= MAX_STREAMS {
        send_or_log(
            &mut stream,
            crate::app::error(503, "Too many concurrent event streams"),
        );
        return;
    }
    let (keepalive, interval_ms) = if req_path == "/api/events" {
        (b": keepalive\n\n".as_slice(), KEEPALIVE_MS)
    } else {
        (b": heartbeat\n\n".as_slice(), FLEET_HEARTBEAT_MS)
    };
    let stop_flag = std::sync::Arc::clone(stop);
    pool.handles.push(std::thread::spawn(move || {
        let spec = StreamSpec {
            initial_bytes: &initial,
            keepalive_comment: keepalive,
            keepalive_interval_ms: interval_ms,
            stop: &stop_flag,
        };
        if let Err(cause) = stream_events(stream, &spec) {
            eprintln!("Example event stream ended: {cause}");
        }
    }));
}

fn handle_connection(
    mut stream: std::net::TcpStream,
    authority: &str,
    workspace: &mut crate::app::runtime::Workspace,
    pool: &mut StreamPool,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    if let Err(cause) = stream.set_nonblocking(false) {
        eprintln!("Example socket mode failed: {cause}");
        return;
    }
    let req = match crate::app::net::http::request(&stream, authority) {
        Ok(req) => req,
        Err(response) => {
            send_or_log(&mut stream, response);
            return;
        }
    };
    let req_path = req.target.split('?').next().unwrap_or("");
    let is_stream_route =
        req.method == "GET" && matches!(req_path, "/api/events" | "/api/fleet/events");
    match workspace.route(&req) {
        Ok(response) if is_stream_route && response.status == 200 => {
            spawn_stream(stream, req_path, response.body, pool, stop);
        }
        Ok(response) => send_or_log(&mut stream, response),
        Err(cause) => {
            eprintln!("Example request failed: {cause}");
            send_or_log(
                &mut stream,
                crate::app::error(
                    503,
                    "Local example request failed; no fallback data was substituted",
                ),
            );
        }
    }
}

pub(crate) fn serve_listener(
    listener: std::net::TcpListener,
    authority: &str,
    workspace: &mut crate::app::runtime::Workspace,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> crate::app::Result {
    listener.set_nonblocking(true)?;
    let mut pool = StreamPool {
        handles: Vec::with_capacity(MAX_STREAMS),
    };
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                handle_connection(stream, authority, workspace, &mut pool, stop);
            }
            Err(cause) if cause.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_INTERVAL);
            }
            Err(cause) => return Err(cause.into()),
        }
    }
    for handle in pool.handles {
        if handle.join().is_err() {
            eprintln!("Example event stream thread exited unexpectedly");
        }
    }
    Ok(())
}
