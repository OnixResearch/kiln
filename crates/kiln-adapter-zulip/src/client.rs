//! Thin imperative HTTP and secret-file shells for Zulip REST API v1 and
//! Kiln Fleet `/v1/*`.
//!
//! All protocol encoding, decoding, retry classification, and payload bounds
//! live in [`crate::protocol`]. This module owns only filesystem secret reads,
//! `ureq` sockets, bounded response draining, and retry sleeps.

use std::collections::VecDeque;
use std::fmt;
use std::io::Read as _;
use std::path::Path;
use std::thread;
use std::time::Duration;

use kiln_fleet_core::watch::WatchEvent;
use kiln_provider_api::messaging::{
    ChannelRef, InboundMessage, MESSAGING_PORT_CONTRACT_VERSION_V1, MessageCursor, MessageReceipt,
    MessagingCapabilities, MessagingPort, OutboundMessage, PollBatch,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::{Diagnostic, ExternalRef};
use serde_json::Value;

use crate::config::{ApiKey, MAX_API_KEY_BYTES, ZulipAdapterConfig, validate_site_url};
use crate::protocol::{
    AuthHeader, EncodedZulipRequest, EventsResponse, FetchMessagesResponse, HttpVerb, NarrowTerm,
    RegisterQueueResponse, RetryDecision, SendMessageResponse, ZulipError, ZulipEvent,
    classify_http_response, classify_retry, decode_events_response, decode_fetch_messages_response,
    decode_register_queue_response, decode_send_message_response, encode_add_reaction,
    encode_edit_message, encode_fetch_messages, encode_get_events, encode_register_queue,
    encode_remove_reaction, encode_send_direct_message, encode_send_stream_message,
    parse_zulip_message_id, zulip_error_to_port_failure, zulip_message_external_ref,
};

/// Maximum bytes read from a secret file before rejecting it fail-closed.
pub const MAX_SECRET_FILE_BYTES: u64 = (MAX_API_KEY_BYTES as u64) + 64;

/// Load and validate a single secret key or bearer token from a file on disk.
///
/// # Errors
/// Returns [`ZulipError::SecretLoad`] when the file cannot be read, is empty,
/// exceeds [`MAX_SECRET_FILE_BYTES`], or contains invalid whitespace/control chars.
pub fn load_secret_file(path: &Path) -> Result<ApiKey, ZulipError> {
    let file = std::fs::File::open(path).map_err(|err| ZulipError::SecretLoad {
        detail: format!("cannot open secret file `{}`: {err}", path.display()),
    })?;
    let mut raw = String::new();
    let read_bytes = file
        .take(MAX_SECRET_FILE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|err| ZulipError::SecretLoad {
            detail: format!("cannot read secret file `{}`: {err}", path.display()),
        })?;
    if (read_bytes as u64) > MAX_SECRET_FILE_BYTES {
        return Err(ZulipError::SecretLoad {
            detail: format!(
                "secret file `{}` exceeds maximum size of {MAX_SECRET_FILE_BYTES} bytes",
                path.display()
            ),
        });
    }
    ApiKey::parse(&raw).map_err(|err| ZulipError::SecretLoad {
        detail: format!("secret file `{}` invalid: {err}", path.display()),
    })
}

/// Transport abstraction for Zulip REST API v1 operations.
pub trait ZulipTransport {
    /// Send a message to a Zulip stream/topic.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn send_stream_message(
        &self,
        stream: &str,
        topic: &str,
        content: &str,
    ) -> Result<SendMessageResponse, ZulipError>;

    /// Send a direct (private) message to one or more Zulip email addresses.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn send_direct_message(
        &self,
        to_emails: &[String],
        content: &str,
    ) -> Result<SendMessageResponse, ZulipError>;

    /// Edit an existing Zulip message's content and/or topic.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn edit_message(
        &self,
        message_id: u64,
        new_content: Option<&str>,
        new_topic: Option<&str>,
    ) -> Result<(), ZulipError>;

    /// Fetch message history around `anchor` with an optional narrow.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn fetch_messages(
        &self,
        anchor: &str,
        num_before: usize,
        num_after: usize,
        narrow: &[NarrowTerm],
    ) -> Result<FetchMessagesResponse, ZulipError>;

    /// Add an emoji reaction to a Zulip message.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn add_reaction(&self, message_id: u64, emoji_name: &str) -> Result<(), ZulipError>;

    /// Remove an emoji reaction from a Zulip message.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn remove_reaction(&self, message_id: u64, emoji_name: &str) -> Result<(), ZulipError>;

    /// Register a Zulip event queue for the given event types and narrow.
    ///
    /// # Errors
    /// Returns [`ZulipError`] on auth, rate-limit, malformed response, or transport failure.
    fn register_queue(
        &self,
        event_types: &[&str],
        narrow: &[NarrowTerm],
    ) -> Result<RegisterQueueResponse, ZulipError>;

    /// Poll a registered event queue starting after `last_event_id`.
    ///
    /// # Errors
    /// Returns [`ZulipError::BadEventQueueId`] when the queue expired or other [`ZulipError`].
    fn get_events(
        &self,
        queue_id: &str,
        last_event_id: i64,
        dont_block: bool,
    ) -> Result<EventsResponse, ZulipError>;
}

/// Bounded HTTP client for Zulip REST API v1 backed by `ureq`.
#[derive(Clone)]
pub struct ZulipHttpClient {
    config: ZulipAdapterConfig,
    base_url: String,
    auth: AuthHeader,
    agent: ureq::Agent,
    long_poll_agent: ureq::Agent,
}

impl fmt::Debug for ZulipHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZulipHttpClient")
            .field("base_url", &self.base_url)
            .field("bot_email", &self.config.bot_email)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

impl ZulipHttpClient {
    /// Construct a client by validating `config` and loading `config.api_key_file`.
    ///
    /// # Errors
    /// Returns [`ZulipError`] if configuration validation or secret-file load fails.
    pub fn from_config(config: ZulipAdapterConfig) -> Result<Self, ZulipError> {
        config.validate().map_err(|err| ZulipError::InvalidInput {
            field: err.field,
            detail: err.message,
        })?;
        let api_key = load_secret_file(&config.api_key_file)?;
        Self::with_api_key(config, &api_key)
    }

    /// Construct a client with an already-loaded [`ApiKey`].
    ///
    /// # Errors
    /// Returns [`ZulipError`] if `config.validate()` fails.
    pub fn with_api_key(config: ZulipAdapterConfig, api_key: &ApiKey) -> Result<Self, ZulipError> {
        config.validate().map_err(|err| ZulipError::InvalidInput {
            field: err.field,
            detail: err.message,
        })?;
        let base_url = config.normalized_site_url();
        let auth = AuthHeader::from_basic(&config.bot_email, api_key);
        let request_timeout = Duration::from_millis(config.limits.request_timeout_ms);
        let long_poll_timeout = Duration::from_millis(config.limits.long_poll_timeout_ms);

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(request_timeout)
            .timeout_read(request_timeout)
            .timeout_write(request_timeout)
            .redirects(0)
            .build();
        let long_poll_agent = ureq::AgentBuilder::new()
            .timeout_connect(request_timeout)
            .timeout_read(long_poll_timeout)
            .timeout_write(request_timeout)
            .redirects(0)
            .build();

        Ok(Self {
            config,
            base_url,
            auth,
            agent,
            long_poll_agent,
        })
    }

    #[must_use]
    pub fn config(&self) -> &ZulipAdapterConfig {
        &self.config
    }

    fn execute_with_retry(
        &self,
        req: &EncodedZulipRequest,
        use_long_poll: bool,
    ) -> Result<Value, ZulipError> {
        let mut attempt: u32 = 0;
        loop {
            match self.execute_once(req, use_long_poll) {
                Ok(value) => return Ok(value),
                Err(error) => match classify_retry(&error, attempt, &self.config.retry) {
                    RetryDecision::RetryAfter { delay_ms } => {
                        thread::sleep(Duration::from_millis(delay_ms));
                        attempt = attempt.saturating_add(1);
                    }
                    RetryDecision::ReregisterQueue | RetryDecision::GiveUp => return Err(error),
                },
            }
        }
    }

    fn execute_once(
        &self,
        req: &EncodedZulipRequest,
        use_long_poll: bool,
    ) -> Result<Value, ZulipError> {
        let url = format!("{}{}", self.base_url, req.path_and_query);
        let agent = if use_long_poll {
            &self.long_poll_agent
        } else {
            &self.agent
        };
        let mut http_req = agent
            .request(req.method.as_str(), &url)
            .set("Authorization", self.auth.expose())
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-adapter-zulip/0.1.0");

        let response = match req.method {
            HttpVerb::Get => http_req.call(),
            HttpVerb::Post | HttpVerb::Patch | HttpVerb::Delete => {
                http_req = http_req.set("Content-Type", "application/x-www-form-urlencoded");
                http_req.send_string(&req.encoded_form_body())
            }
        };

        let (status, resp) = match response {
            Ok(resp) => (resp.status(), resp),
            Err(ureq::Error::Status(status, resp)) => (status, resp),
            Err(ureq::Error::Transport(transport)) => {
                return Err(ZulipError::Transport {
                    detail: transport.to_string(),
                });
            }
        };

        let retry_after = resp.header("retry-after").map(str::to_owned);
        let body = read_bounded_body(resp, self.config.limits.max_response_bytes)?;
        classify_http_response(status, retry_after.as_deref(), &body)
    }
}

impl ZulipTransport for ZulipHttpClient {
    fn send_stream_message(
        &self,
        stream: &str,
        topic: &str,
        content: &str,
    ) -> Result<SendMessageResponse, ZulipError> {
        let req = encode_send_stream_message(
            stream,
            topic,
            content,
            &self.config.limits,
            &self.config.topics,
        )?;
        let value = self.execute_with_retry(&req, false)?;
        decode_send_message_response(&value)
    }

    fn send_direct_message(
        &self,
        to_emails: &[String],
        content: &str,
    ) -> Result<SendMessageResponse, ZulipError> {
        let req = encode_send_direct_message(to_emails, content, &self.config.limits)?;
        let value = self.execute_with_retry(&req, false)?;
        decode_send_message_response(&value)
    }

    fn edit_message(
        &self,
        message_id: u64,
        new_content: Option<&str>,
        new_topic: Option<&str>,
    ) -> Result<(), ZulipError> {
        let req = encode_edit_message(
            message_id,
            new_content,
            new_topic,
            &self.config.limits,
            &self.config.topics,
        )?;
        let _ = self.execute_with_retry(&req, false)?;
        Ok(())
    }

    fn fetch_messages(
        &self,
        anchor: &str,
        num_before: usize,
        num_after: usize,
        narrow: &[NarrowTerm],
    ) -> Result<FetchMessagesResponse, ZulipError> {
        let req =
            encode_fetch_messages(anchor, num_before, num_after, narrow, &self.config.limits)?;
        let value = self.execute_with_retry(&req, false)?;
        decode_fetch_messages_response(&value, self.config.limits.max_event_batch)
    }

    fn add_reaction(&self, message_id: u64, emoji_name: &str) -> Result<(), ZulipError> {
        let req = encode_add_reaction(message_id, emoji_name)?;
        let _ = self.execute_with_retry(&req, false)?;
        Ok(())
    }

    fn remove_reaction(&self, message_id: u64, emoji_name: &str) -> Result<(), ZulipError> {
        let req = encode_remove_reaction(message_id, emoji_name)?;
        let _ = self.execute_with_retry(&req, false)?;
        Ok(())
    }

    fn register_queue(
        &self,
        event_types: &[&str],
        narrow: &[NarrowTerm],
    ) -> Result<RegisterQueueResponse, ZulipError> {
        let req = encode_register_queue(event_types, narrow)?;
        let value = self.execute_with_retry(&req, false)?;
        decode_register_queue_response(&value)
    }

    fn get_events(
        &self,
        queue_id: &str,
        last_event_id: i64,
        dont_block: bool,
    ) -> Result<EventsResponse, ZulipError> {
        let req = encode_get_events(queue_id, last_event_id, dont_block)?;
        let value = self.execute_with_retry(&req, !dont_block)?;
        decode_events_response(&value, self.config.limits.max_event_batch)
    }
}

impl MessagingPort for ZulipHttpClient {
    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            contract_version: MESSAGING_PORT_CONTRACT_VERSION_V1,
            supports_topics: true,
            supports_edit: true,
            supports_reactions: true,
            supports_long_poll: true,
            supports_direct_messages: true,
            max_message_bytes: self.config.limits.max_message_bytes,
            max_topic_bytes: self.config.topics.max_topic_bytes,
        }
    }

    fn post(&mut self, msg: &OutboundMessage) -> PortResult<MessageReceipt> {
        self.capabilities().check_post(msg)?;
        let receipt = match &msg.channel {
            ChannelRef::Channel { name } => {
                let topic = msg.thread.as_ref().map_or("general", |t| t.as_str());
                self.send_stream_message(name.as_str(), topic, &msg.body)
                    .map_err(zulip_error_to_port_failure)?
            }
            ChannelRef::Direct { recipients } => {
                let emails: Vec<String> =
                    recipients.iter().map(|r| r.as_str().to_owned()).collect();
                self.send_direct_message(&emails, &msg.body)
                    .map_err(zulip_error_to_port_failure)?
            }
        };
        let id = zulip_message_external_ref(receipt.id).map_err(zulip_error_to_port_failure)?;
        Ok(MessageReceipt {
            id,
            channel: msg.channel.clone(),
            thread: msg.thread.clone(),
        })
    }

    fn edit(&mut self, id: &ExternalRef, body: &str) -> PortResult<()> {
        self.capabilities().check_edit(id, body)?;
        let message_id = parse_zulip_message_id(id)?;
        self.edit_message(message_id, Some(body), None)
            .map_err(zulip_error_to_port_failure)
    }

    fn react(&mut self, id: &ExternalRef, emoji: &str) -> PortResult<()> {
        self.capabilities().check_react(id, emoji)?;
        let message_id = parse_zulip_message_id(id)?;
        self.add_reaction(message_id, emoji)
            .map_err(zulip_error_to_port_failure)
    }

    fn poll(&mut self, cursor: Option<&MessageCursor>, limit: usize) -> PortResult<PollBatch> {
        self.capabilities().check_poll(cursor, limit)?;
        let long_poll = cursor.is_some_and(|c| c.long_poll);
        let dont_block = !long_poll;

        let (mut queue_id, mut last_event_id) = match cursor.and_then(|c| c.queue_id.as_deref()) {
            Some(qid) => {
                let pos = cursor
                    .map(|c| c.position.as_str())
                    .unwrap_or("-1")
                    .parse::<i64>()
                    .map_err(|_| {
                        PortFailure::Domain(Diagnostic::new(
                            "invalid_cursor",
                            "cursor.position",
                            "zulip cursor position must be a signed integer",
                        ))
                    })?;
                (qid.to_owned(), pos)
            }
            None => {
                let reg = self
                    .register_queue(&["message", "reaction"], &[])
                    .map_err(zulip_error_to_port_failure)?;
                (reg.queue_id, reg.last_event_id)
            }
        };

        let mut reregistered = false;
        let response = match self.get_events(&queue_id, last_event_id, dont_block) {
            Ok(resp) => resp,
            Err(ZulipError::BadEventQueueId { .. }) => {
                let reg = self
                    .register_queue(&["message", "reaction"], &[])
                    .map_err(zulip_error_to_port_failure)?;
                queue_id = reg.queue_id;
                last_event_id = reg.last_event_id;
                reregistered = true;
                self.get_events(&queue_id, last_event_id, dont_block)
                    .map_err(zulip_error_to_port_failure)?
            }
            Err(other) => return Err(zulip_error_to_port_failure(other)),
        };

        let mut messages = Vec::new();
        for event in response.events {
            let eid = event.event_id();
            if eid > last_event_id {
                last_event_id = eid;
            }
            if let ZulipEvent::Message { id, message } = event {
                if messages.len() >= limit {
                    continue;
                }
                let inbound = message
                    .to_inbound_message(Some(id))
                    .map_err(zulip_error_to_port_failure)?;
                messages.push(inbound);
            }
        }

        let next_cursor = MessageCursor::new(Some(queue_id), last_event_id.to_string(), long_poll)?;
        Ok(PollBatch {
            messages,
            next_cursor: Some(next_cursor),
            reregistered,
        })
    }
}

/// Pure in-memory [`MessagingPort`] test double with configurable capabilities.
///
/// Enforces every [`MessagingCapabilities`] preflight check fail-closed before
/// mutating state so tests can exercise both supported and unsupported provider
/// profiles without any network sockets.
#[derive(Clone, Debug)]
pub struct InMemoryMessagingPort {
    provider_namespace: String,
    capabilities: MessagingCapabilities,
    next_id: u64,
    pub inbound_batches: VecDeque<PollBatch>,
    pub posted: Vec<OutboundMessage>,
    pub edited: Vec<(ExternalRef, String)>,
    pub reactions: Vec<(ExternalRef, String)>,
}

impl InMemoryMessagingPort {
    /// Construct a new in-memory port with the given capabilities.
    #[must_use]
    pub fn new(provider_namespace: impl Into<String>, capabilities: MessagingCapabilities) -> Self {
        Self {
            provider_namespace: provider_namespace.into(),
            capabilities,
            next_id: 1,
            inbound_batches: VecDeque::new(),
            posted: Vec::new(),
            edited: Vec::new(),
            reactions: Vec::new(),
        }
    }

    /// Enqueue one [`PollBatch`] to be returned by the next [`MessagingPort::poll`].
    pub fn push_batch(&mut self, batch: PollBatch) {
        self.inbound_batches.push_back(batch);
    }
}

impl MessagingPort for InMemoryMessagingPort {
    fn capabilities(&self) -> MessagingCapabilities {
        self.capabilities
    }

    fn post(&mut self, msg: &OutboundMessage) -> PortResult<MessageReceipt> {
        self.capabilities.check_post(msg)?;
        let id_num = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let id = ExternalRef::new(&self.provider_namespace, "message", &id_num.to_string())?;
        self.posted.push(msg.clone());
        Ok(MessageReceipt {
            id,
            channel: msg.channel.clone(),
            thread: msg.thread.clone(),
        })
    }

    fn edit(&mut self, id: &ExternalRef, body: &str) -> PortResult<()> {
        self.capabilities.check_edit(id, body)?;
        self.edited.push((id.clone(), body.to_owned()));
        Ok(())
    }

    fn react(&mut self, id: &ExternalRef, emoji: &str) -> PortResult<()> {
        self.capabilities.check_react(id, emoji)?;
        self.reactions.push((id.clone(), emoji.to_owned()));
        Ok(())
    }

    fn poll(&mut self, cursor: Option<&MessageCursor>, limit: usize) -> PortResult<PollBatch> {
        self.capabilities.check_poll(cursor, limit)?;
        if let Some(mut batch) = self.inbound_batches.pop_front() {
            batch.messages.truncate(limit);
            Ok(batch)
        } else {
            Ok(PollBatch {
                messages: Vec::<InboundMessage>::new(),
                next_cursor: cursor.cloned(),
                reregistered: false,
            })
        }
    }
}

fn read_bounded_body(resp: ureq::Response, max_bytes: usize) -> Result<Vec<u8>, ZulipError> {
    let mut buf = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    resp.into_reader()
        .take(cap)
        .read_to_end(&mut buf)
        .map_err(|err| ZulipError::Transport {
            detail: format!("failed reading HTTP response body: {err}"),
        })?;
    if buf.len() > max_bytes {
        return Err(ZulipError::ResponseTooLarge { max: max_bytes });
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Thin Imperative Shell for Kiln Fleet HTTP API (`/v1/*`)
// ---------------------------------------------------------------------------

/// Outcome of one `GET /v1/watch` poll against Kiln Fleet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WatchPollOutcome {
    Events {
        head_rv: u64,
        events: Vec<WatchEvent>,
    },
    ResyncRequired {
        current_head_rv: u64,
    },
}

/// Transport abstraction for calling the Kiln Fleet HTTP server.
pub trait KilnFleetTransport {
    /// Invoke a Kiln Fleet `/v1/*` JSON endpoint, returning `(http_status, json_body)`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic on transport or oversized response failure.
    fn call_json(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String>;

    /// Poll `GET /v1/watch?since=<since_rv>&format=json&wait_ms=<wait_ms>`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic on transport or decode failure.
    fn watch_since(&self, since_rv: u64, wait_ms: u64) -> Result<WatchPollOutcome, String>;
}

/// Bounded HTTP client for Kiln Fleet backed by `ureq`.
#[derive(Clone)]
pub struct KilnFleetHttpClient {
    base_url: String,
    bearer_token: Option<ApiKey>,
    max_response_bytes: usize,
    agent: ureq::Agent,
    watch_agent: ureq::Agent,
}

impl fmt::Debug for KilnFleetHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KilnFleetHttpClient")
            .field("base_url", &self.base_url)
            .field("has_token", &self.bearer_token.is_some())
            .finish_non_exhaustive()
    }
}

impl KilnFleetHttpClient {
    /// Construct a bounded Kiln Fleet HTTP client.
    ///
    /// Loopback plain HTTP is permitted for local/tailnet sidecar setups;
    /// remote non-loopback hosts require HTTPS unless `allow_insecure_local_http`
    /// is explicitly set (loopback always allowed for `kiln-fleet` sidecars).
    ///
    /// # Errors
    /// Returns a diagnostic if `server_url` is invalid or `token_file` cannot be read.
    pub fn new(
        server_url: &str,
        token_file: Option<&Path>,
        request_timeout_ms: u64,
        watch_wait_ms: u64,
        max_response_bytes: usize,
    ) -> Result<Self, String> {
        let _ = validate_site_url(server_url, true).map_err(|err| err.to_string())?;
        let bearer_token = match token_file {
            Some(path) => Some(load_secret_file(path).map_err(|err| err.to_string())?),
            None => None,
        };
        let req_timeout = Duration::from_millis(request_timeout_ms);
        let watch_timeout = Duration::from_millis(watch_wait_ms.saturating_add(request_timeout_ms));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(req_timeout)
            .timeout_read(req_timeout)
            .timeout_write(req_timeout)
            .redirects(0)
            .build();
        let watch_agent = ureq::AgentBuilder::new()
            .timeout_connect(req_timeout)
            .timeout_read(watch_timeout)
            .timeout_write(req_timeout)
            .redirects(0)
            .build();

        Ok(Self {
            base_url: server_url.trim_end_matches('/').to_owned(),
            bearer_token,
            max_response_bytes,
            agent,
            watch_agent,
        })
    }

    fn execute(
        &self,
        agent: &ureq::Agent,
        method: &str,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let url = format!("{}{}", self.base_url, path_and_query);
        let mut req = agent
            .request(method, &url)
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-zulip-bridge/0.1.0");
        if let Some(token) = &self.bearer_token {
            req = req.set("Authorization", &format!("Bearer {}", token.expose()));
        }
        let response = match body {
            Some(payload) => req
                .set("Content-Type", "application/json")
                .send_json(payload.clone()),
            None => req.call(),
        };
        let (status, resp) = match response {
            Ok(resp) => (resp.status(), resp),
            Err(ureq::Error::Status(status, resp)) => (status, resp),
            Err(ureq::Error::Transport(err)) => {
                return Err(format!("kiln fleet transport error: {err}"));
            }
        };
        let raw = read_bounded_body(resp, self.max_response_bytes).map_err(|e| e.to_string())?;
        let json_val = serde_json::from_slice(&raw)
            .unwrap_or_else(|_| serde_json::json!({ "raw": String::from_utf8_lossy(&raw) }));
        Ok((status, json_val))
    }
}

impl KilnFleetTransport for KilnFleetHttpClient {
    fn call_json(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        self.execute(&self.agent, method, path_and_query, body)
    }

    fn watch_since(&self, since_rv: u64, wait_ms: u64) -> Result<WatchPollOutcome, String> {
        let path = format!("/v1/watch?since={since_rv}&format=json&wait_ms={wait_ms}");
        let (status, body) = self.execute(&self.watch_agent, "GET", &path, None)?;
        if status == 410 {
            let current_head_rv = body
                .get("current_head_rv")
                .and_then(Value::as_u64)
                .unwrap_or(since_rv);
            return Ok(WatchPollOutcome::ResyncRequired { current_head_rv });
        }
        if !(200..=299).contains(&status) {
            return Err(format!("kiln fleet /v1/watch returned HTTP {status}"));
        }
        let head_rv = body
            .get("head_rv")
            .and_then(Value::as_u64)
            .unwrap_or(since_rv);
        let events_val = body
            .get("events")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let events: Vec<WatchEvent> = serde_json::from_value(events_val)
            .map_err(|err| format!("invalid /v1/watch events payload: {err}"))?;
        Ok(WatchPollOutcome::Events { head_rv, events })
    }
}
