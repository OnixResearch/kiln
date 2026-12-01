//! Bounded console projection of one loopback fleet coordinator.
//!
//! The console never becomes the coordinator: it forwards only the reviewed
//! fleet API reads and operator commands over the coordinator's loopback
//! listener, with explicit request and response bounds. Fleet identities and
//! domain decisions stay with the fleet service.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Largest mutation body forwarded to the fleet coordinator.
pub const MAX_FLEET_REQUEST_BYTES: usize = 65_536;
pub const FLEET_PROFILE_SCHEMA: &str = "kiln.web-fleet.v1";
pub const MAX_FLEET_PROFILE_BYTES: usize = 4_096;
pub const MIN_FLEET_TIMEOUT_MS: u64 = 250;
pub const MAX_FLEET_TIMEOUT_MS: u64 = 10_000;
/// Worst-case JSON escaping for a 64 KiB visible ANSI snapshot (`\x1b` -> `\u001b`)
/// expands up to ~384 KiB plus envelope metadata; require at least 512 KiB so an
/// admitted Fleet bridge profile cannot silently reject valid viewer responses.
pub const MIN_FLEET_RESPONSE_BYTES: usize = 524_288;
pub const MAX_FLEET_RESPONSE_BYTES: usize = 4_194_304;
pub const MAX_MACHINE_LABEL_BYTES: usize = 63;
pub const MAX_PANE_READ_LINES: u32 = 1_000;
pub const MAX_WINDOW_STREAM_HISTORY: u32 = 5_000;
pub const MAX_WORK_OWNER_QUERY_BYTES: usize = 128;
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;
pub const MAX_WATCH_QUERY_BYTES: usize = 256;
pub const MAX_WORK_LIST_QUERY_BYTES: usize = 512;
pub const MAX_WINDOWS_CONNECTION_QUERY_BYTES: usize = 128;
pub const MAX_WINDOWS_LIST_QUERY_BYTES: usize = 512;
pub const MAX_WINDOWS_STREAM_QUERY_BYTES: usize = 256;
pub const MAX_WINDOW_CAPTURE_QUERY_BYTES: usize = 256;
pub const MAX_FORWARDED_HEADER_BYTES: usize = 1_024;

/// Runtime-only console projection policy. It is deliberately outside the
/// canonical service profile: adding an observation endpoint must not change
/// the durable CI profile binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetProfile {
    pub schema: String,
    /// A loopback socket address such as `127.0.0.1:8095` or `[::1]:8095`.
    pub address: String,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
}

impl FleetProfile {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, MAX_FLEET_PROFILE_BYTES, false)
            .map_err(|_| "fleet profile unavailable or unsafe")?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "fleet profile malformed")?;
        profile.admit()?;
        Ok(profile)
    }

    pub fn admit(&self) -> Result<(), String> {
        let address: std::net::SocketAddr = self
            .address
            .parse()
            .map_err(|_| "fleet address must be one loopback socket address")?;
        if self.schema != FLEET_PROFILE_SCHEMA
            || !address.ip().is_loopback()
            || address.port() == 0
            || !(MIN_FLEET_TIMEOUT_MS..=MAX_FLEET_TIMEOUT_MS).contains(&self.timeout_ms)
            || !(MIN_FLEET_RESPONSE_BYTES..=MAX_FLEET_RESPONSE_BYTES)
                .contains(&self.max_response_bytes)
        {
            return Err("fleet endpoint bounds rejected".into());
        }
        Ok(())
    }
}

pub(crate) struct Client {
    address: std::net::SocketAddr,
    http: reqwest::blocking::Client,
    timeout_ms: u64,
    max_response_bytes: usize,
}

pub(crate) const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
pub(crate) const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
pub(crate) const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
pub(crate) const SSE_CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";

/// Bounded subset of incoming HTTP headers forwarded upstream to `kiln-fleet`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ForwardHeaders<'a> {
    pub(crate) if_none_match: Option<&'a str>,
    pub(crate) authorization: Option<&'a str>,
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) content_type: &'static str,
    pub(crate) etag: Option<String>,
    pub(crate) body: Vec<u8>,
}

fn sanitized_header_value(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_FORWARDED_HEADER_BYTES {
        return None;
    }
    let valid = trimmed
        .bytes()
        .all(|byte| byte == b' ' || (0x21..=0x7e).contains(&byte));
    valid.then_some(trimmed)
}

pub(crate) fn classify_content_type(header: Option<&str>) -> &'static str {
    let Some(raw) = header else {
        return JSON_CONTENT_TYPE;
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.starts_with("text/event-stream") {
        SSE_CONTENT_TYPE
    } else if normalized.starts_with("text/plain") {
        if normalized.contains("version=0.0.4") {
            PROMETHEUS_CONTENT_TYPE
        } else {
            TEXT_CONTENT_TYPE
        }
    } else {
        JSON_CONTENT_TYPE
    }
}

#[derive(Deserialize)]
struct ClaimsEnvelope {
    claims: Vec<kiln_core::fleet::FleetClaim>,
}

/// Typed host reachability row returned by `kiln-fleet` `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct FleetRepositoryHost {
    pub machine: String,
    pub health: String,
    pub error: Option<String>,
    pub copy_count: usize,
}

/// Typed census snapshot returned by `kiln-fleet` `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct FleetRepositoriesSnapshot {
    pub schema: String,
    pub observed_at_ms: u64,
    pub hosts: Vec<FleetRepositoryHost>,
    pub copies: Vec<kiln_core::repository_catalog::FleetLocalCopy>,
    pub bounded: bool,
    pub truncated: bool,
}

pub(crate) enum EventFrame {
    Snapshot { version: String, data: Vec<u8> },
    Heartbeat,
}

/// Long-poll wait leaves room for five bounded snapshot reads under the
/// console's 15 s connection deadline.
const EVENT_WAIT_MS: u64 = 4_000;
const EVENT_POLL_MS: u64 = 400;

impl Client {
    pub(crate) fn new(profile: &FleetProfile) -> Result<Self, String> {
        profile.admit()?;
        let address = profile
            .address
            .parse()
            .map_err(|_| "fleet address rejected")?;
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(profile.timeout_ms))
            .build()
            .map_err(|_| "fleet client unavailable")?;
        Ok(Self {
            address,
            http,
            timeout_ms: profile.timeout_ms,
            max_response_bytes: profile.max_response_bytes,
        })
    }

    pub(crate) fn call(&self, method: &str, path: &str, body: Option<&[u8]>) -> Result<Reply, ()> {
        self.call_with_headers(method, path, body, ForwardHeaders::default())
    }

    pub(crate) fn call_with_headers(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        headers: ForwardHeaders<'_>,
    ) -> Result<Reply, ()> {
        let url = format!("http://{}{path}", self.address);
        let mut request = self.http.request(method.parse().map_err(|_| ())?, &url);
        if let Some(if_none_match) = headers.if_none_match.and_then(sanitized_header_value) {
            request = request.header(reqwest::header::IF_NONE_MATCH, if_none_match);
        }
        if let Some(authorization) = headers.authorization.and_then(sanitized_header_value) {
            request = request.header(reqwest::header::AUTHORIZATION, authorization);
        }
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_vec());
        }
        let response = request.send().map_err(|_| ())?;
        let status = response.status().as_u16();
        let content_type = classify_content_type(
            response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
        );
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .and_then(sanitized_header_value)
            .map(str::to_owned);
        let body = if status == 304 {
            Vec::new()
        } else {
            let mut bytes = Vec::new();
            response
                .take((self.max_response_bytes + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|_| ())?;
            if bytes.len() > self.max_response_bytes {
                return Err(());
            }
            bytes
        };
        Ok(Reply {
            status,
            content_type,
            etag,
            body,
        })
    }

    fn json(&self, path: &str) -> Result<Value, ()> {
        let reply = self.call("GET", path, None)?;
        if !(200..300).contains(&reply.status) {
            return Err(());
        }
        serde_json::from_slice(&reply.body).map_err(|_| ())
    }

    pub(crate) fn live_claims(&self) -> Result<Vec<kiln_core::fleet::FleetClaim>, ()> {
        let reply = self.call("GET", "/v1/claims", None)?;
        if !(200..300).contains(&reply.status) {
            return Err(());
        }
        let envelope: ClaimsEnvelope = serde_json::from_slice(&reply.body).map_err(|_| ())?;
        for claim in &envelope.claims {
            claim.scope.validate().map_err(|_| ())?;
            claim.holder.validate().map_err(|_| ())?;
        }
        Ok(envelope.claims)
    }

    #[allow(dead_code)]
    pub(crate) fn repositories(&self) -> Result<FleetRepositoriesSnapshot, String> {
        let reply = self
            .call("GET", "/v1/repositories", None)
            .map_err(|()| "fleet repositories endpoint is unreachable".to_owned())?;
        if !(200..300).contains(&reply.status) {
            return Err(format!(
                "fleet repositories endpoint returned status {}",
                reply.status
            ));
        }
        let snapshot: FleetRepositoriesSnapshot = serde_json::from_slice(&reply.body)
            .map_err(|_| "fleet repositories payload is malformed".to_owned())?;
        if snapshot.schema != "kiln.fleet-repositories.v1" {
            return Err("fleet repositories schema mismatch".to_owned());
        }
        for copy in &snapshot.copies {
            kiln_core::repository_catalog::validate_local_copy(copy)
                .map_err(|diag| diag.message)?;
        }
        Ok(snapshot)
    }

    fn version(&self) -> Result<String, ()> {
        self.version_path("/v1/version")
    }

    fn version_after(&self, after: &str, wait_ms: u64) -> Result<String, ()> {
        let clamped_wait = wait_ms.min(self.timeout_ms.saturating_sub(250));
        if clamped_wait > 0 {
            let path = format!("/v1/version?after={after}&wait_ms={clamped_wait}");
            if let Ok(version) = self.version_path(&path) {
                return Ok(version);
            }
        }
        self.version()
    }

    fn version_path(&self, path: &str) -> Result<String, ()> {
        let value = self
            .json(path)?
            .get("version")
            .and_then(Value::as_str)
            .ok_or(())?
            .to_owned();
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(value)
        } else {
            Err(())
        }
    }

    /// Wait for a change after `after`, then return one snapshot.
    ///
    /// Uses coordinator-side Condvar long-polling on `/v1/version?after=...&wait_ms=...`
    /// for sub-millisecond wakeup and zero idle SQLite polling, then fetches one
    /// consistent snapshot via `/v1/snapshot` (falling back to legacy routes if needed).
    pub(crate) fn events(&self, after: Option<String>) -> Result<EventFrame, ()> {
        self.events_with_wait(after, EVENT_WAIT_MS)
    }

    fn events_with_wait(&self, after: Option<String>, wait_ms: u64) -> Result<EventFrame, ()> {
        if let Some(after) = after {
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(wait_ms))
                .ok_or(())?;
            loop {
                let remaining_ms = deadline
                    .checked_duration_since(Instant::now())
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                let before = Instant::now();
                if self.version_after(&after, remaining_ms)? != after {
                    break;
                }
                if Instant::now() >= deadline {
                    return Ok(EventFrame::Heartbeat);
                }
                // If an older server returned immediately without long-polling,
                // sleep EVENT_POLL_MS so we do not busy-spin.
                let elapsed_ms = u64::try_from(before.elapsed().as_millis()).unwrap_or(u64::MAX);
                if elapsed_ms < EVENT_POLL_MS {
                    let sleep_ms = (EVENT_POLL_MS - elapsed_ms).min(wait_ms);
                    if sleep_ms > 0 {
                        std::thread::sleep(Duration::from_millis(sleep_ms));
                    }
                }
            }
        }
        // Fast path: fetch consistent snapshot in one round-trip when available.
        if let Ok(reply) = self.call("GET", "/v1/snapshot", None)
            && (200..300).contains(&reply.status)
            && let Ok(val) = serde_json::from_slice::<Value>(&reply.body)
            && let Some(version) = val.get("version").and_then(Value::as_str).filter(|v| {
                v.len() == 64
                    && v.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Ok(EventFrame::Snapshot {
                version: version.to_owned(),
                data: reply.body,
            });
        }
        let health = self.json("/v1/health")?;
        let claims = self.json("/v1/claims")?;
        let work = self.json("/v1/work")?;
        let attempts = self.json("/v1/attempts")?;
        let decisions = self.json("/v1/decisions")?;
        let version = self.version()?;
        let data = serde_json::to_vec(&json!({
            "version": version,
            "health": health,
            "claims": claims,
            "work": work,
            "attempts": attempts,
            "decisions": decisions,
        }))
        .map_err(|_| ())?;
        Ok(EventFrame::Snapshot { version, data })
    }
}

/// Map one console route to the fleet coordinator's coordinator API.
///
/// The mapping delegates route admission to `kiln_core::fleet::rpc_registry`
/// (`FLEET_RPC_REGISTRY`): denied routes are rejected before forwarding,
/// parameterized path segments must satisfy their typed validators, and only
/// explicitly allowlisted query parameters pass through. Swarm routes remain
/// strictly read-only (`GET`).
// r[impl kiln.fleet.swarm.console]
// r[impl kiln.fleet.unified_console_surface]
// r[impl kiln.fleet.live_pane_and_machine_census]
// r[impl kiln.fleet.local_copy_census]
// r[impl kiln.fleet.rpc_registry.proxy_parity]
pub fn upstream_path(method: &str, target: &str) -> Option<String> {
    use kiln_core::fleet::routes::FleetRpcId;
    use kiln_core::fleet::rpc_registry::{HttpMethod, WebProxyPolicy, lookup_rpc};

    let rest = target.strip_prefix("/api/fleet/")?;
    if rest.contains('#')
        || rest
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return None;
    }
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let http_method = match method {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        _ => return None,
    };
    let v1_path = format!("/v1/{path}");
    let spec = lookup_rpc(http_method, &v1_path)?;
    let route = FleetRpcId::from_spec_id(spec.id)?;
    match spec.web_proxy {
        WebProxyPolicy::Denied => return None,
        WebProxyPolicy::ExactPath => {}
        WebProxyPolicy::Parameterized => {
            if !validate_rpc_path_params(route, &v1_path) {
                return None;
            }
        }
    }
    if matches!(
        route,
        FleetRpcId::PlacementGuestMoveOverview
            | FleetRpcId::PlacementGuestMovePlan
            | FleetRpcId::PlacementGuestMoveSubmit
            | FleetRpcId::PlacementGuestMoveStatus
    ) {
        return crate::guest_move::upstream_path(method, target);
    }
    let query_suffix = validate_rpc_query(route, query)?;
    Some(format!("{v1_path}{query_suffix}"))
}

fn validate_rpc_path_params(
    route: kiln_core::fleet::routes::FleetRpcId,
    concrete_path: &str,
) -> bool {
    route.validate_path_params(concrete_path)
}

fn validate_rpc_query(
    route: kiln_core::fleet::routes::FleetRpcId,
    query: Option<&str>,
) -> Option<String> {
    use kiln_core::fleet::routes::QueryKind;

    let Some(raw) = query else {
        return Some(String::new());
    };
    let validated = match route.query_kind() {
        QueryKind::Watch => validated_watch_query(raw)?,
        QueryKind::WorkList => validated_work_list_query(raw)?,
        QueryKind::WindowCapture => validated_window_capture_query(raw)?,
        QueryKind::WindowsConnection => validated_windows_connection_query(raw)?,
        QueryKind::WindowsList => validated_windows_list_query(raw)?,
        QueryKind::WindowsStream => validated_windows_stream_query(raw)?,
        QueryKind::ClaimsList => validated_claims_query(raw)?,
        QueryKind::AttemptPane => validated_pane_query(raw)?,
        QueryKind::SwarmBoard => validated_board_query(raw)?,
        QueryKind::SwarmGraph => validated_graph_query(raw)?,
        QueryKind::CairnChanges => validated_cairn_changes_query(raw)?,
        QueryKind::CairnDetail => validated_cairn_detail_query(raw)?,
        QueryKind::Version | QueryKind::None => return None,
    };
    Some(format!("?{validated}"))
}

fn validated_watch_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WATCH_QUERY_BYTES {
        return None;
    }
    let mut since: Option<u64> = None;
    let mut format: Option<&str> = None;
    let mut wait_ms: Option<u64> = None;
    let mut repo: Option<String> = None;
    for pair in raw.split('&') {
        let (key, val) = pair.split_once('=')?;
        match key {
            "since" if since.is_none() => {
                since = Some(val.parse::<u64>().ok()?);
            }
            "format" if format.is_none() && matches!(val, "json" | "sse") => {
                format = Some(val);
            }
            "wait_ms" if wait_ms.is_none() => {
                let parsed = val.parse::<u64>().ok()?;
                if parsed > MAX_WATCH_WAIT_MS {
                    return None;
                }
                wait_ms = Some(parsed);
            }
            "repo" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(val)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(rv) = since {
        parts.push(format!("since={rv}"));
    }
    if let Some(fmt) = format {
        parts.push(format!("format={fmt}"));
    }
    if let Some(wait) = wait_ms {
        parts.push(format!("wait_ms={wait}"));
    }
    if let Some(slug) = repo {
        parts.push(format!("repo={slug}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_work_owner_param(value: &str) -> Option<&str> {
    if value.is_empty() || value.len() > MAX_WORK_OWNER_QUERY_BYTES {
        return None;
    }
    if value.bytes().any(|byte| {
        byte.is_ascii_control()
            || byte.is_ascii_whitespace()
            || matches!(byte, b'?' | b'#' | b'&' | b'=' | b'\\')
    }) || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(value)
}

fn validated_tenant_param(value: &str) -> Option<String> {
    let decoded = value.replace("%40", "@");
    if decoded.contains('%') {
        return None;
    }
    kiln_core::fleet::wire_types::TenantId::parse(&decoded)
        .ok()
        .map(kiln_core::fleet::wire_types::TenantId::into_inner)
}

fn validated_work_list_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WORK_LIST_QUERY_BYTES {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut owner: Option<&str> = None;
    let mut tenant: Option<String> = None;
    let mut mine: Option<&str> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repo" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(value)?);
            }
            "owner" if owner.is_none() => {
                owner = Some(validated_work_owner_param(value)?);
            }
            "tenant" if tenant.is_none() => {
                tenant = Some(validated_tenant_param(value)?);
            }
            "mine" if mine.is_none() && matches!(value, "true" | "false") => {
                mine = Some(value);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(slug) = repo {
        parts.push(format!("repo={slug}"));
    }
    if let Some(owner) = owner {
        parts.push(format!("owner={owner}"));
    }
    if let Some(tenant) = tenant {
        parts.push(format!("tenant={tenant}"));
    }
    if let Some(flag) = mine {
        parts.push(format!("mine={flag}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_hc_connection_param(value: &str) -> Option<String> {
    kiln_core::fleet::wire_types::HcConnectionId::parse(value)
        .ok()
        .map(kiln_core::fleet::wire_types::HcConnectionId::into_inner)
}

fn validated_windows_connection_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WINDOWS_CONNECTION_QUERY_BYTES {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "connection" || value.contains('&') {
        return None;
    }
    let connection = validated_hc_connection_param(value)?;
    Some(format!("connection={connection}"))
}

fn validated_windows_list_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WINDOWS_LIST_QUERY_BYTES {
        return None;
    }
    let mut machine: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut owner: Option<String> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "machine" if machine.is_none() => {
                let label = kiln_core::fleet::wire_types::MachineLabel::parse(value).ok()?;
                machine = Some(label.into_inner());
            }
            "connection" if connection.is_none() => {
                connection = Some(validated_hc_connection_param(value)?);
            }
            "owner" if owner.is_none() => {
                owner = Some(validated_tenant_param(value)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(label) = machine {
        parts.push(format!("machine={label}"));
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    if let Some(owner) = owner {
        parts.push(format!("owner={owner}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_windows_stream_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WINDOWS_STREAM_QUERY_BYTES {
        return None;
    }
    let mut history: Option<u32> = None;
    let mut observe: Option<&str> = None;
    let mut connection: Option<String> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "history" if history.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = value.parse::<u32>().ok()?;
                if parsed > MAX_WINDOW_STREAM_HISTORY {
                    return None;
                }
                history = Some(parsed);
            }
            "observe" if observe.is_none() && matches!(value, "true" | "false") => {
                observe = Some(value);
            }
            "connection" if connection.is_none() => {
                connection = Some(validated_hc_connection_param(value)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(lines) = history {
        parts.push(format!("history={lines}"));
    }
    if let Some(flag) = observe {
        parts.push(format!("observe={flag}"));
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_claims_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "include" || value.is_empty() || value.contains('&') {
        return None;
    }
    let mut seen_foreign = false;
    let mut seen_expired = false;
    let mut tokens = Vec::new();
    for token in value.split(',') {
        match token {
            "foreign" if !seen_foreign => {
                seen_foreign = true;
                tokens.push("foreign");
            }
            "expired" if !seen_expired => {
                seen_expired = true;
                tokens.push("expired");
            }
            _ => return None,
        }
    }
    Some(format!("include={}", tokens.join(",")))
}

fn validated_pane_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "lines"
        || value.is_empty()
        || value.contains('&')
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let parsed = value.parse::<u32>().ok()?;
    if !(1..=MAX_PANE_READ_LINES).contains(&parsed) {
        return None;
    }
    Some(format!("lines={parsed}"))
}

/// The capture route's exact query: optional `lines`, optionally `format=text`
/// or `format=ansi` with `source=visible`, and optional `connection`, each once.
fn validated_window_capture_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_WINDOW_CAPTURE_QUERY_BYTES {
        return None;
    }
    let (mut lines, mut format, mut visible, mut connection) = (None, None, false, None);
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match (key, value) {
            ("lines", _) if lines.is_none() => lines = Some(validated_pane_query(pair)?),
            ("format", "text" | "ansi") if format.is_none() => format = Some(value),
            ("source", "visible") if !visible => visible = true,
            ("connection", _) if connection.is_none() => {
                connection = Some(validated_hc_connection_param(value)?);
            }
            _ => return None,
        }
    }
    if (format == Some("ansi")) != visible {
        return None;
    }
    let mut parts: Vec<String> = lines.into_iter().collect();
    if let Some(format) = format {
        parts.push(format!("format={format}"));
    }
    if visible {
        parts.push("source=visible".to_owned());
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_graph_query(raw: &str) -> Option<String> {
    let (key, value) = raw.split_once('=')?;
    if key != "up_to_seq" || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed = value.parse::<u64>().ok()?;
    Some(format!("up_to_seq={parsed}"))
}

fn validated_board_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "since" | "limit" => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = value.parse::<u64>().ok()?;
                parts.push(format!("{key}={parsed}"));
            }
            "seqs" => {
                if value.is_empty() {
                    return None;
                }
                let mut seqs = Vec::new();
                for token in value.split(',') {
                    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    seqs.push(token.parse::<u64>().ok()?.to_string());
                }
                parts.push(format!("seqs={}", seqs.join(",")));
            }
            "member" => {
                let valid = !value.is_empty()
                    && value.len() <= 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !valid {
                    return None;
                }
                parts.push(format!("member={value}"));
            }
            _ => return None,
        }
    }
    Some(parts.join("&"))
}

fn validated_repo_slug_param(value: &str) -> Option<String> {
    let decoded = value.replace("%2F", "/").replace("%2f", "/");
    if decoded.contains('%') {
        return None;
    }
    kiln_core::fleet::wire_types::RepoSlug::parse(&decoded)
        .ok()
        .map(kiln_core::fleet::wire_types::RepoSlug::into_inner)
}

fn validated_cairn_change_param(value: &str) -> Option<&str> {
    kiln_core::fleet::wire_types::CairnChangeId::parse(value)
        .ok()
        .map(|_| value)
}

fn validated_cairn_changes_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut include_archived: Option<&str> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repository" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(value)?);
            }
            "include_archived"
                if include_archived.is_none() && matches!(value, "true" | "false") =>
            {
                include_archived = Some(value);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(repo) = repo {
        parts.push(format!("repository={repo}"));
    }
    if let Some(flag) = include_archived {
        parts.push(format!("include_archived={flag}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_cairn_detail_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut change: Option<&str> = None;
    let mut archived: Option<&str> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repository" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(value)?);
            }
            "change" if change.is_none() => {
                change = Some(validated_cairn_change_param(value)?);
            }
            "archived" if archived.is_none() && matches!(value, "true" | "false") => {
                archived = Some(value);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::new();
    if let Some(repo) = repo {
        parts.push(format!("repository={repo}"));
    }
    if let Some(change) = change {
        parts.push(format!("change={change}"));
    }
    if let Some(flag) = archived {
        parts.push(format!("archived={flag}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn herdr_window_routes_only_allow_exact_host_and_pane_reads() {
        let list = "/api/fleet/machines/aspen3/windows";
        let capture = "/api/fleet/machines/aspen3/windows/w1:p1/capture";
        assert_eq!(
            upstream_path("GET", list).as_deref(),
            Some("/v1/machines/aspen3/windows")
        );
        assert_eq!(
            upstream_path("POST", &format!("{capture}?lines=0010")).as_deref(),
            Some("/v1/machines/aspen3/windows/w1:p1/capture?lines=10")
        );
        assert_eq!(
            upstream_path(
                "POST",
                &format!("{capture}?source=visible&lines=040&format=ansi")
            )
            .as_deref(),
            Some("/v1/machines/aspen3/windows/w1:p1/capture?lines=40&format=ansi&source=visible")
        );
        assert_eq!(
            upstream_path("POST", &format!("{capture}?format=ansi&source=visible")).as_deref(),
            Some("/v1/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible")
        );
        assert_eq!(
            upstream_path("POST", &format!("{capture}?format=text")).as_deref(),
            Some("/v1/machines/aspen3/windows/w1:p1/capture?format=text")
        );
        for (method, target) in [
            ("GET", capture),
            ("POST", list),
            ("GET", "/api/fleet/machines/aspen3/windows?source=local"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1%3Ap1/capture"),
            ("POST", "/api/fleet/machines/aspen3/windows/--help/capture"),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?lines=1&lines=2",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?lines=1001",
            ),
            ("GET", "/api/fleet/machines/../windows"),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?source=visible",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=text&source=visible",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=recent",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=html&source=visible",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible&raw=1",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&format=ansi&source=visible",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible&",
            ),
        ] {
            assert_eq!(upstream_path(method, target), None, "{method} {target}");
        }
    }

    #[test]
    fn routes_are_an_exact_allowlist() {
        assert_eq!(
            upstream_path("GET", "/api/fleet/claims").as_deref(),
            Some("/v1/claims")
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/machines").as_deref(),
            Some("/v1/machines")
        );
        assert_eq!(upstream_path("POST", "/api/fleet/machines"), None);
        assert_eq!(
            upstream_path("GET", "/api/fleet/decisions").as_deref(),
            Some("/v1/decisions")
        );
        assert_eq!(
            upstream_path("POST", "/api/fleet/claims").as_deref(),
            Some("/v1/claims")
        );
        assert_eq!(
            upstream_path("POST", &format!("/api/fleet/claims/{ID}/release")).as_deref(),
            Some(format!("/v1/claims/{ID}/release").as_str())
        );
        assert_eq!(
            upstream_path("POST", &format!("/api/fleet/attempts/{ID}/cancel")).as_deref(),
            Some(format!("/v1/attempts/{ID}/cancel").as_str())
        );
        assert_eq!(
            upstream_path("POST", &format!("/api/fleet/decisions/{ID}/answer")).as_deref(),
            Some(format!("/v1/decisions/{ID}/answer").as_str())
        );
        for target in [
            "/api/fleet/health?x=1",
            "/api/fleet/claims/../health",
            "/api/fleet/claims/not-an-identity/renew",
            "/api/fleet/attempts/0123/handoff",
            "/api/fleet/admin",
            "/api/inventory",
        ] {
            assert_eq!(upstream_path("POST", target), None, "{target}");
        }
        assert_eq!(upstream_path("DELETE", "/api/fleet/claims"), None);
        assert_eq!(upstream_path("POST", "/api/fleet/health"), None);
        // Metrics and version proxy allowlist (r[kiln.fleet.unified_console_surface]).
        assert_eq!(
            upstream_path("GET", "/api/fleet/metrics").as_deref(),
            Some("/v1/metrics")
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/version").as_deref(),
            Some("/v1/version")
        );
        for refused in [
            ("POST", "/api/fleet/metrics"),
            ("PUT", "/api/fleet/metrics"),
            ("DELETE", "/api/fleet/metrics"),
            ("POST", "/api/fleet/version"),
            ("DELETE", "/api/fleet/version"),
            ("GET", "/api/fleet/metrics/"),
            ("GET", "/api/fleet/metrics/extra"),
            ("GET", "/api/fleet/version/extra"),
            ("GET", "/api/fleet/metrics?x=1"),
            ("GET", "/api/fleet/metrics?"),
            ("GET", "/api/fleet/version?x=1"),
            ("GET", "/api/fleet/metrics#frag"),
            ("GET", "/api/fleet/version#frag"),
            ("GET", "/api/fleet/metrics/../claims"),
            ("GET", "/api/fleet/../metrics"),
            ("GET", "/api/fleet/%2e%2e/metrics"),
            ("GET", "/api/fleet/metrics%2f.."),
            ("GET", "/api/fleet/metrics%3fx=1"),
            ("GET", "/api/fleet/metrics\r\n"),
            ("GET", "/api/fleet//metrics"),
        ] {
            assert_eq!(upstream_path(refused.0, refused.1), None, "{refused:?}");
        }
        // Read-only swarm proxy allowlist.
        assert_eq!(
            upstream_path("GET", "/api/fleet/swarms").as_deref(),
            Some("/v1/swarms")
        );
        assert_eq!(
            upstream_path("GET", &format!("/api/fleet/swarms/{ID}")).as_deref(),
            Some(format!("/v1/swarms/{ID}").as_str())
        );
        assert_eq!(
            upstream_path(
                "GET",
                &format!("/api/fleet/swarms/{ID}/board?since=2&limit=20")
            )
            .as_deref(),
            Some(format!("/v1/swarms/{ID}/board?since=2&limit=20").as_str())
        );
        assert_eq!(
            upstream_path("GET", &format!("/api/fleet/swarms/{ID}/graph?up_to_seq=5")).as_deref(),
            Some(format!("/v1/swarms/{ID}/graph?up_to_seq=5").as_str())
        );
        for refused in [
            ("POST", "/api/fleet/swarms".to_string()),
            ("POST", format!("/api/fleet/swarms/{ID}/members")),
            ("POST", format!("/api/fleet/swarms/{ID}/board")),
            ("POST", format!("/api/fleet/swarms/{ID}/verdicts")),
            ("POST", format!("/api/fleet/swarms/{ID}/failover")),
            ("GET", format!("/api/fleet/swarms/{ID}/graph?up_to_seq=abc")),
            (
                "GET",
                format!("/api/fleet/swarms/{ID}/graph?up_to_seq=1&extra=2"),
            ),
            ("GET", format!("/api/fleet/swarms/{ID}/board?bogus=1")),
            ("GET", format!("/api/fleet/swarms/{ID}?x=1")),
        ] {
            assert_eq!(upstream_path(refused.0, &refused.1), None, "{refused:?}");
        }
    }

    #[test]
    // r[verify kiln.fleet.live_pane_and_machine_census]
    fn p1_control_plane_routes_are_strictly_allowlisted() {
        assert_eq!(
            upstream_path("POST", "/api/fleet/machines/aspen3/drain").as_deref(),
            Some("/v1/machines/aspen3/drain")
        );
        assert_eq!(
            upstream_path("GET", &format!("/api/fleet/attempts/{ID}/pane")).as_deref(),
            Some(format!("/v1/attempts/{ID}/pane").as_str())
        );
        assert_eq!(
            upstream_path("GET", &format!("/api/fleet/attempts/{ID}/pane?lines=200")).as_deref(),
            Some(format!("/v1/attempts/{ID}/pane?lines=200").as_str())
        );
        assert_eq!(
            upstream_path("GET", &format!("/api/fleet/attempts/{ID}/pane?lines=1000")).as_deref(),
            Some(format!("/v1/attempts/{ID}/pane?lines=1000").as_str())
        );
        assert_eq!(
            upstream_path("POST", &format!("/api/fleet/attempts/{ID}/prompt")).as_deref(),
            Some(format!("/v1/attempts/{ID}/prompt").as_str())
        );
        assert_eq!(
            upstream_path("POST", &format!("/api/fleet/attempts/{ID}/interrupt")).as_deref(),
            Some(format!("/v1/attempts/{ID}/interrupt").as_str())
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/claims?include=foreign").as_deref(),
            Some("/v1/claims?include=foreign")
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/claims?include=expired").as_deref(),
            Some("/v1/claims?include=expired")
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/claims?include=foreign,expired").as_deref(),
            Some("/v1/claims?include=foreign,expired")
        );
        assert_eq!(
            upstream_path("GET", "/api/fleet/dispatch/status").as_deref(),
            Some("/v1/dispatch/status")
        );
        assert_eq!(
            upstream_path("POST", "/api/fleet/dispatch/pause").as_deref(),
            Some("/v1/dispatch/pause")
        );
        assert_eq!(
            upstream_path("POST", "/api/fleet/dispatch/resume").as_deref(),
            Some("/v1/dispatch/resume")
        );

        for refused in [
            ("GET", "/api/fleet/machines/aspen3/drain".to_string()),
            ("POST", "/api/fleet/machines/Aspen3/drain".to_string()),
            ("POST", "/api/fleet/machines/../drain".to_string()),
            ("POST", "/api/fleet/machines/aspen3/drain?x=1".to_string()),
            ("POST", format!("/api/fleet/attempts/{ID}/pane")),
            ("GET", format!("/api/fleet/attempts/{ID}/pane?")),
            ("GET", format!("/api/fleet/attempts/{ID}/pane?lines=0")),
            ("GET", format!("/api/fleet/attempts/{ID}/pane?lines=1001")),
            ("GET", format!("/api/fleet/attempts/{ID}/pane?lines=abc")),
            (
                "GET",
                format!("/api/fleet/attempts/{ID}/pane?lines=10&extra=1"),
            ),
            ("GET", format!("/api/fleet/attempts/{ID}/pane?foo=1")),
            ("GET", format!("/api/fleet/attempts/not-hex/pane")),
            ("GET", format!("/api/fleet/attempts/{ID}/prompt")),
            ("POST", format!("/api/fleet/attempts/{ID}/prompt?x=1")),
            ("GET", format!("/api/fleet/attempts/{ID}/interrupt")),
            ("POST", format!("/api/fleet/attempts/{ID}/interrupt?x=1")),
            ("GET", "/api/fleet/claims?".to_string()),
            ("GET", "/api/fleet/claims?include=".to_string()),
            ("GET", "/api/fleet/claims?include=bogus".to_string()),
            (
                "GET",
                "/api/fleet/claims?include=foreign,foreign".to_string(),
            ),
            ("GET", "/api/fleet/claims?include=foreign,".to_string()),
            ("GET", "/api/fleet/claims?other=1".to_string()),
            ("POST", "/api/fleet/dispatch/status".to_string()),
            ("GET", "/api/fleet/dispatch/pause".to_string()),
            ("GET", "/api/fleet/dispatch/resume".to_string()),
            ("POST", "/api/fleet/dispatch/pause?x=1".to_string()),
            ("GET", "/api/fleet/dispatch/status?x=1".to_string()),
        ] {
            assert_eq!(upstream_path(refused.0, &refused.1), None, "{refused:?}");
        }
    }

    #[test]
    // r[verify kiln.fleet.local_copy_census]
    fn repositories_route_is_strictly_allowlisted() {
        assert_eq!(
            upstream_path("GET", "/api/fleet/repositories").as_deref(),
            Some("/v1/repositories")
        );
        for refused in [
            ("POST", "/api/fleet/repositories"),
            ("PUT", "/api/fleet/repositories"),
            ("DELETE", "/api/fleet/repositories"),
            ("GET", "/api/fleet/repositories/"),
            ("GET", "/api/fleet/repositories/extra"),
            ("GET", "/api/fleet/repositories?"),
            ("GET", "/api/fleet/repositories?machine=britton-desktop"),
            ("GET", "/api/fleet/repositories#frag"),
            ("GET", "/api/fleet/repositories/../claims"),
            ("GET", "/api/fleet/../repositories"),
            ("GET", "/api/fleet/repositories%3fx=1"),
            ("GET", "/api/fleet/repositories\r\n"),
            ("GET", "/api/fleet//repositories"),
        ] {
            assert_eq!(upstream_path(refused.0, refused.1), None, "{refused:?}");
        }
    }

    #[test]
    fn forwards_one_request_and_bounds_the_response() {
        let listener =
            TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!("address"));
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
            let mut reader =
                BufReader::new(stream.try_clone().unwrap_or_else(|_| unreachable!("clone")));
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader
                    .read_line(&mut line)
                    .unwrap_or_else(|_| unreachable!("read"));
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value
                        .trim()
                        .parse()
                        .unwrap_or_else(|_| unreachable!("length"));
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader
                .read_exact(&mut body)
                .unwrap_or_else(|_| unreachable!("body"));
            let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"attempts\":[]}";
            stream
                .try_clone()
                .unwrap_or_else(|_| unreachable!("response stream"))
                .write_all(response)
                .unwrap_or_else(|_| unreachable!("write"));
            (request, body)
        });
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        let reply = client
            .call("POST", "/v1/claims", Some(br#"{"scope":"repo"}"#))
            .unwrap_or_else(|_| unreachable!("reply"));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.content_type, JSON_CONTENT_TYPE);
        assert_eq!(reply.body, br#"{"attempts":[]}"#);
        let (request, body) = server.join().unwrap_or_else(|_| unreachable!("server"));
        assert!(request.starts_with("POST /v1/claims HTTP/1.1\r\n"));
        assert_eq!(body, br#"{"scope":"repo"}"#);
    }

    #[test]
    // r[verify kiln.fleet.unified_console_surface.scenario.proxy]
    fn preserves_prometheus_and_json_content_types_for_metrics_and_version() {
        let listener =
            TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!("address"));
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
                let mut reader =
                    BufReader::new(stream.try_clone().unwrap_or_else(|_| unreachable!("clone")));
                let mut request_line = String::new();
                reader
                    .read_line(&mut request_line)
                    .unwrap_or_else(|_| unreachable!("request"));
                loop {
                    let mut line = String::new();
                    reader
                        .read_line(&mut line)
                        .unwrap_or_else(|_| unreachable!("header"));
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or("/");
                let (status, content_type, body) = match path {
                    "/v1/metrics" => (
                        "200 OK",
                        "text/plain; version=0.0.4; charset=utf-8",
                        "# TYPE kiln_fleet_claims gauge\nkiln_fleet_claims 2\n",
                    ),
                    "/v1/version" => (
                        "200 OK",
                        "application/json",
                        r#"{"machine":"m","version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
                    ),
                    _ => ("404 Not Found", "application/json", r#"{"error":"nope"}"#),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .try_clone()
                    .unwrap_or_else(|_| unreachable!("response"))
                    .write_all(response.as_bytes())
                    .unwrap_or_else(|_| unreachable!("write"));
            }
        });
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        let metrics = client
            .call("GET", "/v1/metrics", None)
            .unwrap_or_else(|_| unreachable!("metrics"));
        assert_eq!(metrics.status, 200);
        assert_eq!(metrics.content_type, PROMETHEUS_CONTENT_TYPE);
        assert!(String::from_utf8_lossy(&metrics.body).contains("kiln_fleet_claims 2"));

        let version = client
            .call("GET", "/v1/version", None)
            .unwrap_or_else(|_| unreachable!("version"));
        assert_eq!(version.status, 200);
        assert_eq!(version.content_type, JSON_CONTENT_TYPE);
        assert!(String::from_utf8_lossy(&version.body).contains("aaaaaaaaaaaaaaaa"));

        let missing = client
            .call("GET", "/v1/unknown", None)
            .unwrap_or_else(|_| unreachable!("missing"));
        assert_eq!(missing.status, 404);
        assert_eq!(missing.content_type, JSON_CONTENT_TYPE);
        server.join().unwrap_or_else(|_| unreachable!("server"));
    }

    #[test]
    fn rejects_an_oversized_response() {
        let listener =
            TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!("address"));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
            let body_len = MIN_FLEET_RESPONSE_BYTES + 10_000;
            let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\n\r\n");
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&vec![b'x'; body_len]);
        });
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        assert!(client.call("GET", "/v1/claims", None).is_err());
        server.join().unwrap_or_else(|_| unreachable!("server"));
    }

    fn profile(address: std::net::SocketAddr) -> FleetProfile {
        FleetProfile {
            schema: FLEET_PROFILE_SCHEMA.into(),
            address: address.to_string(),
            timeout_ms: 1_000,
            max_response_bytes: MIN_FLEET_RESPONSE_BYTES,
        }
    }

    fn event_server(
        expected: usize,
        support_snapshot: bool,
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        let listener =
            TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!("address"));
        let server = std::thread::spawn(move || {
            for _ in 0..expected {
                let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
                let mut reader =
                    BufReader::new(stream.try_clone().unwrap_or_else(|_| unreachable!("clone")));
                let mut request = String::new();
                reader
                    .read_line(&mut request)
                    .unwrap_or_else(|_| unreachable!("request"));
                loop {
                    let mut line = String::new();
                    reader
                        .read_line(&mut line)
                        .unwrap_or_else(|_| unreachable!("header"));
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let (status, body) = match path {
                    "/v1/snapshot" if support_snapshot => (
                        "200 OK",
                        r#"{"version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","health":{"machine":"m","version":"0","api":"v1"},"claims":{"claims":[]},"work":{"ready_unclaimed":0,"ranked":[],"blocked":[]},"attempts":{"attempts":[]},"decisions":{"decisions":[]}}"#,
                    ),
                    "/v1/snapshot" => ("404 Not Found", r#"{"error":"not_found"}"#),
                    "/v1/version" => (
                        "200 OK",
                        r#"{"version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
                    ),
                    "/v1/health" => ("200 OK", r#"{"machine":"m","version":"0","api":"v1"}"#),
                    "/v1/claims" => ("200 OK", r#"{"claims":[]}"#),
                    "/v1/work" => (
                        "200 OK",
                        r#"{"ready_unclaimed":0,"ranked":[],"blocked":[]}"#,
                    ),
                    "/v1/attempts" => ("200 OK", r#"{"attempts":[]}"#),
                    "/v1/decisions" => ("200 OK", r#"{"decisions":[]}"#),
                    _ => ("200 OK", r#"{}"#),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .try_clone()
                    .unwrap_or_else(|_| unreachable!("response"))
                    .write_all(response.as_bytes())
                    .unwrap_or_else(|_| unreachable!("write"));
            }
        });
        (address, server)
    }

    #[test]
    fn events_wait_for_a_change_then_return_one_consistent_snapshot() {
        let (address, server) = event_server(1, true);
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        assert!(matches!(
            client.events_with_wait(Some("a".repeat(64)), 0),
            Ok(EventFrame::Heartbeat)
        ));
        server.join().unwrap_or_else(|_| unreachable!("server"));

        // Fast path: 1 request against /v1/snapshot.
        let (address, server) = event_server(1, true);
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        let Ok(EventFrame::Snapshot { version, data }) = client.events_with_wait(None, 0) else {
            unreachable!("fast-path snapshot")
        };
        assert_eq!(version, "a".repeat(64));
        let value: Value = serde_json::from_slice(&data).unwrap_or_else(|_| unreachable!("json"));
        assert_eq!(value.pointer("/version"), Some(&json!("a".repeat(64))));
        assert_eq!(value.pointer("/claims/claims"), Some(&json!([])));
        assert_eq!(value.pointer("/work/ready_unclaimed"), Some(&json!(0)));
        server.join().unwrap_or_else(|_| unreachable!("server"));

        // Legacy fallback: 404 on /v1/snapshot falls back to the 6 legacy calls.
        let (address, server) = event_server(7, false);
        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
        let Ok(EventFrame::Snapshot { version, data }) = client.events_with_wait(None, 0) else {
            unreachable!("fallback snapshot")
        };
        assert_eq!(version, "a".repeat(64));
        let value: Value = serde_json::from_slice(&data).unwrap_or_else(|_| unreachable!("json"));
        assert_eq!(value.pointer("/version"), Some(&json!("a".repeat(64))));
        assert_eq!(value.pointer("/claims/claims"), Some(&json!([])));
        assert_eq!(value.pointer("/work/ready_unclaimed"), Some(&json!(0)));
        server.join().unwrap_or_else(|_| unreachable!("server"));
    }

    #[test]
    fn profile_admission_is_loopback_only() {
        let mut profile = profile(
            "127.0.0.1:8095"
                .parse()
                .unwrap_or_else(|_| unreachable!("address")),
        );
        assert!(profile.admit().is_ok());
        profile.address = "10.0.0.1:8095".into();
        assert!(profile.admit().is_err());
        profile.address = "127.0.0.1:8095".into();
        profile.timeout_ms = 100;
        assert!(profile.admit().is_err());
        profile.timeout_ms = 2_000;
        profile.max_response_bytes = 65_536;
        assert!(profile.admit().is_err());
        profile.max_response_bytes = 1_048_576;
        profile.schema = "kiln.web-fleet.v2".into();
        assert!(profile.admit().is_err());
    }

    #[test]
    fn live_claims_rejects_uncanonical_and_malformed_claim_scopes() {
        use kiln_core::fleet::{
            ClaimState, FleetAgent, FleetClaim, FleetScope, FleetTarget, MirrorStatus, ScopePath,
            parse_scope_text,
        };
        use kiln_core::types::ContentId;

        let make_claim = |scope: FleetScope| FleetClaim {
            identity: ContentId::from_blake3_hex("f".repeat(64))
                .unwrap_or_else(|e| unreachable!("{e:?}")),
            scope,
            holder: FleetAgent {
                tool: "codex".into(),
                host: "aspen3".into(),
                session: "s-claim".into(),
            },
            purpose: "test".into(),
            fence: 1,
            initial_fence: None,
            granted_ms: 1_000,
            expires_ms: 600_000,
            state: ClaimState::Open,
            attempt: None,
            claim_mirror: MirrorStatus::Posted { message_id: None },
            release_mirror: MirrorStatus::Pending,
        };

        let cases = [
            // 1. Non-lowercase repository -> rejected
            (
                make_claim(FleetScope {
                    target: FleetTarget::Repository("OnixResearch/Kiln".into()),
                    path: ScopePath::Whole,
                }),
                false,
            ),
            // 2. Unnormalized path -> rejected
            (
                make_claim(FleetScope {
                    target: FleetTarget::Repository("onixresearch/kiln".into()),
                    path: ScopePath::Path("./crates/".into()),
                }),
                false,
            ),
            // 3. Traversal path -> rejected
            (
                make_claim(FleetScope {
                    target: FleetTarget::Repository("onixresearch/kiln".into()),
                    path: ScopePath::Path("crates/../secret".into()),
                }),
                false,
            ),
            // 4. Canonical claim -> accepted
            (
                make_claim(
                    parse_scope_text("OnixResearch/Kiln .")
                        .unwrap_or_else(|e| unreachable!("{e:?}")),
                ),
                true,
            ),
        ];

        for (claim, expect_ok) in cases {
            let body = serde_json::to_string(&json!({ "claims": [claim] }))
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            let listener =
                TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
            let address = listener
                .local_addr()
                .unwrap_or_else(|_| unreachable!("address"));
            let server = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
                let mut reader =
                    BufReader::new(stream.try_clone().unwrap_or_else(|_| unreachable!("clone")));
                loop {
                    let mut line = String::new();
                    reader
                        .read_line(&mut line)
                        .unwrap_or_else(|_| unreachable!("header"));
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .try_clone()
                    .unwrap_or_else(|_| unreachable!("response"))
                    .write_all(response.as_bytes())
                    .unwrap_or_else(|_| unreachable!("write"));
            });
            let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));
            let res = client.live_claims();
            server.join().unwrap_or_else(|_| unreachable!("server"));
            if expect_ok {
                let claims = res.unwrap_or_else(|()| unreachable!("canonical claim should pass"));
                assert_eq!(claims.len(), 1);
            } else {
                assert!(res.is_err(), "non-canonical claim scope must fail closed");
            }
        }
    }

    #[test]
    fn control_plane_proxy_routes_allow_valid_and_reject_malformed() {
        for (method, path, expected) in [
            ("GET", "/api/fleet/snapshot", "/v1/snapshot"),
            ("GET", "/api/fleet/watch", "/v1/watch"),
            (
                "GET",
                "/api/fleet/watch?since=007&format=sse&wait_ms=5000",
                "/v1/watch?since=7&format=sse&wait_ms=5000",
            ),
            (
                "GET",
                "/api/fleet/watch?format=json&since=12",
                "/v1/watch?since=12&format=json",
            ),
            ("GET", "/api/fleet/machines/drift", "/v1/machines/drift"),
            (
                "POST",
                "/api/fleet/machines/aspen3/spec",
                "/v1/machines/aspen3/spec",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/status",
                "/v1/machines/aspen3/status",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/cordon",
                "/v1/machines/aspen3/cordon",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/uncordon",
                "/v1/machines/aspen3/uncordon",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/taints",
                "/v1/machines/aspen3/taints",
            ),
            (
                "GET",
                "/api/fleet/disruption-budgets",
                "/v1/disruption-budgets",
            ),
            (
                "POST",
                "/api/fleet/disruption-budgets",
                "/v1/disruption-budgets",
            ),
            ("GET", "/api/fleet/finalizers", "/v1/finalizers"),
            (
                "POST",
                "/api/fleet/finalizers/att-1/confirm",
                "/v1/finalizers/att-1/confirm",
            ),
            (
                "POST",
                "/api/fleet/finalizers/att-1/force-clear",
                "/v1/finalizers/att-1/force-clear",
            ),
            ("GET", "/api/fleet/reconcile/plan", "/v1/reconcile/plan"),
            ("GET", "/api/fleet/tokens", "/v1/tokens"),
            ("POST", "/api/fleet/tokens", "/v1/tokens"),
            (
                "POST",
                "/api/fleet/tokens/tok-1/revoke",
                "/v1/tokens/tok-1/revoke",
            ),
            ("GET", "/api/fleet/approvals", "/v1/approvals"),
            (
                "POST",
                "/api/fleet/approvals/apr-1/approve",
                "/v1/approvals/apr-1/approve",
            ),
            ("POST", "/api/fleet/config/reload", "/v1/config/reload"),
            ("POST", "/api/fleet/remediate/plan", "/v1/remediate/plan"),
            ("POST", "/api/fleet/remediate/apply", "/v1/remediate/apply"),
            (
                "POST",
                "/api/fleet/compute/scale/plan",
                "/v1/compute/scale/plan",
            ),
            (
                "POST",
                "/api/fleet/compute/scale/apply",
                "/v1/compute/scale/apply",
            ),
            (
                "POST",
                "/api/fleet/workload-identity/token",
                "/v1/workload-identity/token",
            ),
        ] {
            assert_eq!(
                upstream_path(method, path).as_deref(),
                Some(expected),
                "{method} {path}"
            );
        }

        for (method, path) in [
            ("POST", "/api/fleet/snapshot"),
            ("POST", "/api/fleet/watch"),
            ("POST", "/api/fleet/reconcile/plan"),
            ("GET", "/api/fleet/reconcile/plan?x=1"),
            ("GET", "/api/fleet/watch?since=abc"),
            ("GET", "/api/fleet/watch?format=xml"),
            ("GET", "/api/fleet/watch?since=1&since=2"),
            ("GET", "/api/fleet/watch?wait_ms=99999"),
            ("GET", "/api/fleet/watch?wait_ms=abc"),
            ("GET", "/api/fleet/machines/aspen3/cordon"),
            ("POST", "/api/fleet/machines/../cordon"),
            ("POST", "/api/fleet/machines/ASPEN3/cordon"),
            ("GET", "/api/fleet/finalizers/att-1/force-clear"),
            ("POST", "/api/fleet/finalizers/bad%20id/force-clear"),
            ("DELETE", "/api/fleet/tokens"),
            ("GET", "/api/fleet/tokens?x=1"),
            ("GET", "/api/fleet/tokens/tok-1/revoke"),
            ("POST", "/api/fleet/tokens/../revoke"),
            ("POST", "/api/fleet/tokens/bad%20id/revoke"),
            ("POST", "/api/fleet/approvals"),
            ("GET", "/api/fleet/approvals?x=1"),
            ("GET", "/api/fleet/approvals/apr-1/approve"),
            ("POST", "/api/fleet/approvals/../approve"),
            ("POST", "/api/fleet/approvals/bad%20id/approve"),
            ("GET", "/api/fleet/config/reload"),
            ("POST", "/api/fleet/config/reload?x=1"),
            ("GET", "/api/fleet/remediate/plan"),
            ("POST", "/api/fleet/remediate/plan?x=1"),
            ("GET", "/api/fleet/remediate/apply"),
            ("POST", "/api/fleet/remediate/apply?x=1"),
            ("GET", "/api/fleet/compute/scale/plan"),
            ("POST", "/api/fleet/compute/scale/plan?x=1"),
            ("GET", "/api/fleet/compute/scale/apply"),
            ("POST", "/api/fleet/compute/scale/apply?x=1"),
            ("GET", "/api/fleet/workload-identity/token"),
            ("POST", "/api/fleet/workload-identity/token?x=1"),
        ] {
            assert_eq!(
                upstream_path(method, path),
                None,
                "expected rejection for {method} {path}"
            );
        }
    }

    #[test]
    // r[verify kiln.fleet.rpc_registry.proxy_parity]
    fn upstream_path_delegates_to_fleet_rpc_registry_with_exact_parity() {
        use kiln_core::fleet::routes::{FLEET_RPC_SPECS, FleetRpcId, IdParamKind};
        use kiln_core::fleet::rpc_registry::{FLEET_RPC_REGISTRY, WebProxyPolicy};

        assert_eq!(FleetRpcId::COUNT, 117);
        assert_eq!(FLEET_RPC_SPECS.len(), 117);
        assert_eq!(FLEET_RPC_REGISTRY.len(), 117);

        for spec in FLEET_RPC_REGISTRY {
            let route = FleetRpcId::from_spec_id(spec.id)
                .unwrap_or_else(|| unreachable!("every registry spec has a FleetRpcId variant"));
            let id_sample = match route.id_param_kind() {
                IdParamKind::FinalizerOrTokenId => "att-1",
                IdParamKind::HexIdentity | IdParamKind::None => ID,
            };
            let concrete_v1 = spec
                .path
                .replace("{name}", "aspen3")
                .replace("{pane}", "w1:p1")
                .replace("{id}", id_sample);
            let suffix = concrete_v1
                .strip_prefix("/v1/")
                .unwrap_or_else(|| unreachable!("registry path must start with /v1/"));
            let api_target = format!("/api/fleet/{suffix}");
            match spec.web_proxy {
                WebProxyPolicy::Denied => {
                    assert_eq!(
                        upstream_path(spec.method.as_str(), &api_target),
                        None,
                        "denied registry rpc `{}` must not be proxied",
                        spec.id
                    );
                }
                WebProxyPolicy::ExactPath => {
                    assert_eq!(
                        upstream_path(spec.method.as_str(), &api_target).as_deref(),
                        Some(concrete_v1.as_str()),
                        "exact registry rpc `{}` must be proxied",
                        spec.id
                    );
                }
                WebProxyPolicy::Parameterized => {
                    assert_eq!(
                        upstream_path(spec.method.as_str(), &api_target).as_deref(),
                        Some(concrete_v1.as_str()),
                        "parameterized registry rpc `{}` must be proxied",
                        spec.id
                    );
                    let invalid_v1 = spec
                        .path
                        .replace("{name}", "INVALID_HOST")
                        .replace("{pane}", "--bad")
                        .replace("{id}", "bad!id");
                    let invalid_suffix = invalid_v1
                        .strip_prefix("/v1/")
                        .unwrap_or_else(|| unreachable!("registry path must start with /v1/"));
                    let invalid_target = format!("/api/fleet/{invalid_suffix}");
                    assert_eq!(
                        upstream_path(spec.method.as_str(), &invalid_target),
                        None,
                        "parameterized registry rpc `{}` must reject invalid parameters",
                        spec.id
                    );
                }
            }
        }
    }

    #[test]
    fn projects_and_cairn_routes_enforce_strict_query_bounds() {
        assert_eq!(
            upstream_path("GET", "/api/fleet/projects").as_deref(),
            Some("/v1/projects")
        );
        assert_eq!(
            upstream_path("POST", "/api/fleet/projects/enroll").as_deref(),
            Some("/v1/projects/enroll")
        );
        assert_eq!(
            upstream_path("POST", "/api/fleet/projects/remove").as_deref(),
            Some("/v1/projects/remove")
        );
        assert_eq!(
            upstream_path(
                "GET",
                "/api/fleet/cairn/changes?repository=OnixResearch%2Fkiln&include_archived=true"
            )
            .as_deref(),
            Some("/v1/cairn/changes?repository=onixresearch/kiln&include_archived=true")
        );
        assert_eq!(
            upstream_path(
                "GET",
                "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=add-api&archived=false"
            )
            .as_deref(),
            Some("/v1/cairn/detail?repository=onixresearch/kiln&change=add-api&archived=false")
        );
        for target in [
            "/api/fleet/projects?foo=bar",
            "/api/fleet/cairn/changes?include_archived=maybe",
            "/api/fleet/cairn/changes?repository=../bad",
            "/api/fleet/cairn/changes?unknown=1",
            "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=../bad",
            "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=BadUpper",
            "/api/fleet/cairn/detail?archived=1",
        ] {
            assert_eq!(
                upstream_path("GET", target),
                None,
                "expected reject for {target}"
            );
        }
    }

    #[test]
    fn multi_user_routes_are_strictly_allowlisted_and_validate_params() {
        for (method, target, expected) in [
            ("GET", "/api/fleet/whoami", "/v1/whoami"),
            ("GET", "/api/fleet/windows", "/v1/windows"),
            (
                "GET",
                "/api/fleet/windows?machine=aspen3",
                "/v1/windows?machine=aspen3",
            ),
            (
                "GET",
                "/api/fleet/windows?machine=britton-desktop",
                "/v1/windows?machine=britton-desktop",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/control",
                "/v1/machines/aspen3/windows/w1:p1/control",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire",
                "/v1/machines/aspen3/windows/w1:p1/control/acquire",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/t2p/control/release",
                "/v1/machines/aspen3/windows/t2p/control/release",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream",
                "/v1/machines/aspen3/windows/w1:p1/stream",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=0&observe=true",
                "/v1/machines/aspen3/windows/w1:p1/stream?history=0&observe=true",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=false&history=05000",
                "/v1/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=true",
                "/v1/machines/aspen3/windows/w1:p1/stream?observe=true",
            ),
            ("GET", "/api/fleet/presence", "/v1/presence"),
            ("POST", "/api/fleet/presence", "/v1/presence"),
            ("GET", "/api/fleet/fairness", "/v1/fairness"),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        for (method, target) in [
            ("POST", "/api/fleet/whoami"),
            ("GET", "/api/fleet/whoami?x=1"),
            ("POST", "/api/fleet/windows"),
            ("GET", "/api/fleet/windows?"),
            ("GET", "/api/fleet/windows?machine="),
            ("GET", "/api/fleet/windows?machine=ASPEN3"),
            ("GET", "/api/fleet/windows?machine=-bad"),
            ("GET", "/api/fleet/windows?machine=../etc"),
            ("GET", "/api/fleet/windows?machine=aspen3&extra=1"),
            ("GET", "/api/fleet/windows?machine=aspen3&machine=aspen3"),
            ("GET", "/api/fleet/windows?host=aspen3"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/control"),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/control?x=1",
            ),
            ("GET", "/api/fleet/machines/ASPEN3/windows/w1:p1/control"),
            ("GET", "/api/fleet/machines/aspen3/windows/--help/control"),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire?x=1",
            ),
            (
                "POST",
                "/api/fleet/machines/ASPEN3/windows/w1:p1/control/acquire",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/control/release",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/control/release?x=1",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/--bad/control/release",
            ),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/stream"),
            ("GET", "/api/fleet/machines/ASPEN3/windows/w1:p1/stream"),
            ("GET", "/api/fleet/machines/aspen3/windows/--bad/stream"),
            ("GET", "/api/fleet/machines/aspen3/windows/w1:p1/stream?"),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=5001",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=-1",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=+10",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=abc",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=1&history=2",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=1",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=yes",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=true&observe=false",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?extra=1",
            ),
            ("DELETE", "/api/fleet/presence"),
            ("GET", "/api/fleet/presence?x=1"),
            ("POST", "/api/fleet/presence?x=1"),
            ("POST", "/api/fleet/fairness"),
            ("GET", "/api/fleet/fairness?x=1"),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target}"
            );
        }
    }

    #[test]
    fn work_list_and_watch_queries_validate_multi_user_filters() {
        let max_owner = "a".repeat(MAX_WORK_OWNER_QUERY_BYTES);
        let max_owner_target = format!("/api/fleet/work?owner={max_owner}");
        let max_owner_expected = format!("/v1/work?owner={max_owner}");
        for (target, expected) in [
            ("/api/fleet/work", "/v1/work"),
            (
                "/api/fleet/work?repo=OnixResearch%2Fkiln&owner=alice@example.com&tenant=Team-Alpha&mine=true",
                "/v1/work?repo=onixresearch/kiln&owner=alice@example.com&tenant=team-alpha&mine=true",
            ),
            (
                "/api/fleet/work?mine=false&tenant=Alice%40Example.com&repo=onixresearch/kiln",
                "/v1/work?repo=onixresearch/kiln&tenant=alice@example.com&mine=false",
            ),
            (max_owner_target.as_str(), max_owner_expected.as_str()),
            (
                "/api/fleet/watch?repo=OnixResearch%2Fkiln",
                "/v1/watch?repo=onixresearch/kiln",
            ),
            (
                "/api/fleet/watch?repo=onixresearch/kiln&since=42&format=sse&wait_ms=1000",
                "/v1/watch?since=42&format=sse&wait_ms=1000&repo=onixresearch/kiln",
            ),
        ] {
            assert_eq!(
                upstream_path("GET", target).as_deref(),
                Some(expected),
                "GET {target}"
            );
        }

        let oversized_owner = format!(
            "/api/fleet/work?owner={}",
            "a".repeat(MAX_WORK_OWNER_QUERY_BYTES + 1)
        );
        for target in [
            "/api/fleet/work?",
            "/api/fleet/work?repo=../bad",
            "/api/fleet/work?repo=no-slash",
            "/api/fleet/work?repo=a/b/c",
            "/api/fleet/work?repo=a%20b/c",
            "/api/fleet/work?repo=onixresearch/kiln&repo=onixresearch/kiln",
            "/api/fleet/work?owner=",
            oversized_owner.as_str(),
            "/api/fleet/work?owner=alice=bob",
            "/api/fleet/work?owner=alice?x=1",
            "/api/fleet/work?owner=alice&owner=bob",
            "/api/fleet/work?tenant=",
            "/api/fleet/work?tenant=../bad",
            "/api/fleet/work?tenant=.leading",
            "/api/fleet/work?tenant=bad/slash",
            "/api/fleet/work?tenant=bad%20space",
            "/api/fleet/work?tenant=team-a&tenant=team-b",
            "/api/fleet/work?mine=1",
            "/api/fleet/work?mine=yes",
            "/api/fleet/work?mine=true&mine=false",
            "/api/fleet/work?unknown=1",
            "/api/fleet/watch?repo=bad",
            "/api/fleet/watch?repo=../escape",
            "/api/fleet/watch?repo=onixresearch/kiln&repo=onixresearch/kiln",
            "/api/fleet/watch?repo=onixresearch/kiln&unknown=1",
        ] {
            assert_eq!(
                upstream_path("GET", target),
                None,
                "expected reject for GET {target}"
            );
        }
    }

    #[test]
    fn forwards_if_none_match_authorization_and_handles_etag_and_304() {
        let listener =
            TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!("address"));
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for step in 0..3 {
                let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
                let mut reader =
                    BufReader::new(stream.try_clone().unwrap_or_else(|_| unreachable!("clone")));
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader
                        .read_line(&mut line)
                        .unwrap_or_else(|_| unreachable!("header"));
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                seen.push(request);
                let response: &[u8] = match step {
                    0 => {
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rv-42\"\r\nContent-Length: 9\r\nConnection: close\r\n\r\n{\"rv\":42}"
                    }
                    1 => {
                        b"HTTP/1.1 304 Not Modified\r\nETag: \"rv-42\"\r\nConnection: close\r\n\r\n"
                    }
                    _ => {
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 7\r\nConnection: close\r\n\r\n: ok\n\n\n"
                    }
                };
                stream
                    .try_clone()
                    .unwrap_or_else(|_| unreachable!("response"))
                    .write_all(response)
                    .unwrap_or_else(|_| unreachable!("write"));
            }
            seen
        });

        let client = Client::new(&profile(address)).unwrap_or_else(|_| unreachable!("client"));

        let initial = client
            .call_with_headers(
                "GET",
                "/v1/snapshot",
                None,
                ForwardHeaders {
                    if_none_match: None,
                    authorization: Some("Bearer kiln_test_token_123"),
                },
            )
            .unwrap_or_else(|()| unreachable!("initial 200 reply"));
        assert_eq!(initial.status, 200);
        assert_eq!(initial.content_type, JSON_CONTENT_TYPE);
        assert_eq!(initial.etag.as_deref(), Some("\"rv-42\""));
        assert_eq!(initial.body, br#"{"rv":42}"#);

        let cached = client
            .call_with_headers(
                "GET",
                "/v1/snapshot",
                None,
                ForwardHeaders {
                    if_none_match: Some("\"rv-42\""),
                    authorization: Some("Bearer kiln_test_token_123"),
                },
            )
            .unwrap_or_else(|()| unreachable!("304 reply must not be treated as error"));
        assert_eq!(cached.status, 304);
        assert_eq!(cached.etag.as_deref(), Some("\"rv-42\""));
        assert!(cached.body.is_empty());

        let sanitized = client
            .call_with_headers(
                "GET",
                "/v1/machines/aspen3/windows/w1:p1/stream",
                None,
                ForwardHeaders {
                    if_none_match: Some("\"rv-1\"\r\nX-Injected: 1"),
                    authorization: Some("Bearer bad\ntoken"),
                },
            )
            .unwrap_or_else(|()| unreachable!("sanitized reply"));
        assert_eq!(sanitized.status, 200);
        assert_eq!(sanitized.content_type, SSE_CONTENT_TYPE);
        assert_eq!(sanitized.etag, None);

        let seen = server.join().unwrap_or_else(|_| unreachable!("server"));
        assert_eq!(seen.len(), 3);
        let req0 = seen
            .first()
            .unwrap_or_else(|| unreachable!("req0"))
            .to_ascii_lowercase();
        assert!(req0.contains("authorization: bearer kiln_test_token_123\r\n"));
        assert!(!req0.contains("if-none-match:"));

        let req1 = seen
            .get(1)
            .unwrap_or_else(|| unreachable!("req1"))
            .to_ascii_lowercase();
        assert!(req1.contains("if-none-match: \"rv-42\"\r\n"));
        assert!(req1.contains("authorization: bearer kiln_test_token_123\r\n"));

        let req2 = seen
            .get(2)
            .unwrap_or_else(|| unreachable!("req2"))
            .to_ascii_lowercase();
        assert!(!req2.contains("if-none-match:"));
        assert!(!req2.contains("authorization:"));
        assert!(!req2.contains("x-injected:"));
    }

    #[test]
    fn renewal_and_slurm_routes_are_strictly_allowlisted_and_validate_params() {
        use kiln_core::fleet::routes::{FleetRpcId, IdParamKind, MAX_FINALIZER_OR_TOKEN_ID_BYTES};

        assert_eq!(
            FleetRpcId::ClaimsRenewSession.id_param_kind(),
            IdParamKind::None
        );
        assert_eq!(FleetRpcId::SlurmStatus.id_param_kind(), IdParamKind::None);
        assert_eq!(FleetRpcId::SlurmSubmit.id_param_kind(), IdParamKind::None);
        assert_eq!(
            FleetRpcId::SlurmJobGet.id_param_kind(),
            IdParamKind::FinalizerOrTokenId
        );
        assert_eq!(
            FleetRpcId::SlurmJobCancel.id_param_kind(),
            IdParamKind::FinalizerOrTokenId
        );

        let hex_job_target = format!("/api/fleet/slurm/jobs/{ID}");
        let hex_job_expected = format!("/v1/slurm/jobs/{ID}");
        let hex_cancel_target = format!("/api/fleet/slurm/jobs/{ID}/cancel");
        let hex_cancel_expected = format!("/v1/slurm/jobs/{ID}/cancel");

        for (method, target, expected) in [
            (
                "POST",
                "/api/fleet/claims/renew-session",
                "/v1/claims/renew-session",
            ),
            ("GET", "/api/fleet/slurm/status", "/v1/slurm/status"),
            ("POST", "/api/fleet/slurm/submit", "/v1/slurm/submit"),
            (
                "GET",
                "/api/fleet/slurm/jobs/job-42",
                "/v1/slurm/jobs/job-42",
            ),
            (
                "GET",
                "/api/fleet/slurm/jobs/SLURM_job_123-abc",
                "/v1/slurm/jobs/SLURM_job_123-abc",
            ),
            ("GET", hex_job_target.as_str(), hex_job_expected.as_str()),
            (
                "POST",
                "/api/fleet/slurm/jobs/job-42/cancel",
                "/v1/slurm/jobs/job-42/cancel",
            ),
            (
                "POST",
                "/api/fleet/slurm/jobs/SLURM_job_123-abc/cancel",
                "/v1/slurm/jobs/SLURM_job_123-abc/cancel",
            ),
            (
                "POST",
                hex_cancel_target.as_str(),
                hex_cancel_expected.as_str(),
            ),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        let max_valid_id = "a".repeat(MAX_FINALIZER_OR_TOKEN_ID_BYTES);
        let oversized_id = "a".repeat(MAX_FINALIZER_OR_TOKEN_ID_BYTES + 1);
        assert!(validate_rpc_path_params(
            FleetRpcId::SlurmJobGet,
            &format!("/v1/slurm/jobs/{max_valid_id}")
        ));
        assert!(validate_rpc_path_params(
            FleetRpcId::SlurmJobCancel,
            &format!("/v1/slurm/jobs/{max_valid_id}/cancel")
        ));
        assert!(!validate_rpc_path_params(
            FleetRpcId::SlurmJobGet,
            &format!("/v1/slurm/jobs/{oversized_id}")
        ));
        assert!(!validate_rpc_path_params(
            FleetRpcId::SlurmJobCancel,
            &format!("/v1/slurm/jobs/{oversized_id}/cancel")
        ));
        for bad_segment in [
            "",
            "..",
            "bad.id",
            "bad!id",
            "bad/id",
            "bad\x00id",
            "bad\nid",
        ] {
            assert!(
                !validate_rpc_path_params(
                    FleetRpcId::SlurmJobGet,
                    &format!("/v1/slurm/jobs/{bad_segment}")
                ),
                "expected validate_rpc_path_params rejection for SlurmJobGet `{bad_segment:?}`"
            );
            assert!(
                !validate_rpc_path_params(
                    FleetRpcId::SlurmJobCancel,
                    &format!("/v1/slurm/jobs/{bad_segment}/cancel")
                ),
                "expected validate_rpc_path_params rejection for SlurmJobCancel `{bad_segment:?}`"
            );
        }

        let oversized_get_target = format!("/api/fleet/slurm/jobs/{oversized_id}");
        let oversized_cancel_target = format!("/api/fleet/slurm/jobs/{oversized_id}/cancel");
        for (method, target) in [
            // Invalid methods
            ("GET", "/api/fleet/claims/renew-session"),
            ("PUT", "/api/fleet/claims/renew-session"),
            ("DELETE", "/api/fleet/claims/renew-session"),
            ("POST", "/api/fleet/slurm/status"),
            ("DELETE", "/api/fleet/slurm/status"),
            ("GET", "/api/fleet/slurm/submit"),
            ("DELETE", "/api/fleet/slurm/submit"),
            ("POST", "/api/fleet/slurm/jobs/job-42"),
            ("DELETE", "/api/fleet/slurm/jobs/job-42"),
            ("GET", "/api/fleet/slurm/jobs/job-42/cancel"),
            ("DELETE", "/api/fleet/slurm/jobs/job-42/cancel"),
            // Unexpected query params
            ("POST", "/api/fleet/claims/renew-session?"),
            ("POST", "/api/fleet/claims/renew-session?force=true"),
            ("GET", "/api/fleet/slurm/status?"),
            ("GET", "/api/fleet/slurm/status?partition=gpu"),
            ("POST", "/api/fleet/slurm/submit?"),
            ("POST", "/api/fleet/slurm/submit?dry_run=true"),
            ("GET", "/api/fleet/slurm/jobs/job-42?"),
            ("GET", "/api/fleet/slurm/jobs/job-42?verbose=1"),
            ("POST", "/api/fleet/slurm/jobs/job-42/cancel?"),
            ("POST", "/api/fleet/slurm/jobs/job-42/cancel?signal=KILL"),
            // Trailing slashes, extra segments, fragments, control chars on exact routes
            ("POST", "/api/fleet/claims/renew-session/"),
            ("POST", "/api/fleet/claims/renew-session/extra"),
            ("POST", "/api/fleet/claims/renew-session#frag"),
            ("POST", "/api/fleet/claims/renew-session\r\n"),
            ("GET", "/api/fleet/slurm/status/"),
            ("GET", "/api/fleet/slurm/status/extra"),
            ("GET", "/api/fleet/slurm/status#frag"),
            ("GET", "/api/fleet/slurm/status\r\n"),
            ("POST", "/api/fleet/slurm/submit/"),
            ("POST", "/api/fleet/slurm/submit/extra"),
            ("POST", "/api/fleet/slurm/submit#frag"),
            ("POST", "/api/fleet/slurm/submit\r\n"),
            // Malformed job IDs (traversal, encoding, control chars, whitespace, punctuation, length)
            ("GET", "/api/fleet/slurm/jobs/"),
            ("GET", "/api/fleet/slurm/jobs/.."),
            ("GET", "/api/fleet/slurm/jobs/../status"),
            ("GET", "/api/fleet/slurm/jobs/..%2fstatus"),
            ("GET", "/api/fleet/slurm/jobs/job..42"),
            ("GET", "/api/fleet/slurm/jobs/job.42"),
            ("GET", "/api/fleet/slurm/jobs/job/extra"),
            ("GET", "/api/fleet/slurm/jobs/job%20id"),
            ("GET", "/api/fleet/slurm/jobs/job id"),
            ("GET", "/api/fleet/slurm/jobs/job\nid"),
            ("GET", "/api/fleet/slurm/jobs/job\r\nid"),
            ("GET", "/api/fleet/slurm/jobs/job\x00id"),
            ("GET", "/api/fleet/slurm/jobs/job!42"),
            ("GET", "/api/fleet/slurm/jobs/job-42#frag"),
            ("GET", oversized_get_target.as_str()),
            ("POST", "/api/fleet/slurm/jobs//cancel"),
            ("POST", "/api/fleet/slurm/jobs/../cancel"),
            ("POST", "/api/fleet/slurm/jobs/..%2fcancel/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job..42/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job.42/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job/extra/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job%20id/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job id/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job\nid/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job\r\nid/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job\x00id/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job!42/cancel"),
            ("POST", "/api/fleet/slurm/jobs/job-42/cancel#frag"),
            ("POST", oversized_cancel_target.as_str()),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target:?}"
            );
        }
    }

    #[test]
    fn hc_connections_routes_are_strictly_allowlisted() {
        use kiln_core::fleet::routes::{FleetRpcId, IdParamKind, QueryKind};

        for route in [
            FleetRpcId::HcConnectionsList,
            FleetRpcId::HcConnectionsRegister,
            FleetRpcId::HcConnectionsRemove,
        ] {
            assert_eq!(route.id_param_kind(), IdParamKind::None);
            assert_eq!(route.query_kind(), QueryKind::None);
        }

        for (method, target, expected) in [
            ("GET", "/api/fleet/hc/connections", "/v1/hc/connections"),
            (
                "POST",
                "/api/fleet/hc/connections/register",
                "/v1/hc/connections/register",
            ),
            (
                "POST",
                "/api/fleet/hc/connections/remove",
                "/v1/hc/connections/remove",
            ),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        for (method, target) in [
            ("POST", "/api/fleet/hc/connections"),
            ("PUT", "/api/fleet/hc/connections"),
            ("DELETE", "/api/fleet/hc/connections"),
            ("GET", "/api/fleet/hc/connections/register"),
            ("DELETE", "/api/fleet/hc/connections/register"),
            ("GET", "/api/fleet/hc/connections/remove"),
            ("DELETE", "/api/fleet/hc/connections/remove"),
            ("GET", "/api/fleet/hc/connections?"),
            ("GET", "/api/fleet/hc/connections?connection=all"),
            ("POST", "/api/fleet/hc/connections/register?"),
            ("POST", "/api/fleet/hc/connections/register?x=1"),
            ("POST", "/api/fleet/hc/connections/remove?"),
            ("POST", "/api/fleet/hc/connections/remove?id=alice-local"),
            ("GET", "/api/fleet/hc/connections/"),
            ("GET", "/api/fleet/hc/connections/extra"),
            ("GET", "/api/fleet/hc/connections#frag"),
            ("GET", "/api/fleet/hc/connections\r\n"),
            ("POST", "/api/fleet/hc/connections/register/"),
            ("POST", "/api/fleet/hc/connections/register/extra"),
            ("POST", "/api/fleet/hc/connections/register#frag"),
            ("POST", "/api/fleet/hc/connections/register\r\n"),
            ("POST", "/api/fleet/hc/connections/remove/"),
            ("POST", "/api/fleet/hc/connections/remove/extra"),
            ("POST", "/api/fleet/hc/connections/remove#frag"),
            ("POST", "/api/fleet/hc/connections/remove\r\n"),
            ("GET", "/api/fleet/hc/connections/../claims"),
            ("POST", "/api/fleet/hc/connections/..%2fregister"),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target:?}"
            );
        }
    }

    #[test]
    fn hc_connection_query_validation_covers_windows_routes() {
        use kiln_core::fleet::wire_types::{HcConnectionId, TenantId};

        let max_conn = "a".repeat(HcConnectionId::MAX_BYTES);
        let oversized_conn = "a".repeat(HcConnectionId::MAX_BYTES + 1);
        let max_owner = "u".repeat(TenantId::MAX_BYTES);
        let oversized_owner = "u".repeat(TenantId::MAX_BYTES + 1);

        let max_machine_list_target =
            format!("/api/fleet/machines/aspen3/windows?connection={max_conn}");
        let max_machine_list_expected =
            format!("/v1/machines/aspen3/windows?connection={max_conn}");
        let max_stream_target = format!(
            "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false&connection={max_conn}"
        );
        let max_stream_expected = format!(
            "/v1/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false&connection={max_conn}"
        );
        let max_windows_owner_target = format!("/api/fleet/windows?owner={max_owner}");
        let max_windows_owner_expected = format!("/v1/windows?owner={max_owner}");

        for (method, target, expected) in [
            // QueryKind::WindowsConnection
            (
                "GET",
                "/api/fleet/machines/aspen3/windows?connection=all",
                "/v1/machines/aspen3/windows?connection=all",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows?connection=Alice-Local",
                "/v1/machines/aspen3/windows?connection=alice-local",
            ),
            (
                "GET",
                max_machine_list_target.as_str(),
                max_machine_list_expected.as_str(),
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=all",
                "/v1/machines/aspen3/windows/w1:p1/send?connection=all",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=alice-local",
                "/v1/machines/aspen3/windows/w1:p1/send?connection=alice-local",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/keys?connection=alice.dev_01-local",
                "/v1/machines/aspen3/windows/w1:p1/keys?connection=alice.dev_01-local",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/interrupt?connection=ALL",
                "/v1/machines/aspen3/windows/w1:p1/interrupt?connection=all",
            ),
            // QueryKind::WindowsList
            (
                "GET",
                "/api/fleet/windows?connection=all",
                "/v1/windows?connection=all",
            ),
            (
                "GET",
                "/api/fleet/windows?connection=alice-local",
                "/v1/windows?connection=alice-local",
            ),
            (
                "GET",
                "/api/fleet/windows?owner=Alice%40Example.com",
                "/v1/windows?owner=alice@example.com",
            ),
            (
                "GET",
                max_windows_owner_target.as_str(),
                max_windows_owner_expected.as_str(),
            ),
            (
                "GET",
                "/api/fleet/windows?owner=alice@example.com&connection=Alice-Local&machine=aspen3",
                "/v1/windows?machine=aspen3&connection=alice-local&owner=alice@example.com",
            ),
            // QueryKind::WindowsStream
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=all",
                "/v1/machines/aspen3/windows/w1:p1/stream?connection=all",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=Alice-Local&observe=true&history=0200",
                "/v1/machines/aspen3/windows/w1:p1/stream?history=200&observe=true&connection=alice-local",
            ),
            (
                "GET",
                max_stream_target.as_str(),
                max_stream_expected.as_str(),
            ),
            // QueryKind::WindowCapture
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=all",
                "/v1/machines/aspen3/windows/w1:p1/capture?connection=all",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=alice-local&format=text",
                "/v1/machines/aspen3/windows/w1:p1/capture?format=text&connection=alice-local",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=Alice-Local&source=visible&lines=040&format=ansi",
                "/v1/machines/aspen3/windows/w1:p1/capture?lines=40&format=ansi&source=visible&connection=alice-local",
            ),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        let bad_connections = [
            "",
            "../bad",
            "a..b",
            "a/b",
            "a\\b",
            "-bad",
            ".bad",
            "_bad",
            "bad\nid",
            "bad\r\nid",
            "bad\x00id",
            "bad id",
            "bad%20id",
            oversized_conn.as_str(),
        ];

        for bad in bad_connections {
            for (method, prefix) in [
                ("GET", "/api/fleet/windows"),
                ("GET", "/api/fleet/machines/aspen3/windows"),
                ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/send"),
                ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/keys"),
                ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/interrupt"),
                ("GET", "/api/fleet/machines/aspen3/windows/w1:p1/stream"),
                ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/capture"),
            ] {
                let target = format!("{prefix}?connection={bad}");
                assert_eq!(
                    upstream_path(method, &target),
                    None,
                    "expected reject for {method} {target:?}"
                );
            }
        }

        let oversized_owner_target = format!("/api/fleet/windows?owner={oversized_owner}");
        for (method, target) in [
            ("GET", "/api/fleet/machines/aspen3/windows?"),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows?connection=all&connection=alice-local",
            ),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows?connection=all&extra=1",
            ),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/send?"),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=all&extra=1",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/keys?unknown=1",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/interrupt?connection=all&connection=all",
            ),
            (
                "GET",
                "/api/fleet/windows?connection=all&connection=alice-local",
            ),
            ("GET", "/api/fleet/windows?owner="),
            ("GET", "/api/fleet/windows?owner=../bad"),
            ("GET", "/api/fleet/windows?owner=bad/slash"),
            ("GET", "/api/fleet/windows?owner=bad\nid"),
            ("GET", "/api/fleet/windows?owner=bad\x00id"),
            ("GET", "/api/fleet/windows?owner=alice&owner=bob"),
            ("GET", oversized_owner_target.as_str()),
            (
                "GET",
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=all&connection=alice-local",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=all&connection=alice-local",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&connection=all",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?source=visible&connection=all",
            ),
            (
                "POST",
                "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=text&source=visible&connection=all",
            ),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target:?}"
            );
        }
    }

    #[test]
    fn merge_train_flush_route_is_strictly_allowlisted() {
        use kiln_core::fleet::routes::{FLEET_RPC_SPECS, FleetRpcId, IdParamKind, QueryKind};
        use kiln_core::fleet::rpc_registry::{FLEET_RPC_REGISTRY, WebProxyPolicy};

        assert_eq!(FLEET_RPC_SPECS.len(), 117);
        assert_eq!(FLEET_RPC_REGISTRY.len(), 117);

        let flush_spec = FleetRpcId::MergeTrainFlush.spec();
        assert_eq!(flush_spec.path, "/v1/merge-train/flush");
        assert_eq!(flush_spec.web_proxy, WebProxyPolicy::ExactPath);
        assert_eq!(
            FleetRpcId::MergeTrainFlush.id_param_kind(),
            IdParamKind::None
        );
        assert_eq!(FleetRpcId::MergeTrainFlush.query_kind(), QueryKind::None);

        for (method, target, expected) in [
            (
                "GET",
                "/api/fleet/merge-train/status",
                "/v1/merge-train/status",
            ),
            (
                "POST",
                "/api/fleet/merge-train/enqueue",
                "/v1/merge-train/enqueue",
            ),
            (
                "POST",
                "/api/fleet/merge-train/dequeue",
                "/v1/merge-train/dequeue",
            ),
            (
                "POST",
                "/api/fleet/merge-train/pause",
                "/v1/merge-train/pause",
            ),
            (
                "POST",
                "/api/fleet/merge-train/resume",
                "/v1/merge-train/resume",
            ),
            (
                "POST",
                "/api/fleet/merge-train/reorder",
                "/v1/merge-train/reorder",
            ),
            (
                "POST",
                "/api/fleet/merge-train/flush",
                "/v1/merge-train/flush",
            ),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        for (method, target) in [
            ("GET", "/api/fleet/merge-train/flush"),
            ("PUT", "/api/fleet/merge-train/flush"),
            ("DELETE", "/api/fleet/merge-train/flush"),
            ("POST", "/api/fleet/merge-train/flush?"),
            ("POST", "/api/fleet/merge-train/flush?force=true"),
            ("POST", "/api/fleet/merge-train/flush?actor=operator"),
            ("POST", "/api/fleet/merge-train/flush/"),
            ("POST", "/api/fleet/merge-train/flush/extra"),
            ("POST", "/api/fleet/merge-train/flush#frag"),
            ("POST", "/api/fleet/merge-train/flush\r\n"),
            ("POST", "/api/fleet/merge-train/../claims"),
            ("POST", "/api/fleet/merge-train/..%2fflush"),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target:?}"
            );
        }
    }

    #[test]
    fn cairn_sync_and_slurm_dag_launch_routes_are_strictly_allowlisted() {
        use kiln_core::fleet::routes::{FLEET_RPC_SPECS, FleetRpcId, IdParamKind, QueryKind};
        use kiln_core::fleet::rpc_registry::{FLEET_RPC_REGISTRY, WebProxyPolicy};

        assert_eq!(FleetRpcId::COUNT, 117);
        assert_eq!(FLEET_RPC_SPECS.len(), 117);
        assert_eq!(FLEET_RPC_REGISTRY.len(), 117);

        let sync_spec = FleetRpcId::ProjectsSyncCairns.spec();
        assert_eq!(sync_spec.path, "/v1/projects/sync-cairns");
        assert_eq!(sync_spec.web_proxy, WebProxyPolicy::ExactPath);
        assert_eq!(
            FleetRpcId::ProjectsSyncCairns.id_param_kind(),
            IdParamKind::None
        );
        assert_eq!(FleetRpcId::ProjectsSyncCairns.query_kind(), QueryKind::None);

        let dag_spec = FleetRpcId::SlurmCairnDagLaunch.spec();
        assert_eq!(dag_spec.path, "/v1/slurm/cairn-dag/launch");
        assert_eq!(dag_spec.web_proxy, WebProxyPolicy::ExactPath);
        assert_eq!(
            FleetRpcId::SlurmCairnDagLaunch.id_param_kind(),
            IdParamKind::None
        );
        assert_eq!(
            FleetRpcId::SlurmCairnDagLaunch.query_kind(),
            QueryKind::None
        );

        for (method, target, expected) in [
            (
                "POST",
                "/api/fleet/projects/sync-cairns",
                "/v1/projects/sync-cairns",
            ),
            (
                "POST",
                "/api/fleet/slurm/cairn-dag/launch",
                "/v1/slurm/cairn-dag/launch",
            ),
        ] {
            assert_eq!(
                upstream_path(method, target).as_deref(),
                Some(expected),
                "{method} {target}"
            );
        }

        for (method, target) in [
            // Wrong HTTP methods
            ("GET", "/api/fleet/projects/sync-cairns"),
            ("PUT", "/api/fleet/projects/sync-cairns"),
            ("DELETE", "/api/fleet/projects/sync-cairns"),
            ("PATCH", "/api/fleet/projects/sync-cairns"),
            ("GET", "/api/fleet/slurm/cairn-dag/launch"),
            ("PUT", "/api/fleet/slurm/cairn-dag/launch"),
            ("DELETE", "/api/fleet/slurm/cairn-dag/launch"),
            ("PATCH", "/api/fleet/slurm/cairn-dag/launch"),
            // Unexpected query params
            ("POST", "/api/fleet/projects/sync-cairns?"),
            (
                "POST",
                "/api/fleet/projects/sync-cairns?repository=onixresearch/kiln",
            ),
            (
                "POST",
                "/api/fleet/projects/sync-cairns?include_incomplete=true",
            ),
            ("POST", "/api/fleet/slurm/cairn-dag/launch?"),
            (
                "POST",
                "/api/fleet/slurm/cairn-dag/launch?repository=onixresearch/kiln",
            ),
            ("POST", "/api/fleet/slurm/cairn-dag/launch?dry_run=true"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch?agent_kind=omp"),
            // Trailing slashes, extra segments, fragments, control chars
            ("POST", "/api/fleet/projects/sync-cairns/"),
            ("POST", "/api/fleet/projects/sync-cairns/extra"),
            ("POST", "/api/fleet/projects/sync-cairns#frag"),
            ("POST", "/api/fleet/projects/sync-cairns\r\n"),
            ("POST", "/api/fleet/projects/sync-cairns\n"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch/"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch/extra"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch#frag"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch\r\n"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch\n"),
            // Path traversal
            ("POST", "/api/fleet/projects/../claims"),
            ("POST", "/api/fleet/projects/..%2fsync-cairns"),
            ("POST", "/api/fleet/projects/sync-cairns/../enroll"),
            ("POST", "/api/fleet/slurm/cairn-dag/../status"),
            ("POST", "/api/fleet/slurm/cairn-dag/..%2flaunch"),
            ("POST", "/api/fleet/slurm/cairn-dag/launch/../submit"),
            ("POST", "/api/fleet/slurm/../projects/sync-cairns"),
        ] {
            assert_eq!(
                upstream_path(method, target),
                None,
                "expected reject for {method} {target:?}"
            );
        }
    }
}
