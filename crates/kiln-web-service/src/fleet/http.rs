mod cache;
#[cfg(test)]
pub(in crate::fleet) use self::cache::head_rv_of_etag;

use std::io::{Read as _, Write as _};

pub(crate) const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
pub(crate) const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
pub(crate) const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
pub(crate) const SSE_CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";

/// Long-poll interval used by legacy `/v1/version` wait tests.
#[cfg(test)]
const EVENT_POLL_MS: u64 = 400;
const MAX_WATCH_HEADER_BYTES: usize = 16 * 1_024;
const MAX_WATCH_BUFFER_BYTES: usize = 1_048_576;
const WATCH_IDLE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WatchOpenError {
    TooOld,
    CursorAhead,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WatchFrame {
    Watch(kiln_fleet_core::watch::WatchEvent),
    Bookmark(kiln_fleet_core::watch::WatchEvent),
    ResyncRequired { lagged_count: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WatchRead {
    Frame(WatchFrame),
    Idle,
    Eof,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChunkState {
    Identity,
    ReadingSize,
    ReadingData { remaining: usize },
    ReadingDataCrLf,
    Done,
}

pub(crate) struct WatchStream {
    stream: std::net::TcpStream,
    chunk_state: ChunkState,
    raw_buf: Vec<u8>,
    decoded_buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    max_buf_bytes: usize,
}

impl WatchStream {
    pub(crate) fn next_frame(&mut self) -> WatchRead {
        loop {
            if !self.decode_raw_into_payload() {
                return WatchRead::Error;
            }
            while let Some(line_result) = self.take_next_line() {
                let Ok(line) = line_result else {
                    return WatchRead::Error;
                };
                if line.is_empty() {
                    if let Some(frame) = self.finish_event() {
                        return WatchRead::Frame(frame);
                    }
                    continue;
                }
                if line.starts_with(':') {
                    continue;
                }
                let (field, raw_value) = match line.split_once(':') {
                    Some((name, rest)) => (name, rest.strip_prefix(' ').unwrap_or(rest)),
                    None => (line.as_str(), ""),
                };
                match field {
                    "event" => {
                        self.event_name = Some(raw_value.to_owned());
                    }
                    "data" => {
                        self.data_lines.push(raw_value.to_owned());
                    }
                    _ => {}
                }
            }
            if self.chunk_state == ChunkState::Done {
                if let Some(frame) = self.finish_event() {
                    return WatchRead::Frame(frame);
                }
                return WatchRead::Eof;
            }
            let mut chunk = [0_u8; 4_096];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    if let Some(frame) = self.finish_event() {
                        return WatchRead::Frame(frame);
                    }
                    return WatchRead::Eof;
                }
                Ok(read) => {
                    let Some(slice) = chunk.get(..read) else {
                        return WatchRead::Error;
                    };
                    if self.raw_buf.len().saturating_add(slice.len()) > self.max_buf_bytes {
                        return WatchRead::Error;
                    }
                    self.raw_buf.extend_from_slice(slice);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    return WatchRead::Idle;
                }
                Err(_) => return WatchRead::Error,
            }
        }
    }

    fn decode_raw_into_payload(&mut self) -> bool {
        loop {
            match self.chunk_state {
                ChunkState::Identity => {
                    if !self.raw_buf.is_empty() {
                        if self.decoded_buf.len().saturating_add(self.raw_buf.len())
                            > self.max_buf_bytes
                        {
                            return false;
                        }
                        self.decoded_buf.append(&mut self.raw_buf);
                    }
                    return true;
                }
                ChunkState::Done => return true,
                ChunkState::ReadingSize => {
                    let Some(crlf_pos) = find_bytes(&self.raw_buf, b"\r\n") else {
                        return self.raw_buf.len() <= 256;
                    };
                    let Some(size_bytes) = self.raw_buf.get(..crlf_pos) else {
                        return false;
                    };
                    let Ok(size_str) = std::str::from_utf8(size_bytes) else {
                        return false;
                    };
                    let hex_part = size_str
                        .split_once(';')
                        .map_or(size_str, |(head, _)| head)
                        .trim();
                    let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
                        return false;
                    };
                    let _ = self.raw_buf.drain(..crlf_pos.saturating_add(2));
                    if chunk_len == 0 {
                        self.chunk_state = ChunkState::Done;
                        return true;
                    }
                    self.chunk_state = ChunkState::ReadingData {
                        remaining: chunk_len,
                    };
                }
                ChunkState::ReadingData { remaining } => {
                    if self.raw_buf.is_empty() {
                        return true;
                    }
                    let take = remaining.min(self.raw_buf.len());
                    if self.decoded_buf.len().saturating_add(take) > self.max_buf_bytes {
                        return false;
                    }
                    self.decoded_buf.extend(self.raw_buf.drain(..take));
                    let left = remaining.saturating_sub(take);
                    if left == 0 {
                        self.chunk_state = ChunkState::ReadingDataCrLf;
                    } else {
                        self.chunk_state = ChunkState::ReadingData { remaining: left };
                        return true;
                    }
                }
                ChunkState::ReadingDataCrLf => {
                    if self.raw_buf.len() < 2 {
                        return true;
                    }
                    if self.raw_buf.get(..2) != Some(b"\r\n") {
                        return false;
                    }
                    let _ = self.raw_buf.drain(..2);
                    self.chunk_state = ChunkState::ReadingSize;
                }
            }
        }
    }

    fn take_next_line(&mut self) -> Option<Result<String, ()>> {
        let newline_pos = self.decoded_buf.iter().position(|byte| *byte == b'\n')?;
        let mut line_bytes: Vec<u8> = self
            .decoded_buf
            .drain(..newline_pos.saturating_add(1))
            .collect();
        if line_bytes.last() == Some(&b'\n') {
            line_bytes.pop();
        }
        if line_bytes.last() == Some(&b'\r') {
            line_bytes.pop();
        }
        Some(String::from_utf8(line_bytes).map_err(|_| ()))
    }

    fn finish_event(&mut self) -> Option<WatchFrame> {
        let event_name = self.event_name.take();
        if self.data_lines.is_empty() && event_name.is_none() {
            return None;
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        let kind = event_name.as_deref().unwrap_or("watch");
        match kind {
            "resync_required" => {
                let lagged_count = serde_json::from_str::<serde_json::Value>(&data)
                    .ok()
                    .and_then(|val| val.get("lagged_count").and_then(serde_json::Value::as_u64))
                    .unwrap_or(0);
                Some(WatchFrame::ResyncRequired { lagged_count })
            }
            "bookmark" => serde_json::from_str::<kiln_fleet_core::watch::WatchEvent>(&data)
                .ok()
                .map(WatchFrame::Bookmark),
            "watch" | "message" => {
                serde_json::from_str::<kiln_fleet_core::watch::WatchEvent>(&data)
                    .ok()
                    .map(|event| {
                        if event.kind == kiln_fleet_core::watch::WatchEventKind::Bookmark {
                            WatchFrame::Bookmark(event)
                        } else {
                            WatchFrame::Watch(event)
                        }
                    })
            }
            _ => None,
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) struct Client {
    address: std::net::SocketAddr,
    http: reqwest::blocking::Client,
    timeout_ms: u64,
    max_response_bytes: usize,
    /// Last decoded live-claims projection, keyed by the coordinator's `head_rv` validator.
    claims: cache::ProjectionCache<Vec<kiln_fleet_core::FleetClaim>>,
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
    claims: Vec<kiln_fleet_core::FleetClaim>,
}

#[cfg(test)]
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

#[cfg(test)]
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
            claims: cache::ProjectionCache::default(),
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

    #[cfg(test)]
    fn json(&self, path: &str) -> Result<serde_json::Value, ()> {
        let reply = self.call("GET", path, None)?;
        if !(200..300).contains(&reply.status) {
            return Err(());
        }
        serde_json::from_slice(&reply.body).map_err(|_| ())
    }

    /// Open a persistent streaming SSE watch connection to
    /// `GET /v1/watch?format=sse&stream=live&since=<since_rv>`.
    ///
    /// Unlike [`Self::call`], this stream does not enforce a whole-request
    /// timeout; idle reads return [`WatchRead::Idle`] so callers can check
    /// shutdown flags without dropping live connections.
    pub(crate) fn open_watch_stream(&self, since_rv: u64) -> Result<WatchStream, WatchOpenError> {
        let connect_timeout = std::time::Duration::from_millis(self.timeout_ms.clamp(250, 5_000));
        let mut stream = std::net::TcpStream::connect_timeout(&self.address, connect_timeout)
            .map_err(|_| WatchOpenError::Unavailable)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(connect_timeout));
        let _ = stream.set_read_timeout(Some(connect_timeout));

        let request = format!(
            "GET /v1/watch?format=sse&stream=live&since={since_rv} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\r\n",
            self.address
        );
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|_| WatchOpenError::Unavailable)?;

        let mut head_buf = Vec::with_capacity(512);
        let mut chunk = [0_u8; 1_024];
        let header_end = loop {
            if let Some(pos) = find_bytes(&head_buf, b"\r\n\r\n") {
                break pos;
            }
            if head_buf.len() > MAX_WATCH_HEADER_BYTES {
                return Err(WatchOpenError::Unavailable);
            }
            let read = stream
                .read(&mut chunk)
                .map_err(|_| WatchOpenError::Unavailable)?;
            if read == 0 {
                return Err(WatchOpenError::Unavailable);
            }
            let Some(slice) = chunk.get(..read) else {
                return Err(WatchOpenError::Unavailable);
            };
            head_buf.extend_from_slice(slice);
        };
        if header_end > MAX_WATCH_HEADER_BYTES {
            return Err(WatchOpenError::Unavailable);
        }
        let head_str = std::str::from_utf8(
            head_buf
                .get(..header_end)
                .ok_or(WatchOpenError::Unavailable)?,
        )
        .map_err(|_| WatchOpenError::Unavailable)?;
        let mut lines = head_str.split("\r\n");
        let status_line = lines.next().ok_or(WatchOpenError::Unavailable)?;
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or(WatchOpenError::Unavailable)?;

        if status_code == 410 {
            return Err(WatchOpenError::TooOld);
        }
        if status_code == 400 {
            return Err(WatchOpenError::CursorAhead);
        }
        if status_code != 200 {
            return Err(WatchOpenError::Unavailable);
        }

        let mut is_chunked = false;
        let mut is_sse = false;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let trimmed = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding")
                && trimmed.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            } else if name.eq_ignore_ascii_case("content-type")
                && trimmed
                    .to_ascii_lowercase()
                    .starts_with("text/event-stream")
            {
                is_sse = true;
            }
        }
        if !is_sse {
            return Err(WatchOpenError::Unavailable);
        }

        let leftover = head_buf
            .get(header_end.saturating_add(4)..)
            .unwrap_or(&[])
            .to_vec();
        let _ = stream.set_read_timeout(Some(WATCH_IDLE_READ_TIMEOUT));

        Ok(WatchStream {
            stream,
            chunk_state: if is_chunked {
                ChunkState::ReadingSize
            } else {
                ChunkState::Identity
            },
            raw_buf: leftover,
            decoded_buf: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            max_buf_bytes: self.max_response_bytes.clamp(65_536, MAX_WATCH_BUFFER_BYTES),
        })
    }

    /// Live fleet claims as one decoded, validated, shared snapshot.
    ///
    /// The snapshot is cached under the coordinator's `rv-<head_rv>` validator
    /// and revalidated with `If-None-Match`: while the coordinator reports the
    /// same projection (`304`), every caller shares the same [`Arc`] instead of
    /// transferring, decoding and re-validating the claim list again.
    pub(crate) fn live_claims_shared(
        &self,
    ) -> Result<std::sync::Arc<Vec<kiln_fleet_core::FleetClaim>>, ()> {
        let cached = self.claims.current();
        let reply = self.call_with_headers(
            "GET",
            "/v1/claims",
            None,
            ForwardHeaders {
                if_none_match: cached.as_ref().map(|entry| entry.etag.as_str()),
                authorization: None,
            },
        )?;
        if reply.status == 304
            && let Some(entry) = cached
            && reply
                .etag
                .as_deref()
                .and_then(cache::head_rv_of_etag)
                .is_none_or(|head_rv| head_rv == entry.head_rv)
        {
            return Ok(entry.value);
        }
        if !(200..300).contains(&reply.status) {
            return Err(());
        }
        let envelope: ClaimsEnvelope = serde_json::from_slice(&reply.body).map_err(|_| ())?;
        for claim in &envelope.claims {
            claim.scope.validate().map_err(|_| ())?;
            claim.holder.validate().map_err(|_| ())?;
        }
        Ok(match reply.etag.as_deref() {
            Some(etag) => self.claims.store(etag, envelope.claims),
            None => std::sync::Arc::new(envelope.claims),
        })
    }

    pub(crate) fn live_claims(&self) -> Result<Vec<kiln_fleet_core::FleetClaim>, ()> {
        self.live_claims_shared()
            .map(|claims| claims.as_ref().clone())
    }

    #[cfg(test)]
    fn version(&self) -> Result<String, ()> {
        self.version_path("/v1/version")
    }

    #[cfg(test)]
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

    #[cfg(test)]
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

    #[cfg(test)]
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

    #[cfg(test)]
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
