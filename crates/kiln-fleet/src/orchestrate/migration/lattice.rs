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

/// Transport endpoint for a live Lattice guest-reconnect server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LatticeReconnectTarget {
    Tcp(std::net::SocketAddr),
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

impl LatticeReconnectTarget {
    /// Parse a configured endpoint string (`http://<ip>:<port>` or `unix:///abs/path.sock`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err("guest_move_config: lattice_reconnect_endpoint must be non-empty".into());
        }
        if let Some(rest) = trimmed.strip_prefix("http://") {
            let host_port = rest.trim_end_matches('/');
            let addr: std::net::SocketAddr = host_port.parse().map_err(|_| {
                format!(
                    "guest_move_config: lattice_reconnect_endpoint '{trimmed}' must be http://<ip>:<port>"
                )
            })?;
            if addr.port() == 0 {
                return Err(
                    "guest_move_config: lattice_reconnect_endpoint port must be non-zero".into(),
                );
            }
            if !(addr.ip().is_loopback() || crate::config::tailnet(addr.ip())) {
                return Err(format!(
                    "guest_move_config: lattice_reconnect_endpoint '{trimmed}' must target loopback or tailnet"
                ));
            }
            return Ok(Self::Tcp(addr));
        }
        #[cfg(unix)]
        if let Some(path_str) = trimmed.strip_prefix("unix://") {
            let path = std::path::PathBuf::from(path_str);
            super::bundle::guard::validate_clean_root_path(&path, "lattice_reconnect_endpoint")?;
            return Ok(Self::Unix(path));
        }
        Err(format!(
            "guest_move_config: unsupported lattice_reconnect_endpoint '{trimmed}' (expected http://<ip>:<port> or unix:///abs/path)"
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
                if addr.port() == 0 {
                    return Err(
                        "fleet_placement_unavailable: lattice reconnect port must be non-zero"
                            .into(),
                    );
                }
                Ok(())
            }
            #[cfg(unix)]
            LatticeReconnectTarget::Unix(path) => {
                if !path.exists() {
                    return Err(format!(
                        "fleet_placement_unavailable: lattice reconnect unix socket missing: {}",
                        path.display()
                    ));
                }
                Ok(())
            }
        }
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
        if parsed.plan != plan.identity
            || parsed.epoch != plan.target_placement_version
            || parsed.placement_fence != plan.request.fence
        {
            return Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                    cause: "guest_move_stale_fence: lattice status epoch/fence mismatch".into(),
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
        let payload = encode_http_request(method, target_path, json_body);
        match &self.target {
            LatticeReconnectTarget::Tcp(addr) => {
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
                if !path.exists() {
                    return Err(WireTransportError::BeforeSend(format!(
                        "lattice unix socket missing: {}",
                        path.display()
                    )));
                }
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

fn encode_http_request(method: &str, target_path: &str, json_body: Option<&[u8]>) -> Vec<u8> {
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
    payload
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
    let mut header_info: Option<(usize, u16, Option<usize>)> = None;

    loop {
        if let Some((header_end, status, cl)) = header_info
            && (status == 204
                || status == 304
                || (100..200).contains(&status)
                || cl.is_some_and(|c| raw.len() >= header_end.saturating_add(c)))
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
        if header_info.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let header_end = pos.saturating_add(4);
            let hdr = raw
                .get(..header_end)
                .ok_or_else(|| WireTransportError::AfterSend("header bounds error".into()))?;
            let (status, cl) = parse_headers(hdr).map_err(WireTransportError::AfterSend)?;
            if let Some(len) = cl
                && header_end.saturating_add(len) > max_response_bytes
            {
                return Err(WireTransportError::AfterSend(format!(
                    "lattice Content-Length {len} exceeds max {max_response_bytes}"
                )));
            }
            header_info = Some((header_end, status, cl));
        }
    }

    let (header_end, status, cl) = header_info.ok_or_else(|| {
        WireTransportError::AfterSend(format!(
            "lattice closed connection before complete HTTP headers for {method} {target_path}"
        ))
    })?;
    let body_slice = raw.get(header_end..).unwrap_or(&[]);
    let body = match cl {
        Some(len) if body_slice.len() >= len => body_slice.get(..len).unwrap_or(&[]).to_vec(),
        Some(len) => {
            return Err(WireTransportError::AfterSend(format!(
                "lattice truncated response body ({} < {len} bytes)",
                body_slice.len()
            )));
        }
        None => body_slice.to_vec(),
    };
    Ok((status, body))
}

fn parse_headers(header_bytes: &[u8]) -> Result<(u16, Option<usize>), String> {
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
    let mut content_length = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed = value
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("lattice HTTP invalid Content-Length '{}'", value.trim()))?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err("lattice HTTP conflicting Content-Length headers".to_owned());
            }
            content_length = Some(parsed);
        }
    }
    Ok((status, content_length))
}
