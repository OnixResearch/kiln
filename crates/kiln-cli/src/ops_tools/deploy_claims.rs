//! Kiln HTTP claims client, background claim renewer, and SLO URL checker for `onix-deploy`.

use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::common::{
    DEFAULT_KILN2_UDS_SOCKET, format_utc_iso8601, now_utc_ms, now_utc_secs,
    read_bounded_regular_config, sanitize_single_line,
};
use super::deploy_scripts::{
    DeployError, DeployErrorKind, HTTP_TIMEOUT_SECS, MAX_PURPOSE_BYTES, UNREACHABLE_RETRY_SECS,
    compute_renew_interval_seconds,
};

const DEFAULT_KILN2_WRITE_TOKEN_FILE: &str = "/etc/kiln2/local-write.token";
const MAX_KILN2_TOKEN_BYTES: usize = 4_096;
const MAX_UDS_RESPONSE_BYTES: u64 = 262_144;

/// Active Kiln2 claim handle tracked across renewals and release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimHandle {
    pub identity: String,
    pub fence: i64,
    pub expires_ms: Option<i64>,
    pub scope: Option<String>,
}

/// Build the JSON payload for `kiln2` `POST /v1/claims/acquire`.
#[must_use]
pub fn build_claim_payload(
    host: &str,
    session: &str,
    lease_minutes: i64,
    now_secs: Option<i64>,
) -> Value {
    let now = now_secs.unwrap_or_else(now_utc_secs);
    let lease_secs = lease_minutes.saturating_mul(60);
    let eta = format_utc_iso8601(now.saturating_add(lease_secs));
    let purpose = sanitize_single_line(
        &format!("onix-deploy {host} (eta: {eta})"),
        MAX_PURPOSE_BYTES,
    );
    json!({
        "holder": session,
        "scopes": [{
            "target": host,
            "unit": "system",
        }],
        "lease_secs": lease_secs,
        "purpose": purpose,
        "force_whole": false,
    })
}

/// Format an HTTP 409 claim conflict response body into a readable operator message.
#[must_use]
pub fn format_conflict_error(data: &Value) -> String {
    let Some(obj) = data.as_object() else {
        return format!("claim conflict (HTTP 409): {data}");
    };
    let conflict = obj.get("conflict").unwrap_or(data);
    let mut details = Vec::new();

    if let Some(cobj) = conflict.as_object() {
        if let Some(cid) = cobj.get("claim_id") {
            details.push(format!("claim_id={}", value_display(cid)));
        }
        if let Some(holder) = cobj.get("holder") {
            if let Some(hobj) = holder.as_object() {
                let sid = hobj
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let host = hobj.get("host").and_then(Value::as_str).unwrap_or("local");
                details.push(format!("holder={sid}@{host}"));
            } else {
                details.push(format!("holder={}", value_display(holder)));
            }
        }
        if let Some(scope) = cobj.get("scope") {
            if let Some(sobj) = scope.as_object() {
                let target = sobj.get("target").and_then(Value::as_str).unwrap_or("");
                let unit = sobj.get("unit").and_then(Value::as_str).unwrap_or("");
                details.push(format!("scope={target} {unit}"));
            } else {
                details.push(format!("scope={}", value_display(scope)));
            }
        }
        if details.is_empty() {
            if let Some(claim) = cobj.get("claim").and_then(Value::as_object) {
                for key in ["holder", "fence", "identity", "scope"] {
                    if let Some(val) = claim.get(key) {
                        details.push(format!("{key}={}", value_display(val)));
                    }
                }
            } else if let Some(foreign) = cobj.get("foreign").and_then(Value::as_object) {
                if let Some(val) = foreign.get("author") {
                    details.push(format!("holder={}", value_display(val)));
                }
                if let Some(val) = foreign.get("message_id") {
                    details.push(format!("message_id={}", value_display(val)));
                }
                if let Some(val) = foreign.get("scope") {
                    details.push(format!("scope={}", value_display(val)));
                }
            } else if let Some(attempt) = cobj.get("attempt").and_then(Value::as_object) {
                if let Some(val) = attempt.get("attempt") {
                    details.push(format!("attempt={}", value_display(val)));
                }
                if let Some(val) = attempt.get("scope") {
                    details.push(format!("scope={}", value_display(val)));
                }
            } else {
                for key in ["holder", "fence", "identity", "scope"] {
                    if let Some(val) = cobj.get(key) {
                        details.push(format!("{key}={}", value_display(val)));
                    }
                }
            }
        }
    }

    let base = obj
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("the scope overlaps an existing claim");
    if details.is_empty() {
        format!("claim conflict (HTTP 409): {base}")
    } else {
        format!("claim conflict (HTTP 409): {base} ({})", details.join(", "))
    }
}

fn value_display(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Assert an active Kiln claim holds a positive fence matching `<host> system`.
pub fn validate_fence_for_host(
    handle: Option<&ClaimHandle>,
    host: &str,
    stopped_reason: Option<&str>,
) -> Result<(), DeployError> {
    let expected_scope = format!("{host} system");
    let Some(h) = handle else {
        return Err(DeployError::new(
            format!("--require-fence: no active Kiln claim held for {expected_scope}"),
            1,
        ));
    };
    if h.fence <= 0 {
        return Err(DeployError::new(
            format!(
                "--require-fence: expected positive fence for {expected_scope}, got {}",
                h.fence
            ),
            1,
        ));
    }
    if let Some(ref scope) = h.scope
        && scope != &expected_scope
    {
        return Err(DeployError::new(
            format!(
                "--require-fence: claim scope {scope:?} does not match expected {expected_scope:?}"
            ),
            1,
        ));
    }
    if let Some(reason) = stopped_reason
        && (reason == "conflict" || reason == "expired")
    {
        return Err(DeployError::new(
            format!("--require-fence: claim renewer stopped ({reason}) for {expected_scope}"),
            1,
        ));
    }
    Ok(())
}

/// Check an HTTP(S) SLO endpoint and require HTTP 200.
pub fn check_slo_url(url: &str, timeout: Duration) -> Result<u16, DeployError> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    match agent.get(url).set("Accept", "application/json, */*").call() {
        Ok(resp) => {
            let status = resp.status();
            if status != 200 {
                return Err(DeployError::new(
                    format!("SLO URL {url} returned HTTP {status} (expected 200)"),
                    1,
                ));
            }
            Ok(status)
        }
        Err(ureq::Error::Status(code, _)) => Err(DeployError::new(
            format!("SLO URL {url} returned HTTP {code} (expected 200)"),
            1,
        )),
        Err(ureq::Error::Transport(err)) => Err(DeployError::new(
            format!("SLO URL {url} unreachable: {err}"),
            1,
        )),
    }
}

fn is_loopback_http_url(url: &str) -> bool {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or("");
    let authority = stripped
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    authority == "127.0.0.1"
        || authority.starts_with("127.0.0.1:")
        || authority == "localhost"
        || authority.starts_with("localhost:")
        || authority == "[::1]"
        || authority.starts_with("[::1]:")
}

fn is_default_kiln2_loopback_url(url: &str) -> bool {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or("");
    let authority = stripped
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        authority.as_str(),
        "127.0.0.1:8096" | "localhost:8096" | "[::1]:8096"
    )
}

fn resolve_loopback_write_auth(url: &str) -> Option<String> {
    if !is_loopback_http_url(url) {
        return None;
    }
    if let Ok(cap) = env::var("KILN2_CAPABILITY_TOKEN") {
        let trimmed = cap.trim();
        if !trimmed.is_empty() {
            return Some(format!("Capability {trimmed}"));
        }
    }
    if let Ok(tok) = env::var("KILN2_WRITE_TOKEN") {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(format!("Bearer {trimmed}"));
        }
    }
    let token_path = env::var("KILN2_WRITE_TOKEN_FILE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_KILN2_WRITE_TOKEN_FILE));
    let raw = read_bounded_regular_config(Path::new(&token_path), MAX_KILN2_TOKEN_BYTES)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("Bearer {trimmed}"))
    }
}

fn is_unsupported_machine_route(status: u16, data: &Value) -> bool {
    status == 404
        || (status == 400
            && data
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("unknown fleet-serve route")))
}

fn parse_kiln2_lease_handle(
    data: &Value,
    fallback_identity: Option<&str>,
    fallback_scope: Option<&str>,
) -> Result<ClaimHandle, DeployError> {
    let Some(lease) = data.get("lease").and_then(Value::as_object) else {
        return Err(DeployError::new(
            format!("kiln2 claim response missing 'lease' object: {data}"),
            1,
        ));
    };
    let identity = lease
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(fallback_identity)
        .ok_or_else(|| {
            DeployError::new(
                format!("kiln2 claim response missing lease id/fence: {data}"),
                1,
            )
        })?
        .to_owned();
    let fence = lease.get("fence").and_then(Value::as_i64).ok_or_else(|| {
        DeployError::new(
            format!("kiln2 claim response missing lease id/fence: {data}"),
            1,
        )
    })?;
    let expires_ms = lease.get("expires_at_ms").and_then(Value::as_i64);
    let scope = lease
        .get("scopes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
        .and_then(|sc| {
            let target = sc.get("target").and_then(Value::as_str)?.trim();
            let unit = sc.get("unit").and_then(Value::as_str)?.trim();
            if target.is_empty() || unit.is_empty() {
                None
            } else {
                Some(format!("{target} {unit}"))
            }
        })
        .or_else(|| fallback_scope.map(ToOwned::to_owned));
    Ok(ClaimHandle {
        identity,
        fence,
        expires_ms,
        scope,
    })
}

/// Minimal HTTP/1.1 + Unix domain socket JSON client for `kiln2` `/v1/claims/*` endpoints.
#[derive(Debug, Clone)]
pub struct ClaimsClient {
    base_url: String,
    timeout: Duration,
    uds_socket: Option<PathBuf>,
}

impl ClaimsClient {
    #[must_use]
    pub fn new(base_url: &str, timeout: Duration) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            timeout,
            uds_socket: None,
        }
    }

    #[must_use]
    pub fn with_uds_socket(base_url: &str, uds_socket: PathBuf, timeout: Duration) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            timeout,
            uds_socket: Some(uds_socket),
        }
    }

    #[must_use]
    pub fn with_default_timeout(base_url: &str) -> Self {
        Self::new(base_url, Duration::from_secs(HTTP_TIMEOUT_SECS))
    }

    fn resolve_uds_socket(&self) -> Option<PathBuf> {
        if let Some(ref explicit) = self.uds_socket {
            return Some(explicit.clone());
        }
        if !is_loopback_http_url(&self.base_url) {
            return None;
        }
        if env::var("KILN2_CAPABILITY_TOKEN")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            return None;
        }
        if let Ok(explicit_env) = env::var("KILN2_UDS_SOCKET") {
            let trimmed = explicit_env.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.exists() {
                    return Some(p);
                }
            }
        }
        if is_default_kiln2_loopback_url(&self.base_url) {
            let default_sock = PathBuf::from(DEFAULT_KILN2_UDS_SOCKET);
            if default_sock.exists() {
                return Some(default_sock);
            }
        }
        None
    }

    #[cfg(unix)]
    fn post_json_via_uds(
        &self,
        socket_path: &Path,
        path: &str,
        raw: &str,
    ) -> Result<(u16, String), DeployError> {
        use std::os::unix::net::UnixStream;

        let mut stream = UnixStream::connect(socket_path).map_err(|err| {
            DeployError::transient(format!(
                "cannot connect to kiln2 UDS {}: {err}",
                socket_path.display()
            ))
        })?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{raw}",
            raw.len()
        );
        stream.write_all(req.as_bytes()).map_err(|err| {
            DeployError::transient(format!(
                "failed writing request to kiln2 UDS {}: {err}",
                socket_path.display()
            ))
        })?;
        let mut response_bytes = Vec::new();
        stream
            .take(MAX_UDS_RESPONSE_BYTES)
            .read_to_end(&mut response_bytes)
            .map_err(|err| {
                DeployError::transient(format!(
                    "failed reading response from kiln2 UDS {}: {err}",
                    socket_path.display()
                ))
            })?;
        let response_text = String::from_utf8(response_bytes).map_err(|err| {
            DeployError::new(
                format!(
                    "non-UTF-8 response from kiln2 UDS {}: {err}",
                    socket_path.display()
                ),
                1,
            )
        })?;
        let Some((head, body)) = response_text.split_once("\r\n\r\n") else {
            return Err(DeployError::transient(format!(
                "malformed HTTP response from kiln2 UDS {}",
                socket_path.display()
            )));
        };
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| {
                DeployError::transient(format!(
                    "missing HTTP status from kiln2 UDS {}",
                    socket_path.display()
                ))
            })?;
        Ok((status, body.to_owned()))
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<(u16, Value), DeployError> {
        let url = format!("{}{path}", self.base_url);
        let raw = serde_json::to_string(body)
            .map_err(|e| DeployError::new(format!("failed to serialize request body: {e}"), 1))?;

        let (status, text) = {
            #[cfg(unix)]
            let uds_result = self
                .resolve_uds_socket()
                .map(|sock| self.post_json_via_uds(&sock, path, &raw));
            #[cfg(not(unix))]
            let uds_result: Option<Result<(u16, String), DeployError>> = None;

            if let Some(res) = uds_result {
                res?
            } else {
                let agent = ureq::AgentBuilder::new().timeout(self.timeout).build();
                let mut req = agent
                    .post(&url)
                    .set("Content-Type", "application/json")
                    .set("Accept", "application/json");
                if let Some(auth) = resolve_loopback_write_auth(&self.base_url) {
                    req = req.set("Authorization", &auth);
                }
                match req.send_string(&raw) {
                    Ok(resp) => {
                        let st = resp.status();
                        let txt = resp.into_string().map_err(|e| {
                            DeployError::transient(format!(
                                "failed reading response from {url}: {e}"
                            ))
                        })?;
                        (st, txt)
                    }
                    Err(ureq::Error::Status(code, resp)) => {
                        let txt = resp.into_string().unwrap_or_default();
                        (code, txt)
                    }
                    Err(ureq::Error::Transport(err)) => {
                        return Err(DeployError::transient(format!(
                            "cannot reach Kiln2 claims endpoint {url}: {err}"
                        )));
                    }
                }
            }
        };

        let parsed: Value = if text.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            match serde_json::from_str(&text) {
                Ok(val) => val,
                Err(err) => {
                    if status >= 500 {
                        return Err(DeployError::transient(format!(
                            "transient HTTP {status} from {url} (non-JSON body)"
                        )));
                    }
                    return Err(DeployError::new(
                        format!("invalid JSON from {url} (HTTP {status}): {err}"),
                        1,
                    ));
                }
            }
        };

        if !parsed.is_object() {
            if status >= 500 {
                return Err(DeployError::transient(format!(
                    "transient HTTP {status} from {url} (non-object JSON)"
                )));
            }
            return Err(DeployError::new(
                format!("unexpected non-object JSON from {url} (HTTP {status})"),
                1,
            ));
        }

        Ok((status, parsed))
    }

    pub fn acquire(&self, payload: &Value) -> Result<ClaimHandle, DeployError> {
        let (status, data) = self.post_json("/v1/claims/acquire", payload)?;
        if status == 409 {
            return Err(DeployError::conflict(format_conflict_error(&data)));
        }
        if status != 200 && status != 201 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::new(
                format!("claim acquire failed (HTTP {status}): {err_msg}"),
                1,
            ));
        }
        parse_kiln2_lease_handle(&data, None, None)
    }

    pub fn renew(
        &self,
        handle: &ClaimHandle,
        lease_minutes: i64,
    ) -> Result<ClaimHandle, DeployError> {
        let (status, data) = self.post_json(
            "/v1/claims/renew",
            &json!({
                "claim_id": handle.identity,
                "fence": handle.fence,
                "extra_secs": lease_minutes.saturating_mul(60),
            }),
        )?;
        if status == 409 {
            return Err(DeployError::conflict(format_conflict_error(&data)));
        }
        if status >= 500 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::transient(format!(
                "claim renew transiently failed for {} (HTTP {status}): {err_msg}",
                handle.identity
            )));
        }
        if !(200..300).contains(&status) {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::new(
                format!(
                    "claim renew failed for {} (HTTP {status}): {err_msg}",
                    handle.identity
                ),
                1,
            ));
        }
        parse_kiln2_lease_handle(&data, Some(&handle.identity), handle.scope.as_deref())
    }

    pub fn release(&self, handle: &ClaimHandle, _note: &str) -> Result<(), DeployError> {
        let (status, data) = self.post_json(
            "/v1/claims/release",
            &json!({
                "claim_id": handle.identity,
                "fence": handle.fence,
            }),
        )?;
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!(
                    "claim release failed for {} (HTTP {status}): {data}",
                    handle.identity
                ),
                1,
            ));
        }
        Ok(())
    }

    pub fn pause(&self, host: &str, reason: &str) -> Result<bool, DeployError> {
        let mut clean_reason = sanitize_single_line(reason, MAX_PURPOSE_BYTES);
        if clean_reason.is_empty() {
            clean_reason = String::from("onix-deploy");
        }
        let (status, data) = self.post_json(
            &format!("/v1/machines/{host}/pause"),
            &json!({"reason": clean_reason}),
        )?;
        if is_unsupported_machine_route(status, &data) {
            return Ok(false);
        }
        if status == 409 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::conflict(format!(
                "disruption budget / pause conflict for {host} (HTTP 409): {err_msg}"
            )));
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("pause failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }

    pub fn resume(&self, host: &str) -> Result<bool, DeployError> {
        let (status, data) = self.post_json(&format!("/v1/machines/{host}/resume"), &json!({}))?;
        if is_unsupported_machine_route(status, &data) {
            return Ok(false);
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("resume failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }

    pub fn drain_machine(
        &self,
        host: &str,
        is_draining: bool,
        reason: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<Value, DeployError> {
        let mut payload = json!({ "draining": is_draining });
        if let Some(raw_reason) = reason {
            let clean = sanitize_single_line(raw_reason, MAX_PURPOSE_BYTES);
            if !clean.is_empty()
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert(String::from("reason"), json!(clean));
            }
        }
        if let Some(req_id) = request_id
            && !req_id.trim().is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(String::from("request_id"), json!(req_id.trim()));
        }
        let (status, data) = self.post_json(&format!("/v1/machines/{host}/drain"), &payload)?;
        if status == 409 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::conflict(format!(
                "machine drain conflict for {host} (HTTP 409): {err_msg}"
            )));
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("machine drain failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(data)
    }

    pub fn report_status(
        &self,
        host: &str,
        observed_rev: Option<&str>,
        system_path: Option<&str>,
        smoke_passed: bool,
        ready: bool,
        degraded_reason: Option<&str>,
    ) -> Result<bool, DeployError> {
        let now_ms = now_utc_ms();
        let mut conditions = vec![
            json!({
                "kind": "ready",
                "status": if ready { "true" } else { "false" },
                "observed_generation": 0,
                "reason": if ready { "onix-deploy ready" } else { "onix-deploy not ready" },
                "updated_ms": now_ms,
            }),
            json!({
                "kind": "smoke_passed",
                "status": if smoke_passed { "true" } else { "false" },
                "observed_generation": 0,
                "reason": if smoke_passed { "smoke passed" } else { degraded_reason.unwrap_or("smoke failed") },
                "updated_ms": now_ms,
            }),
        ];
        if let Some(reason) = degraded_reason {
            let mut clean = sanitize_single_line(reason, MAX_PURPOSE_BYTES);
            if clean.is_empty() {
                clean = String::from("degraded");
            }
            conditions.push(json!({
                "kind": "degraded",
                "status": "true",
                "observed_generation": 0,
                "reason": clean,
                "updated_ms": now_ms,
            }));
        }
        let (status, data) = self.post_json(
            &format!("/v1/machines/{host}/status"),
            &json!({
                "observed_rev": observed_rev,
                "observed_generation": 0,
                "system_path": system_path,
                "conditions": conditions,
            }),
        )?;
        if is_unsupported_machine_route(status, &data) {
            return Ok(false);
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("status report failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }
}

#[derive(Debug)]
struct RenewerShared {
    handle: ClaimHandle,
    stop: bool,
    stopped_reason: Option<String>,
    out_log: Vec<u8>,
    err_log: Vec<u8>,
}

/// Background worker that renews a Kiln claim at `<= lease / 3` and tracks bumped fences.
#[derive(Debug)]
pub struct ClaimRenewer {
    shared: Arc<(Mutex<RenewerShared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    renew_interval_seconds: f64,
}

impl ClaimRenewer {
    pub fn start(
        client: ClaimsClient,
        host: String,
        handle: ClaimHandle,
        lease_minutes: i64,
        renew_interval_seconds: Option<f64>,
        retry_delay_seconds: Option<f64>,
        lease_duration_seconds: Option<f64>,
    ) -> Result<Self, String> {
        let interval =
            renew_interval_seconds.unwrap_or_else(|| compute_renew_interval_seconds(lease_minutes));
        if interval <= 0.0 || !interval.is_finite() {
            return Err(format!(
                "renew_interval_seconds must be > 0, got {interval}"
            ));
        }
        let retry_delay = retry_delay_seconds.unwrap_or(UNREACHABLE_RETRY_SECS);
        if retry_delay <= 0.0 || !retry_delay.is_finite() {
            return Err(format!(
                "retry_delay_seconds must be > 0, got {retry_delay}"
            ));
        }
        let lease_duration = lease_duration_seconds.unwrap_or((lease_minutes as f64) * 60.0);
        if lease_duration <= 0.0 || !lease_duration.is_finite() {
            return Err(format!(
                "lease_duration_seconds must be > 0, got {lease_duration}"
            ));
        }

        let shared = Arc::new((
            Mutex::new(RenewerShared {
                handle,
                stop: false,
                stopped_reason: None,
                out_log: Vec::new(),
                err_log: Vec::new(),
            }),
            Condvar::new(),
        ));
        let shared_bg = Arc::clone(&shared);

        let thread = thread::Builder::new()
            .name(format!("onix-deploy-renew-{host}"))
            .spawn(move || {
                run_renewer_loop(
                    &shared_bg,
                    &client,
                    &host,
                    lease_minutes,
                    interval,
                    retry_delay,
                    lease_duration,
                );
            })
            .map_err(|e| format!("failed to spawn renewer thread: {e}"))?;

        Ok(Self {
            shared,
            thread: Some(thread),
            renew_interval_seconds: interval,
        })
    }

    #[must_use]
    pub fn renew_interval_seconds(&self) -> f64 {
        self.renew_interval_seconds
    }

    #[must_use]
    pub fn current_handle(&self) -> ClaimHandle {
        lock_shared(&self.shared).handle.clone()
    }

    #[must_use]
    pub fn stopped_reason(&self) -> Option<String> {
        lock_shared(&self.shared).stopped_reason.clone()
    }

    /// Stop the background renewer cleanly, wait for any in-flight renewal to finish,
    /// flush its buffered logs into `out`/`err`, and return the latest bumped handle.
    pub fn stop_and_drain(&mut self, out: &mut dyn Write, err: &mut dyn Write) -> ClaimHandle {
        {
            let (lock, cvar) = &*self.shared;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.stop = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let (lock, _) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if !guard.out_log.is_empty() {
            let _ = out.write_all(&guard.out_log);
            let _ = out.flush();
            guard.out_log.clear();
        }
        if !guard.err_log.is_empty() {
            let _ = err.write_all(&guard.err_log);
            let _ = err.flush();
            guard.err_log.clear();
        }
        guard.handle.clone()
    }
}

impl Drop for ClaimRenewer {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.stop = true;
        cvar.notify_all();
        drop(guard);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn lock_shared(
    shared: &(Mutex<RenewerShared>, Condvar),
) -> std::sync::MutexGuard<'_, RenewerShared> {
    shared
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn set_stopped_reason(shared: &(Mutex<RenewerShared>, Condvar), reason: &str) {
    let mut guard = lock_shared(shared);
    if guard.stopped_reason.is_none() {
        guard.stopped_reason = Some(reason.to_owned());
    }
}

fn append_err_log(shared: &(Mutex<RenewerShared>, Condvar), msg: &str) {
    lock_shared(shared)
        .err_log
        .extend_from_slice(msg.as_bytes());
}

fn run_renewer_loop(
    shared: &(Mutex<RenewerShared>, Condvar),
    client: &ClaimsClient,
    host: &str,
    lease_minutes: i64,
    interval_secs: f64,
    retry_delay_secs: f64,
    lease_duration_secs: f64,
) {
    let mut lease_deadline = Instant::now() + Duration::from_secs_f64(lease_duration_secs);
    let mut wait_secs = interval_secs;

    loop {
        let handle_snapshot = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.stop {
                if guard.stopped_reason.is_none() {
                    guard.stopped_reason = Some(String::from("stopped"));
                }
                return;
            }
            let wait_dur = Duration::from_secs_f64(wait_secs.max(0.0));
            let wait_res = shared.1.wait_timeout(guard, wait_dur);
            guard = match wait_res {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
            if guard.stop {
                if guard.stopped_reason.is_none() {
                    guard.stopped_reason = Some(String::from("stopped"));
                }
                return;
            }
            guard.handle.clone()
        };

        let req_start = Instant::now();
        match client.renew(&handle_snapshot, lease_minutes) {
            Ok(updated) => {
                lease_deadline = req_start + Duration::from_secs_f64(lease_duration_secs);
                wait_secs = interval_secs;
                let line = format!(
                    "RENEWED {host} system (identity={}, fence={}, lease_minutes={lease_minutes})\n",
                    updated.identity, updated.fence
                );
                let mut guard = match shared.0.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard.handle = updated;
                guard.out_log.extend_from_slice(line.as_bytes());
            }
            Err(err) => match err.kind {
                DeployErrorKind::ClaimConflict => {
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: claim renewal conflict for {host} system (identity={}, fence={}): {err}; stopping renewer\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                    set_stopped_reason(shared, "conflict");
                    return;
                }
                DeployErrorKind::ClaimTransient => {
                    let stopped_now = match shared.0.lock() {
                        Ok(g) => g.stop,
                        Err(p) => p.into_inner().stop,
                    };
                    if stopped_now {
                        set_stopped_reason(shared, "stopped");
                        return;
                    }
                    let now = Instant::now();
                    if now >= lease_deadline {
                        append_err_log(
                            shared,
                            &format!(
                                "WARNING: claim renewal failed and lease expired while Kiln unreachable for {host} system (identity={}, fence={}): {err}\n",
                                handle_snapshot.identity, handle_snapshot.fence
                            ),
                        );
                        set_stopped_reason(shared, "expired");
                        return;
                    }
                    let remaining = lease_deadline.saturating_duration_since(now).as_secs_f64();
                    wait_secs = retry_delay_secs.min(interval_secs).min(remaining);
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: transient claim renewal failure for {host} system (identity={}, fence={}): {err}; retrying in {wait_secs:.1}s\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                }
                DeployErrorKind::Operational => {
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: claim renewal failed for {host} system (identity={}, fence={}): {err}; stopping renewer\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                    set_stopped_reason(shared, "error");
                    return;
                }
            },
        }
    }
}
