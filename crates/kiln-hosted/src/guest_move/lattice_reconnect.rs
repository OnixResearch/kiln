//! Live HTTP/Unix-socket `LatticeGuestReconnectPort` adapter enforcing
//! monotonic `(epoch, placement_fence)` session handoff against Lattice's
//! `/v1/guest-reconnect/handoff` endpoint.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_fleet_core::guest_move::{
    DestinationPlacementGrant, GuestMoveEffect, GuestMovePlan, GuestOverlayEndpoint,
    ReconnectConfirmation,
};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use super::{LatticeGuestReconnectPort, NativeReconnectObservation, StepReply};

pub const LATTICE_RECONNECT_HANDOFF_SCHEMA: &str = "kiln.lattice.guest-reconnect-handoff.v1";
pub const LATTICE_RECONNECT_HANDOFF_PATH: &str = "/v1/guest-reconnect/handoff";
pub const LATTICE_RECONNECT_STATUS_PATH: &str = "/v1/guest-reconnect/status";
pub const DEFAULT_LATTICE_RECONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_LATTICE_RECONNECT_RESPONSE_BYTES: usize = 64 * 1_024;

/// Aspen-native private-fabric transport target for a live Lattice guest-reconnect server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LatticeReconnectEndpoint {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

impl LatticeReconnectEndpoint {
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
            return Err(
                "guest_move_config: lattice_reconnect_endpoint must be non-empty".to_owned(),
            );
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
            let path = PathBuf::from(path_str);
            validate_socket_path(&path)?;
            return Ok(Self::Unix(path));
        }
        Err(format!(
            "guest_move_config: unsupported lattice_reconnect_endpoint '{trimmed}' (expected http://<aspen-ip>:<port> or unix:///abs/path)"
        ))
    }

    /// Validate that this endpoint targets the Aspen-native private fabric
    /// (never Tailscale or public WAN).
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Tcp(addr) => {
                kiln_fleet_core::guest_move::validate_aspen_native_reconnect_socket_addr(*addr)
            }
            #[cfg(unix)]
            Self::Unix(path) => validate_socket_path(path),
        }
    }
}

/// Wire request submitted to `POST /v1/guest-reconnect/handoff`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeReconnectHandoffRequest {
    pub schema: String,
    pub plan: ContentId,
    pub attempt: ContentId,
    pub session: ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub source_epoch: u64,
    pub target_epoch: u64,
    pub placement_fence: u64,
    pub grant_id: ContentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_endpoint: Option<GuestOverlayEndpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_handoff_digest: Option<ContentId>,
}

/// Wire response returned by `POST /v1/guest-reconnect/handoff`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeReconnectHandoffResponse {
    pub plan: ContentId,
    pub attempt: ContentId,
    pub session: ContentId,
    pub epoch: u64,
    pub placement_fence: u64,
    pub reconnect_id: ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum TransportError {
    BeforeSend(String),
    AfterSend(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RawHttpReply {
    pub(super) status: u16,
    pub(super) body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ParsedHeaders {
    header_end: usize,
    status: u16,
    content_length: Option<usize>,
    is_chunked: bool,
}

#[cfg(unix)]
pub(super) fn verify_unix_socket_path(socket_path: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt as _;
    validate_socket_path(socket_path)?;
    let meta = std::fs::symlink_metadata(socket_path).map_err(|e| {
        format!(
            "unix API socket missing or unreadable {}: {e}",
            socket_path.display()
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symlink at unix API socket {}",
            socket_path.display()
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(format!(
            "path {} is not a unix domain socket",
            socket_path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn send_unix_socket_http(
    socket_path: &Path,
    method: &str,
    target_path: &str,
    json_body: Option<&[u8]>,
    timeout: Duration,
    max_response_bytes: usize,
) -> Result<RawHttpReply, TransportError> {
    let payload = encode_http_request(method, target_path, json_body)?;
    verify_unix_socket_path(socket_path).map_err(TransportError::BeforeSend)?;
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path).map_err(|e| {
        TransportError::BeforeSend(format!(
            "cannot connect to unix socket {}: {e}",
            socket_path.display()
        ))
    })?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| {
        TransportError::BeforeSend(format!("cannot configure unix read timeout: {e}"))
    })?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| {
        TransportError::BeforeSend(format!("cannot configure unix write timeout: {e}"))
    })?;
    exchange_http(
        &mut stream,
        &payload,
        method,
        target_path,
        max_response_bytes,
    )
}

#[cfg(not(unix))]
pub(super) fn send_unix_socket_http(
    _socket_path: &Path,
    _method: &str,
    _target_path: &str,
    _json_body: Option<&[u8]>,
    _timeout: Duration,
    _max_response_bytes: usize,
) -> Result<RawHttpReply, TransportError> {
    Err(TransportError::BeforeSend(
        "unix domain sockets are unsupported on this platform".to_owned(),
    ))
}

/// Live HTTP/1.1 adapter for [`LatticeGuestReconnectPort`] over Aspen-native
/// private-fabric TCP (loopback, RFC 1918 LAN/Thunderbolt, Aspen RFC 4193 ULA
/// IPv6 `fd00::/8`) or local Unix domain socket. Fails closed on Tailscale or
/// public WAN addresses, stale `(epoch, placement_fence)`, non-2xx HTTP status,
/// malformed JSON, or unconfigured transport.
#[derive(Clone, Debug)]
pub struct LiveLatticeGuestReconnectAdapter {
    endpoint: LatticeReconnectEndpoint,
    io_timeout: Duration,
    max_response_bytes: usize,
    /// Committed `(epoch, placement_fence)` watermark keyed by `<attempt>:<session>`.
    committed_watermarks: BTreeMap<String, (u64, u64)>,
    /// Optional overlay endpoints keyed by session id.
    overlay_endpoints: BTreeMap<String, GuestOverlayEndpoint>,
    /// Optional sealed coding-agent handoff bundle digests keyed by session id.
    handoff_digests: BTreeMap<String, ContentId>,
}

impl LiveLatticeGuestReconnectAdapter {
    /// Construct a live adapter from a parsed [`LatticeReconnectEndpoint`].
    #[must_use]
    pub fn new(endpoint: LatticeReconnectEndpoint) -> Self {
        Self {
            endpoint,
            io_timeout: DEFAULT_LATTICE_RECONNECT_TIMEOUT,
            max_response_bytes: MAX_LATTICE_RECONNECT_RESPONSE_BYTES,
            committed_watermarks: BTreeMap::new(),
            overlay_endpoints: BTreeMap::new(),
            handoff_digests: BTreeMap::new(),
        }
    }

    /// Parse an Aspen-native private-fabric endpoint string and construct a live adapter.
    pub fn from_endpoint_str(raw: &str) -> Result<Self, String> {
        Ok(Self::new(LatticeReconnectEndpoint::parse(raw)?))
    }

    /// Construct a live adapter targeting a TCP `ip:port` Lattice server on the
    /// Aspen-native private fabric.
    #[must_use]
    pub fn tcp(addr: SocketAddr) -> Self {
        Self::new(LatticeReconnectEndpoint::Tcp(addr))
    }

    /// Construct a live adapter targeting a local Unix domain socket Lattice server.
    #[cfg(unix)]
    pub fn unix(socket_path: PathBuf) -> Result<Self, String> {
        validate_socket_path(&socket_path)?;
        Ok(Self::new(LatticeReconnectEndpoint::Unix(socket_path)))
    }

    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    /// Bind a destination [`GuestOverlayEndpoint`] to include in the Lattice handoff.
    #[must_use]
    pub fn with_overlay_endpoint(
        mut self,
        session: &ContentId,
        overlay: GuestOverlayEndpoint,
    ) -> Self {
        self.overlay_endpoints
            .insert(session.as_str().to_owned(), overlay);
        self
    }

    /// Bind a verified coding-agent session handoff digest to include in the Lattice handoff.
    #[must_use]
    pub fn with_coding_agent_handoff_digest(
        mut self,
        session: &ContentId,
        bundle_digest: ContentId,
    ) -> Self {
        self.handoff_digests
            .insert(session.as_str().to_owned(), bundle_digest);
        self
    }

    /// Pre-seed a committed `(epoch, placement_fence)` watermark (e.g. from durable
    /// cluster state) so any stale or regressive handoff is rejected fail-closed.
    pub fn record_committed_watermark(
        &mut self,
        attempt: &ContentId,
        session: &ContentId,
        epoch: u64,
        placement_fence: u64,
    ) {
        let key = watermark_key(attempt, session);
        let entry = self.committed_watermarks.entry(key).or_insert((0, 0));
        if (epoch, placement_fence) > *entry {
            *entry = (epoch, placement_fence);
        }
    }

    fn send_request(
        &self,
        method: &str,
        target_path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<RawHttpReply, TransportError> {
        let payload = encode_http_request(method, target_path, json_body)?;
        match &self.endpoint {
            LatticeReconnectEndpoint::Tcp(addr) => {
                kiln_fleet_core::guest_move::validate_aspen_native_reconnect_socket_addr(*addr)
                    .map_err(TransportError::BeforeSend)?;
                let mut stream =
                    TcpStream::connect_timeout(addr, self.io_timeout).map_err(|e| {
                        TransportError::BeforeSend(format!(
                            "lattice reconnect tcp connect to {addr} failed: {e}"
                        ))
                    })?;
                stream
                    .set_read_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        TransportError::BeforeSend(format!("lattice tcp read timeout failed: {e}"))
                    })?;
                stream
                    .set_write_timeout(Some(self.io_timeout))
                    .map_err(|e| {
                        TransportError::BeforeSend(format!("lattice tcp write timeout failed: {e}"))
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
            LatticeReconnectEndpoint::Unix(socket_path) => send_unix_socket_http(
                socket_path,
                method,
                target_path,
                json_body,
                self.io_timeout,
                self.max_response_bytes,
            ),
        }
    }
}

impl LatticeGuestReconnectPort for LiveLatticeGuestReconnectAdapter {
    fn check_available(&self) -> Result<(), String> {
        match &self.endpoint {
            LatticeReconnectEndpoint::Tcp(addr) => {
                kiln_fleet_core::guest_move::validate_aspen_native_reconnect_socket_addr(*addr)
                    .map_err(|cause| format!("guest_move_unsupported: {cause}"))
            }
            #[cfg(unix)]
            LatticeReconnectEndpoint::Unix(socket_path) => verify_unix_socket_path(socket_path)
                .map_err(|cause| format!("guest_move_unsupported: {cause}")),
        }
    }

    fn reconnect_restored_guest(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ReconnectConfirmation>, String> {
        if grant.destination_placement_version <= plan.request.placement_version
            || grant.destination_placement_version != plan.target_placement_version
            || grant.fence != plan.request.fence
        {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: invalid reconnect grant tuple (epoch={}, fence={}) for plan target_epoch={} fence={}",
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
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: reconnect tuple (epoch={}, fence={}) does not strictly advance past committed (epoch={committed_epoch}, fence={committed_fence})",
                    proposed.0, proposed.1
                ),
            });
        }

        let overlay = self
            .overlay_endpoints
            .get(plan.request.session.as_str())
            .cloned();
        if let Some(ep) = &overlay
            && let Err(diag) = ep.validate()
        {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_overlay_invalid: {}: {}",
                    diag.code, diag.message
                ),
            });
        }

        let req_body = LatticeReconnectHandoffRequest {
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
            overlay_endpoint: overlay,
            coding_agent_handoff_digest: self
                .handoff_digests
                .get(plan.request.session.as_str())
                .cloned(),
        };
        let encoded = serde_json::to_vec(&req_body).map_err(|e| e.to_string())?;

        let response =
            match self.send_request("POST", LATTICE_RECONNECT_HANDOFF_PATH, Some(&encoded)) {
                Ok(resp) => resp,
                Err(TransportError::BeforeSend(cause)) => {
                    return Ok(StepReply::Failed { cause });
                }
                Err(TransportError::AfterSend(cause)) => {
                    return Ok(StepReply::LostReply { cause });
                }
            };

        if !(200..=299).contains(&response.status) {
            let detail = String::from_utf8_lossy(&response.body);
            let trimmed = detail.trim();
            let cause = if trimmed.is_empty() {
                format!(
                    "lattice guest-reconnect handoff returned HTTP {}",
                    response.status
                )
            } else {
                format!(
                    "lattice guest-reconnect handoff returned HTTP {}: {trimmed}",
                    response.status
                )
            };
            return Ok(StepReply::Failed { cause });
        }

        let parsed: LatticeReconnectHandoffResponse = match serde_json::from_slice(&response.body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return Ok(StepReply::LostReply {
                    cause: format!("lattice guest-reconnect response malformed JSON: {err}"),
                });
            }
        };
        if let Err(diag) = parsed.reconnect_id.validate() {
            return Ok(StepReply::Failed {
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
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: lattice reconnect reply mismatched plan/session/epoch/fence (got epoch={}, fence={}, expected epoch={}, fence={})",
                    parsed.epoch,
                    parsed.placement_fence,
                    grant.destination_placement_version,
                    grant.fence
                ),
            });
        }

        self.committed_watermarks.insert(key, proposed);
        Ok(StepReply::Confirmed(ReconnectConfirmation {
            plan: parsed.plan,
            attempt: parsed.attempt,
            session: parsed.session,
            epoch: parsed.epoch,
            reconnect_id: parsed.reconnect_id,
        }))
    }

    fn read_native_reconnect(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativeReconnectObservation, String> {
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
        let response = match self.send_request("GET", &query, None) {
            Ok(resp) => resp,
            Err(TransportError::BeforeSend(cause) | TransportError::AfterSend(cause)) => {
                return Ok(NativeReconnectObservation::StillUnknown { cause });
            }
        };
        if response.status == 404 {
            return Ok(NativeReconnectObservation::NotConnected {
                cause: "lattice reports restored guest session not connected".to_owned(),
            });
        }
        if !(200..=299).contains(&response.status) {
            return Ok(NativeReconnectObservation::StillUnknown {
                cause: format!("lattice status returned HTTP {}", response.status),
            });
        }
        let parsed: LatticeReconnectHandoffResponse = match serde_json::from_slice(&response.body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return Ok(NativeReconnectObservation::StillUnknown {
                    cause: format!("lattice status response malformed JSON: {err}"),
                });
            }
        };
        if let Err(diag) = parsed.reconnect_id.validate() {
            return Ok(NativeReconnectObservation::StillUnknown {
                cause: format!("lattice status invalid reconnect_id: {}", diag.message),
            });
        }
        if parsed.plan != plan.identity
            || parsed.attempt != plan.request.attempt
            || parsed.session != plan.request.session
            || parsed.epoch != plan.target_placement_version
            || parsed.placement_fence != plan.request.fence
        {
            return Ok(NativeReconnectObservation::StillUnknown {
                cause: format!(
                    "guest_move_stale_fence: lattice status reply mismatched plan/attempt/session/epoch/fence (got epoch={}, fence={}, expected epoch={}, fence={})",
                    parsed.epoch,
                    parsed.placement_fence,
                    plan.target_placement_version,
                    plan.request.fence
                ),
            });
        }
        Ok(NativeReconnectObservation::Reconnected(
            ReconnectConfirmation {
                plan: parsed.plan,
                attempt: parsed.attempt,
                session: parsed.session,
                epoch: parsed.epoch,
                reconnect_id: parsed.reconnect_id,
            },
        ))
    }
}

fn watermark_key(attempt: &ContentId, session: &ContentId) -> String {
    format!("{}:{}", attempt.as_str(), session.as_str())
}

#[cfg(unix)]
fn validate_socket_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "guest_move_config: lattice reconnect socket path {} must be absolute",
            path.display()
        ));
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "guest_move_config: lattice reconnect socket path {} contains traversal component",
            path.display()
        ));
    }
    Ok(())
}

fn validate_http_token(value: &str, label: &str) -> Result<(), TransportError> {
    if value.is_empty()
        || value
            .bytes()
            .any(|b| b == b'\r' || b == b'\n' || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(TransportError::BeforeSend(format!(
            "http request {label} contains invalid control or whitespace characters"
        )));
    }
    Ok(())
}

pub(super) fn encode_http_request(
    method: &str,
    target_path: &str,
    json_body: Option<&[u8]>,
) -> Result<Vec<u8>, TransportError> {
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
) -> Result<RawHttpReply, TransportError> {
    stream.write_all(payload).map_err(|e| {
        TransportError::AfterSend(format!("failed writing {method} {target_path}: {e}"))
    })?;
    stream.flush().map_err(|e| {
        TransportError::AfterSend(format!("failed flushing {method} {target_path}: {e}"))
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
            return Err(TransportError::AfterSend(format!(
                "lattice response for {method} {target_path} exceeded {max_response_bytes} bytes"
            )));
        }
        let to_read = remaining.min(chunk.len());
        let read_buf = chunk
            .get_mut(..to_read)
            .ok_or_else(|| TransportError::AfterSend("read buffer bounds error".to_owned()))?;
        let n = stream.read(read_buf).map_err(|e| {
            TransportError::AfterSend(format!(
                "failed reading lattice reply for {method} {target_path}: {e}"
            ))
        })?;
        if n == 0 {
            break;
        }
        let received = read_buf
            .get(..n)
            .ok_or_else(|| TransportError::AfterSend("received slice bounds error".to_owned()))?;
        raw.extend_from_slice(received);
        if raw.len() > max_response_bytes {
            return Err(TransportError::AfterSend(format!(
                "lattice response for {method} {target_path} exceeded {max_response_bytes} bytes"
            )));
        }
        if parsed_headers.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let header_end = pos.saturating_add(4);
            let header_bytes = raw
                .get(..header_end)
                .ok_or_else(|| TransportError::AfterSend("header bounds error".to_owned()))?;
            let headers =
                parse_headers(header_bytes, header_end).map_err(TransportError::AfterSend)?;
            if let Some(cl) = headers.content_length
                && header_end.saturating_add(cl) > max_response_bytes
            {
                return Err(TransportError::AfterSend(format!(
                    "lattice Content-Length {cl} exceeds max {max_response_bytes} bytes"
                )));
            }
            parsed_headers = Some(headers);
        }
    }

    let headers = parsed_headers.ok_or_else(|| {
        TransportError::AfterSend(format!(
            "lattice closed connection before complete HTTP headers for {method} {target_path}"
        ))
    })?;
    let body_slice = raw.get(headers.header_end..).unwrap_or(&[]);
    let body = if headers.is_chunked {
        decode_chunked_body(body_slice, max_response_bytes).map_err(TransportError::AfterSend)?
    } else {
        match headers.content_length {
            Some(cl) if body_slice.len() >= cl => body_slice.get(..cl).unwrap_or(&[]).to_vec(),
            Some(cl) => {
                return Err(TransportError::AfterSend(format!(
                    "lattice truncated response body ({} < {cl} bytes)",
                    body_slice.len()
                )));
            }
            None => body_slice.to_vec(),
        }
    };
    Ok(RawHttpReply {
        status: headers.status,
        body,
    })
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

pub(super) fn is_chunked_complete(raw_body: &[u8]) -> bool {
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
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| "lattice HTTP headers are not valid UTF-8".to_owned())?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "lattice HTTP response missing status line".to_owned())?;
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "lattice HTTP response missing version".to_owned())?;
    if !version.starts_with("HTTP/1.") {
        return Err(format!("lattice HTTP unsupported version '{version}'"));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| "lattice HTTP response missing status code".to_owned())?;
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
