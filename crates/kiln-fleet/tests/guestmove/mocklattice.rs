//! Loopback HTTP/1.1 mock Lattice `/v1/guest-reconnect/handoff` server enforcing
//! monotonic `(epoch, placement_fence)` watermarks per `(attempt, session)`.

use std::io::{Read as _, Write as _};

const LATTICE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
const LATTICE_CONN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Debug)]
struct ServerState {
    watermarks: std::collections::BTreeMap<String, (u64, u64)>,
    recorded: Vec<kiln_fleet::guest_move::LatticeReconnectHandoffRequest>,
    latest_by_plan:
        std::collections::BTreeMap<String, kiln_fleet::guest_move::LatticeReconnectHandoffResponse>,
}

pub struct MockLatticeServer {
    pub addr: std::net::SocketAddr,
    state: std::sync::Arc<std::sync::Mutex<ServerState>>,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockLatticeServer {
    pub fn start() -> Result<Self, String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("cannot bind mock Lattice server: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("cannot read mock Lattice local_addr: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("cannot set mock Lattice listener nonblocking: {e}"))?;

        let state = std::sync::Arc::new(std::sync::Mutex::new(ServerState {
            watermarks: std::collections::BTreeMap::new(),
            recorded: Vec::new(),
            latest_by_plan: std::collections::BTreeMap::new(),
        }));
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let state_bg = std::sync::Arc::clone(&state);
        let shutdown_bg = std::sync::Arc::clone(&shutdown);

        let handle = std::thread::spawn(move || {
            while !shutdown_bg.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_connection(stream, &state_bg);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(LATTICE_POLL_INTERVAL);
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            state,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn endpoint_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn seed_watermark(
        &self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
        epoch: u64,
        placement_fence: u64,
    ) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "mock Lattice state lock poisoned".to_owned())?;
        guard.watermarks.insert(
            format!("{}:{}", attempt.as_str(), session.as_str()),
            (epoch, placement_fence),
        );
        Ok(())
    }

    pub fn recorded_handoffs(
        &self,
    ) -> Result<Vec<kiln_fleet::guest_move::LatticeReconnectHandoffRequest>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "mock Lattice state lock poisoned".to_owned())?;
        Ok(guard.recorded.clone())
    }
}

impl Drop for MockLatticeServer {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut stream: std::net::TcpStream,
    state: &std::sync::Arc<std::sync::Mutex<ServerState>>,
) -> Result<(), String> {
    stream
        .set_nonblocking(false)
        .map_err(|e| format!("set_nonblocking failed: {e}"))?;
    stream
        .set_read_timeout(Some(LATTICE_CONN_TIMEOUT))
        .map_err(|e| format!("set_read_timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(LATTICE_CONN_TIMEOUT))
        .map_err(|e| format!("set_write_timeout failed: {e}"))?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4_096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        if let Some(end) = header_end
            && raw.len() >= end.saturating_add(content_len)
        {
            break;
        }
        let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if let Some(slice) = buf.get(..n) {
            raw.extend_from_slice(slice);
        }
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos.saturating_add(4);
            let hdr_text = String::from_utf8_lossy(raw.get(..end).unwrap_or(&[]));
            for line in hdr_text.split("\r\n") {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                    && let Ok(parsed) = v.trim().parse::<usize>()
                {
                    content_len = parsed;
                }
            }
            header_end = Some(end);
        }
    }

    let Some(end) = header_end else {
        return Ok(());
    };
    let head = String::from_utf8_lossy(raw.get(..end).unwrap_or(&[]));
    let request_line = head.split("\r\n").next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let body = raw
        .get(end..end.saturating_add(content_len).min(raw.len()))
        .unwrap_or(&[]);

    let (status, reason, reply_body) = match (method, path) {
        ("POST", kiln_fleet::guest_move::LATTICE_RECONNECT_HANDOFF_PATH) => {
            handle_handoff(body, state)?
        }
        ("GET", p) if p.starts_with(kiln_fleet::guest_move::LATTICE_RECONNECT_STATUS_PATH) => {
            handle_status(p, state)?
        }
        _ => (404, "Not Found", b"{\"error\":\"not_found\"}".to_vec()),
    };

    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply_body.len()
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(&reply_body).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn handle_handoff(
    body: &[u8],
    state: &std::sync::Arc<std::sync::Mutex<ServerState>>,
) -> Result<(u16, &'static str, Vec<u8>), String> {
    let req: kiln_fleet::guest_move::LatticeReconnectHandoffRequest =
        match serde_json::from_slice(body) {
            Ok(req) => req,
            Err(err) => {
                return Ok((
                    400,
                    "Bad Request",
                    format!("{{\"error\":\"malformed_handoff: {err}\"}}").into_bytes(),
                ));
            }
        };
    let mut guard = state
        .lock()
        .map_err(|_| "mock Lattice state lock poisoned".to_owned())?;
    let key = format!("{}:{}", req.attempt.as_str(), req.session.as_str());
    let proposed = (req.target_epoch, req.placement_fence);
    if req.target_epoch <= req.source_epoch {
        return Ok((
            409,
            "Conflict",
            b"{\"error\":\"guest_move_stale_fence: target_epoch <= source_epoch\"}".to_vec(),
        ));
    }
    if let Some(&(committed_epoch, committed_fence)) = guard.watermarks.get(&key)
        && proposed <= (committed_epoch, committed_fence)
    {
        return Ok((
            409,
            "Conflict",
            format!(
                "{{\"error\":\"guest_move_stale_fence: ({},{}) <= ({committed_epoch},{committed_fence})\"}}",
                proposed.0, proposed.1
            )
            .into_bytes(),
        ));
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"mock.lattice.reconnect.v1\0");
    hasher.update(req.plan.as_str().as_bytes());
    hasher.update(req.session.as_str().as_bytes());
    hasher.update(&req.target_epoch.to_be_bytes());
    hasher.update(&req.placement_fence.to_be_bytes());
    let reconnect_id = kiln_types::ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|e| format!("{e:?}"))?;
    let reply = kiln_fleet::guest_move::LatticeReconnectHandoffResponse {
        plan: req.plan.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        epoch: req.target_epoch,
        placement_fence: req.placement_fence,
        reconnect_id,
    };
    guard.watermarks.insert(key, proposed);
    guard
        .latest_by_plan
        .insert(req.plan.as_str().to_owned(), reply.clone());
    guard.recorded.push(req);
    let bytes = serde_json::to_vec(&reply).map_err(|e| e.to_string())?;
    Ok((200, "OK", bytes))
}

fn handle_status(
    path: &str,
    state: &std::sync::Arc<std::sync::Mutex<ServerState>>,
) -> Result<(u16, &'static str, Vec<u8>), String> {
    let plan_id = path
        .split('?')
        .nth(1)
        .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("plan=")))
        .unwrap_or("");
    let guard = state
        .lock()
        .map_err(|_| "mock Lattice state lock poisoned".to_owned())?;
    if let Some(reply) = guard.latest_by_plan.get(plan_id) {
        let bytes = serde_json::to_vec(reply).map_err(|e| e.to_string())?;
        return Ok((200, "OK", bytes));
    }
    Ok((404, "Not Found", b"{\"error\":\"not_connected\"}".to_vec()))
}
