//! Pure Zulip REST API v1 and Event-Queue wire protocol encoders, decoders,
//! error classification, retry backoff decisions, and idempotent cursor state.
//!
//! Performs zero network or filesystem I/O.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use kiln_provider_api::messaging::{ChannelRef, InboundMessage, ThreadKey};
use kiln_provider_api::{InfrastructureFailure, PortFailure};
use kiln_types::{BoundedText, Diagnostic, ExternalRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::form_urlencoded;
use zeroize::{Zeroize, Zeroizing};

use crate::config::{ApiKey, LimitsConfig, RetryPolicyConfig, TopicFormattingConfig};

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
pub struct AuthHeader(Zeroizing<String>);

impl AuthHeader {
    /// Encode HTTP Basic authentication for `bot_email:api_key`.
    #[must_use]
    pub fn from_basic(bot_email: &str, api_key: &ApiKey) -> Self {
        let mut raw = format!("{}:{}", bot_email.trim(), api_key.expose());
        let encoded = STANDARD.encode(raw.as_bytes());
        raw.zeroize();
        Self(Zeroizing::new(format!("Basic {encoded}")))
    }

    /// Expose the raw header string strictly for setting an outbound HTTP `Authorization` header.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for AuthHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthHeader(<redacted>)")
    }
}

impl fmt::Display for AuthHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (key, value) in &self.form_fields {
            serializer.append_pair(key, value);
        }
        serializer.finish()
    }
}

/// Narrow filter clause for Zulip message search or event queue registration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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

impl fmt::Display for ZulipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

/// Compute the pure retry decision for `error` on zero-based `attempt`.
#[must_use]
pub fn classify_retry(
    error: &ZulipError,
    attempt: u32,
    policy: &RetryPolicyConfig,
) -> RetryDecision {
    match error {
        ZulipError::BadEventQueueId { .. } => RetryDecision::ReregisterQueue,
        ZulipError::RateLimited { retry_after_ms, .. } => {
            if attempt >= policy.max_retries {
                return RetryDecision::GiveUp;
            }
            let delay_ms = if policy.respect_retry_after && *retry_after_ms > 0 {
                (*retry_after_ms).min(policy.max_backoff_ms)
            } else {
                exponential_backoff_ms(attempt, policy)
            };
            RetryDecision::RetryAfter { delay_ms }
        }
        ZulipError::TransientServer { .. } | ZulipError::Transport { .. } => {
            if attempt >= policy.max_retries {
                return RetryDecision::GiveUp;
            }
            RetryDecision::RetryAfter {
                delay_ms: exponential_backoff_ms(attempt, policy),
            }
        }
        ZulipError::AuthDenied { .. }
        | ZulipError::ClientRejected { .. }
        | ZulipError::MalformedResponse { .. }
        | ZulipError::PayloadTooLarge { .. }
        | ZulipError::ResponseTooLarge { .. }
        | ZulipError::InvalidInput { .. }
        | ZulipError::SecretLoad { .. } => RetryDecision::GiveUp,
    }
}

fn exponential_backoff_ms(attempt: u32, policy: &RetryPolicyConfig) -> u64 {
    let shift = attempt.min(16);
    let multiplier = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    policy
        .base_backoff_ms
        .saturating_mul(multiplier)
        .min(policy.max_backoff_ms)
}

/// Classify a raw Zulip HTTP status, optional `Retry-After` header, and body bytes.
///
/// On success, returns the decoded JSON [`Value`] after verifying Zulip's
/// `"result": "success"` envelope.
///
/// # Errors
/// Returns a structured [`ZulipError`] for auth failures, rate limits,
/// `BAD_EVENT_QUEUE_ID`, 4xx rejections, 5xx errors, or malformed JSON.
pub fn classify_http_response(
    status: u16,
    retry_after_header: Option<&str>,
    body: &[u8],
) -> Result<Value, ZulipError> {
    let parsed_json: Option<Value> = serde_json::from_slice(body).ok();
    let zulip_code = parsed_json
        .as_ref()
        .and_then(|v| v.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let zulip_msg = parsed_json
        .as_ref()
        .and_then(|v| v.get("msg"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());

    if status == 401 || status == 403 {
        return Err(ZulipError::AuthDenied {
            status,
            detail: zulip_msg,
        });
    }
    if status == 429 || zulip_code.as_deref() == Some(ZULIP_CODE_RATE_LIMIT_HIT) {
        let retry_after_ms = extract_retry_after_ms(retry_after_header, parsed_json.as_ref());
        return Err(ZulipError::RateLimited {
            retry_after_ms,
            detail: zulip_msg,
        });
    }
    if zulip_code.as_deref() == Some(ZULIP_CODE_BAD_EVENT_QUEUE_ID) {
        let queue_id = parsed_json
            .as_ref()
            .and_then(|v| v.get("queue_id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Err(ZulipError::BadEventQueueId {
            queue_id,
            detail: zulip_msg,
        });
    }
    if (500..=599).contains(&status) {
        return Err(ZulipError::TransientServer {
            status,
            detail: zulip_msg,
        });
    }
    if !(200..=299).contains(&status) {
        return Err(ZulipError::ClientRejected {
            status,
            code: zulip_code,
            detail: zulip_msg,
        });
    }

    let value = parsed_json.ok_or_else(|| ZulipError::MalformedResponse {
        detail: "response body is not valid JSON".to_owned(),
    })?;
    match value.get("result").and_then(Value::as_str) {
        Some("success") => Ok(value),
        Some("error") => Err(ZulipError::ClientRejected {
            status,
            code: zulip_code,
            detail: zulip_msg,
        }),
        _ => Err(ZulipError::MalformedResponse {
            detail: "missing or unexpected `result` field in Zulip envelope".to_owned(),
        }),
    }
}

fn extract_retry_after_ms(header: Option<&str>, json_body: Option<&Value>) -> u64 {
    if let Some(body) = json_body
        && let Some(raw) = body.get("retry-after")
    {
        if let Some(secs) = raw.as_f64()
            && secs.is_finite()
            && secs >= 0.0
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ms = (secs * 1_000.0).ceil() as u64;
            return ms.max(1);
        }
        if let Some(secs) = raw.as_u64() {
            return secs.saturating_mul(1_000).max(1);
        }
    }
    if let Some(header_val) = header
        && let Ok(secs) = header_val.trim().parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = (secs * 1_000.0).ceil() as u64;
        return ms.max(1);
    }
    1_000
}

// ---------------------------------------------------------------------------
// Pure REST Request Encoders
// ---------------------------------------------------------------------------

/// Encode `POST /api/v1/messages` for a stream/channel message.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] or [`ZulipError::PayloadTooLarge`] on bound violations.
pub fn encode_send_stream_message(
    stream: &str,
    topic: &str,
    content: &str,
    limits: &LimitsConfig,
    topics: &TopicFormattingConfig,
) -> Result<EncodedZulipRequest, ZulipError> {
    let stream_trimmed = stream.trim();
    if stream_trimmed.is_empty() || stream_trimmed.chars().any(char::is_control) {
        return Err(ZulipError::InvalidInput {
            field: "stream",
            detail: "stream must be non-empty single-line text".to_owned(),
        });
    }
    let topic_trimmed = topic.trim();
    if topic_trimmed.is_empty() || topic_trimmed.chars().any(char::is_control) {
        return Err(ZulipError::InvalidInput {
            field: "topic",
            detail: "topic must be non-empty single-line text".to_owned(),
        });
    }
    if topic_trimmed.len() > topics.max_topic_bytes {
        return Err(ZulipError::PayloadTooLarge {
            field: "topic",
            actual: topic_trimmed.len(),
            max: topics.max_topic_bytes,
        });
    }
    validate_content(content, limits)?;
    Ok(EncodedZulipRequest {
        method: HttpVerb::Post,
        path_and_query: "/api/v1/messages".to_owned(),
        form_fields: vec![
            ("type".to_owned(), "stream".to_owned()),
            ("to".to_owned(), stream_trimmed.to_owned()),
            ("topic".to_owned(), topic_trimmed.to_owned()),
            ("content".to_owned(), content.to_owned()),
        ],
    })
}

/// Encode `POST /api/v1/messages` for a direct (private) message.
///
/// # Errors
/// Returns [`ZulipError`] when recipients are empty or content exceeds bounds.
pub fn encode_send_direct_message(
    to_emails: &[String],
    content: &str,
    limits: &LimitsConfig,
) -> Result<EncodedZulipRequest, ZulipError> {
    if to_emails.is_empty() {
        return Err(ZulipError::InvalidInput {
            field: "to",
            detail: "direct message requires at least one recipient".to_owned(),
        });
    }
    for email in to_emails {
        if email.trim().is_empty() || !email.contains('@') {
            return Err(ZulipError::InvalidInput {
                field: "to",
                detail: "recipient must be a valid email address".to_owned(),
            });
        }
    }
    validate_content(content, limits)?;
    let to_json = serde_json::to_string(to_emails).map_err(|err| ZulipError::InvalidInput {
        field: "to",
        detail: err.to_string(),
    })?;
    Ok(EncodedZulipRequest {
        method: HttpVerb::Post,
        path_and_query: "/api/v1/messages".to_owned(),
        form_fields: vec![
            ("type".to_owned(), "direct".to_owned()),
            ("to".to_owned(), to_json),
            ("content".to_owned(), content.to_owned()),
        ],
    })
}

/// Encode `PATCH /api/v1/messages/{id}` to edit message content and/or topic.
///
/// # Errors
/// Returns [`ZulipError`] when neither content nor topic is supplied or bounds fail.
pub fn encode_edit_message(
    message_id: u64,
    new_content: Option<&str>,
    new_topic: Option<&str>,
    limits: &LimitsConfig,
    topics: &TopicFormattingConfig,
) -> Result<EncodedZulipRequest, ZulipError> {
    if message_id == 0 {
        return Err(ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    if new_content.is_none() && new_topic.is_none() {
        return Err(ZulipError::InvalidInput {
            field: "edit",
            detail: "at least one of content or topic must be provided".to_owned(),
        });
    }
    let mut fields = Vec::new();
    if let Some(topic) = new_topic {
        let trimmed = topic.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(ZulipError::InvalidInput {
                field: "topic",
                detail: "topic must be non-empty single-line text".to_owned(),
            });
        }
        if trimmed.len() > topics.max_topic_bytes {
            return Err(ZulipError::PayloadTooLarge {
                field: "topic",
                actual: trimmed.len(),
                max: topics.max_topic_bytes,
            });
        }
        fields.push(("topic".to_owned(), trimmed.to_owned()));
    }
    if let Some(content) = new_content {
        validate_content(content, limits)?;
        fields.push(("content".to_owned(), content.to_owned()));
    }
    Ok(EncodedZulipRequest {
        method: HttpVerb::Patch,
        path_and_query: format!("/api/v1/messages/{message_id}"),
        form_fields: fields,
    })
}

/// Encode `GET /api/v1/messages` to fetch message history around an anchor with optional narrow.
///
/// # Errors
/// Returns [`ZulipError`] when anchor is empty or counts exceed `limits.max_event_batch`.
pub fn encode_fetch_messages(
    anchor: &str,
    num_before: usize,
    num_after: usize,
    narrow: &[NarrowTerm],
    limits: &LimitsConfig,
) -> Result<EncodedZulipRequest, ZulipError> {
    let anchor_trimmed = anchor.trim();
    if anchor_trimmed.is_empty() || anchor_trimmed.chars().any(char::is_control) {
        return Err(ZulipError::InvalidInput {
            field: "anchor",
            detail: "anchor must be non-empty".to_owned(),
        });
    }
    if num_before.saturating_add(num_after) > limits.max_event_batch {
        return Err(ZulipError::InvalidInput {
            field: "num_before/num_after",
            detail: format!(
                "requested message count exceeds max_event_batch ({})",
                limits.max_event_batch
            ),
        });
    }
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("anchor", anchor_trimmed);
    query.append_pair("num_before", &num_before.to_string());
    query.append_pair("num_after", &num_after.to_string());
    query.append_pair("apply_markdown", "false");
    if !narrow.is_empty() {
        let encoded_narrow =
            serde_json::to_string(narrow).map_err(|err| ZulipError::InvalidInput {
                field: "narrow",
                detail: err.to_string(),
            })?;
        query.append_pair("narrow", &encoded_narrow);
    }
    Ok(EncodedZulipRequest {
        method: HttpVerb::Get,
        path_and_query: format!("/api/v1/messages?{}", query.finish()),
        form_fields: Vec::new(),
    })
}

/// Encode `POST /api/v1/messages/{id}/reactions` to add an emoji reaction.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] for zero message ID or invalid emoji name.
pub fn encode_add_reaction(
    message_id: u64,
    emoji_name: &str,
) -> Result<EncodedZulipRequest, ZulipError> {
    encode_reaction_request(HttpVerb::Post, message_id, emoji_name)
}

/// Encode `DELETE /api/v1/messages/{id}/reactions` to remove an emoji reaction.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] for zero message ID or invalid emoji name.
pub fn encode_remove_reaction(
    message_id: u64,
    emoji_name: &str,
) -> Result<EncodedZulipRequest, ZulipError> {
    encode_reaction_request(HttpVerb::Delete, message_id, emoji_name)
}

fn encode_reaction_request(
    method: HttpVerb,
    message_id: u64,
    emoji_name: &str,
) -> Result<EncodedZulipRequest, ZulipError> {
    if message_id == 0 {
        return Err(ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    let trimmed = emoji_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_EMOJI_NAME_BYTES
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
    {
        return Err(ZulipError::InvalidInput {
            field: "emoji_name",
            detail: "emoji_name must be bounded ASCII `[A-Za-z0-9_+-]`".to_owned(),
        });
    }
    Ok(EncodedZulipRequest {
        method,
        path_and_query: format!("/api/v1/messages/{message_id}/reactions"),
        form_fields: vec![("emoji_name".to_owned(), trimmed.to_owned())],
    })
}

/// Encode `POST /api/v1/register` to register a Zulip real-time event queue.
///
/// Requests raw Markdown (`apply_markdown=false`) so command parsing never has
/// to strip HTML tags.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] if `event_types` is empty.
pub fn encode_register_queue(
    event_types: &[&str],
    narrow: &[NarrowTerm],
) -> Result<EncodedZulipRequest, ZulipError> {
    if event_types.is_empty() {
        return Err(ZulipError::InvalidInput {
            field: "event_types",
            detail: "must request at least one Zulip event type".to_owned(),
        });
    }
    let types_json =
        serde_json::to_string(event_types).map_err(|err| ZulipError::InvalidInput {
            field: "event_types",
            detail: err.to_string(),
        })?;
    let mut form_fields = vec![
        ("event_types".to_owned(), types_json),
        ("apply_markdown".to_owned(), "false".to_owned()),
    ];
    if !narrow.is_empty() {
        let pairs: Vec<Value> = narrow
            .iter()
            .map(|term| json!([term.operator, term.operand]))
            .collect();
        let narrow_json =
            serde_json::to_string(&pairs).map_err(|err| ZulipError::InvalidInput {
                field: "narrow",
                detail: err.to_string(),
            })?;
        form_fields.push(("narrow".to_owned(), narrow_json));
    }
    Ok(EncodedZulipRequest {
        method: HttpVerb::Post,
        path_and_query: "/api/v1/register".to_owned(),
        form_fields,
    })
}

/// Encode `GET /api/v1/events` to long-poll (or immediately poll) a registered queue.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] if `queue_id` is empty or oversized.
pub fn encode_get_events(
    queue_id: &str,
    last_event_id: i64,
    dont_block: bool,
) -> Result<EncodedZulipRequest, ZulipError> {
    let trimmed = queue_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_QUEUE_ID_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err(ZulipError::InvalidInput {
            field: "queue_id",
            detail: "queue_id must be non-empty single-line text".to_owned(),
        });
    }
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("queue_id", trimmed);
    query.append_pair("last_event_id", &last_event_id.to_string());
    query.append_pair("dont_block", if dont_block { "true" } else { "false" });
    Ok(EncodedZulipRequest {
        method: HttpVerb::Get,
        path_and_query: format!("/api/v1/events?{}", query.finish()),
        form_fields: Vec::new(),
    })
}

fn validate_content(content: &str, limits: &LimitsConfig) -> Result<(), ZulipError> {
    if content.trim().is_empty() {
        return Err(ZulipError::InvalidInput {
            field: "content",
            detail: "message content must not be empty".to_owned(),
        });
    }
    if content.len() > limits.max_message_bytes {
        return Err(ZulipError::PayloadTooLarge {
            field: "content",
            actual: content.len(),
            max: limits.max_message_bytes,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure REST Response Decoders
// ---------------------------------------------------------------------------

/// Receipt returned by `POST /api/v1/messages`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SendMessageResponse {
    pub id: u64,
}

/// Decoded Zulip message target (stream or direct message recipients).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageRecipient {
    Stream { stream: String, topic: String },
    Direct { recipients: Vec<String> },
}

/// Decoded Zulip message from `/api/v1/messages` or `/api/v1/events`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ZulipMessage {
    pub id: u64,
    pub sender_id: u64,
    pub sender_email: String,
    pub sender_full_name: String,
    pub recipient: MessageRecipient,
    pub content: String,
    pub timestamp: u64,
}

impl ZulipMessage {
    /// Stream name if this message was sent to a stream.
    #[must_use]
    pub fn stream_name(&self) -> Option<&str> {
        match &self.recipient {
            MessageRecipient::Stream { stream, .. } => Some(stream.as_str()),
            MessageRecipient::Direct { .. } => None,
        }
    }

    /// Topic name if this message was sent to a stream.
    #[must_use]
    pub fn topic(&self) -> Option<&str> {
        match &self.recipient {
            MessageRecipient::Stream { topic, .. } => Some(topic.as_str()),
            MessageRecipient::Direct { .. } => None,
        }
    }

    /// Project this Zulip message into a provider-neutral [`InboundMessage`].
    ///
    /// # Errors
    /// Returns [`ZulipError::MalformedResponse`] if any field violates `kiln-provider-api` bounds.
    pub fn to_inbound_message(
        &self,
        event_sequence: Option<i64>,
    ) -> Result<InboundMessage, ZulipError> {
        let id = zulip_message_external_ref(self.id)?;
        let sender_id = BoundedText::new(
            self.sender_email.clone(),
            kiln_provider_api::messaging::MAX_SENDER_ID_BYTES,
            "sender_id",
        )
        .map_err(|diag| ZulipError::MalformedResponse {
            detail: diag.message,
        })?;
        let (channel, thread) = match &self.recipient {
            MessageRecipient::Stream { stream, topic } => {
                let channel = ChannelRef::channel(stream.clone()).map_err(|err| {
                    ZulipError::MalformedResponse {
                        detail: format!("invalid stream channel: {err:?}"),
                    }
                })?;
                let thread = if topic.trim().is_empty() {
                    None
                } else {
                    Some(ThreadKey::new(topic.clone()).map_err(|err| {
                        ZulipError::MalformedResponse {
                            detail: format!("invalid stream topic: {err:?}"),
                        }
                    })?)
                };
                (channel, thread)
            }
            MessageRecipient::Direct { recipients } => {
                let list = if recipients.is_empty() {
                    vec![self.sender_email.clone()]
                } else {
                    recipients.clone()
                };
                let channel =
                    ChannelRef::direct(list).map_err(|err| ZulipError::MalformedResponse {
                        detail: format!("invalid direct recipients: {err:?}"),
                    })?;
                (channel, None)
            }
        };
        let sender_display =
            (!self.sender_full_name.trim().is_empty()).then(|| self.sender_full_name.clone());
        Ok(InboundMessage {
            id,
            sender_id,
            sender_display,
            channel,
            thread,
            body: self.content.clone(),
            timestamp_secs: self.timestamp,
            event_sequence,
        })
    }
}

/// Construct a canonical `ExternalRef("zulip", "message", <id>)`.
///
/// # Errors
/// Returns [`ZulipError::InvalidInput`] if `message_id == 0`.
pub fn zulip_message_external_ref(message_id: u64) -> Result<ExternalRef, ZulipError> {
    if message_id == 0 {
        return Err(ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    ExternalRef::new("zulip", "message", &message_id.to_string()).map_err(|diag| {
        ZulipError::InvalidInput {
            field: "message_id",
            detail: diag.message,
        }
    })
}

/// Validate and extract the numeric Zulip message ID from a provider [`ExternalRef`].
///
/// # Errors
/// Returns [`PortFailure::Domain`] when the reference is not a valid Zulip message ID.
pub fn parse_zulip_message_id(id: &ExternalRef) -> Result<u64, PortFailure> {
    id.validate()?;
    if id.provider_namespace.as_str() != "zulip" || id.native_kind.as_str() != "message" {
        return Err(PortFailure::Domain(Diagnostic::new(
            "foreign_external_ref",
            "id",
            "expected ExternalRef with namespace `zulip` and kind `message`",
        )));
    }
    let parsed = id.native_id.as_str().parse::<u64>().map_err(|_| {
        PortFailure::Domain(Diagnostic::new(
            "invalid_zulip_message_id",
            "id.native_id",
            "zulip message id must be an unsigned integer",
        ))
    })?;
    if parsed == 0 {
        return Err(PortFailure::Domain(Diagnostic::new(
            "invalid_zulip_message_id",
            "id.native_id",
            "zulip message id must be positive",
        )));
    }
    Ok(parsed)
}

/// Map a [`ZulipError`] into a provider-neutral [`PortFailure`].
#[must_use]
pub fn zulip_error_to_port_failure(error: ZulipError) -> PortFailure {
    match error {
        ZulipError::PayloadTooLarge { field, actual, max } => PortFailure::Domain(Diagnostic::new(
            "payload_too_large",
            field,
            &format!("payload ({actual} bytes) exceeds limit ({max} bytes)"),
        )),
        ZulipError::InvalidInput { field, detail } => {
            PortFailure::Domain(Diagnostic::new("invalid_input", field, &detail))
        }
        ZulipError::RateLimited {
            retry_after_ms,
            detail,
        } => PortFailure::Retryable(InfrastructureFailure {
            code: "zulip_rate_limited".to_owned(),
            message: format!("retry after {retry_after_ms}ms: {detail}"),
        }),
        ZulipError::TransientServer { status, detail } => {
            PortFailure::Retryable(InfrastructureFailure {
                code: format!("zulip_http_{status}"),
                message: detail,
            })
        }
        ZulipError::Transport { detail } => PortFailure::Retryable(InfrastructureFailure {
            code: "zulip_transport".to_owned(),
            message: detail,
        }),
        ZulipError::BadEventQueueId { detail, .. } => {
            PortFailure::Retryable(InfrastructureFailure {
                code: ZULIP_CODE_BAD_EVENT_QUEUE_ID.to_owned(),
                message: detail,
            })
        }
        ZulipError::AuthDenied { status, detail } => {
            PortFailure::Infrastructure(InfrastructureFailure {
                code: format!("zulip_auth_{status}"),
                message: detail,
            })
        }
        ZulipError::ClientRejected {
            status,
            code,
            detail,
        } => PortFailure::Infrastructure(InfrastructureFailure {
            code: code.unwrap_or_else(|| format!("zulip_http_{status}")),
            message: detail,
        }),
        ZulipError::MalformedResponse { detail } => {
            PortFailure::Infrastructure(InfrastructureFailure {
                code: "zulip_malformed_response".to_owned(),
                message: detail,
            })
        }
        ZulipError::ResponseTooLarge { max } => {
            PortFailure::Infrastructure(InfrastructureFailure {
                code: "zulip_response_too_large".to_owned(),
                message: format!("response exceeded {max} bytes"),
            })
        }
        ZulipError::SecretLoad { detail } => PortFailure::Infrastructure(InfrastructureFailure {
            code: "zulip_secret_load".to_owned(),
            message: detail,
        }),
    }
}

/// Decoded response from `GET /api/v1/messages`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FetchMessagesResponse {
    pub messages: Vec<ZulipMessage>,
    pub found_newest: bool,
    pub found_oldest: bool,
}

/// Decoded response from `POST /api/v1/register`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegisterQueueResponse {
    pub queue_id: String,
    pub last_event_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_message_id: Option<u64>,
}

/// Decoded event from `GET /api/v1/events`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ZulipEvent {
    Message {
        id: i64,
        message: ZulipMessage,
    },
    Reaction {
        id: i64,
        op: String,
        message_id: u64,
        emoji_name: String,
        user_id: u64,
    },
    Heartbeat {
        id: i64,
    },
    Other {
        id: i64,
        event_type: String,
    },
}

impl ZulipEvent {
    /// Monotonic event sequence ID assigned by the Zulip server.
    #[must_use]
    pub const fn event_id(&self) -> i64 {
        match self {
            Self::Message { id, .. }
            | Self::Reaction { id, .. }
            | Self::Heartbeat { id }
            | Self::Other { id, .. } => *id,
        }
    }
}

/// Decoded response from `GET /api/v1/events`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EventsResponse {
    pub events: Vec<ZulipEvent>,
}

/// Decode a `POST /api/v1/messages` JSON envelope.
///
/// # Errors
/// Returns [`ZulipError::MalformedResponse`] when `id` is missing or invalid.
pub fn decode_send_message_response(value: &Value) -> Result<SendMessageResponse, ZulipError> {
    let id =
        value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| ZulipError::MalformedResponse {
                detail: "send message response missing numeric `id`".to_owned(),
            })?;
    Ok(SendMessageResponse { id })
}

/// Decode a `GET /api/v1/messages` JSON envelope.
///
/// # Errors
/// Returns [`ZulipError::MalformedResponse`] on schema mismatch.
pub fn decode_fetch_messages_response(
    value: &Value,
    max_batch: usize,
) -> Result<FetchMessagesResponse, ZulipError> {
    let raw_messages = value
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "fetch messages response missing `messages` array".to_owned(),
        })?;
    if raw_messages.len() > max_batch {
        return Err(ZulipError::MalformedResponse {
            detail: format!(
                "fetch messages returned {} items exceeding max_event_batch ({max_batch})",
                raw_messages.len()
            ),
        });
    }
    let mut messages = Vec::with_capacity(raw_messages.len());
    for raw in raw_messages {
        messages.push(decode_zulip_message(raw)?);
    }
    let found_newest = value
        .get("found_newest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let found_oldest = value
        .get("found_oldest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(FetchMessagesResponse {
        messages,
        found_newest,
        found_oldest,
    })
}

/// Decode a `POST /api/v1/register` JSON envelope.
///
/// # Errors
/// Returns [`ZulipError::MalformedResponse`] when `queue_id` or `last_event_id` is absent.
pub fn decode_register_queue_response(value: &Value) -> Result<RegisterQueueResponse, ZulipError> {
    let queue_id = value
        .get("queue_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_QUEUE_ID_BYTES)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "register response missing valid `queue_id`".to_owned(),
        })?
        .to_owned();
    let last_event_id = value
        .get("last_event_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "register response missing numeric `last_event_id`".to_owned(),
        })?;
    let max_message_id = value.get("max_message_id").and_then(Value::as_u64);
    Ok(RegisterQueueResponse {
        queue_id,
        last_event_id,
        max_message_id,
    })
}

/// Decode a `GET /api/v1/events` JSON envelope.
///
/// # Errors
/// Returns [`ZulipError::MalformedResponse`] when `events` is absent or exceeds `max_batch`.
pub fn decode_events_response(
    value: &Value,
    max_batch: usize,
) -> Result<EventsResponse, ZulipError> {
    let raw_events = value
        .get("events")
        .and_then(Value::as_array)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "events response missing `events` array".to_owned(),
        })?;
    if raw_events.len() > max_batch {
        return Err(ZulipError::MalformedResponse {
            detail: format!(
                "events batch size {} exceeds max_event_batch ({max_batch})",
                raw_events.len()
            ),
        });
    }
    let mut events = Vec::with_capacity(raw_events.len());
    for raw in raw_events {
        events.push(decode_zulip_event(raw)?);
    }
    Ok(EventsResponse { events })
}

fn decode_zulip_event(raw: &Value) -> Result<ZulipEvent, ZulipError> {
    let id =
        raw.get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| ZulipError::MalformedResponse {
                detail: "event missing numeric `id`".to_owned(),
            })?;
    let event_type =
        raw.get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| ZulipError::MalformedResponse {
                detail: "event missing string `type`".to_owned(),
            })?;
    match event_type {
        "message" => {
            let raw_msg = raw
                .get("message")
                .ok_or_else(|| ZulipError::MalformedResponse {
                    detail: "message event missing `message` object".to_owned(),
                })?;
            let message = decode_zulip_message(raw_msg)?;
            Ok(ZulipEvent::Message { id, message })
        }
        "reaction" => {
            let op = raw
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or("add")
                .to_owned();
            let message_id = raw
                .get("message_id")
                .and_then(Value::as_u64)
                .ok_or_else(|| ZulipError::MalformedResponse {
                    detail: "reaction event missing numeric `message_id`".to_owned(),
                })?;
            let emoji_name = raw
                .get("emoji_name")
                .and_then(Value::as_str)
                .ok_or_else(|| ZulipError::MalformedResponse {
                    detail: "reaction event missing string `emoji_name`".to_owned(),
                })?
                .to_owned();
            let user_id = raw.get("user_id").and_then(Value::as_u64).unwrap_or(0);
            Ok(ZulipEvent::Reaction {
                id,
                op,
                message_id,
                emoji_name,
                user_id,
            })
        }
        "heartbeat" => Ok(ZulipEvent::Heartbeat { id }),
        other => Ok(ZulipEvent::Other {
            id,
            event_type: other.to_owned(),
        }),
    }
}

fn decode_zulip_message(raw: &Value) -> Result<ZulipMessage, ZulipError> {
    let id =
        raw.get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| ZulipError::MalformedResponse {
                detail: "message missing numeric `id`".to_owned(),
            })?;
    let sender_id = raw.get("sender_id").and_then(Value::as_u64).unwrap_or(0);
    let sender_email = raw
        .get("sender_email")
        .and_then(Value::as_str)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "message missing string `sender_email`".to_owned(),
        })?
        .to_owned();
    let sender_full_name = raw
        .get("sender_full_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let content = raw
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| ZulipError::MalformedResponse {
            detail: "message missing string `content`".to_owned(),
        })?
        .to_owned();
    let timestamp = raw.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
    let msg_type = raw.get("type").and_then(Value::as_str).unwrap_or("stream");

    let recipient = match msg_type {
        "stream" => {
            let stream = raw
                .get("display_recipient")
                .and_then(Value::as_str)
                .ok_or_else(|| ZulipError::MalformedResponse {
                    detail: "stream message missing string `display_recipient`".to_owned(),
                })?
                .to_owned();
            let topic = raw
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            MessageRecipient::Stream { stream, topic }
        }
        "private" | "direct" => {
            let recipients = raw
                .get("display_recipient")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|u| u.get("email").and_then(Value::as_str).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| vec![sender_email.clone()]);
            MessageRecipient::Direct { recipients }
        }
        other => {
            return Err(ZulipError::MalformedResponse {
                detail: format!("unsupported message type `{other}`"),
            });
        }
    };

    Ok(ZulipMessage {
        id,
        sender_id,
        sender_email,
        sender_full_name,
        recipient,
        content,
        timestamp,
    })
}

// ---------------------------------------------------------------------------
// Pure Event-Queue Cursor & Bounded Idempotent Deduplicator
// ---------------------------------------------------------------------------

/// Pure state machine tracking an active Zulip event queue, monotonic cursor,
/// and bounded idempotent event/message deduplication across replays and
/// `BAD_EVENT_QUEUE_ID` re-registrations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventQueueCursor {
    queue_id: Option<String>,
    last_event_id: i64,
    dedup_capacity: usize,
    seen_message_order: VecDeque<u64>,
    seen_messages: BTreeSet<u64>,
    seen_event_order: VecDeque<(String, i64)>,
    seen_events: BTreeSet<(String, i64)>,
    reregistration_count: u64,
}

impl EventQueueCursor {
    #[must_use]
    pub fn new(dedup_capacity: usize) -> Self {
        Self {
            queue_id: None,
            last_event_id: -1,
            dedup_capacity: dedup_capacity.max(1),
            seen_message_order: VecDeque::new(),
            seen_messages: BTreeSet::new(),
            seen_event_order: VecDeque::new(),
            seen_events: BTreeSet::new(),
            reregistration_count: 0,
        }
    }

    #[must_use]
    pub fn queue_id(&self) -> Option<&str> {
        self.queue_id.as_deref()
    }

    #[must_use]
    pub const fn last_event_id(&self) -> i64 {
        self.last_event_id
    }

    #[must_use]
    pub const fn reregistration_count(&self) -> u64 {
        self.reregistration_count
    }

    /// Record a freshly registered queue.
    pub fn on_registered(&mut self, response: &RegisterQueueResponse) {
        self.queue_id = Some(response.queue_id.clone());
        self.last_event_id = response.last_event_id;
    }

    /// Clear the active queue on `BAD_EVENT_QUEUE_ID` while preserving message
    /// deduplication memory so re-delivered messages are not re-executed.
    pub fn on_bad_queue_id(&mut self) {
        self.queue_id = None;
        self.last_event_id = -1;
        self.reregistration_count = self.reregistration_count.saturating_add(1);
    }

    /// Advance the cursor for one batch of events, returning only fresh,
    /// non-duplicate events.
    pub fn ingest_events(&mut self, events: Vec<ZulipEvent>) -> Vec<ZulipEvent> {
        let active_queue = self.queue_id.clone().unwrap_or_default();
        let mut fresh = Vec::new();
        for event in events {
            let eid = event.event_id();
            if eid > self.last_event_id {
                self.last_event_id = eid;
            }
            let event_key = (active_queue.clone(), eid);
            if !self.record_seen_event(event_key) {
                continue;
            }
            if let ZulipEvent::Message { ref message, .. } = event
                && !self.record_seen_message(message.id)
            {
                continue;
            }
            fresh.push(event);
        }
        fresh
    }

    fn record_seen_event(&mut self, key: (String, i64)) -> bool {
        if !self.seen_events.insert(key.clone()) {
            return false;
        }
        self.seen_event_order.push_back(key);
        while self.seen_event_order.len() > self.dedup_capacity {
            if let Some(evicted) = self.seen_event_order.pop_front() {
                self.seen_events.remove(&evicted);
            }
        }
        true
    }

    fn record_seen_message(&mut self, message_id: u64) -> bool {
        if !self.seen_messages.insert(message_id) {
            return false;
        }
        self.seen_message_order.push_back(message_id);
        while self.seen_message_order.len() > self.dedup_capacity {
            if let Some(evicted) = self.seen_message_order.pop_front() {
                self.seen_messages.remove(&evicted);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_auth_encodes_and_redacts() {
        let key = ApiKey::parse("secret-key-xyz").unwrap_or_else(|_| unreachable!());
        let header = AuthHeader::from_basic("kiln-bot@onix.dev", &key);
        assert_eq!(
            header.expose(),
            "Basic a2lsbi1ib3RAb25peC5kZXY6c2VjcmV0LWtleS14eXo="
        );
        assert_eq!(format!("{header:?}"), "AuthHeader(<redacted>)");
        assert_eq!(format!("{header}"), "<redacted>");
    }

    #[test]
    fn classifies_auth_rate_limit_bad_queue_and_transient_errors() {
        let policy = RetryPolicyConfig::default();

        let auth =
            classify_http_response(401, None, br#"{"result":"error","msg":"Invalid API key"}"#)
                .err()
                .unwrap_or_else(|| unreachable!());
        assert!(matches!(auth, ZulipError::AuthDenied { status: 401, .. }));
        assert_eq!(classify_retry(&auth, 0, &policy), RetryDecision::GiveUp);

        let rl_json = classify_http_response(
            429,
            None,
            br#"{"result":"error","code":"RATE_LIMIT_HIT","msg":"API usage exceeded","retry-after":2.5}"#,
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            rl_json,
            ZulipError::RateLimited {
                retry_after_ms: 2_500,
                ..
            }
        ));
        assert_eq!(
            classify_retry(&rl_json, 0, &policy),
            RetryDecision::RetryAfter { delay_ms: 2_500 }
        );

        let rl_header = classify_http_response(429, Some("4"), b"too many requests")
            .err()
            .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            rl_header,
            ZulipError::RateLimited {
                retry_after_ms: 4_000,
                ..
            }
        ));

        let bad_queue = classify_http_response(
            400,
            None,
            br#"{"result":"error","code":"BAD_EVENT_QUEUE_ID","queue_id":"q1","msg":"Bad event queue id: q1"}"#,
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            bad_queue,
            ZulipError::BadEventQueueId {
                queue_id: Some(ref id),
                ..
            } if id == "q1"
        ));
        assert_eq!(
            classify_retry(&bad_queue, 0, &policy),
            RetryDecision::ReregisterQueue
        );

        let server = classify_http_response(503, None, b"service unavailable")
            .err()
            .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            server,
            ZulipError::TransientServer { status: 503, .. }
        ));
        assert_eq!(
            classify_retry(&server, 0, &policy),
            RetryDecision::RetryAfter { delay_ms: 500 }
        );
        assert_eq!(
            classify_retry(&server, 1, &policy),
            RetryDecision::RetryAfter { delay_ms: 1_000 }
        );
        assert_eq!(classify_retry(&server, 3, &policy), RetryDecision::GiveUp);
    }

    #[test]
    fn encodes_all_zulip_rest_endpoints_and_rejects_oversized_payloads() {
        let limits = LimitsConfig::default();
        let topics = TopicFormattingConfig::default();

        let send =
            encode_send_stream_message("kiln-claims", "Onix/kiln .", "hello", &limits, &topics)
                .unwrap_or_else(|_| unreachable!());
        assert_eq!(send.method, HttpVerb::Post);
        assert_eq!(send.path_and_query, "/api/v1/messages");
        assert!(send.encoded_form_body().contains("type=stream"));

        let oversized_topic = "a".repeat(61);
        assert!(matches!(
            encode_send_stream_message("kiln-claims", &oversized_topic, "hi", &limits, &topics),
            Err(ZulipError::PayloadTooLarge { field: "topic", .. })
        ));

        let oversized_body = "x".repeat(limits.max_message_bytes + 1);
        assert!(matches!(
            encode_send_stream_message("kiln-claims", "ok", &oversized_body, &limits, &topics),
            Err(ZulipError::PayloadTooLarge {
                field: "content",
                ..
            })
        ));

        let edit = encode_edit_message(42, Some("updated"), None, &limits, &topics)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(edit.method, HttpVerb::Patch);
        assert_eq!(edit.path_and_query, "/api/v1/messages/42");

        let react_add = encode_add_reaction(42, "check").unwrap_or_else(|_| unreachable!());
        assert_eq!(react_add.method, HttpVerb::Post);
        assert_eq!(react_add.path_and_query, "/api/v1/messages/42/reactions");

        let react_del = encode_remove_reaction(42, "eyes").unwrap_or_else(|_| unreachable!());
        assert_eq!(react_del.method, HttpVerb::Delete);

        let reg = encode_register_queue(
            &["message", "reaction"],
            &[NarrowTerm::new("stream", "kiln-intake")],
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(reg.path_and_query, "/api/v1/register");
        assert!(reg.encoded_form_body().contains("apply_markdown=false"));

        let poll = encode_get_events("queue-1", 7, false).unwrap_or_else(|_| unreachable!());
        assert_eq!(
            poll.path_and_query,
            "/api/v1/events?queue_id=queue-1&last_event_id=7&dont_block=false"
        );
    }

    #[test]
    fn event_queue_cursor_deduplicates_replays_across_reregistration() {
        let mut cursor = EventQueueCursor::new(32);
        cursor.on_registered(&RegisterQueueResponse {
            queue_id: "q1".to_owned(),
            last_event_id: -1,
            max_message_id: None,
        });

        let msg_event = |eid: i64, mid: u64| ZulipEvent::Message {
            id: eid,
            message: ZulipMessage {
                id: mid,
                sender_id: 10,
                sender_email: "britton@onix.dev".to_owned(),
                sender_full_name: "Britton".to_owned(),
                recipient: MessageRecipient::Stream {
                    stream: "kiln-general".to_owned(),
                    topic: "ops".to_owned(),
                },
                content: "/kiln status".to_owned(),
                timestamp: 1_700_000_000,
            },
        };

        let first = cursor.ingest_events(vec![msg_event(0, 100), msg_event(1, 101)]);
        assert_eq!(first.len(), 2);
        assert_eq!(cursor.last_event_id(), 1);

        // Replay of same event IDs on same queue is ignored.
        let replay = cursor.ingest_events(vec![msg_event(0, 100), msg_event(1, 101)]);
        assert!(replay.is_empty());

        // Queue expires -> re-register -> same message ID 101 is still deduplicated!
        cursor.on_bad_queue_id();
        assert_eq!(cursor.reregistration_count(), 1);
        cursor.on_registered(&RegisterQueueResponse {
            queue_id: "q2".to_owned(),
            last_event_id: -1,
            max_message_id: None,
        });
        let after_rereg = cursor.ingest_events(vec![msg_event(0, 101), msg_event(1, 102)]);
        assert_eq!(after_rereg.len(), 1);
        assert!(matches!(
            after_rereg.first(),
            Some(ZulipEvent::Message { message, .. }) if message.id == 102
        ));
    }
}
