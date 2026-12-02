//! Provider-neutral versioned messaging port (`MessagingPort`).
//!
//! Defines generic channel/thread/message/cursor/capability types shared across
//! chat and coordination backends (such as Zulip, NNTP/swarm-news, Slack,
//! Matrix, or Discord) without importing any provider-specific wire types.
//!
//! Unsupported capabilities and out-of-bound payloads MUST fail closed with
//! [`crate::PortFailure::Domain`] before any external side effect is attempted.

/// Contract version for [`crate::spi::relay::MessagingPort`] payloads and capabilities.
pub const MESSAGING_PORT_CONTRACT_VERSION_V1: u16 = kiln_core::types::CONTRACT_VERSION_V1;
/// Upper bound for channel names in [`ChannelRef`].
pub const MAX_CHANNEL_NAME_BYTES: usize = 128;
/// Upper bound for thread/topic keys in [`ThreadKey`].
pub const MAX_THREAD_KEY_BYTES: usize = 256;
/// Upper bound for sender identifiers in [`crate::spi::relay::InboundMessage`].
pub const MAX_SENDER_ID_BYTES: usize = 256;
/// Upper bound for direct-message recipient lists.
pub const MAX_DIRECT_RECIPIENTS: usize = 32;
/// Upper bound for reaction emoji shortnames.
pub const MAX_REACTION_EMOJI_BYTES: usize = 64;
/// Upper bound for cursor tokens in [`crate::spi::relay::MessageCursor`].
pub const MAX_CURSOR_BYTES: usize = 512;

/// Provider-neutral message destination (named channel/stream/room or direct message).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelRef {
    Channel {
        name: kiln_core::types::BoundedText,
    },
    Direct {
        recipients: Vec<kiln_core::types::BoundedText>,
    },
}

impl ChannelRef {
    /// Construct a validated channel/stream/room destination.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when `name` is empty, oversized, or
    /// contains control characters.
    pub fn channel(name: impl Into<String>) -> crate::PortResult<Self> {
        let raw = name.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_channel",
                    "channel.name",
                    "channel name must be non-empty single-line text",
                ),
            ));
        }
        let bounded = kiln_core::types::BoundedText::new(
            trimmed.to_owned(),
            MAX_CHANNEL_NAME_BYTES,
            "channel.name",
        )?;
        Ok(Self::Channel { name: bounded })
    }

    /// Construct a validated direct-message destination.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when `recipients` is empty, exceeds
    /// [`MAX_DIRECT_RECIPIENTS`], or contains invalid entries.
    pub fn direct(recipients: Vec<String>) -> crate::PortResult<Self> {
        if recipients.is_empty() || recipients.len() > MAX_DIRECT_RECIPIENTS {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_direct_recipients",
                    "channel.recipients",
                    "direct message requires between 1 and 32 recipients",
                ),
            ));
        }
        let mut bounded = Vec::with_capacity(recipients.len());
        for recipient in recipients {
            let trimmed = recipient.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(crate::PortFailure::Domain(
                    kiln_core::types::Diagnostic::new(
                        "invalid_recipient",
                        "channel.recipients",
                        "direct recipient must be non-empty single-line text",
                    ),
                ));
            }
            bounded.push(kiln_core::types::BoundedText::new(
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
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ThreadKey(kiln_core::types::BoundedText);

impl ThreadKey {
    /// Construct a validated single-line thread/topic key.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when empty, oversized, or containing control chars.
    pub fn new(value: impl Into<String>) -> crate::PortResult<Self> {
        let raw = value.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_thread_key",
                    "thread",
                    "thread key must be non-empty single-line text",
                ),
            ));
        }
        let bounded =
            kiln_core::types::BoundedText::new(trimmed.to_owned(), MAX_THREAD_KEY_BYTES, "thread")?;
        Ok(Self(bounded))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Capabilities declared by a [`crate::spi::relay::MessagingPort`] implementation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
    /// Validate that an [`crate::spi::relay::OutboundMessage`] is supported by these capabilities
    /// before any external effect is attempted.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] if the capability is unsupported or a
    /// byte bound is exceeded.
    pub fn check_post(&self, msg: &crate::spi::relay::OutboundMessage) -> crate::PortResult<()> {
        if msg.channel.is_direct() && !self.supports_direct_messages {
            return Err(crate::spi::relay::unsupported_capability(
                "messaging.direct_messages",
                "provider does not support direct messages",
            ));
        }
        if let Some(thread) = &msg.thread {
            if !self.supports_topics {
                return Err(crate::spi::relay::unsupported_capability(
                    "messaging.topics",
                    "provider does not support topics or threads",
                ));
            }
            if thread.as_str().len() > self.max_topic_bytes {
                return Err(crate::PortFailure::Domain(
                    kiln_core::types::Diagnostic::new(
                        "topic_bound_exceeded",
                        "outbound.thread",
                        "thread/topic exceeds provider max_topic_bytes",
                    ),
                ));
            }
        }
        crate::spi::relay::check_body_bounds(&msg.body, self.max_message_bytes, "outbound.body")
    }

    /// Validate that an `edit` operation is supported before external effects.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when editing is unsupported or `body` is invalid.
    pub fn check_edit(
        &self,
        id: &kiln_core::types::ExternalRef,
        body: &str,
    ) -> crate::PortResult<()> {
        if !self.supports_edit {
            return Err(crate::spi::relay::unsupported_capability(
                "messaging.edit",
                "provider does not support editing messages",
            ));
        }
        id.validate()?;
        crate::spi::relay::check_body_bounds(body, self.max_message_bytes, "edit.body")
    }

    /// Validate that a `react` operation is supported before external effects.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when reactions are unsupported or `emoji` is invalid.
    pub fn check_react(
        &self,
        id: &kiln_core::types::ExternalRef,
        emoji: &str,
    ) -> crate::PortResult<()> {
        if !self.supports_reactions {
            return Err(crate::spi::relay::unsupported_capability(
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
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_reaction_emoji",
                    "react.emoji",
                    "emoji must be bounded ASCII `[A-Za-z0-9_+-]`",
                ),
            ));
        }
        Ok(())
    }

    /// Validate that a `poll` request is supported before external effects.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when `limit == 0`, cursor is invalid, or
    /// long-poll was requested on a provider with `supports_long_poll == false`.
    pub fn check_poll(
        &self,
        cursor: Option<&crate::spi::relay::MessageCursor>,
        limit: impl kiln_core::types::ByteBound,
    ) -> crate::PortResult<()> {
        if !kiln_core::types::is_nonzero_bound(limit) {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_poll_limit",
                    "poll.limit",
                    "poll limit must be at least 1",
                ),
            ));
        }
        if let Some(cur) = cursor {
            cur.validate()?;
            if cur.long_poll && !self.supports_long_poll {
                return Err(crate::spi::relay::unsupported_capability(
                    "messaging.long_poll",
                    "provider does not support long-polling",
                ));
            }
        }
        Ok(())
    }
}
