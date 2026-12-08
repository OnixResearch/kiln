//! Bounded HTTP/1.1 request parsing and JSON/HTML/text/SSE responses,
//! backed by the shared [`kiln_http_shell`] protocol implementation.

use std::io::{Read, Write};

pub use kiln_http_shell::HttpError;

/// Largest accepted JSON body.
pub const MAX_BODY_BYTES: usize = kiln_http_shell::DEFAULT_MAX_BODY_BYTES;
/// Largest request line plus headers.
pub const MAX_HEADER_BYTES: usize = kiln_http_shell::DEFAULT_MAX_HEADER_BYTES;
pub const MAX_HEADERS: usize = kiln_http_shell::DEFAULT_MAX_HEADERS;

#[cfg(test)]
mod tests;

/// One parsed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The target path without any query.
    pub path: String,
    /// Optional raw query string (after `?`), when present.
    pub query: Option<String>,
    pub body: Vec<u8>,
    /// Bounded lowercased inbound header pairs `(name, trimmed_value)`.
    pub headers: Vec<(String, String)>,
    /// Trimmed `Authorization` header value, when present.
    pub authorization: Option<String>,
    /// Trimmed `If-None-Match` header value, when present.
    pub if_none_match: Option<String>,
}

impl Request {
    /// Construct a request without headers, `Authorization`, or `If-None-Match`.
    #[must_use]
    pub const fn new(method: String, path: String, query: Option<String>, body: Vec<u8>) -> Self {
        Self {
            method,
            path,
            query,
            body,
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        }
    }

    /// Return the first header value matching `name` (ASCII case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Iterate all header values matching `name` (ASCII case-insensitive).
    pub fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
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

impl From<kiln_http_shell::HttpRequest> for Request {
    fn from(req: kiln_http_shell::HttpRequest) -> Self {
        Self {
            method: req.method,
            path: req.path,
            query: req.query,
            body: req.body,
            headers: req.headers,
            authorization: req.authorization,
            if_none_match: req.if_none_match,
        }
    }
}

/// One response: a status and a JSON, HTML, plain text, or SSE body.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: serde_json::Value,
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
    pub const fn new(status: u16, body: serde_json::Value) -> Self {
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
            body: serde_json::Value::Null,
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
            body: serde_json::Value::Null,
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
            body: serde_json::Value::Null,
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
            body: serde_json::Value::Null,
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
            body: serde_json::Value::Null,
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
    pub(crate) fn to_shell(&self) -> kiln_http_shell::HttpResponse {
        kiln_http_shell::HttpResponse {
            status: self.status,
            body: self.body.clone(),
            raw_json: None,
            raw_body: None,
            html: self.html.clone(),
            text: self.text.clone(),
            sse: self.sse.clone(),
            location: self.location.clone(),
            etag: self.etag.clone(),
            extra_headers: (!self.extra_headers.is_empty())
                .then(|| Box::new(self.extra_headers.clone())),
        }
    }
}

/// Fleet HTTP limits matching the reviewed API contract.
#[must_use]
pub const fn fleet_limits() -> kiln_http_shell::HttpLimits {
    kiln_http_shell::HttpLimits {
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
