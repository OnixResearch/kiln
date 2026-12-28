//! Strict outbound HTTP policy and bounded HTTP/1.x response admission.
//!
//! Enforces explicit connect/request timeout budgets, request/response/header
//! byte bounds, authority validation (rejecting embedded userinfo, control
//! bytes, whitespace, and non-configured schemes), and no-redirect enforcement
//! by default before any caller deserializes response JSON.
// r[impl kiln.eco.infra.http]
// r[impl kiln.eco.infra.http.oversize]
// r[impl kiln.eco.infra.http.timeout]

use std::io::Read;
use std::net::IpAddr;

pub use bounded_http_core;
use bounded_http_core::{
    AddressClass, CanonicalUrl, DestinationProfile, HttpMethod, RedirectDecision, RedirectInput,
    RedirectProfile, UrlError, classify_address, plan_redirect,
};

/// Default connect timeout in milliseconds (`5s`).
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 5_000;
/// Default total request timeout in milliseconds (`30s`).
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// Default maximum outbound request body bytes (`1 MiB`).
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 1024 * 1024;
/// Default maximum outbound response body bytes (`1 MiB`).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default maximum outbound response header block bytes (`16 KiB`).
pub const DEFAULT_MAX_RESPONSE_HEADER_BYTES: usize = 16 * 1024;
/// Maximum allowed URL length in bytes (`2 KiB`).
pub const MAX_OUTBOUND_URL_BYTES: usize = 2_048;

const READ_CHUNK_BYTES: usize = 4_096;
const HEADER_END: &[u8] = b"\r\n\r\n";

/// Redirect handling policy for outbound HTTP requests.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RedirectPolicy {
    /// Fail closed on any 3xx redirect (`301`, `302`, `303`, `307`, `308`).
    #[default]
    None,
    /// Permit up to `max_hops` redirects only when the caller explicitly opts in.
    Limited { max_hops: u8 },
}

/// Allowed URL scheme class for outbound HTTP requests.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AllowedSchemes {
    /// Only `https://` endpoints are admitted.
    #[default]
    HttpsOnly,
    /// Admit `https://` and `http://` (e.g. loopback control-plane calls).
    HttpAndHttps,
}

/// Dimensioned millisecond duration newtype for HTTP timeout budgets.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct HttpTimeoutMs(u64);

impl HttpTimeoutMs {
    /// Construct a new millisecond timeout duration.
    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self(ms)
    }

    /// Return the underlying millisecond count.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Explicit bounds governing outbound HTTP admission and response decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutboundHttpPolicy {
    pub connect_timeout: HttpTimeoutMs,
    pub request_timeout: HttpTimeoutMs,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_header_bytes: usize,
    pub allowed_schemes: AllowedSchemes,
    pub redirect_policy: RedirectPolicy,
}

impl Default for OutboundHttpPolicy {
    fn default() -> Self {
        Self {
            connect_timeout: HttpTimeoutMs::new(DEFAULT_CONNECT_TIMEOUT_MS),
            request_timeout: HttpTimeoutMs::new(DEFAULT_REQUEST_TIMEOUT_MS),
            max_request_bytes: DEFAULT_MAX_REQUEST_BYTES,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_header_bytes: DEFAULT_MAX_RESPONSE_HEADER_BYTES,
            allowed_schemes: AllowedSchemes::HttpsOnly,
            redirect_policy: RedirectPolicy::None,
        }
    }
}

impl OutboundHttpPolicy {
    /// Validate that all configured timeout and byte bounds are non-zero and coherent.
    ///
    /// # Errors
    /// Returns [`OutboundHttpError::InvalidPolicy`] when any bound is zero or
    /// `connect_timeout > request_timeout`.
    pub const fn validate(&self) -> Result<(), OutboundHttpError> {
        if self.connect_timeout.as_u64() == 0
            || self.request_timeout.as_u64() == 0
            || self.connect_timeout.as_u64() > self.request_timeout.as_u64()
            || self.max_request_bytes == 0
            || self.max_response_bytes == 0
            || self.max_header_bytes == 0
        {
            return Err(OutboundHttpError::InvalidPolicy);
        }
        Ok(())
    }
}

/// Timeout phase reported when an outbound deadline expires.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeoutPhase {
    Connect,
    Request,
}

/// Typed fail-closed errors from outbound HTTP admission and response reading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OutboundHttpError {
    InvalidPolicy,
    InvalidScheme,
    EmbeddedUserinfo,
    InvalidAuthority,
    UrlTooLong,
    RequestTooLarge {
        bytes: usize,
        limit: usize,
    },
    HeadersTooLarge {
        limit: usize,
    },
    ResponseTooLarge {
        limit: usize,
    },
    RedirectRefused {
        status: u16,
        location: Option<String>,
    },
    TimedOut {
        phase: TimeoutPhase,
        elapsed_ms: u64,
        limit_ms: u64,
    },
    MalformedResponse(&'static str),
    TransportClosed,
}

impl OutboundHttpError {
    /// Stable diagnostic code aligned with Kiln's infrastructure failure contract.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidPolicy => "http_invalid_policy",
            Self::InvalidScheme => "http_invalid_scheme",
            Self::EmbeddedUserinfo => "http_embedded_userinfo",
            Self::InvalidAuthority => "http_invalid_authority",
            Self::UrlTooLong => "http_url_too_long",
            Self::RequestTooLarge { .. } => "http_request_too_large",
            Self::HeadersTooLarge { .. } => "http_response_headers_too_large",
            Self::ResponseTooLarge { .. } => "http_response_too_large",
            Self::RedirectRefused { .. } => "http_redirect_refused",
            Self::TimedOut { .. } => "http_request_timed_out",
            Self::MalformedResponse(_) => "http_malformed_response",
            Self::TransportClosed => "http_transport_closed",
        }
    }
}

/// Validated outbound URL components.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedOutboundTarget<'a> {
    pub scheme: &'a str,
    pub authority: &'a str,
    pub path_and_query: &'a str,
}

/// One admitted, bounded HTTP/1.x response payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundedOutboundResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Admit an outbound URL against `policy` before opening any network socket.
///
/// Rejects embedded userinfo (`user@host`), control characters, whitespace,
/// oversized URLs, and schemes disallowed by `policy.allowed_schemes`.
///
/// # Errors
/// Returns [`OutboundHttpError`] when policy or URL validation fails.
// r[impl kiln.eco.infra.http]
pub fn admit_outbound_url<'a>(
    url: &'a str,
    policy: &OutboundHttpPolicy,
) -> Result<AdmittedOutboundTarget<'a>, OutboundHttpError> {
    policy.validate()?;
    if url.len() > MAX_OUTBOUND_URL_BYTES {
        return Err(OutboundHttpError::UrlTooLong);
    }
    if url
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace() || !byte.is_ascii())
    {
        return Err(OutboundHttpError::InvalidAuthority);
    }
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        // Delegate canonical HTTPS authority/userinfo/host/port/target checks to `bounded-http-core`.
        CanonicalUrl::parse_https(url).map_err(|err| match err {
            UrlError::UnsupportedScheme => OutboundHttpError::InvalidScheme,
            UrlError::UserInformation => OutboundHttpError::EmbeddedUserinfo,
            UrlError::InvalidAuthority
            | UrlError::InvalidHost
            | UrlError::InvalidPort
            | UrlError::InvalidTarget
            | UrlError::Fragment => OutboundHttpError::InvalidAuthority,
        })?;
        ("https", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        match policy.allowed_schemes {
            AllowedSchemes::HttpsOnly => return Err(OutboundHttpError::InvalidScheme),
            AllowedSchemes::HttpAndHttps => ("http", rest),
        }
    } else {
        return Err(OutboundHttpError::InvalidScheme);
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => {
            let auth = rest.get(..idx).ok_or(OutboundHttpError::InvalidAuthority)?;
            let path = rest.get(idx..).ok_or(OutboundHttpError::InvalidAuthority)?;
            (auth, path)
        }
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.starts_with(':') {
        return Err(OutboundHttpError::InvalidAuthority);
    }
    if authority.contains('@') {
        return Err(OutboundHttpError::EmbeddedUserinfo);
    }
    if authority.contains('?') || authority.contains('#') {
        return Err(OutboundHttpError::InvalidAuthority);
    }
    if let Some((host, port)) = split_host_port(authority)? {
        if host.is_empty() {
            return Err(OutboundHttpError::InvalidAuthority);
        }
        if let Some(port_str) = port
            && (port_str.is_empty() || port_str.parse::<u16>().ok().filter(|&p| p > 0).is_none())
        {
            return Err(OutboundHttpError::InvalidAuthority);
        }
    }
    Ok(AdmittedOutboundTarget {
        scheme,
        authority,
        path_and_query,
    })
}

fn split_host_port(authority: &str) -> Result<Option<(&str, Option<&str>)>, OutboundHttpError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(OutboundHttpError::InvalidAuthority);
        };
        let host = after_open
            .get(..close)
            .ok_or(OutboundHttpError::InvalidAuthority)?;
        let tail = after_open
            .get(close.saturating_add(1)..)
            .ok_or(OutboundHttpError::InvalidAuthority)?;
        if tail.is_empty() {
            return Ok(Some((host, None)));
        }
        let Some(port) = tail.strip_prefix(':') else {
            return Err(OutboundHttpError::InvalidAuthority);
        };
        return Ok(Some((host, Some(port))));
    }
    if authority.contains(']') {
        return Err(OutboundHttpError::InvalidAuthority);
    }
    if let Some((host, port)) = authority.split_once(':') {
        if port.contains(':') {
            return Err(OutboundHttpError::InvalidAuthority);
        }
        Ok(Some((host, Some(port))))
    } else {
        Ok(Some((authority, None)))
    }
}

/// Validate an outbound request URL, body length, and connect timeout budget.
///
/// # Errors
/// Returns [`OutboundHttpError`] when URL, request body bound, or connect deadline fails.
// r[impl kiln.eco.infra.http]
// r[impl kiln.eco.infra.http.timeout]
pub fn admit_outbound_request<'a>(
    url: &'a str,
    body: &[u8],
    connect_elapsed_ms: u64,
    policy: &OutboundHttpPolicy,
) -> Result<AdmittedOutboundTarget<'a>, OutboundHttpError> {
    let target = admit_outbound_url(url, policy)?;
    if body.len() > policy.max_request_bytes {
        return Err(OutboundHttpError::RequestTooLarge {
            bytes: body.len(),
            limit: policy.max_request_bytes,
        });
    }
    if connect_elapsed_ms > policy.connect_timeout.as_u64() {
        return Err(OutboundHttpError::TimedOut {
            phase: TimeoutPhase::Connect,
            elapsed_ms: connect_elapsed_ms,
            limit_ms: policy.connect_timeout.as_u64(),
        });
    }
    Ok(target)
}

/// Read one bounded HTTP/1.x response from `reader`, enforcing `policy.max_header_bytes`,
/// `policy.max_response_bytes`, `policy.redirect_policy`, and `policy.request_timeout_ms`.
///
/// Streaming reads stop immediately if headers or body exceed their configured caps,
/// before any caller parses JSON or follows redirects.
///
/// # Errors
/// Returns [`OutboundHttpError`] on timeout, redirect refusal, bound overflow, or framing error.
// r[impl kiln.eco.infra.http.oversize]
// r[impl kiln.eco.infra.http.timeout]
pub fn read_bounded_http_response(
    reader: &mut impl Read,
    policy: &OutboundHttpPolicy,
    mut elapsed_ms: impl FnMut() -> u64,
) -> Result<BoundedOutboundResponse, OutboundHttpError> {
    policy.validate()?;
    check_request_deadline(elapsed_ms(), policy)?;

    let mut buffer = Vec::new();
    let header_end = loop {
        if let Some(pos) = find_bytes(&buffer, HEADER_END) {
            break pos;
        }
        if buffer.len() > policy.max_header_bytes {
            return Err(OutboundHttpError::HeadersTooLarge {
                limit: policy.max_header_bytes,
            });
        }
        check_request_deadline(elapsed_ms(), policy)?;
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let read = reader
            .read(&mut chunk)
            .map_err(|err| map_io_error(&err, elapsed_ms(), policy))?;
        if read == 0 {
            return Err(OutboundHttpError::TransportClosed);
        }
        let slice = chunk
            .get(..read)
            .ok_or(OutboundHttpError::TransportClosed)?;
        buffer.extend_from_slice(slice);
    };

    if header_end > policy.max_header_bytes {
        return Err(OutboundHttpError::HeadersTooLarge {
            limit: policy.max_header_bytes,
        });
    }

    let head = std::str::from_utf8(
        buffer
            .get(..header_end)
            .ok_or(OutboundHttpError::TransportClosed)?,
    )
    .map_err(|_| OutboundHttpError::MalformedResponse("response head is not UTF-8"))?;

    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or(OutboundHttpError::MalformedResponse("missing status line"))?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts
        .next()
        .ok_or(OutboundHttpError::MalformedResponse("missing HTTP version"))?;
    let status_raw = parts
        .next()
        .ok_or(OutboundHttpError::MalformedResponse("missing status code"))?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(OutboundHttpError::MalformedResponse(
            "unsupported HTTP response version",
        ));
    }
    let status = status_raw
        .parse::<u16>()
        .map_err(|_| OutboundHttpError::MalformedResponse("invalid HTTP status code"))?;
    if !(100..=599).contains(&status) {
        return Err(OutboundHttpError::MalformedResponse(
            "out-of-range HTTP status code",
        ));
    }

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut location: Option<String> = None;
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or(OutboundHttpError::MalformedResponse("malformed header"))?;
        if name.is_empty() || name.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err(OutboundHttpError::MalformedResponse(
                "malformed header name",
            ));
        }
        let trimmed = value.trim();
        if trimmed.chars().any(char::is_control) {
            return Err(OutboundHttpError::MalformedResponse(
                "malformed header value",
            ));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = trimmed
                .parse::<usize>()
                .map_err(|_| OutboundHttpError::MalformedResponse("invalid Content-Length"))?;
            if content_length.is_some_and(|prev| prev != parsed) {
                return Err(OutboundHttpError::MalformedResponse(
                    "conflicting Content-Length headers",
                ));
            }
            content_length = Some(parsed);
        }
        if name.eq_ignore_ascii_case("location") {
            location = Some(trimmed.to_owned());
        }
        headers.push((name.to_ascii_lowercase(), trimmed.to_owned()));
    }

    if is_redirect_status(status) && matches!(policy.redirect_policy, RedirectPolicy::None) {
        return Err(OutboundHttpError::RedirectRefused { status, location });
    }

    if let Some(len) = content_length
        && len > policy.max_response_bytes
    {
        return Err(OutboundHttpError::ResponseTooLarge {
            limit: policy.max_response_bytes,
        });
    }

    let body_start = header_end.saturating_add(HEADER_END.len());
    let mut body = buffer.split_off(body_start);
    if body.len() > policy.max_response_bytes {
        return Err(OutboundHttpError::ResponseTooLarge {
            limit: policy.max_response_bytes,
        });
    }

    match content_length {
        Some(expected_len) => {
            while body.len() < expected_len {
                check_request_deadline(elapsed_ms(), policy)?;
                let remaining = expected_len.saturating_sub(body.len());
                let to_read = remaining.min(READ_CHUNK_BYTES);
                let mut chunk = [0_u8; READ_CHUNK_BYTES];
                let slice = chunk
                    .get_mut(..to_read)
                    .ok_or(OutboundHttpError::TransportClosed)?;
                let read = reader
                    .read(slice)
                    .map_err(|err| map_io_error(&err, elapsed_ms(), policy))?;
                if read == 0 {
                    return Err(OutboundHttpError::TransportClosed);
                }
                body.extend_from_slice(
                    slice
                        .get(..read)
                        .ok_or(OutboundHttpError::TransportClosed)?,
                );
            }
            body.truncate(expected_len);
        }
        None => loop {
            check_request_deadline(elapsed_ms(), policy)?;
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            let read = reader
                .read(&mut chunk)
                .map_err(|err| map_io_error(&err, elapsed_ms(), policy))?;
            if read == 0 {
                break;
            }
            let next_len = body.len().saturating_add(read);
            if next_len > policy.max_response_bytes {
                return Err(OutboundHttpError::ResponseTooLarge {
                    limit: policy.max_response_bytes,
                });
            }
            body.extend_from_slice(
                chunk
                    .get(..read)
                    .ok_or(OutboundHttpError::TransportClosed)?,
            );
        },
    }

    Ok(BoundedOutboundResponse {
        status,
        headers,
        body,
    })
}

const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

const fn check_request_deadline(
    elapsed_ms: u64,
    policy: &OutboundHttpPolicy,
) -> Result<(), OutboundHttpError> {
    if elapsed_ms > policy.request_timeout.as_u64() {
        return Err(OutboundHttpError::TimedOut {
            phase: TimeoutPhase::Request,
            elapsed_ms,
            limit_ms: policy.request_timeout.as_u64(),
        });
    }
    Ok(())
}

fn map_io_error(
    error: &std::io::Error,
    elapsed_ms: u64,
    policy: &OutboundHttpPolicy,
) -> OutboundHttpError {
    if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        OutboundHttpError::TimedOut {
            phase: TimeoutPhase::Request,
            elapsed_ms,
            limit_ms: policy.request_timeout.as_u64(),
        }
    } else {
        OutboundHttpError::TransportClosed
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Classify an IP address via `bounded-http-core` for SSRF/network-policy checks.
#[must_use]
pub fn classify_outbound_address(ip: IpAddr) -> AddressClass {
    classify_address(ip)
}

/// Evaluate a candidate HTTPS redirect hop through `bounded-http-core::plan_redirect`.
///
/// Enforces no-redirect-by-default (`RedirectPolicy::None` => `max_hops = 0`),
/// cross-authority refusal, and destination allowlisting without performing I/O.
#[must_use]
// r[impl kiln.eco.infra.http]
pub fn plan_outbound_redirect(
    current_url: &CanonicalUrl,
    next_url: &CanonicalUrl,
    method: HttpMethod,
    status: u16,
    followed_hops: u32,
    policy: &OutboundHttpPolicy,
    destination: &DestinationProfile,
) -> RedirectDecision {
    let max_hops = match policy.redirect_policy {
        RedirectPolicy::None => 0,
        RedirectPolicy::Limited { max_hops } => u32::from(max_hops),
    };
    let redirect = RedirectProfile {
        max_hops,
        allow_cross_authority: false,
        forward_credentials_same_authority: false,
    };
    plan_redirect(RedirectInput {
        current_url,
        next_url,
        method,
        status,
        followed_hops,
        redirect,
        destination,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor};

    use super::*;

    struct SlowOrTimingOutReader {
        chunks: Vec<io::Result<Vec<u8>>>,
        idx: usize,
    }

    impl Read for SlowOrTimingOutReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(next) = self.chunks.get(self.idx) else {
                return Ok(0);
            };
            self.idx = self.idx.saturating_add(1);
            match next {
                Ok(bytes) => {
                    let count = bytes.len().min(buf.len());
                    if let (Some(dst), Some(src)) = (buf.get_mut(..count), bytes.get(..count)) {
                        dst.copy_from_slice(src);
                    }
                    Ok(count)
                }
                Err(err) => Err(io::Error::new(err.kind(), "simulated timeout")),
            }
        }
    }

    // r[verify kiln.eco.infra.http]
    #[test]
    fn outbound_url_admission_rejects_userinfo_controls_and_disallowed_schemes() {
        let https_policy = OutboundHttpPolicy::default();
        let ok = admit_outbound_url(
            "https://api.github.com/repos/OnixResearch/kiln",
            &https_policy,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(ok.scheme, "https");
        assert_eq!(ok.authority, "api.github.com");
        assert_eq!(ok.path_and_query, "/repos/OnixResearch/kiln");

        assert_eq!(
            admit_outbound_url("http://api.github.com/repos", &https_policy),
            Err(OutboundHttpError::InvalidScheme)
        );
        assert_eq!(
            admit_outbound_url("https://user:pass@api.github.com/repos", &https_policy),
            Err(OutboundHttpError::EmbeddedUserinfo)
        );
        assert_eq!(
            admit_outbound_url("https://api.github.com/bad\r\nHeader: x", &https_policy),
            Err(OutboundHttpError::InvalidAuthority)
        );
        assert_eq!(
            admit_outbound_url("https://api.github.com/bad path", &https_policy),
            Err(OutboundHttpError::InvalidAuthority)
        );
        assert_eq!(
            admit_outbound_url("https://:443/path", &https_policy),
            Err(OutboundHttpError::InvalidAuthority)
        );

        let local_policy = OutboundHttpPolicy {
            allowed_schemes: AllowedSchemes::HttpAndHttps,
            ..OutboundHttpPolicy::default()
        };
        let local = admit_outbound_url("http://[::1]:8080/v1/claims", &local_policy)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(local.authority, "[::1]:8080");
    }

    // r[verify kiln.eco.infra.http.oversize]
    #[test]
    fn outbound_response_enforces_oversize_headers_and_body_bounds() {
        let policy = OutboundHttpPolicy {
            max_response_bytes: 16,
            max_header_bytes: 64,
            ..OutboundHttpPolicy::default()
        };

        let declared_oversize =
            b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\n0123456789abcdef0123456789abcdef";
        assert_eq!(
            read_bounded_http_response(
                &mut Cursor::new(declared_oversize.as_slice()),
                &policy,
                || 10
            ),
            Err(OutboundHttpError::ResponseTooLarge { limit: 16 })
        );

        let streamed_oversize = b"HTTP/1.1 200 OK\r\n\r\n0123456789abcdef-extra";
        assert_eq!(
            read_bounded_http_response(
                &mut Cursor::new(streamed_oversize.as_slice()),
                &policy,
                || 10
            ),
            Err(OutboundHttpError::ResponseTooLarge { limit: 16 })
        );

        let oversize_headers = format!("HTTP/1.1 200 OK\r\nX-Pad: {}\r\n\r\nok", "a".repeat(128));
        assert_eq!(
            read_bounded_http_response(
                &mut Cursor::new(oversize_headers.as_bytes()),
                &policy,
                || 10
            ),
            Err(OutboundHttpError::HeadersTooLarge { limit: 64 })
        );

        let exact_fit = b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n0123456789abcdef";
        let ok = read_bounded_http_response(&mut Cursor::new(exact_fit.as_slice()), &policy, || 10)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(ok.status, 200);
        assert_eq!(ok.body, b"0123456789abcdef");
    }

    // r[verify kiln.eco.infra.http]
    #[test]
    fn outbound_response_refuses_redirects_by_default() {
        let policy = OutboundHttpPolicy::default();
        for status in [301_u16, 302, 303, 307, 308] {
            let wire = format!(
                "HTTP/1.1 {status} Redirect\r\nLocation: https://evil.example/steal\r\nContent-Length: 0\r\n\r\n"
            );
            let err = read_bounded_http_response(&mut Cursor::new(wire.as_bytes()), &policy, || 5)
                .err()
                .unwrap_or_else(|| unreachable!("redirect {status} must fail closed"));
            assert_eq!(
                err,
                OutboundHttpError::RedirectRefused {
                    status,
                    location: Some("https://evil.example/steal".to_owned()),
                }
            );
            assert_eq!(err.code(), "http_redirect_refused");
        }
    }

    // r[verify kiln.eco.infra.http.timeout]
    #[test]
    fn outbound_request_and_response_enforce_connect_and_request_timeouts() {
        let policy = OutboundHttpPolicy {
            connect_timeout: HttpTimeoutMs::new(500),
            request_timeout: HttpTimeoutMs::new(2_000),
            max_request_bytes: 32,
            ..OutboundHttpPolicy::default()
        };

        assert_eq!(
            admit_outbound_request("https://forge.example/api", b"{}", 501, &policy),
            Err(OutboundHttpError::TimedOut {
                phase: TimeoutPhase::Connect,
                elapsed_ms: 501,
                limit_ms: 500,
            })
        );
        assert_eq!(
            admit_outbound_request("https://forge.example/api", &[b'x'; 33], 100, &policy),
            Err(OutboundHttpError::RequestTooLarge {
                bytes: 33,
                limit: 32,
            })
        );

        let mut reader = SlowOrTimingOutReader {
            chunks: vec![
                Ok(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n1234".to_vec()),
                Err(io::Error::new(io::ErrorKind::TimedOut, "socket timed out")),
            ],
            idx: 0,
        };
        let err = read_bounded_http_response(&mut reader, &policy, || 2_500)
            .err()
            .unwrap_or_else(|| unreachable!("deadline expiry must fail closed"));
        assert_eq!(
            err,
            OutboundHttpError::TimedOut {
                phase: TimeoutPhase::Request,
                elapsed_ms: 2_500,
                limit_ms: 2_000,
            }
        );
        assert_eq!(err.code(), "http_request_timed_out");
    }

    // r[verify kiln.eco.infra.http]
    #[test]
    fn bounded_http_core_redirect_and_address_classification_fail_closed() {
        use bounded_http_core::{AddressPolicy, HostPattern, RedirectError};
        use std::net::{Ipv4Addr, Ipv6Addr};

        assert_eq!(
            classify_outbound_address(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            AddressClass::Loopback
        );
        assert_eq!(
            classify_outbound_address(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))),
            AddressClass::Private
        );
        assert_eq!(
            classify_outbound_address(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            AddressClass::Loopback
        );

        let Ok(current) = CanonicalUrl::parse_https("https://api.github.com/repos/a/b") else {
            unreachable!("valid https url");
        };
        let Ok(next_same) = CanonicalUrl::parse_https("https://api.github.com/repos/a/c") else {
            unreachable!("valid https url");
        };
        let Ok(next_cross) = CanonicalUrl::parse_https("https://evil.example/steal") else {
            unreachable!("valid https url");
        };
        let Ok(host_pattern) = HostPattern::exact("api.github.com") else {
            unreachable!("valid host pattern");
        };
        let Ok(dest) = DestinationProfile::new(
            "kiln-github",
            vec![host_pattern],
            vec![443],
            AddressPolicy::public_only(),
        ) else {
            unreachable!("valid destination profile");
        };

        // Default RedirectPolicy::None refuses even same-origin redirects.
        let denied = plan_outbound_redirect(
            &current,
            &next_same,
            HttpMethod::Get,
            302,
            0,
            &OutboundHttpPolicy::default(),
            &dest,
        );
        assert_eq!(denied, RedirectDecision::Stop(RedirectError::Disabled));

        // Explicit Limited policy still refuses cross-authority redirects.
        let limited = OutboundHttpPolicy {
            redirect_policy: RedirectPolicy::Limited { max_hops: 2 },
            ..OutboundHttpPolicy::default()
        };
        let cross_denied = plan_outbound_redirect(
            &current,
            &next_cross,
            HttpMethod::Get,
            302,
            0,
            &limited,
            &dest,
        );
        assert_eq!(
            cross_denied,
            RedirectDecision::Stop(RedirectError::CrossAuthority)
        );
    }
}
