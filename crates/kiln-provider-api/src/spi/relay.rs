/// Provider-neutral outbound message submitted to [`MessagingPort::post`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OutboundMessage {
    pub channel: crate::spi::chat::ChannelRef,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread: Option<crate::spi::chat::ThreadKey>,
    pub body: String,
}

impl OutboundMessage {
    /// Construct a channel message with an optional thread/topic key.
    #[must_use]
    pub fn new(
        channel: crate::spi::chat::ChannelRef,
        thread: Option<crate::spi::chat::ThreadKey>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            channel,
            thread,
            body: body.into(),
        }
    }
}

/// Provider-neutral inbound message returned by [`MessagingPort::poll`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InboundMessage {
    pub id: kiln_core::types::ExternalRef,
    pub sender_id: kiln_core::types::BoundedText,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_display: Option<String>,
    pub channel: crate::spi::chat::ChannelRef,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread: Option<crate::spi::chat::ThreadKey>,
    pub body: String,
    pub timestamp_secs: u64,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub event_sequence: Option<i64>,
}

/// Receipt returned by [`MessagingPort::post`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MessageReceipt {
    pub id: kiln_core::types::ExternalRef,
    pub channel: crate::spi::chat::ChannelRef,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread: Option<crate::spi::chat::ThreadKey>,
}

/// Opaque, bounded provider polling cursor.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MessageCursor {
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub queue_id: Option<String>,
    pub position: String,
    #[serde(default = "crate::defaults::false_flag")]
    pub long_poll: bool,
}

impl MessageCursor {
    /// Construct a bounded cursor.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure::Domain`] when `queue_id` or `position` exceeds bounds.
    pub fn new(
        queue_id: Option<String>,
        position: impl Into<String>,
        long_poll: bool,
    ) -> crate::PortResult<Self> {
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
    /// Returns [`crate::PortFailure::Domain`] if any cursor field exceeds
    /// [`crate::spi::chat::MAX_CURSOR_BYTES`] or contains control characters.
    pub fn validate(&self) -> crate::PortResult<()> {
        if self.position.is_empty()
            || self.position.len() > crate::spi::chat::MAX_CURSOR_BYTES
            || self.position.chars().any(char::is_control)
        {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_cursor",
                    "cursor.position",
                    "cursor position must be bounded single-line text",
                ),
            ));
        }
        if let Some(queue_id) = &self.queue_id
            && (queue_id.is_empty()
                || queue_id.len() > crate::spi::chat::MAX_CURSOR_BYTES
                || queue_id.chars().any(char::is_control))
        {
            return Err(crate::PortFailure::Domain(
                kiln_core::types::Diagnostic::new(
                    "invalid_cursor",
                    "cursor.queue_id",
                    "cursor queue_id must be bounded single-line text",
                ),
            ));
        }
        Ok(())
    }
}

/// Batch of inbound messages returned by [`MessagingPort::poll`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PollBatch {
    pub messages: Vec<InboundMessage>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_cursor: Option<MessageCursor>,
    #[serde(default = "crate::defaults::false_flag")]
    pub reregistered: bool,
}

/// Versioned, provider-neutral messaging adapter port.
///
/// Implementations must check [`Self::capabilities`] before performing any
/// external effect and fail closed with [`crate::PortFailure::Domain`] when an
/// operation or payload exceeds declared capabilities.
pub trait MessagingPort {
    /// Declared static capabilities and byte bounds for this provider instance.
    fn capabilities(&self) -> crate::spi::chat::MessagingCapabilities;

    /// Post an outbound message to a channel/topic or direct recipient list.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure`] on capability denial, bound violation, or transport failure.
    fn post(&mut self, msg: &OutboundMessage) -> crate::PortResult<MessageReceipt>;

    /// Edit a previously posted message identified by its provider [`kiln_core::types::ExternalRef`].
    ///
    /// # Errors
    /// Returns [`crate::PortFailure`] if editing is unsupported, `id` is invalid, or delivery fails.
    fn edit(&mut self, id: &kiln_core::types::ExternalRef, body: &str) -> crate::PortResult<()>;

    /// Add a reaction to a message identified by its provider [`kiln_core::types::ExternalRef`].
    ///
    /// # Errors
    /// Returns [`crate::PortFailure`] if reactions are unsupported, `id` is invalid, or delivery fails.
    fn react(&mut self, id: &kiln_core::types::ExternalRef, emoji: &str) -> crate::PortResult<()>;

    /// Poll for up to `limit` inbound messages starting from `cursor`.
    ///
    /// # Errors
    /// Returns [`crate::PortFailure`] on unsupported long-poll, invalid cursor, or transport failure.
    fn poll(
        &mut self,
        cursor: Option<&MessageCursor>,
        limit: usize,
    ) -> crate::PortResult<PollBatch>;
}

pub(crate) fn check_body_bounds(
    body: &str,
    max_bytes: usize,
    field: &'static str,
) -> crate::PortResult<()> {
    if body.trim().is_empty() {
        return Err(crate::PortFailure::Domain(
            kiln_core::types::Diagnostic::new(
                "empty_message_body",
                field,
                "message body must not be empty",
            ),
        ));
    }
    if body.len() > max_bytes {
        return Err(crate::PortFailure::Domain(
            kiln_core::types::Diagnostic::new(
                "message_bound_exceeded",
                field,
                "message body exceeds provider max_message_bytes",
            ),
        ));
    }
    Ok(())
}

pub(crate) fn unsupported_capability(
    field: &'static str,
    message: &'static str,
) -> crate::PortFailure {
    crate::PortFailure::Domain(kiln_core::types::Diagnostic::new(
        "unsupported_capability",
        field,
        message,
    ))
}

#[cfg(test)]
mod tests;
