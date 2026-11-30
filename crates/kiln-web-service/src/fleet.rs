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
const MAX_PANE_ID_BYTES: usize = 64;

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

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) content_type: &'static str,
    pub(crate) body: Vec<u8>,
}

pub(crate) fn classify_content_type(header: Option<&str>) -> &'static str {
    let Some(raw) = header else {
        return JSON_CONTENT_TYPE;
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.starts_with("text/plain") {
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
        let url = format!("http://{}{path}", self.address);
        let mut request = self.http.request(method.parse().map_err(|_| ())?, &url);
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
        let mut bytes = Vec::new();
        response
            .take((self.max_response_bytes + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| ())?;
        if bytes.len() > self.max_response_bytes {
            return Err(());
        }
        Ok(Reply {
            status,
            content_type,
            body: bytes,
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
            && let Some(version) = val
                .get("version")
                .and_then(Value::as_str)
                .filter(|v| {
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
/// The mapping is an explicit allowlist: no caller-controlled suffix, fragment
/// or unvalidated query reaches the fleet service. Swarm routes are strictly
/// read-only (`GET`).
// r[impl kiln.fleet.swarm.console]
// r[impl kiln.fleet.unified_console_surface]
// r[impl kiln.fleet.live_pane_and_machine_census]
// r[impl kiln.fleet.local_copy_census]
pub fn upstream_path(method: &str, target: &str) -> Option<String> {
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
    let segments: Vec<&str> = path.split('/').collect();
    let identity = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    match (method, segments.as_slice()) {
        ("GET", ["health"]) if query.is_none() => Some("/v1/health".into()),
        ("GET", ["snapshot"]) if query.is_none() => Some("/v1/snapshot".into()),
        ("GET", ["watch"]) => {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_watch_query(raw)?),
            };
            Some(format!("/v1/watch{suffix}"))
        }
        ("GET", ["machines"]) if query.is_none() => Some("/v1/machines".into()),
        ("GET", ["machines", "drift"]) if query.is_none() => Some("/v1/machines/drift".into()),
        (
            "POST",
            ["machines", name, action @ ("spec" | "status" | "cordon" | "uncordon" | "taints")],
        ) if query.is_none() && machine_label(name) => {
            Some(format!("/v1/machines/{name}/{action}"))
        }
        ("GET" | "POST", ["disruption-budgets"]) if query.is_none() => {
            Some("/v1/disruption-budgets".into())
        }
        ("GET", ["finalizers"]) if query.is_none() => Some("/v1/finalizers".into()),
        ("GET", ["reconcile", "plan"]) if query.is_none() => Some("/v1/reconcile/plan".to_owned()),
        ("POST", ["finalizers", id, action @ ("confirm" | "force-clear")])
            if query.is_none() && finalizer_attempt_id(id) =>
        {
            Some(format!("/v1/finalizers/{id}/{action}"))
        }
        // r[impl kiln.sdlc.herdr_windows]
        ("GET", ["machines", host, "windows"]) if query.is_none() && machine_label(host) => {
            Some(format!("/v1/machines/{host}/windows"))
        }
        // Keep capture POST: fleet_response applies the authenticated operator gate.
        ("POST", ["machines", host, "windows", pane, "capture"])
            if machine_label(host) && pane_handle(pane) =>
        {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_window_capture_query(raw)?),
            };
            Some(format!(
                "/v1/machines/{host}/windows/{pane}/capture{suffix}"
            ))
        }
        ("GET", ["repositories"]) if query.is_none() => Some("/v1/repositories".into()),
        ("POST", ["machines", name, "drain"]) if query.is_none() && machine_label(name) => {
            Some(format!("/v1/machines/{name}/drain"))
        }
        ("GET", ["claims"]) => {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_claims_query(raw)?),
            };
            Some(format!("/v1/claims{suffix}"))
        }
        ("GET", ["work"]) if query.is_none() => Some("/v1/work".into()),
        ("GET", ["attempts"]) if query.is_none() => Some("/v1/attempts".into()),
        ("GET", ["attempts", id, "pane"]) if identity(id) => {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_pane_query(raw)?),
            };
            Some(format!("/v1/attempts/{id}/pane{suffix}"))
        }
        ("GET", ["decisions"]) if query.is_none() => Some("/v1/decisions".into()),
        ("GET", ["metrics"]) if query.is_none() => Some("/v1/metrics".into()),
        ("GET", ["version"]) if query.is_none() => Some("/v1/version".into()),
        ("GET", ["dispatch", "status"]) if query.is_none() => Some("/v1/dispatch/status".into()),
        ("POST", ["dispatch", action @ ("pause" | "resume")]) if query.is_none() => {
            Some(format!("/v1/dispatch/{action}"))
        }
        ("GET", ["placement", "capabilities"]) if query.is_none() => {
            Some("/v1/placement/capabilities".into())
        }
        ("POST", ["placement", "split", "plan"]) if query.is_none() => {
            Some("/v1/placement/split/plan".into())
        }
        ("POST", ["placement", "split"]) if query.is_none() => Some("/v1/placement/split".into()),
        ("GET", ["placement", "split", id]) if query.is_none() && identity(id) => {
            Some(format!("/v1/placement/split/{id}"))
        }
        ("POST", ["placement", "move", "plan"]) if query.is_none() => {
            Some("/v1/placement/move/plan".into())
        }
        ("POST", ["placement", "move"]) if query.is_none() => Some("/v1/placement/move".into()),
        ("GET", ["placement", "move", id]) if query.is_none() && identity(id) => {
            Some(format!("/v1/placement/move/{id}"))
        }
        ("GET" | "POST", ["placement", "guest-move", ..]) => {
            crate::guest_move::upstream_path(method, target)
        }
        ("GET", ["swarms"]) if query.is_none() => Some("/v1/swarms".into()),
        ("GET", ["swarms", id]) if query.is_none() && identity(id) => {
            Some(format!("/v1/swarms/{id}"))
        }
        ("GET", ["swarms", id, "board"]) if identity(id) => {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_board_query(raw)?),
            };
            Some(format!("/v1/swarms/{id}/board{suffix}"))
        }
        ("GET", ["swarms", id, "graph"]) if identity(id) => {
            let suffix = match query {
                None => String::new(),
                Some(raw) => format!("?{}", validated_graph_query(raw)?),
            };
            Some(format!("/v1/swarms/{id}/graph{suffix}"))
        }
        ("POST", ["claims"]) if query.is_none() => Some("/v1/claims".into()),
        ("POST", ["claims", id, action @ ("renew" | "release")])
            if query.is_none() && identity(id) =>
        {
            Some(format!("/v1/claims/{id}/{action}"))
        }
        ("POST", ["attempts", id, action @ ("cancel" | "prompt" | "interrupt")])
            if query.is_none() && identity(id) =>
        {
            Some(format!("/v1/attempts/{id}/{action}"))
        }
        ("POST", ["decisions", id, "answer"]) if query.is_none() && identity(id) => {
            Some(format!("/v1/decisions/{id}/answer"))
        }
        ("GET", ["tokens"]) if query.is_none() => Some("/v1/tokens".to_owned()),
        ("POST", ["tokens"]) if query.is_none() => Some("/v1/tokens".to_owned()),
        ("POST", ["tokens", id, "revoke"]) if query.is_none() && finalizer_attempt_id(id) => {
            Some(format!("/v1/tokens/{id}/revoke"))
        }
        ("GET", ["approvals"]) if query.is_none() => Some("/v1/approvals".to_owned()),
        ("POST", ["approvals", id, "approve"]) if query.is_none() && finalizer_attempt_id(id) => {
            Some(format!("/v1/approvals/{id}/approve"))
        }
        ("POST", ["config", "reload"]) if query.is_none() => Some("/v1/config/reload".to_owned()),
        ("POST", ["remediate", "plan"]) if query.is_none() => Some("/v1/remediate/plan".to_owned()),
        ("POST", ["remediate", "apply"]) if query.is_none() => {
            Some("/v1/remediate/apply".to_owned())
        }
        ("POST", ["compute", "scale", "plan"]) if query.is_none() => {
            Some("/v1/compute/scale/plan".to_owned())
        }
        ("POST", ["compute", "scale", "apply"]) if query.is_none() => {
            Some("/v1/compute/scale/apply".to_owned())
        }
        ("POST", ["workload-identity", "token"]) if query.is_none() => {
            Some("/v1/workload-identity/token".to_owned())
        }
        _ => None,
    }
}

fn validated_watch_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    let mut since: Option<u64> = None;
    let mut format: Option<&str> = None;
    let mut wait_ms: Option<u64> = None;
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
                if parsed > 30_000 {
                    return None;
                }
                wait_ms = Some(parsed);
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
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn finalizer_attempt_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn machine_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MACHINE_LABEL_BYTES
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn pane_handle(value: &str) -> bool {
    value.len() <= MAX_PANE_ID_BYTES
        && !value.starts_with('-')
        && value.split_once(":p").is_some_and(|(workspace, pane)| {
            !workspace.is_empty()
                && workspace
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                && !pane.is_empty()
                && pane.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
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

/// The capture route's exact query: optional `lines`, and optionally
/// `format=text`, or `format=ansi` with `source=visible`, each once.
fn validated_window_capture_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let (mut lines, mut format, mut visible) = (None, None, false);
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match (key, value) {
            ("lines", _) if lines.is_none() => lines = Some(validated_pane_query(pair)?),
            ("format", "text" | "ansi") if format.is_none() => format = Some(value),
            ("source", "visible") if !visible => visible = true,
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
    Some(parts.join("&"))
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
                    "/v1/work" => ("200 OK", r#"{"ready_unclaimed":0,"ranked":[],"blocked":[]}"#),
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
}
