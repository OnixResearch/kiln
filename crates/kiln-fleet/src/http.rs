//! Bounded HTTP/1.1 request parsing and JSON/HTML/text/SSE responses,
//! backed by the shared [`kiln_http_shell`] protocol implementation.

use std::io::{Read, Write};

use kiln_http_shell::{HttpLimits, HttpRequest, HttpResponse};
use serde_json::Value;

pub use kiln_http_shell::HttpError;

/// Largest accepted JSON body.
pub const MAX_BODY_BYTES: usize = kiln_http_shell::DEFAULT_MAX_BODY_BYTES;
/// Largest request line plus headers.
pub const MAX_HEADER_BYTES: usize = kiln_http_shell::DEFAULT_MAX_HEADER_BYTES;
pub const MAX_HEADERS: usize = kiln_http_shell::DEFAULT_MAX_HEADERS;

/// One parsed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The target path without any query.
    pub path: String,
    /// Optional raw query string (after `?`), when present.
    pub query: Option<String>,
    pub body: Vec<u8>,
    /// Trimmed `Authorization` header value, when present.
    pub authorization: Option<String>,
    /// Trimmed `If-None-Match` header value, when present.
    pub if_none_match: Option<String>,
}

impl Request {
    /// Construct a request without `Authorization` or `If-None-Match` headers.
    #[must_use]
    pub const fn new(method: String, path: String, query: Option<String>, body: Vec<u8>) -> Self {
        Self {
            method,
            path,
            query,
            body,
            authorization: None,
            if_none_match: None,
        }
    }

    /// Extract a trimmed non-empty Bearer token from the `Authorization` header,
    /// matching the `"Bearer "` prefix case-insensitively.
    #[must_use]
    pub fn bearer_token(&self) -> Option<&str> {
        let auth = self.authorization.as_deref()?.trim();
        let prefix = auth.get(..7)?;
        if !prefix.eq_ignore_ascii_case("bearer ") {
            return None;
        }
        let token = auth.get(7..)?.trim();
        if token.is_empty() { None } else { Some(token) }
    }

    /// Return `true` when `If-None-Match` matches `etag` (supporting `*`,
    /// weak `W/` validators, and comma-separated ETag lists per RFC 9110).
    #[must_use]
    pub fn matches_etag(&self, etag: &str) -> bool {
        let Some(raw) = self.if_none_match.as_deref() else {
            return false;
        };
        let target = strip_weak_etag(etag.trim());
        if target.is_empty() {
            return false;
        }
        for candidate in raw.split(',') {
            let trimmed = candidate.trim();
            if trimmed == "*" {
                return true;
            }
            if strip_weak_etag(trimmed) == target {
                return true;
            }
        }
        false
    }
}

fn strip_weak_etag(raw: &str) -> &str {
    raw.strip_prefix("W/")
        .or_else(|| raw.strip_prefix("w/"))
        .unwrap_or(raw)
        .trim()
}

impl From<HttpRequest> for Request {
    fn from(req: HttpRequest) -> Self {
        Self {
            method: req.method,
            path: req.path,
            query: req.query,
            body: req.body,
            authorization: req.authorization,
            if_none_match: req.if_none_match,
        }
    }
}

/// One response: a status and a JSON, HTML, plain text, or SSE body.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Value,
    /// `Some` serves an HTML document instead of JSON.
    pub html: Option<String>,
    /// `Some` serves plain text, including Prometheus exposition format.
    pub text: Option<String>,
    /// `Some` serves a `text/event-stream` SSE watch batch.
    pub sse: Option<String>,
    /// Optional `Location` header for redirect responses.
    pub location: Option<String>,
    /// Optional `ETag` header for conditional caching (`304 Not Modified`).
    pub etag: Option<String>,
    /// Optional extra response headers.
    pub extra_headers: Vec<(String, String)>,
}

impl Response {
    #[must_use]
    pub const fn new(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub fn not_modified(etag: impl Into<String>) -> Self {
        Self {
            status: 304,
            body: Value::Null,
            html: None,
            text: None,
            sse: None,
            location: None,
            etag: Some(etag.into()),
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_etag(mut self, etag: impl Into<String>) -> Self {
        self.etag = Some(etag.into());
        self
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub const fn html(status: u16, document: String) -> Self {
        Self {
            status,
            body: Value::Null,
            html: Some(document),
            text: None,
            sse: None,
            location: None,
            etag: None,
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub const fn redirect(location: String, document: String) -> Self {
        Self {
            status: 303,
            body: Value::Null,
            html: Some(document),
            text: None,
            sse: None,
            location: Some(location),
            etag: None,
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub const fn text(status: u16, body: String) -> Self {
        Self {
            status,
            body: Value::Null,
            html: None,
            text: Some(body),
            sse: None,
            location: None,
            etag: None,
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub const fn sse(body: String) -> Self {
        Self {
            status: 200,
            body: Value::Null,
            html: None,
            text: None,
            sse: Some(body),
            location: None,
            etag: None,
            extra_headers: Vec::new(),
        }
    }

    #[must_use]
    pub fn error(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self::new(
            status,
            serde_json::json!({ "error": message.into(), "code": code }),
        )
    }

    #[must_use]
    pub(crate) fn to_shell(&self) -> HttpResponse {
        HttpResponse {
            status: self.status,
            body: self.body.clone(),
            html: self.html.clone(),
            text: self.text.clone(),
            sse: self.sse.clone(),
            location: self.location.clone(),
            etag: self.etag.clone(),
        }
    }
}

/// Fleet HTTP limits matching the reviewed API contract.
#[must_use]
pub const fn fleet_limits() -> HttpLimits {
    HttpLimits {
        max_header_bytes: MAX_HEADER_BYTES,
        max_headers: MAX_HEADERS,
        max_body_bytes: MAX_BODY_BYTES,
        max_keepalive_requests: kiln_http_shell::DEFAULT_MAX_KEEPALIVE_REQUESTS,
    }
}

/// Read one bounded HTTP/1.x request.
///
/// # Errors
/// Returns [`HttpError`] when framing or bounds fail.
pub fn read_request(reader: &mut impl Read) -> Result<Request, HttpError> {
    kiln_http_shell::read_request(reader, fleet_limits()).map(Request::from)
}

/// Write one response with `Connection: close`.
///
/// # Errors
/// Returns the socket or framing error.
pub fn write_response(writer: &mut impl Write, response: &Response) -> std::io::Result<()> {
    kiln_http_shell::write_response(writer, &response.to_shell(), false)
}

/// Serve a connection using [`kiln_http_shell::serve_connection`] with HTTP/1.1 keep-alive support.
pub fn serve_stream<S: Read + Write>(
    stream: &mut S,
    allow_keepalive: bool,
    mut handler: impl FnMut(&Request) -> Response,
) {
    kiln_http_shell::serve_connection(stream, fleet_limits(), allow_keepalive, |req| {
        let converted = Request::from(req.clone());
        handler(&converted).to_shell()
    });
}

#[must_use]
pub const fn reason(status: u16) -> &'static str {
    kiln_http_shell::reason_phrase(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Result<Request, HttpError> {
        read_request(&mut std::io::Cursor::new(bytes.to_vec()))
    }

    #[test]
    // r[verify kiln.fleet.api.scenario.identity]
    fn bounded_requests_parse_and_oversized_ones_are_refused() {
        let request =
            parse(b"POST /v1/claims?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/claims");
        assert_eq!(request.body, b"{}");
        let get = parse(b"GET /v1/health HTTP/1.1\r\n\r\n").unwrap_or_else(|_| unreachable!());
        assert!(get.body.is_empty());

        let oversized = format!(
            "POST /v1/claims HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert_eq!(parse(oversized.as_bytes()), Err(HttpError::PayloadTooLarge));
        assert_eq!(
            parse(b"POST /v1/claims HTTP/1.1\r\n\r\n{}"),
            Err(HttpError::LengthRequired)
        );
        assert!(matches!(
            parse(b"POST /v1/claims HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            Err(HttpError::Unsupported(_))
        ));
        assert!(matches!(
            parse(b"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert_eq!(
            parse(b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\n{}"),
            Err(HttpError::Closed)
        );
        assert!(matches!(
            parse(b"GET http://x/ HTTP/1.1\r\n\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert!(matches!(
            parse(b"GET / HTTP/2\r\n\r\n"),
            Err(HttpError::Unsupported(_))
        ));
        let mut huge = b"GET / HTTP/1.1\r\n".to_vec();
        huge.extend(std::iter::repeat_n(b'a', MAX_HEADER_BYTES + 10));
        assert_eq!(parse(&huge), Err(HttpError::HeadersTooLarge));
        let many: String = (0..=MAX_HEADERS)
            .map(|index| format!("X-{index}: 1\r\n"))
            .collect();
        assert_eq!(
            parse(format!("GET / HTTP/1.1\r\n{many}\r\n").as_bytes()),
            Err(HttpError::HeadersTooLarge)
        );
    }

    #[test]
    fn responses_carry_length_and_close() {
        let mut out = Vec::new();
        write_response(&mut out, &Response::new(201, serde_json::json!({"a": 1})))
            .unwrap_or_else(|_| unreachable!());
        let text = String::from_utf8(out).unwrap_or_else(|_| unreachable!());
        assert!(text.starts_with("HTTP/1.1 201 Created\r\n"));
        assert!(text.contains("Content-Length: 7\r\n"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(text.ends_with("{\"a\":1}"));
    }

    #[test]
    fn authorization_propagates_and_bearer_token_is_extracted() {
        let req = parse(
            b"GET /v1/health HTTP/1.1\r\nHost: a\r\nAuthorization:   bEaReR  secret-token-1 \r\n\r\n",
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(req.authorization.as_deref(), Some("bEaReR  secret-token-1"));
        assert_eq!(req.bearer_token(), Some("secret-token-1"));

        let missing = Request::new("GET".into(), "/v1/health".into(), None, Vec::new());
        assert_eq!(missing.bearer_token(), None);

        for raw in [
            "Basic dXNlcjpwYXNz",
            "Bearer ",
            "Bearer    ",
            "Bearertok",
            "Bearer",
        ] {
            let mut r = Request::new("GET".into(), "/".into(), None, Vec::new());
            r.authorization = Some(raw.to_owned());
            assert_eq!(r.bearer_token(), None, "unexpected token for {raw:?}");
        }
    }

    #[test]
    fn if_none_match_and_304_etag_roundtrip_cleanly() {
        let req =
            parse(b"GET /v1/snapshot HTTP/1.1\r\nHost: a\r\niF-nOnE-mAtCh:  \"rv-42\" \r\n\r\n")
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(req.if_none_match.as_deref(), Some("\"rv-42\""));
        assert!(req.matches_etag("\"rv-42\""));
        assert!(req.matches_etag("W/\"rv-42\""));
        assert!(!req.matches_etag("\"rv-43\""));

        let mut list_req = Request::new("GET".into(), "/v1/snapshot".into(), None, Vec::new());
        list_req.if_none_match = Some("\"rv-1\", W/\"rv-42\"".to_owned());
        assert!(list_req.matches_etag("\"rv-42\""));

        let mut out = Vec::new();
        write_response(&mut out, &Response::not_modified("\"rv-42\""))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let text = String::from_utf8(out).unwrap_or_else(|e| unreachable!("{e}"));
        assert!(text.starts_with("HTTP/1.1 304 Not Modified\r\n"), "{text}");
        assert!(text.contains("ETag: \"rv-42\"\r\n"), "{text}");
        assert!(
            text.ends_with("\r\n\r\n"),
            "304 must have empty body: {text}"
        );
    }
}
