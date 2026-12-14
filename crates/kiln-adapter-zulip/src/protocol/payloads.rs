//! Decoded Zulip message/event structs and ExternalRef conversions.

/// Receipt returned by `POST /api/v1/messages`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SendMessageResponse {
    pub id: u64,
}

/// Decoded Zulip message target (stream or direct message recipients).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageRecipient {
    Stream { stream: String, topic: String },
    Direct { recipients: Vec<String> },
}

/// Decoded Zulip message from `/api/v1/messages` or `/api/v1/events`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
    fn stream_fields(&self) -> Option<(&str, &str)> {
        match &self.recipient {
            MessageRecipient::Stream { stream, topic, .. } => {
                Some((stream.as_str(), topic.as_str()))
            }
            MessageRecipient::Direct { .. } => None,
        }
    }

    /// Stream name if this message was sent to a stream.
    #[must_use]
    pub fn stream_name(&self) -> Option<&str> {
        self.stream_fields().map(|(stream, _)| stream)
    }

    /// Topic name if this message was sent to a stream.
    #[must_use]
    pub fn topic(&self) -> Option<&str> {
        self.stream_fields().map(|(_, topic)| topic)
    }

    /// Project this Zulip message into a provider-neutral [`kiln_provider_api::messaging::InboundMessage`].
    ///
    /// # Errors
    /// Returns [`super::ZulipError::MalformedResponse`] if any field violates `kiln-provider-api` bounds.
    pub fn to_inbound_message(
        &self,
        event_sequence: Option<i64>,
    ) -> Result<kiln_provider_api::messaging::InboundMessage, super::wire::ZulipError> {
        let id = zulip_message_external_ref(self.id)?;
        let sender_id = kiln_types::BoundedText::new(
            self.sender_email.clone(),
            kiln_provider_api::messaging::MAX_SENDER_ID_BYTES,
            "sender_id",
        )
        .map_err(|diag| super::wire::ZulipError::MalformedResponse {
            detail: diag.message,
        })?;
        let (channel, thread) = match &self.recipient {
            MessageRecipient::Stream { stream, topic } => {
                let channel = kiln_provider_api::messaging::ChannelRef::channel(stream.clone())
                    .map_err(|err| super::wire::ZulipError::MalformedResponse {
                        detail: format!("invalid stream channel: {err:?}"),
                    })?;
                let thread = if topic.trim().is_empty() {
                    None
                } else {
                    Some(
                        kiln_provider_api::messaging::ThreadKey::new(topic.clone()).map_err(
                            |err| super::wire::ZulipError::MalformedResponse {
                                detail: format!("invalid stream topic: {err:?}"),
                            },
                        )?,
                    )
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
                    kiln_provider_api::messaging::ChannelRef::direct(list).map_err(|err| {
                        super::wire::ZulipError::MalformedResponse {
                            detail: format!("invalid direct recipients: {err:?}"),
                        }
                    })?;
                (channel, None)
            }
        };
        let sender_display =
            (!self.sender_full_name.trim().is_empty()).then(|| self.sender_full_name.clone());
        Ok(kiln_provider_api::messaging::InboundMessage {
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
/// Returns [`super::ZulipError::InvalidInput`] if `message_id == 0`.
pub fn zulip_message_external_ref(
    message_id: u64,
) -> Result<kiln_types::ExternalRef, super::wire::ZulipError> {
    if message_id == 0 {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    kiln_types::ExternalRef::new("zulip", "message", &message_id.to_string()).map_err(|diag| {
        super::wire::ZulipError::InvalidInput {
            field: "message_id",
            detail: diag.message,
        }
    })
}

/// Validate and extract the numeric Zulip message ID from a provider [`kiln_types::ExternalRef`].
///
/// # Errors
/// Returns [`kiln_provider_api::PortFailure::Domain`] when the reference is not a valid Zulip message ID.
pub fn parse_zulip_message_id(
    id: &kiln_types::ExternalRef,
) -> Result<u64, kiln_provider_api::PortFailure> {
    id.validate()?;
    if id.provider_namespace.as_str() != "zulip" || id.native_kind.as_str() != "message" {
        return Err(kiln_provider_api::PortFailure::Domain(
            kiln_types::Diagnostic::new(
                "foreign_external_ref",
                "id",
                "expected ExternalRef with namespace `zulip` and kind `message`",
            ),
        ));
    }
    let parsed = id.native_id.as_str().parse::<u64>().map_err(|_| {
        kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
            "invalid_zulip_message_id",
            "id.native_id",
            "zulip message id must be an unsigned integer",
        ))
    })?;
    if parsed == 0 {
        return Err(kiln_provider_api::PortFailure::Domain(
            kiln_types::Diagnostic::new(
                "invalid_zulip_message_id",
                "id.native_id",
                "zulip message id must be positive",
            ),
        ));
    }
    Ok(parsed)
}

/// Decoded response from `GET /api/v1/messages`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FetchMessagesResponse {
    pub messages: Vec<ZulipMessage>,
    pub found_newest: bool,
    pub found_oldest: bool,
}

const fn default_none_u64() -> Option<u64> {
    None
}

/// Decoded response from `POST /api/v1/register`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RegisterQueueResponse {
    pub queue_id: String,
    pub last_event_id: i64,
    #[serde(default = "default_none_u64", skip_serializing_if = "Option::is_none")]
    pub max_message_id: Option<u64>,
}

/// Decoded event from `GET /api/v1/events`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EventsResponse {
    pub events: Vec<ZulipEvent>,
}
