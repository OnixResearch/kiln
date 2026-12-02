//! Provider-neutral versioned messaging port (`MessagingPort`).
//!
//! Defines generic channel/thread/message/cursor/capability types shared across
//! chat and coordination backends (such as Zulip, NNTP/swarm-news, Slack,
//! Matrix, or Discord) without importing any provider-specific wire types.
//!
//! Unsupported capabilities and out-of-bound payloads MUST fail closed with
//! [`PortFailure::Domain`] before any external side effect is attempted.

use kiln_core::types::{BoundedText, CONTRACT_VERSION_V1, Diagnostic, ExternalRef};
use serde::{Deserialize, Serialize};

use crate::{PortFailure, PortResult};

/// Contract version for [`MessagingPort`] payloads and capabilities.
pub const MESSAGING_PORT_CONTRACT_VERSION_V1: u16 = CONTRACT_VERSION_V1;
/// Upper bound for channel names in [`ChannelRef`].
pub const MAX_CHANNEL_NAME_BYTES: usize = 128;
/// Upper bound for thread/topic keys in [`ThreadKey`].
pub const MAX_THREAD_KEY_BYTES: usize = 256;
/// Upper bound for sender identifiers in [`InboundMessage`].
pub const MAX_SENDER_ID_BYTES: usize = 256;
/// Upper bound for direct-message recipient lists.
pub const MAX_DIRECT_RECIPIENTS: usize = 32;
/// Upper bound for reaction emoji shortnames.
pub const MAX_REACTION_EMOJI_BYTES: usize = 64;
/// Upper bound for cursor tokens in [`MessageCursor`].
pub const MAX_CURSOR_BYTES: usize = 512;

/// Provider-neutral message destination (named channel/stream/room or direct message).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelRef {
    Channel { name: BoundedText },
    Direct { recipients: Vec<BoundedText> },
}

impl ChannelRef {
    /// Construct a validated channel/stream/room destination.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when `name` is empty, oversized, or
    /// contains control characters.
    pub fn channel(name: impl Into<String>) -> PortResult<Self> {
        let raw = name.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_channel",
                "channel.name",
                "channel name must be non-empty single-line text",
            )));
        }
        let bounded = BoundedText::new(trimmed.to_owned(), MAX_CHANNEL_NAME_BYTES, "channel.name")?;
        Ok(Self::Channel { name: bounded })
    }

    /// Construct a validated direct-message destination.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when `recipients` is empty, exceeds
    /// [`MAX_DIRECT_RECIPIENTS`], or contains invalid entries.
    pub fn direct(recipients: Vec<String>) -> PortResult<Self> {
        if recipients.is_empty() || recipients.len() > MAX_DIRECT_RECIPIENTS {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_direct_recipients",
                "channel.recipients",
                "direct message requires between 1 and 32 recipients",
            )));
        }
        let mut bounded = Vec::with_capacity(recipients.len());
        for recipient in recipients {
            let trimmed = recipient.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(PortFailure::Domain(Diagnostic::new(
                    "invalid_recipient",
                    "channel.recipients",
                    "direct recipient must be non-empty single-line text",
                )));
            }
            bounded.push(BoundedText::new(
                trimmed.to_owned(),
                MAX_SENDER_ID_BYTES,
                "channel.recipients",
            )?);
        }
        Ok(Self::Direct {
            recipients: bounded,
        })
    }

    /// Return the channel name when this is a named channel/stream/room.
    #[must_use]
    pub fn channel_name(&self) -> Option<&str> {
        match self {
            Self::Channel { name } => Some(name.as_str()),
            Self::Direct { .. } => None,
        }
    }

    /// Return `true` when this destination is a direct message.
    #[must_use]
    pub const fn is_direct(&self) -> bool {
        matches!(self, Self::Direct { .. })
    }
}

/// Provider-neutral thread or topic key within a channel.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ThreadKey(BoundedText);

impl ThreadKey {
    /// Construct a validated single-line thread/topic key.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when empty, oversized, or containing control chars.
    pub fn new(value: impl Into<String>) -> PortResult<Self> {
        let raw = value.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_thread_key",
                "thread",
                "thread key must be non-empty single-line text",
            )));
        }
        let bounded = BoundedText::new(trimmed.to_owned(), MAX_THREAD_KEY_BYTES, "thread")?;
        Ok(Self(bounded))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Capabilities declared by a [`MessagingPort`] implementation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessagingCapabilities {
    pub contract_version: u16,
    pub supports_topics: bool,
    pub supports_edit: bool,
    pub supports_reactions: bool,
    pub supports_long_poll: bool,
    pub supports_direct_messages: bool,
    pub max_message_bytes: usize,
    pub max_topic_bytes: usize,
}

impl MessagingCapabilities {
    /// Validate that an [`OutboundMessage`] is supported by these capabilities
    /// before any external effect is attempted.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] if the capability is unsupported or a
    /// byte bound is exceeded.
    pub fn check_post(&self, msg: &OutboundMessage) -> PortResult<()> {
        if msg.channel.is_direct() && !self.supports_direct_messages {
            return Err(unsupported_capability(
                "messaging.direct_messages",
                "provider does not support direct messages",
            ));
        }
        if let Some(thread) = &msg.thread {
            if !self.supports_topics {
                return Err(unsupported_capability(
                    "messaging.topics",
                    "provider does not support topics or threads",
                ));
            }
            if thread.as_str().len() > self.max_topic_bytes {
                return Err(PortFailure::Domain(Diagnostic::new(
                    "topic_bound_exceeded",
                    "outbound.thread",
                    "thread/topic exceeds provider max_topic_bytes",
                )));
            }
        }
        check_body_bounds(&msg.body, self.max_message_bytes, "outbound.body")
    }

    /// Validate that an `edit` operation is supported before external effects.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when editing is unsupported or `body` is invalid.
    pub fn check_edit(&self, id: &ExternalRef, body: &str) -> PortResult<()> {
        if !self.supports_edit {
            return Err(unsupported_capability(
                "messaging.edit",
                "provider does not support editing messages",
            ));
        }
        id.validate()?;
        check_body_bounds(body, self.max_message_bytes, "edit.body")
    }

    /// Validate that a `react` operation is supported before external effects.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when reactions are unsupported or `emoji` is invalid.
    pub fn check_react(&self, id: &ExternalRef, emoji: &str) -> PortResult<()> {
        if !self.supports_reactions {
            return Err(unsupported_capability(
                "messaging.reactions",
                "provider does not support message reactions",
            ));
        }
        id.validate()?;
        let trimmed = emoji.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_REACTION_EMOJI_BYTES
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_reaction_emoji",
                "react.emoji",
                "emoji must be bounded ASCII `[A-Za-z0-9_+-]`",
            )));
        }
        Ok(())
    }

    /// Validate that a `poll` request is supported before external effects.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when `limit == 0`, cursor is invalid, or
    /// long-poll was requested on a provider with `supports_long_poll == false`.
    pub fn check_poll(&self, cursor: Option<&MessageCursor>, limit: usize) -> PortResult<()> {
        if limit == 0 {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_poll_limit",
                "poll.limit",
                "poll limit must be at least 1",
            )));
        }
        if let Some(cur) = cursor {
            cur.validate()?;
            if cur.long_poll && !self.supports_long_poll {
                return Err(unsupported_capability(
                    "messaging.long_poll",
                    "provider does not support long-polling",
                ));
            }
        }
        Ok(())
    }
}

fn check_body_bounds(body: &str, max_bytes: usize, field: &'static str) -> PortResult<()> {
    if body.trim().is_empty() {
        return Err(PortFailure::Domain(Diagnostic::new(
            "empty_message_body",
            field,
            "message body must not be empty",
        )));
    }
    if body.len() > max_bytes {
        return Err(PortFailure::Domain(Diagnostic::new(
            "message_bound_exceeded",
            field,
            "message body exceeds provider max_message_bytes",
        )));
    }
    Ok(())
}

fn unsupported_capability(field: &'static str, message: &'static str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new("unsupported_capability", field, message))
}

/// Provider-neutral outbound message submitted to [`MessagingPort::post`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub channel: ChannelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadKey>,
    pub body: String,
}

impl OutboundMessage {
    /// Construct a channel message with an optional thread/topic key.
    #[must_use]
    pub fn new(channel: ChannelRef, thread: Option<ThreadKey>, body: impl Into<String>) -> Self {
        Self {
            channel,
            thread,
            body: body.into(),
        }
    }
}

/// Provider-neutral inbound message returned by [`MessagingPort::poll`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InboundMessage {
    pub id: ExternalRef,
    pub sender_id: BoundedText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_display: Option<String>,
    pub channel: ChannelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadKey>,
    pub body: String,
    pub timestamp_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<i64>,
}

/// Receipt returned by [`MessagingPort::post`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageReceipt {
    pub id: ExternalRef,
    pub channel: ChannelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadKey>,
}

/// Opaque, bounded provider polling cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
    pub position: String,
    #[serde(default)]
    pub long_poll: bool,
}

impl MessageCursor {
    /// Construct a bounded cursor.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] when `queue_id` or `position` exceeds bounds.
    pub fn new(
        queue_id: Option<String>,
        position: impl Into<String>,
        long_poll: bool,
    ) -> PortResult<Self> {
        let cursor = Self {
            queue_id,
            position: position.into(),
            long_poll,
        };
        cursor.validate()?;
        Ok(cursor)
    }

    /// Validate cursor field bounds.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] if any cursor field exceeds [`MAX_CURSOR_BYTES`]
    /// or contains control characters.
    pub fn validate(&self) -> PortResult<()> {
        if self.position.is_empty()
            || self.position.len() > MAX_CURSOR_BYTES
            || self.position.chars().any(char::is_control)
        {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_cursor",
                "cursor.position",
                "cursor position must be bounded single-line text",
            )));
        }
        if let Some(queue_id) = &self.queue_id
            && (queue_id.is_empty()
                || queue_id.len() > MAX_CURSOR_BYTES
                || queue_id.chars().any(char::is_control))
        {
            return Err(PortFailure::Domain(Diagnostic::new(
                "invalid_cursor",
                "cursor.queue_id",
                "cursor queue_id must be bounded single-line text",
            )));
        }
        Ok(())
    }
}

/// Batch of inbound messages returned by [`MessagingPort::poll`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PollBatch {
    pub messages: Vec<InboundMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<MessageCursor>,
    #[serde(default)]
    pub reregistered: bool,
}

/// Versioned, provider-neutral messaging adapter port.
///
/// Implementations must check [`Self::capabilities`] before performing any
/// external effect and fail closed with [`PortFailure::Domain`] when an
/// operation or payload exceeds declared capabilities.
pub trait MessagingPort {
    /// Declared static capabilities and byte bounds for this provider instance.
    fn capabilities(&self) -> MessagingCapabilities;

    /// Post an outbound message to a channel/topic or direct recipient list.
    ///
    /// # Errors
    /// Returns [`PortFailure`] on capability denial, bound violation, or transport failure.
    fn post(&mut self, msg: &OutboundMessage) -> PortResult<MessageReceipt>;

    /// Edit a previously posted message identified by its provider [`ExternalRef`].
    ///
    /// # Errors
    /// Returns [`PortFailure`] if editing is unsupported, `id` is invalid, or delivery fails.
    fn edit(&mut self, id: &ExternalRef, body: &str) -> PortResult<()>;

    /// Add a reaction to a message identified by its provider [`ExternalRef`].
    ///
    /// # Errors
    /// Returns [`PortFailure`] if reactions are unsupported, `id` is invalid, or delivery fails.
    fn react(&mut self, id: &ExternalRef, emoji: &str) -> PortResult<()>;

    /// Poll for up to `limit` inbound messages starting from `cursor`.
    ///
    /// # Errors
    /// Returns [`PortFailure`] on unsupported long-poll, invalid cursor, or transport failure.
    fn poll(&mut self, cursor: Option<&MessageCursor>, limit: usize) -> PortResult<PollBatch>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limited_caps() -> MessagingCapabilities {
        MessagingCapabilities {
            contract_version: MESSAGING_PORT_CONTRACT_VERSION_V1,
            supports_topics: false,
            supports_edit: false,
            supports_reactions: false,
            supports_long_poll: false,
            supports_direct_messages: false,
            max_message_bytes: 512,
            max_topic_bytes: 60,
        }
    }

    #[test]
    fn unsupported_capabilities_fail_closed_before_effects() {
        let caps = limited_caps();
        let ch = ChannelRef::channel("kiln-claims").unwrap_or_else(|_| unreachable!());
        let dm = ChannelRef::direct(vec!["alice@onix.dev".to_owned()])
            .unwrap_or_else(|_| unreachable!());
        let topic = ThreadKey::new("OnixResearch/kiln .").unwrap_or_else(|_| unreachable!());
        let ext = ExternalRef::new("provider", "message", "1").unwrap_or_else(|_| unreachable!());

        let with_topic = OutboundMessage::new(ch.clone(), Some(topic), "hello");
        assert!(matches!(
            caps.check_post(&with_topic),
            Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
        ));

        let with_dm = OutboundMessage::new(dm, None, "hello");
        assert!(matches!(
            caps.check_post(&with_dm),
            Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
        ));

        assert!(matches!(
            caps.check_edit(&ext, "updated"),
            Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
        ));

        assert!(matches!(
            caps.check_react(&ext, "check"),
            Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
        ));

        let long_poll_cur = MessageCursor::new(None, "0", true).unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            caps.check_poll(Some(&long_poll_cur), 10),
            Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
        ));

        let oversized = OutboundMessage::new(ch, None, "x".repeat(513));
        assert!(matches!(
            caps.check_post(&oversized),
            Err(PortFailure::Domain(ref d)) if d.code == "message_bound_exceeded"
        ));
    }

    #[test]
    fn full_capabilities_admit_valid_messages_and_reject_invalid_inputs() {
        let caps = MessagingCapabilities {
            contract_version: MESSAGING_PORT_CONTRACT_VERSION_V1,
            supports_topics: true,
            supports_edit: true,
            supports_reactions: true,
            supports_long_poll: true,
            supports_direct_messages: true,
            max_message_bytes: 10_000,
            max_topic_bytes: 60,
        };
        let ch = ChannelRef::channel("kiln-claims").unwrap_or_else(|_| unreachable!());
        let topic = ThreadKey::new("OnixResearch/kiln .").unwrap_or_else(|_| unreachable!());
        let ext = ExternalRef::new("provider", "message", "42").unwrap_or_else(|_| unreachable!());

        assert!(
            caps.check_post(&OutboundMessage::new(ch.clone(), Some(topic), "hi"))
                .is_ok()
        );
        assert!(caps.check_edit(&ext, "edited").is_ok());
        assert!(caps.check_react(&ext, "check").is_ok());
        assert!(caps.check_poll(None, 25).is_ok());

        // Oversized topic still fails closed.
        let long_topic = ThreadKey::new("t".repeat(61)).unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            caps.check_post(&OutboundMessage::new(ch, Some(long_topic), "hi")),
            Err(PortFailure::Domain(ref d)) if d.code == "topic_bound_exceeded"
        ));
        assert!(caps.check_poll(None, 0).is_err());
        assert!(caps.check_react(&ext, "bad emoji!").is_err());
    }
}
