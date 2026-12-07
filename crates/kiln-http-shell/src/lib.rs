//! Shared, zero-unsafe, bounded HTTP/1.1 and async HTTP/1.1 + HTTP/2 protocol shell.
//!
//! Consolidates the bounded HTTP/1.1 request parser, response serializer,
//! connection-limited sync listener loop, async `tokio` + `hyper` transport,
//! broadcast watch fanout hub, and bounded blocking execution pool.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

use std::io::{Read, Write};

use serde_json::Value;

#[cfg(feature = "async-server")]
pub mod async_server;
#[cfg(feature = "async-server")]
pub mod blocking_pool;
#[cfg(feature = "async-server")]
pub mod watch_hub;

/// Default maximum accepted request body bytes (`64 KiB`).
pub const DEFAULT_MAX_BODY_BYTES: usize = 64 * 1_024;
/// Default maximum request line + headers bytes (`16 KiB`).
pub const DEFAULT_MAX_HEADER_BYTES: usize = 16 * 1_024;
/// Default maximum number of HTTP headers accepted per request.
pub const DEFAULT_MAX_HEADERS: usize = 64;
/// Default maximum keep-alive requests served on a single TCP connection.
pub const DEFAULT_MAX_KEEPALIVE_REQUESTS: usize = 64;

const READ_CHUNK_BYTES: usize = 4_096;
const HEADER_END: &[u8] = b"\r\n\r\n";

/// Named bounds controlling HTTP request admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpLimits {
    pub max_header_bytes: usize,
    pub max_headers: usize,
    pub max_body_bytes: usize,
    pub max_keepalive_requests: usize,
}

impl Default for HttpLimits {
    fn default() -> Self {
        Self {
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
            max_headers: DEFAULT_MAX_HEADERS,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_keepalive_requests: DEFAULT_MAX_KEEPALIVE_REQUESTS,
        }
    }
}

/// One parsed bounded HTTP/1.x request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    /// Origin path without query string.
    pub path: String,
    /// Optional raw query string (after `?`).
    pub query: Option<String>,
    pub body: Vec<u8>,
    /// Bounded lowercased inbound header pairs `(name, trimmed_value)`.
    pub headers: Vec<(String, String)>,
    /// Trimmed `Authorization` header value when present.
    pub authorization: Option<String>,
    /// Trimmed `If-None-Match` header value when present.
    pub if_none_match: Option<String>,
    /// Whether the client requested or defaults to HTTP/1.1 keep-alive.
    pub keep_alive: bool,
}

/// One HTTP response payload (JSON, raw pre-serialized JSON, arbitrary raw bytes, HTML, Prometheus/plain text, or SSE).
#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Value,
    /// Pre-serialized raw JSON bytes (`application/json`), avoiding `Value` round-tripping.
    pub raw_json: Option<Box<Vec<u8>>>,
    /// Arbitrary raw payload bytes paired with an explicit `Content-Type` header.
    pub raw_body: Option<Box<(String, Vec<u8>)>>,
    pub html: Option<String>,
    pub text: Option<String>,
    pub sse: Option<String>,
    pub location: Option<String>,
    pub etag: Option<String>,
    /// Additional response headers `(name, value)` forwarded verbatim.
    pub extra_headers: Option<Box<Vec<(String, String)>>>,
}

impl HttpResponse {
    #[must_use]
    pub const fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            raw_json: None,
            raw_body: None,
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub fn raw_json(status: u16, bytes: Vec<u8>) -> Self {
        Self {
            status,
            body: Value::Null,
            raw_json: Some(Box::new(bytes)),
            raw_body: None,
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub fn raw_body(status: u16, content_type: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            status,
            body: Value::Null,
            raw_json: None,
            raw_body: Some(Box::new((content_type.into(), bytes))),
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub const fn not_modified(etag: String) -> Self {
        Self {
            status: 304,
            body: Value::Null,
            raw_json: None,
            raw_body: None,
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: Some(etag),
            extra_headers: None,
        }
    }

    #[must_use]
    pub fn with_etag(mut self, etag: String) -> Self {
        self.etag = Some(etag);
        self
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers
            .get_or_insert_with(|| Box::new(Vec::new()))
            .push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        if !headers.is_empty() {
            self.extra_headers
                .get_or_insert_with(|| Box::new(Vec::new()))
                .extend(headers);
        }
        self
    }

    #[must_use]
    pub fn extra_headers(&self) -> &[(String, String)] {
        self.extra_headers.as_deref().map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub const fn html(status: u16, document: String) -> Self {
        Self {
            status,
            body: Value::Null,
            raw_json: None,
            raw_body: None,
            html: Some(document),
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub const fn redirect(location: String, document: String) -> Self {
        Self {
            status: 303,
            body: Value::Null,
            raw_json: None,
            raw_body: None,
            html: Some(document),
            text: None,
            sse: None,
            location: Some(location),
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub const fn text(status: u16, body: String) -> Self {
        Self {
            status,
            body: Value::Null,
            raw_json: None,
            raw_body: None,
            html: None,
            text: Some(body),
            sse: None,
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub const fn sse(body: String) -> Self {
        Self {
            status: 200,
            body: Value::Null,
            raw_json: None,
            raw_body: None,
            html: None,
            text: None,
            sse: Some(body),
            location: None,
            etag: None,
            extra_headers: None,
        }
    }

    #[must_use]
    pub fn error(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self::json(
            status,
            serde_json::json!({ "error": message.into(), "code": code }),
        )
    }
}

/// Request framing error refused before application routing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpError {
    Malformed(&'static str),
    HeadersTooLarge,
    LengthRequired,
    PayloadTooLarge,
    Unsupported(&'static str),
    Closed,
}

impl HttpError {
    #[must_use]
    pub fn response(self) -> HttpResponse {
        match self {
            Self::Malformed(message) => HttpResponse::error(400, "http_malformed", message),
            Self::HeadersTooLarge => HttpResponse::error(
                431,
                "http_headers_too_large",
                "request headers exceed bound",
            ),
            Self::LengthRequired => HttpResponse::error(
                411,
                "http_length_required",
                "POST requests require Content-Length",
            ),
            Self::PayloadTooLarge => {
                HttpResponse::error(413, "http_payload_too_large", "request body exceeds bound")
            }
            Self::Unsupported(message) => HttpResponse::error(501, "http_unsupported", message),
            Self::Closed => HttpResponse::error(400, "http_closed", "connection closed early"),
        }
    }
}

/// Read one bounded HTTP/1.x request from `reader` (one-shot, no leftover buffer).
///
/// # Errors
/// Returns [`HttpError`] when framing, limits, or transport read fails.
pub fn read_request(reader: &mut impl Read, limits: HttpLimits) -> Result<HttpRequest, HttpError> {
    let mut leftover = Vec::new();
    let request = read_request_buffered(reader, &mut leftover, limits)?;
    if !leftover.is_empty() {
        return Err(HttpError::Malformed("body exceeds Content-Length"));
    }
    Ok(request)
}

/// Read one bounded HTTP/1.x request from `reader`, preserving any pipelined
/// trailing bytes in `buffer` for HTTP/1.1 keep-alive connections.
///
/// # Errors
/// Returns [`HttpError`] on EOF (`Closed`), malformed syntax, or bound violations.
pub fn read_request_buffered(
    reader: &mut impl Read,
    buffer: &mut Vec<u8>,
    limits: HttpLimits,
) -> Result<HttpRequest, HttpError> {
    let header_end = loop {
        if let Some(position) = find(buffer, HEADER_END) {
            break position;
        }
        if buffer.len() > limits.max_header_bytes {
            return Err(HttpError::HeadersTooLarge);
        }
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let read = reader.read(&mut chunk).map_err(|_| HttpError::Closed)?;
        if read == 0 {
            return Err(HttpError::Closed);
        }
        buffer.extend_from_slice(chunk.get(..read).ok_or(HttpError::Closed)?);
    };
    if header_end > limits.max_header_bytes {
        return Err(HttpError::HeadersTooLarge);
    }
    let head = std::str::from_utf8(buffer.get(..header_end).ok_or(HttpError::Closed)?)
        .map_err(|_| HttpError::Malformed("request head is not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpError::Malformed("missing request line"))?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpError::Malformed("malformed request line"));
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(HttpError::Unsupported(
            "only HTTP/1.0 and HTTP/1.1 are served",
        ));
    }
    if method.is_empty() || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(HttpError::Malformed("malformed method"));
    }
    if !target.starts_with('/') || target.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(HttpError::Malformed(
            "request target must be an origin path",
        ));
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };
    let mut content_length: Option<usize> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut authorization: Option<String> = None;
    let mut if_none_match: Option<String> = None;
    let mut keep_alive = version == "HTTP/1.1";
    let mut count = 0_usize;
    for line in lines {
        count = count.saturating_add(1);
        if count > limits.max_headers {
            return Err(HttpError::HeadersTooLarge);
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(HttpError::Malformed("malformed header"))?;
        if name.is_empty() || name.bytes().any(|byte| !byte.is_ascii_graphic()) {
            return Err(HttpError::Malformed("malformed header name"));
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(HttpError::Unsupported(
                "transfer encodings are not accepted",
            ));
        }
        if name.eq_ignore_ascii_case("connection") {
            if value.eq_ignore_ascii_case("close") {
                keep_alive = false;
            } else if value.eq_ignore_ascii_case("keep-alive") {
                keep_alive = true;
            }
        }
        if name.eq_ignore_ascii_case("authorization") {
            if authorization.is_some() {
                return Err(HttpError::Malformed("duplicate Authorization header"));
            }
            if value.chars().any(char::is_control) {
                return Err(HttpError::Malformed("malformed Authorization header"));
            }
            authorization = Some(value.to_owned());
        }
        if name.eq_ignore_ascii_case("if-none-match") {
            if value.chars().any(char::is_control) {
                return Err(HttpError::Malformed("malformed If-None-Match header"));
            }
            if !value.is_empty() {
                if_none_match = Some(value.to_owned());
            }
        }
        if value.chars().any(char::is_control) {
            return Err(HttpError::Malformed("malformed header value"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let length = value
                .parse::<usize>()
                .map_err(|_| HttpError::Malformed("Content-Length is not a number"))?;
            if content_length.is_some_and(|previous| previous != length) {
                return Err(HttpError::Malformed("conflicting Content-Length headers"));
            }
            content_length = Some(length);
        }
        headers.push((name.to_ascii_lowercase(), value.to_owned()));
    }

    let length = match content_length {
        Some(length) => length,
        None if method == "POST" || method == "PUT" || method == "PATCH" => {
            return Err(HttpError::LengthRequired);
        }
        None => 0,
    };
    if length > limits.max_body_bytes {
        return Err(HttpError::PayloadTooLarge);
    }

    let method_owned = method.to_owned();
    let body_start = header_end.saturating_add(HEADER_END.len());
    let mut remaining_buf = buffer.split_off(body_start);
    buffer.clear();

    while remaining_buf.len() < length {
        let needed = length.saturating_sub(remaining_buf.len());
        let to_read = needed.min(READ_CHUNK_BYTES);
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let slice = chunk.get_mut(..to_read).ok_or(HttpError::Closed)?;
        let read = reader.read(slice).map_err(|_| HttpError::Closed)?;
        if read == 0 {
            return Err(HttpError::Closed);
        }
        remaining_buf.extend_from_slice(slice.get(..read).ok_or(HttpError::Closed)?);
    }

    let trailing = remaining_buf.split_off(length);
    *buffer = trailing;

    Ok(HttpRequest {
        method: method_owned,
        path,
        query,
        body: remaining_buf,
        headers,
        authorization,
        if_none_match,
        keep_alive,
    })
}

/// Write one HTTP/1.1 response with explicit `Connection` semantics (`close` or `keep-alive`).
///
/// # Errors
/// Returns an I/O error if writing or flushing fails, or if `Location` or `ETag` contains
/// illegal control bytes.
pub fn write_response(
    writer: &mut impl Write,
    response: &HttpResponse,
    keep_alive: bool,
) -> std::io::Result<()> {
    let etag_header = match &response.etag {
        Some(etag) => {
            if etag.bytes().any(|byte| byte.is_ascii_control()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "response ETag header contains control characters",
                ));
            }
            format!("ETag: {etag}\r\n")
        }
        None => String::new(),
    };
    let extra_headers = response.extra_headers();
    let has_custom_cache = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("cache-control"));
    let has_custom_nosniff = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("x-content-type-options"));
    let has_custom_csp = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-security-policy"));
    let mut extra_block = String::new();
    for (name, value) in extra_headers {
        if name.is_empty()
            || name.bytes().any(|byte| !byte.is_ascii_graphic() || byte == b':')
            || value.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "response extra header contains illegal characters",
            ));
        }
        extra_block.push_str(name);
        extra_block.push_str(": ");
        extra_block.push_str(value);
        extra_block.push_str("\r\n");
    }
    let default_nosniff = if has_custom_nosniff {
        ""
    } else {
        "X-Content-Type-Options: nosniff\r\n"
    };
    let default_cache = if has_custom_cache {
        ""
    } else {
        "Cache-Control: no-store\r\n"
    };
    let connection = if keep_alive { "keep-alive" } else { "close" };
    if response.status == 304 {
        write!(
            writer,
            "HTTP/1.1 304 Not Modified\r\n{etag_header}{default_nosniff}Connection: {connection}\r\n{default_cache}{extra_block}\r\n"
        )?;
        return writer.flush();
    }
    let (content_type, body, policy) = match (
        &response.raw_body,
        &response.html,
        &response.text,
        &response.sse,
        &response.raw_json,
    ) {
        (Some(raw_body), _, _, _, _) => {
            let (ct, bytes) = &**raw_body;
            if ct.bytes().any(|byte| byte.is_ascii_control()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "response Content-Type header contains control characters",
                ));
            }
            (ct.as_str(), bytes.clone(), "")
        }
        (None, Some(document), _, _, _) => (
            "text/html; charset=utf-8",
            document.as_bytes().to_vec(),
            if has_custom_csp {
                ""
            } else {
                "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'\r\n"
            },
        ),
        (None, None, Some(text), _, _) => (
            "text/plain; version=0.0.4; charset=utf-8",
            text.as_bytes().to_vec(),
            "",
        ),
        (None, None, None, Some(sse), _) => (
            "text/event-stream; charset=utf-8",
            sse.as_bytes().to_vec(),
            "",
        ),
        (None, None, None, None, Some(raw)) => ("application/json", (**raw).clone(), ""),
        (None, None, None, None, None) => (
            "application/json",
            serde_json::to_vec(&response.body).unwrap_or_else(|_| b"{}".to_vec()),
            "",
        ),
    };
    let location_header = match &response.location {
        Some(location) => {
            if location
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "response Location header contains control characters or whitespace",
                ));
            }
            format!("Location: {location}\r\n")
        }
        None => String::new(),
    };
    write!(
        writer,
        "HTTP/1.1 {} {}\r\nContent-Type: {content_type}\r\n{location_header}{etag_header}{policy}{default_nosniff}Content-Length: {}\r\nConnection: {connection}\r\n{default_cache}{extra_block}\r\n",
        response.status,
        reason_phrase(response.status),
        body.len()
    )?;
    writer.write_all(&body)?;
    writer.flush()
}

/// Serve up to `limits.max_keepalive_requests` requests on one bidirectional stream
/// when the client requests HTTP/1.1 keep-alive, closing cleanly on `Connection: close`,
/// EOF, or framing error.
pub fn serve_connection<S: Read + Write>(
    stream: &mut S,
    limits: HttpLimits,
    allow_keepalive: bool,
    mut handler: impl FnMut(&HttpRequest) -> HttpResponse,
) {
    let mut buffer = Vec::new();
    let max_requests = if allow_keepalive {
        limits.max_keepalive_requests.max(1)
    } else {
        1
    };
    for served in 0..max_requests {
        match read_request_buffered(stream, &mut buffer, limits) {
            Ok(request) => {
                let keep = allow_keepalive
                    && request.keep_alive
                    && served.saturating_add(1) < max_requests;
                let response = handler(&request);
                if write_response(stream, &response, keep).is_err() || !keep {
                    break;
                }
            }
            Err(HttpError::Closed) if served > 0 && buffer.is_empty() => break,
            Err(error) => {
                let _ = write_response(stream, &error.response(), false);
                break;
            }
        }
    }
}

#[must_use]
pub const fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    struct Duplex {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn keepalive_serves_multiple_requests_on_single_connection() {
        let wire = concat!(
            "GET /v1/health HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "POST /v1/claims HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
        );
        let mut duplex = Duplex {
            input: Cursor::new(wire.as_bytes().to_vec()),
            output: Vec::new(),
        };
        let mut paths = Vec::new();
        serve_connection(&mut duplex, HttpLimits::default(), true, |req| {
            paths.push(req.path.clone());
            HttpResponse::json(200, serde_json::json!({ "path": req.path }))
        });
        assert_eq!(paths, vec!["/v1/health", "/v1/claims"]);
        let out = String::from_utf8(duplex.output).unwrap_or_else(|_| unreachable!());
        assert!(out.contains("Connection: keep-alive\r\n"), "{out}");
        assert!(out.contains("Connection: close\r\n"), "{out}");
    }

    #[test]
    fn rejects_oversized_chunked_and_conflicting_requests() {
        let limits = HttpLimits::default();
        assert_eq!(
            read_request(
                &mut Cursor::new(b"POST /x HTTP/1.1\r\nHost: a\r\n\r\n".to_vec()),
                limits
            ),
            Err(HttpError::LengthRequired)
        );
        assert_eq!(
            read_request(
                &mut Cursor::new(
                    b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()
                ),
                limits
            ),
            Err(HttpError::Unsupported(
                "transfer encodings are not accepted"
            ))
        );
        assert_eq!(
            read_request(
                &mut Cursor::new(
                    b"POST /x HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\na".to_vec()
                ),
                limits
            ),
            Err(HttpError::Malformed("conflicting Content-Length headers"))
        );
        assert_eq!(
            read_request(
                &mut Cursor::new(
                    format!(
                        "POST /x HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                        DEFAULT_MAX_BODY_BYTES + 1
                    )
                    .into_bytes()
                ),
                limits
            ),
            Err(HttpError::PayloadTooLarge)
        );
        assert_eq!(reason_phrase(410), "Gone");
    }

    #[test]
    fn authorization_header_is_captured_trimmed_and_validated() {
        let limits = HttpLimits::default();
        let req = read_request(
            &mut Cursor::new(
                b"GET /v1/health HTTP/1.1\r\nHost: a\r\naUtHoRiZaTiOn:   Bearer tok-123  \r\n\r\n"
                    .to_vec(),
            ),
            limits,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(req.authorization.as_deref(), Some("Bearer tok-123"));

        let no_auth = read_request(
            &mut Cursor::new(b"GET /v1/health HTTP/1.1\r\nHost: a\r\n\r\n".to_vec()),
            limits,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(no_auth.authorization, None);

        assert_eq!(
            read_request(
                &mut Cursor::new(
                    b"GET /x HTTP/1.1\r\nAuthorization: Bearer a\r\nauthorization: Bearer b\r\n\r\n"
                        .to_vec()
                ),
                limits
            ),
            Err(HttpError::Malformed("duplicate Authorization header"))
        );

        assert_eq!(
            read_request(
                &mut Cursor::new(
                    b"GET /x HTTP/1.1\r\nAuthorization: Bearer bad\x00tok\r\n\r\n".to_vec()
                ),
                limits
            ),
            Err(HttpError::Malformed("malformed Authorization header"))
        );

        assert_eq!(
            read_request(
                &mut Cursor::new(
                    b"GET /x HTTP/1.1\r\nAuthorization: Bearer bad\x7ftok\r\n\r\n".to_vec()
                ),
                limits
            ),
            Err(HttpError::Malformed("malformed Authorization header"))
        );
    }

    #[test]
    fn preserves_inbound_headers_and_writes_raw_json_without_reencoding() {
        let limits = HttpLimits::default();
        let req = read_request(
            &mut Cursor::new(
                b"POST /api/triggers/t1 HTTP/1.1\r\nHost: localhost:9443\r\nOrigin: https://localhost:9443\r\nContent-Type: application/json\r\nX-GitHub-Event: push\r\nX-Hub-Signature-256: sha256=abc\r\nContent-Length: 2\r\n\r\n{}"
                    .to_vec(),
            ),
            limits,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(
            req.headers
                .contains(&("origin".to_owned(), "https://localhost:9443".to_owned()))
        );
        assert!(
            req.headers
                .contains(&("x-github-event".to_owned(), "push".to_owned()))
        );
        assert!(
            req.headers
                .contains(&("x-hub-signature-256".to_owned(), "sha256=abc".to_owned()))
        );

        let raw = b"{  \"z\": 1, \"a\": 2 }".to_vec();
        let resp = HttpResponse::raw_json(200, raw.clone());
        let mut wire = Vec::new();
        write_response(&mut wire, &resp, false).unwrap_or_else(|e| unreachable!("{e:?}"));
        let wire_text = String::from_utf8(wire).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(wire_text.ends_with("{  \"z\": 1, \"a\": 2 }"), "{wire_text}");
    }
}
