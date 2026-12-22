//! Live HTTP/Unix-socket `LatticeGuestReconnectPort` client for `kiln-fleet`.
//!
//! Executes monotonic `(epoch, placement_fence)` session handoffs against
//! Lattice's `POST /v1/guest-reconnect/handoff` endpoint and fails closed on
//! stale fence/epoch tuples, HTTP errors, timeouts, or malformed replies.

use std::io::{Read, Write};

pub const LATTICE_RECONNECT_HANDOFF_SCHEMA: &str = "kiln.lattice.guest-reconnect-handoff.v1";
pub const LATTICE_RECONNECT_HANDOFF_PATH: &str = "/v1/guest-reconnect/handoff";
pub const LATTICE_RECONNECT_STATUS_PATH: &str = "/v1/guest-reconnect/status";
pub const DEFAULT_LATTICE_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const MAX_LATTICE_RESPONSE_BYTES: usize = 64 * 1_024;

/// Aspen-native private-fabric transport endpoint for a live Lattice guest-reconnect server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LatticeReconnectTarget {
    Tcp(std::net::SocketAddr),
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

impl LatticeReconnectTarget {
    /// Parse a configured Aspen-native private-fabric endpoint string
    /// (`http://<aspen-ip>:<port>` or `unix:///abs/path.sock`).
    ///
    /// Admits loopback, direct-LAN/Thunderbolt RFC 1918 (`10.0.0.0/8`,
    /// `172.16.0.0/12`, `192.168.0.0/16`), Aspen RFC 4193 ULA IPv6 (`fd00::/8`,
    /// excluding Tailscale's `fd7a:115c:a1e0::/48`), and local Unix domain sockets.
    /// Rejects Tailscale CGNAT (`100.64.0.0/10`), `*.ts.net`, and public WAN IPs fail-closed.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err("guest_move_config: lattice_reconnect_endpoint must be non-empty".into());
        }
        if let Some(rest) = trimmed.strip_prefix("http://") {
            let host_port = rest.trim_end_matches('/');
            let addr = kiln_fleet_core::guest_move::parse_aspen_native_http_reconnect_addr(
                trimmed, host_port,
            )?;
            return Ok(Self::Tcp(addr));
        }
        #[cfg(unix)]
        if let Some(path_str) = trimmed.strip_prefix("unix://") {
            let path = std::path::PathBuf::from(path_str);
            super::bundle::guard::validate_clean_root_path(&path, "lattice_reconnect_endpoint")?;
            return Ok(Self::Unix(path));
        }
        Err(format!(
            "guest_move_config: unsupported lattice_reconnect_endpoint '{trimmed}' (expected http://<aspen-ip>:<port> or unix:///abs/path)"
        ))
    }
}

/// Wire request sent to `POST /v1/guest-reconnect/handoff`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeReconnectHandoffRequest {
    pub schema: String,
    pub plan: kiln_types::ContentId,
    pub attempt: kiln_types::ContentId,
    pub session: kiln_types::ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub source_epoch: u64,
    pub target_epoch: u64,
    pub placement_fence: u64,
    pub grant_id: kiln_types::ContentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_endpoint: Option<kiln_fleet_core::guest_move::GuestOverlayEndpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_handoff_digest: Option<kiln_types::ContentId>,
}

/// Wire response returned by `POST /v1/guest-reconnect/handoff` or status query.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeReconnectHandoffResponse {
    pub plan: kiln_types::ContentId,
    pub attempt: kiln_types::ContentId,
    pub session: kiln_types::ContentId,
    pub epoch: u64,
    pub placement_fence: u64,
    pub reconnect_id: kiln_types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum WireTransportError {
    BeforeSend(String),
    AfterSend(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ParsedHeaders {
    header_end: usize,
    status: u16,
    content_length: Option<usize>,
    is_chunked: bool,
}

#[cfg(unix)]
pub(super) fn verify_unix_socket_path(path: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt as _;
    super::bundle::guard::validate_clean_root_path(path, "unix_socket")?;
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("unix socket missing or unreadable {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("refusing symlink unix socket {}", path.display()));
    }
    if !meta.file_type().is_socket() {
        return Err(format!(
            "path {} is not a unix domain socket",
            path.display()
        ));
    }
    Ok(())
}

/// Live Lattice guest-reconnect adapter wired into [`super::CloudHypervisorGuestMoveProvider`].
#[derive(Clone, Debug)]
pub struct LiveLatticeGuestReconnectAdapter {
    target: LatticeReconnectTarget,
    io_timeout: std::time::Duration,
    max_response_bytes: usize,
    committed_watermarks: std::collections::BTreeMap<String, (u64, u64)>,
}

impl LiveLatticeGuestReconnectAdapter {
    #[must_use]
    pub fn new(target: LatticeReconnectTarget) -> Self {
        Self {
            target,
            io_timeout: DEFAULT_LATTICE_IO_TIMEOUT,
            max_response_bytes: MAX_LATTICE_RESPONSE_BYTES,
            committed_watermarks: std::collections::BTreeMap::new(),
        }
    }

    pub fn from_endpoint_str(raw: &str) -> Result<Self, String> {
        Ok(Self::new(LatticeReconnectTarget::parse(raw)?))
    }

    #[must_use]
    pub const fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    pub fn check_available(&self) -> Result<(), String> {
        match &self.target {
            LatticeReconnectTarget::Tcp(addr) => {
                kiln_fleet_core::guest_move::validate_aspen_native_reconnect_socket_addr(*addr)
                    .map_err(|cause| format!("fleet_placement_unavailable: {cause}"))
            }
            #[cfg(unix)]
            LatticeReconnectTarget::Unix(path) => verify_unix_socket_path(path)
                .map_err(|cause| format!("fleet_placement_unavailable: {cause}")),
        }
    }

    /// Latest committed `(epoch, placement_fence)` watermark for `(attempt, session)`.
    #[must_use]
    pub fn committed_watermark(
        &self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
    ) -> Option<(u64, u64)> {
        let key = watermark_key(attempt, session);
        self.committed_watermarks.get(&key).copied()
    }

    /// Seed a committed `(epoch, placement_fence)` watermark so stale or regressive
    /// handoffs fail closed immediately.
    pub fn record_committed_watermark(
        &mut self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
        epoch: u64,
        placement_fence: u64,
    ) {
        let key = watermark_key(attempt, session);
        let entry = self.committed_watermarks.entry(key).or_insert((0, 0));
        if (epoch, placement_fence) > *entry {
            *entry = (epoch, placement_fence);
        }
    }

    /// Execute monotonic `(epoch, placement_fence)` handoff against Lattice's
    /// `POST /v1/guest-reconnect/handoff`.
    pub fn handoff(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        overlay_endpoint: Option<kiln_fleet_core::guest_move::GuestOverlayEndpoint>,
        coding_agent_handoff_digest: Option<kiln_types::ContentId>,
    ) -> Result<
        super::wire::ProviderStepReply<kiln_fleet_core::guest_move::ReconnectConfirmation>,
        String,
    > {
        if grant.destination_placement_version <= plan.request.placement_version
            || grant.destination_placement_version != plan.target_placement_version
            || grant.fence != plan.request.fence
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: reconnect grant (epoch={}, fence={}) violates plan (target_epoch={}, fence={})",
                    grant.destination_placement_version,
                    grant.fence,
                    plan.target_placement_version,
                    plan.request.fence
                ),
            });
        }
        let key = watermark_key(&plan.request.attempt, &plan.request.session);
        let proposed = (grant.destination_placement_version, grant.fence);
        if let Some(&(committed_epoch, committed_fence)) = self.committed_watermarks.get(&key)
            && proposed <= (committed_epoch, committed_fence)
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: reconnect tuple (epoch={}, fence={}) does not advance past committed (epoch={committed_epoch}, fence={committed_fence})",
                    proposed.0, proposed.1
                ),
            });
        }
        if let Some(ep) = &overlay_endpoint
            && let Err(diag) = ep.validate()
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_overlay_invalid: {}: {}",
                    diag.code, diag.message
                ),
            });
        }

        let wire_req = LatticeReconnectHandoffRequest {
            schema: LATTICE_RECONNECT_HANDOFF_SCHEMA.to_owned(),
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            source_host: plan.source_host.clone(),
            destination_host: plan.request.destination.clone(),
            source_epoch: plan.request.placement_version,
            target_epoch: grant.destination_placement_version,
            placement_fence: grant.fence,
            grant_id: grant.grant_id.clone(),
            overlay_endpoint,
            coding_agent_handoff_digest,
        };
        let encoded = serde_json::to_vec(&wire_req).map_err(|e| e.to_string())?;
        let (status, body) =
            match self.send_http("POST", LATTICE_RECONNECT_HANDOFF_PATH, Some(&encoded)) {
                Ok(reply) => reply,
                Err(WireTransportError::BeforeSend(cause)) => {
                    return Ok(super::wire::ProviderStepReply::Failed { cause });
                }
                Err(WireTransportError::AfterSend(cause)) => {
                    return Ok(super::wire::ProviderStepReply::LostReply { cause });
                }
            };

        if !(200..=299).contains(&status) {
            let preview = String::from_utf8_lossy(&body);
            let trimmed = preview.trim();
            let cause = if trimmed.is_empty() {
                format!("lattice guest-reconnect handoff returned HTTP {status}")
            } else {
                format!("lattice guest-reconnect handoff returned HTTP {status}: {trimmed}")
            };
            return Ok(super::wire::ProviderStepReply::Failed { cause });
        }

        let parsed: LatticeReconnectHandoffResponse = match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return Ok(super::wire::ProviderStepReply::LostReply {
                    cause: format!("lattice guest-reconnect malformed JSON reply: {err}"),
                });
            }
        };
        if let Err(diag) = parsed.reconnect_id.validate() {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "lattice guest-reconnect invalid reconnect_id: {}",
                    diag.message
                ),
            });
        }
        if parsed.plan != plan.identity
            || parsed.attempt != plan.request.attempt
            || parsed.session != plan.request.session
            || parsed.epoch != grant.destination_placement_version
            || parsed.placement_fence != grant.fence
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: lattice reply tuple (epoch={}, fence={}) mismatched granted (epoch={}, fence={})",
                    parsed.epoch,
                    parsed.placement_fence,
                    grant.destination_placement_version,
                    grant.fence
                ),
            });
        }

        self.committed_watermarks.insert(key, proposed);
        Ok(super::wire::ProviderStepReply::Confirmed(
            kiln_fleet_core::guest_move::ReconnectConfirmation {
                plan: parsed.plan,
                attempt: parsed.attempt,
                session: parsed.session,
                epoch: parsed.epoch,
                reconnect_id: parsed.reconnect_id,
            },
        ))
    }

    pub fn reconcile_status(
        &self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String> {
        plan.identity
            .validate()
            .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;
        plan.request
            .session
            .validate()
            .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;
        let query = format!(
            "{LATTICE_RECONNECT_STATUS_PATH}?plan={}&session={}",
            plan.identity.as_str(),
            plan.request.session.as_str()
        );
        let (status, body) = match self.send_http("GET", &query, None) {
            Ok(reply) => reply,
            Err(WireTransportError::BeforeSend(cause) | WireTransportError::AfterSend(cause)) => {
                return Ok(
                    kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                        cause,
                    },
                );
            }
        };
        if status == 404 {
            return Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::Failed {
                    cause: "lattice reports restored guest session not connected".into(),
                },
            );
        }
        if !(200..=299).contains(&status) {
            return Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                    cause: format!("lattice status returned HTTP {status}"),
                },
            );
        }
        let parsed: LatticeReconnectHandoffResponse = match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return Ok(
                    kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                        cause: format!("lattice status malformed JSON: {err}"),
                    },
                );
            }
        };
        if let Err(diag) = parsed.reconnect_id.validate() {
            return Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                    cause: format!("lattice status invalid reconnect_id: {}", diag.message),
                },
            );
        }
        if parsed.plan != plan.identity
            || parsed.attempt != plan.request.attempt
            || parsed.session != plan.request.session
            || parsed.epoch != plan.target_placement_version
            || parsed.placement_fence != plan.request.fence
        {
            return Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                    cause: "guest_move_stale_fence: lattice status plan/attempt/session/epoch/fence mismatch".into(),
                },
            );
        }
        Ok(
            kiln_fleet_core::guest_move::GuestMoveReconcileObservation::Observed {
                evidence: parsed.reconnect_id,
            },
        )
    }

    fn send_http(
        &self,
        method: &str,
        target_path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), WireTransportError> {
        let payload = encode_http_request(method, target_path, json_body)?;
        match &self.target {
            LatticeReconnectTarget::Tcp(addr) => {
                kiln_fleet_core::guest_move::validate_aspen_native_reconnect_socket_addr(*addr)
                    .map_err(WireTransportError::BeforeSend)?;
                let mut stream = std::net::TcpStream::connect_timeout(addr, self.io_timeout)
                    .map_err(|e| {
                        WireTransportError::BeforeSend(format!(
                            "lattice tcp connect {addr} failed: {e}"
                        ))
                    })?;
                stream
                    .set_read_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        WireTransportError::BeforeSend(format!("lattice read timeout failed: {e}"))
                    })?;
                stream
                    .set_write_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        WireTransportError::BeforeSend(format!("lattice write timeout failed: {e}"))
                    })?;
                exchange_http(
                    &mut stream,
                    &payload,
                    method,
                    target_path,
                    self.max_response_bytes,
                )
            }
            #[cfg(unix)]
            LatticeReconnectTarget::Unix(path) => {
                verify_unix_socket_path(path).map_err(WireTransportError::BeforeSend)?;
                let mut stream = std::os::unix::net::UnixStream::connect(path).map_err(|e| {
                    WireTransportError::BeforeSend(format!(
                        "lattice unix connect {} failed: {e}",
                        path.display()
                    ))
                })?;
                stream
                    .set_read_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        WireTransportError::BeforeSend(format!("lattice read timeout failed: {e}"))
                    })?;
                stream
                    .set_write_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        WireTransportError::BeforeSend(format!("lattice write timeout failed: {e}"))
                    })?;
                exchange_http(
                    &mut stream,
                    &payload,
                    method,
                    target_path,
                    self.max_response_bytes,
                )
            }
        }
    }
}

fn watermark_key(attempt: &kiln_types::ContentId, session: &kiln_types::ContentId) -> String {
    format!("{}:{}", attempt.as_str(), session.as_str())
}

fn validate_http_token(value: &str, label: &str) -> Result<(), WireTransportError> {
    if value.is_empty()
        || value
            .bytes()
            .any(|b| b == b'\r' || b == b'\n' || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(WireTransportError::BeforeSend(format!(
            "http request {label} contains invalid control or whitespace characters"
        )));
    }
    Ok(())
}

fn encode_http_request(
    method: &str,
    target_path: &str,
    json_body: Option<&[u8]>,
) -> Result<Vec<u8>, WireTransportError> {
    validate_http_token(method, "method")?;
    validate_http_token(target_path, "target_path")?;
    let mut payload = Vec::new();
    match json_body {
        Some(body) => {
            let head = format!(
                "{method} {target_path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            payload.extend_from_slice(head.as_bytes());
            payload.extend_from_slice(body);
        }
        None => {
            let head = format!(
                "{method} {target_path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            payload.extend_from_slice(head.as_bytes());
        }
    }
    Ok(payload)
}

fn exchange_http<S: Read + Write>(
    stream: &mut S,
    payload: &[u8],
    method: &str,
    target_path: &str,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>), WireTransportError> {
    stream.write_all(payload).map_err(|e| {
        WireTransportError::AfterSend(format!("failed writing {method} {target_path}: {e}"))
    })?;
    stream.flush().map_err(|e| {
        WireTransportError::AfterSend(format!("failed flushing {method} {target_path}: {e}"))
    })?;

    let mut raw = Vec::with_capacity(max_response_bytes.min(4_096));
    let mut chunk = [0u8; 4_096];
    let mut parsed_headers: Option<ParsedHeaders> = None;

    loop {
        if let Some(headers) = parsed_headers
            && is_complete(&raw, headers)
        {
            break;
        }
        let remaining = max_response_bytes
            .saturating_add(1)
            .saturating_sub(raw.len());
        if remaining == 0 {
            return Err(WireTransportError::AfterSend(format!(
                "lattice response exceeded {max_response_bytes} bytes"
            )));
        }
        let to_read = remaining.min(chunk.len());
        let read_slice = chunk
            .get_mut(..to_read)
            .ok_or_else(|| WireTransportError::AfterSend("read slice bounds error".into()))?;
        let n = stream.read(read_slice).map_err(|e| {
            WireTransportError::AfterSend(format!(
                "lattice read failed for {method} {target_path}: {e}"
            ))
        })?;
        if n == 0 {
            break;
        }
        let received = read_slice
            .get(..n)
            .ok_or_else(|| WireTransportError::AfterSend("received slice bounds error".into()))?;
        raw.extend_from_slice(received);
        if raw.len() > max_response_bytes {
            return Err(WireTransportError::AfterSend(format!(
                "lattice response exceeded {max_response_bytes} bytes"
            )));
        }
        if parsed_headers.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let header_end = pos.saturating_add(4);
            let hdr = raw
                .get(..header_end)
                .ok_or_else(|| WireTransportError::AfterSend("header bounds error".into()))?;
            let headers = parse_headers(hdr, header_end).map_err(WireTransportError::AfterSend)?;
            if let Some(len) = headers.content_length
                && header_end.saturating_add(len) > max_response_bytes
            {
                return Err(WireTransportError::AfterSend(format!(
                    "lattice Content-Length {len} exceeds max {max_response_bytes}"
                )));
            }
            parsed_headers = Some(headers);
        }
    }

    let headers = parsed_headers.ok_or_else(|| {
        WireTransportError::AfterSend(format!(
            "lattice closed connection before complete HTTP headers for {method} {target_path}"
        ))
    })?;
    let body_slice = raw.get(headers.header_end..).unwrap_or(&[]);
    let body = if headers.is_chunked {
        decode_chunked_body(body_slice, max_response_bytes)
            .map_err(WireTransportError::AfterSend)?
    } else {
        match headers.content_length {
            Some(len) if body_slice.len() >= len => body_slice.get(..len).unwrap_or(&[]).to_vec(),
            Some(len) => {
                return Err(WireTransportError::AfterSend(format!(
                    "lattice truncated response body ({} < {len} bytes)",
                    body_slice.len()
                )));
            }
            None => body_slice.to_vec(),
        }
    };
    Ok((headers.status, body))
}

fn is_complete(raw: &[u8], headers: ParsedHeaders) -> bool {
    if headers.status == 204 || headers.status == 304 || (100..200).contains(&headers.status) {
        return true;
    }
    if headers.is_chunked {
        let body = raw.get(headers.header_end..).unwrap_or(&[]);
        return is_chunked_complete(body);
    }
    headers
        .content_length
        .is_some_and(|cl| raw.len() >= headers.header_end.saturating_add(cl))
}

fn is_chunked_complete(raw_body: &[u8]) -> bool {
    let mut cursor: usize = 0;
    loop {
        let Some(rest) = raw_body.get(cursor..) else {
            return false;
        };
        let Some(crlf_pos) = rest.windows(2).position(|w| w == b"\r\n") else {
            return false;
        };
        let Ok(size_line) = std::str::from_utf8(rest.get(..crlf_pos).unwrap_or(&[])) else {
            // Malformed header: stop reading so decode_chunked_body fails closed immediately.
            return true;
        };
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            return true;
        };
        cursor = cursor.saturating_add(crlf_pos).saturating_add(2);
        if chunk_len == 0 {
            return raw_body.len() >= cursor.saturating_add(2);
        }
        let Some(next_cursor) = cursor.checked_add(chunk_len).and_then(|c| c.checked_add(2)) else {
            return true;
        };
        if raw_body.len() < next_cursor {
            return false;
        }
        cursor = next_cursor;
    }
}

fn decode_chunked_body(raw_body: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut cursor: usize = 0;
    loop {
        let rest = raw_body
            .get(cursor..)
            .ok_or_else(|| "chunked body cursor out of bounds".to_owned())?;
        let Some(crlf_pos) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked transfer-encoding header line".to_owned());
        };
        let size_line = std::str::from_utf8(rest.get(..crlf_pos).unwrap_or(&[]))
            .map_err(|_| "chunked size line is not valid UTF-8".to_owned())?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("invalid chunked size '{size_hex}'"));
        }
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("chunked size overflow '{size_hex}'"))?;
        cursor = cursor.saturating_add(crlf_pos).saturating_add(2);
        if chunk_len == 0 {
            let tail = raw_body.get(cursor..).unwrap_or(&[]);
            if tail != b"\r\n" {
                return Err("malformed chunked terminator or unsupported trailers".to_owned());
            }
            break;
        }
        let next_len = out.len().saturating_add(chunk_len);
        if next_len > max_bytes {
            return Err(format!(
                "chunked response decoded size {next_len} exceeds max {max_bytes} bytes"
            ));
        }
        let data_end = cursor.saturating_add(chunk_len);
        let data = raw_body
            .get(cursor..data_end)
            .ok_or_else(|| "truncated chunked payload data".to_owned())?;
        out.extend_from_slice(data);
        let delim = raw_body
            .get(data_end..data_end.saturating_add(2))
            .ok_or_else(|| "missing CRLF after chunk payload".to_owned())?;
        if delim != b"\r\n" {
            return Err("invalid delimiter after chunk payload".to_owned());
        }
        cursor = data_end.saturating_add(2);
    }
    Ok(out)
}

fn parse_headers(header_bytes: &[u8], header_end: usize) -> Result<ParsedHeaders, String> {
    let text = std::str::from_utf8(header_bytes)
        .map_err(|_| "lattice HTTP headers not valid UTF-8".to_owned())?;
    let mut lines = text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "lattice HTTP missing status line".to_owned())?;
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "lattice HTTP missing version".to_owned())?;
    if !version.starts_with("HTTP/1.") {
        return Err(format!("lattice HTTP unsupported version '{version}'"));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| "lattice HTTP missing status code".to_owned())?;
    let status = status_str
        .parse::<u16>()
        .map_err(|_| format!("lattice HTTP invalid status '{status_str}'"))?;

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut saw_transfer_encoding = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let trimmed_name = name.trim();
            if trimmed_name.eq_ignore_ascii_case("content-length") {
                let val = value.trim();
                if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("lattice HTTP invalid Content-Length '{val}'"));
                }
                let parsed = val
                    .parse::<usize>()
                    .map_err(|_| format!("lattice HTTP invalid Content-Length '{val}'"))?;
                if let Some(prev) = content_length
                    && prev != parsed
                {
                    return Err("lattice HTTP conflicting Content-Length headers".to_owned());
                }
                content_length = Some(parsed);
            } else if trimmed_name.eq_ignore_ascii_case("transfer-encoding") {
                if saw_transfer_encoding {
                    return Err("lattice HTTP duplicate Transfer-Encoding headers".to_owned());
                }
                saw_transfer_encoding = true;
                if value.trim().eq_ignore_ascii_case("chunked") {
                    is_chunked = true;
                } else {
                    return Err(format!(
                        "lattice HTTP unsupported Transfer-Encoding '{}'",
                        value.trim()
                    ));
                }
            }
        }
    }
    if saw_transfer_encoding && content_length.is_some() {
        return Err(
            "lattice HTTP conflicting Transfer-Encoding and Content-Length headers".to_owned(),
        );
    }
    Ok(ParsedHeaders {
        header_end,
        status,
        content_length,
        is_chunked,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn http_encoder_rejects_crlf_and_chunked_decoder_enforces_framing() {
        assert!(super::encode_http_request("GET\r\n", "/ok", None).is_err());
        assert!(super::encode_http_request("GET", "/ok HTTP/1.1\r\nX: y", None).is_err());
        assert!(super::encode_http_request("POST", "/v1/ok", Some(b"{}")).is_ok());

        // Reject conflicting Content-Length + Transfer-Encoding.
        let conflict =
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(super::parse_headers(conflict, conflict.len()).is_err());

        // Reject signed Content-Length like "+5".
        let signed_cl = b"HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\n";
        assert!(super::parse_headers(signed_cl, signed_cl.len()).is_err());

        // Reject unsupported transfer encoding.
        let unsupported = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n";
        assert!(super::parse_headers(unsupported, unsupported.len()).is_err());

        // Framing-aware chunked completion must NOT stop early when payload contains `0\r\n\r\n`
        // or when a chunk header like `10\r\n` is followed by `\r\n` payload bytes.
        let partial_split = b"10\r\n01234567890\r\n\r\n";
        assert!(!super::is_chunked_complete(partial_split));
        let partial_payload_ends_0crlf = b"a\r\nabcde0\r\n\r\n";
        assert!(!super::is_chunked_complete(partial_payload_ends_0crlf));
        let full_with_embedded_marker = b"10\r\n01234567890\r\n\r\nX\r\n0\r\n\r\n";
        assert!(super::is_chunked_complete(full_with_embedded_marker));
        assert_eq!(
            super::decode_chunked_body(full_with_embedded_marker, 64).as_deref(),
            Ok(b"01234567890\r\n\r\nX".as_slice())
        );

        // Decode valid bounded chunked body and reject oversized chunked body.
        let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let decoded = super::decode_chunked_body(chunked, 64);
        assert_eq!(decoded.as_deref(), Ok(b"hello world".as_slice()));
        assert!(super::decode_chunked_body(chunked, 5).is_err());
        assert!(
            super::decode_chunked_body(b"5\r\nhello\r\n0\r\nX-Trailer: 1\r\n\r\n", 64).is_err()
        );
    }

    #[test]
    fn lattice_reconnect_target_enforces_aspen_native_private_fabric() -> Result<(), String> {
        // Admit Aspen-native direct-LAN, Thunderbolt, Aspen ULA IPv6, and loopback.
        for allowed in [
            "http://192.168.1.252:9436",
            "http://10.10.10.2:18080",
            "http://172.16.8.4:18080",
            "http://[fd6b:696c:6e00::1]:18080",
            "http://127.0.0.1:18080",
            "http://[::1]:18080",
        ] {
            let target = super::LatticeReconnectTarget::parse(allowed)?;
            assert!(
                matches!(target, super::LatticeReconnectTarget::Tcp(_)),
                "expected Tcp target for {allowed}"
            );
            super::LiveLatticeGuestReconnectAdapter::new(target).check_available()?;
        }

        #[cfg(unix)]
        {
            let target =
                super::LatticeReconnectTarget::parse("unix:///run/lattice/reconnect.sock")?;
            assert!(matches!(target, super::LatticeReconnectTarget::Unix(_)));
        }

        // Reject Tailscale CGNAT, Tailscale IPv6 ULA, *.ts.net, and public WAN fail-closed.
        for rejected in [
            "http://100.110.43.11:18080",
            "http://100.64.0.1:18080",
            "http://[fd7a:115c:a1e0::1]:18080",
            "http://[::ffff:100.110.43.11]:18080",
            "http://aspen3.bison-tailor.ts.net:18080",
            "http://node.ts.net:18080",
            "https://aspen3.ts.net:18080",
            "http://8.8.8.8:18080",
            "http://[2001:4860:4860::8888]:18080",
            "http://0.0.0.0:18080",
            "http://169.254.1.1:18080",
            "http://[fe80::1]:18080",
            "http://127.0.0.1:0",
        ] {
            assert!(
                super::LatticeReconnectTarget::parse(rejected).is_err(),
                "expected fail-closed refusal for {rejected}"
            );
        }

        // Direct Tcp construction bypassing parse() must also fail closed in check_available().
        for raw_addr in [
            "100.110.43.11:18080",
            "[fd7a:115c:a1e0::1]:18080",
            "8.8.8.8:18080",
        ] {
            let addr: std::net::SocketAddr = raw_addr
                .parse()
                .map_err(|e: std::net::AddrParseError| e.to_string())?;
            let adapter = super::LiveLatticeGuestReconnectAdapter::new(
                super::LatticeReconnectTarget::Tcp(addr),
            );
            assert!(
                adapter.check_available().is_err(),
                "expected check_available refusal for {raw_addr}"
            );
        }
        Ok(())
    }
}
