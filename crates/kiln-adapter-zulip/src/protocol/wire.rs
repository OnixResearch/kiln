//! Core Zulip wire types, redacted Basic authentication header, and error taxonomy.

use base64::Engine as _;
use zeroize::Zeroize as _;

/// Canonical Zulip REST API error code indicating an expired or garbage-collected event queue.
pub const ZULIP_CODE_BAD_EVENT_QUEUE_ID: &str = "BAD_EVENT_QUEUE_ID";
/// Canonical Zulip REST API error code indicating rate limiting.
pub const ZULIP_CODE_RATE_LIMIT_HIT: &str = "RATE_LIMIT_HIT";
/// Maximum emoji name length permitted for Zulip reactions.
pub const MAX_EMOJI_NAME_BYTES: usize = 64;
/// Maximum queue identifier length returned by Zulip `/api/v1/register`.
pub const MAX_QUEUE_ID_BYTES: usize = 256;

/// Redacted HTTP Basic Authorization header value (`Basic <base64>`).
#[derive(Clone, Eq, PartialEq)]
pub struct AuthHeader(zeroize::Zeroizing<String>);

impl AuthHeader {
    /// Encode HTTP Basic authentication for `bot_email:api_key`.
    #[must_use]
    pub fn from_basic(bot_email: &str, api_key: &crate::settings::ApiKey) -> Self {
        let mut raw = format!("{}:{}", bot_email.trim(), api_key.expose());
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
        raw.zeroize();
        Self(zeroize::Zeroizing::new(format!("Basic {encoded}")))
    }

    /// Expose the raw header string strictly for setting an outbound HTTP `Authorization` header.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for AuthHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthHeader(<redacted>)")
    }
}

impl std::fmt::Display for AuthHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// HTTP verb for an encoded Zulip REST request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpVerb {
    Get,
    Post,
    Patch,
    Delete,
}

impl HttpVerb {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// Pure, transport-agnostic representation of a single Zulip REST request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedZulipRequest {
    pub method: HttpVerb,
    /// Relative path (and optional query string for GET) starting with `/api/v1/`.
    pub path_and_query: String,
    /// Ordered `application/x-www-form-urlencoded` body parameters for non-GET calls.
    pub form_fields: Vec<(String, String)>,
}

impl EncodedZulipRequest {
    /// Encode `form_fields` as an `application/x-www-form-urlencoded` body.
    #[must_use]
    pub fn encoded_form_body(&self) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in &self.form_fields {
            serializer.append_pair(key, value);
        }
        serializer.finish()
    }
}

/// Narrow filter clause for Zulip message search or event queue registration.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NarrowTerm {
    pub operator: String,
    pub operand: String,
}

impl NarrowTerm {
    #[must_use]
    pub fn new(operator: impl Into<String>, operand: impl Into<String>) -> Self {
        Self {
            operator: operator.into(),
            operand: operand.into(),
        }
    }
}

/// Structured classification of Zulip API and transport errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ZulipError {
    AuthDenied {
        status: u16,
        detail: String,
    },
    RateLimited {
        retry_after_ms: u64,
        detail: String,
    },
    BadEventQueueId {
        queue_id: Option<String>,
        detail: String,
    },
    ClientRejected {
        status: u16,
        code: Option<String>,
        detail: String,
    },
    TransientServer {
        status: u16,
        detail: String,
    },
    Transport {
        detail: String,
    },
    MalformedResponse {
        detail: String,
    },
    PayloadTooLarge {
        field: &'static str,
        actual: usize,
        max: usize,
    },
    ResponseTooLarge {
        max: usize,
    },
    InvalidInput {
        field: &'static str,
        detail: String,
    },
    SecretLoad {
        detail: String,
    },
}

impl std::fmt::Display for ZulipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthDenied { status, detail } => {
                write!(f, "zulip auth denied (HTTP {status}): {detail}")
            }
            Self::RateLimited {
                retry_after_ms,
                detail,
            } => write!(
                f,
                "zulip rate limited (retry after {retry_after_ms}ms): {detail}"
            ),
            Self::BadEventQueueId { detail, .. } => {
                write!(
                    f,
                    "zulip event queue expired (BAD_EVENT_QUEUE_ID): {detail}"
                )
            }
            Self::ClientRejected {
                status,
                code,
                detail,
            } => match code {
                Some(code) => write!(
                    f,
                    "zulip rejected request (HTTP {status}, {code}): {detail}"
                ),
                None => write!(f, "zulip rejected request (HTTP {status}): {detail}"),
            },
            Self::TransientServer { status, detail } => {
                write!(f, "zulip transient server error (HTTP {status}): {detail}")
            }
            Self::Transport { detail } => write!(f, "zulip transport error: {detail}"),
            Self::MalformedResponse { detail } => {
                write!(f, "zulip malformed response: {detail}")
            }
            Self::PayloadTooLarge { field, actual, max } => {
                write!(f, "zulip {field} too large ({actual} bytes > max {max})")
            }
            Self::ResponseTooLarge { max } => {
                write!(f, "zulip response exceeded maximum bound of {max} bytes")
            }
            Self::InvalidInput { field, detail } => {
                write!(f, "invalid zulip {field}: {detail}")
            }
            Self::SecretLoad { detail } => write!(f, "secret load failed: {detail}"),
        }
    }
}

impl std::error::Error for ZulipError {}

/// Pure retry action computed from a [`ZulipError`], attempt index, and policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetryDecision {
    RetryAfter { delay_ms: u64 },
    ReregisterQueue,
    GiveUp,
}
