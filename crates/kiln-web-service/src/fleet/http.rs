use std::io::Read as _;

pub(crate) const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
pub(crate) const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
pub(crate) const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
pub(crate) const SSE_CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";

/// Long-poll wait leaves room for five bounded snapshot reads under the
/// console's 15 s connection deadline.
const EVENT_WAIT_MS: u64 = 4_000;
const EVENT_POLL_MS: u64 = 400;

pub(crate) struct Client {
    address: std::net::SocketAddr,
    http: reqwest::blocking::Client,
    timeout_ms: u64,
    max_response_bytes: usize,
}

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

#[derive(serde::Deserialize)]
struct ClaimsEnvelope {
    claims: Vec<kiln_core::fleet::FleetClaim>,
}

pub(crate) enum EventFrame {
    Snapshot { version: String, data: Vec<u8> },
    Heartbeat,
}

fn sanitized_header_value(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > super::MAX_FORWARDED_HEADER_BYTES {
        return None;
    }
    let is_valid = trimmed
        .bytes()
        .all(|byte| byte == b' ' || (0x21..=0x7e).contains(&byte));
    is_valid.then_some(trimmed)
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

fn is_hex_version(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Client {
    pub(crate) fn new(profile: &super::FleetProfile) -> Result<Self, String> {
        profile.admit()?;
        let address = profile
            .address
            .parse()
            .map_err(|_| "fleet address rejected")?;
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_millis(profile.timeout_ms))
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

    fn json(&self, path: &str) -> Result<serde_json::Value, ()> {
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

    fn version(&self) -> Result<String, ()> {
        self.version_path("/v1/version")
    }

    fn version_after(&self, after: &str, wait_ms: u64) -> Result<(String, bool), ()> {
        let clamped_wait = wait_ms.min(self.timeout_ms.saturating_sub(250));
        if clamped_wait > 0 {
            let path = format!("/v1/version?after={after}&wait_ms={clamped_wait}");
            if let Ok(version) = self.version_path(&path) {
                return Ok((version, true));
            }
        }
        Ok((self.version()?, false))
    }

    fn version_path(&self, path: &str) -> Result<String, ()> {
        let value = self
            .json(path)?
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or(())?
            .to_owned();
        if is_hex_version(&value) {
            Ok(value)
        } else {
            Err(())
        }
    }

    /// Wait for a change after `after`, then return one snapshot.
    pub(crate) fn events(&self, after: Option<String>) -> Result<EventFrame, ()> {
        self.events_with_wait(after, EVENT_WAIT_MS)
    }

    pub(super) fn events_with_wait(
        &self,
        after: Option<String>,
        wait_ms: u64,
    ) -> Result<EventFrame, ()> {
        if let Some(after) = after
            && !self.wait_for_version_change(&after, wait_ms)?
        {
            return Ok(EventFrame::Heartbeat);
        }
        if let Ok(reply) = self.call("GET", "/v1/snapshot", None)
            && (200..300).contains(&reply.status)
            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&reply.body)
            && let Some(version) = val
                .get("version")
                .and_then(serde_json::Value::as_str)
                .filter(|v| is_hex_version(v))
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
        let data = serde_json::to_vec(&serde_json::json!({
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

    fn wait_for_version_change(&self, after: &str, wait_ms: u64) -> Result<bool, ()> {
        let max_steps = wait_ms.div_ceil(EVENT_POLL_MS).max(1);
        let mut remaining_ms = wait_ms;
        for _ in 0..max_steps {
            let (version, is_long_polled) = self.version_after(after, remaining_ms)?;
            if version != after {
                return Ok(true);
            }
            if remaining_ms == 0 {
                return Ok(false);
            }
            let step_ms = if is_long_polled {
                remaining_ms
                    .min(self.timeout_ms.saturating_sub(250))
                    .max(EVENT_POLL_MS)
            } else {
                let sleep_ms = EVENT_POLL_MS.min(remaining_ms);
                if sleep_ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                }
                sleep_ms
            };
            remaining_ms = remaining_ms.saturating_sub(step_ms);
            if remaining_ms == 0 {
                return Ok(false);
            }
        }
        Ok(false)
    }
}
