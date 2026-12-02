//! Pure Zulip REST API v1 JSON response decoders.

/// Decode a `POST /api/v1/messages` JSON envelope.
///
/// # Errors
/// Returns [`super::ZulipError::MalformedResponse`] when `id` is missing or invalid.
pub fn decode_send_message_response(
    value: &serde_json::Value,
) -> Result<super::payloads::SendMessageResponse, super::wire::ZulipError> {
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "send message response missing numeric `id`".to_owned(),
        })?;
    Ok(super::payloads::SendMessageResponse { id })
}

/// Decode a `GET /api/v1/messages` JSON envelope.
///
/// # Errors
/// Returns [`super::ZulipError::MalformedResponse`] on schema mismatch.
pub fn decode_fetch_messages_response(
    value: &serde_json::Value,
    max_batch: u32,
) -> Result<super::payloads::FetchMessagesResponse, super::wire::ZulipError> {
    let max_items =
        usize::try_from(max_batch).map_err(|_| super::wire::ZulipError::InvalidInput {
            field: "max_batch",
            detail: "max_batch exceeds addressable range".to_owned(),
        })?;
    let raw_messages = value
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "fetch messages response missing `messages` array".to_owned(),
        })?;
    if raw_messages.len() > max_items {
        return Err(super::wire::ZulipError::MalformedResponse {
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
    let has_newest = value
        .get("found_newest")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let has_oldest = value
        .get("found_oldest")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(super::payloads::FetchMessagesResponse {
        messages,
        found_newest: has_newest,
        found_oldest: has_oldest,
    })
}

/// Decode a `POST /api/v1/register` JSON envelope.
///
/// # Errors
/// Returns [`super::ZulipError::MalformedResponse`] when `queue_id` or `last_event_id` is absent.
pub fn decode_register_queue_response(
    value: &serde_json::Value,
) -> Result<super::payloads::RegisterQueueResponse, super::wire::ZulipError> {
    let queue_id = value
        .get("queue_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= super::wire::MAX_QUEUE_ID_BYTES)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "register response missing valid `queue_id`".to_owned(),
        })?
        .to_owned();
    let last_event_id = value
        .get("last_event_id")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "register response missing numeric `last_event_id`".to_owned(),
        })?;
    let max_message_id = value
        .get("max_message_id")
        .and_then(serde_json::Value::as_u64);
    Ok(super::payloads::RegisterQueueResponse {
        queue_id,
        last_event_id,
        max_message_id,
    })
}

/// Decode a `GET /api/v1/events` JSON envelope.
///
/// # Errors
/// Returns [`super::ZulipError::MalformedResponse`] when `events` is absent or exceeds `max_batch`.
pub fn decode_events_response(
    value: &serde_json::Value,
    max_batch: u32,
) -> Result<super::payloads::EventsResponse, super::wire::ZulipError> {
    let max_items =
        usize::try_from(max_batch).map_err(|_| super::wire::ZulipError::InvalidInput {
            field: "max_batch",
            detail: "max_batch exceeds addressable range".to_owned(),
        })?;
    let raw_events = value
        .get("events")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "events response missing `events` array".to_owned(),
        })?;
    if raw_events.len() > max_items {
        return Err(super::wire::ZulipError::MalformedResponse {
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
    Ok(super::payloads::EventsResponse { events })
}

fn decode_zulip_event(
    raw: &serde_json::Value,
) -> Result<super::payloads::ZulipEvent, super::wire::ZulipError> {
    let id = raw
        .get("id")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "event missing numeric `id`".to_owned(),
        })?;
    let event_type = raw
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "event missing string `type`".to_owned(),
        })?;
    match event_type {
        "message" => {
            let raw_msg =
                raw.get("message")
                    .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
                        detail: "message event missing `message` object".to_owned(),
                    })?;
            let message = decode_zulip_message(raw_msg)?;
            Ok(super::payloads::ZulipEvent::Message { id, message })
        }
        "reaction" => decode_reaction_event(id, raw),
        "heartbeat" => Ok(super::payloads::ZulipEvent::Heartbeat { id }),
        other => Ok(super::payloads::ZulipEvent::Other {
            id,
            event_type: other.to_owned(),
        }),
    }
}

fn decode_reaction_event(
    id: i64,
    raw: &serde_json::Value,
) -> Result<super::payloads::ZulipEvent, super::wire::ZulipError> {
    let op = raw
        .get("op")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("add")
        .to_owned();
    let message_id = raw
        .get("message_id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "reaction event missing numeric `message_id`".to_owned(),
        })?;
    let emoji_name = raw
        .get("emoji_name")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "reaction event missing string `emoji_name`".to_owned(),
        })?
        .to_owned();
    let user_id = raw
        .get("user_id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Ok(super::payloads::ZulipEvent::Reaction {
        id,
        op,
        message_id,
        emoji_name,
        user_id,
    })
}

fn decode_zulip_message(
    raw: &serde_json::Value,
) -> Result<super::payloads::ZulipMessage, super::wire::ZulipError> {
    let id = raw
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "message missing numeric `id`".to_owned(),
        })?;
    let sender_id = raw
        .get("sender_id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let sender_email = raw
        .get("sender_email")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "message missing string `sender_email`".to_owned(),
        })?
        .to_owned();
    let sender_full_name = raw
        .get("sender_full_name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let content = raw
        .get("content")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
            detail: "message missing string `content`".to_owned(),
        })?
        .to_owned();
    let timestamp = raw
        .get("timestamp")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let recipient = decode_message_recipient(raw, &sender_email)?;
    Ok(super::payloads::ZulipMessage {
        id,
        sender_id,
        sender_email,
        sender_full_name,
        recipient,
        content,
        timestamp,
    })
}

fn decode_message_recipient(
    raw: &serde_json::Value,
    sender_email: &str,
) -> Result<super::payloads::MessageRecipient, super::wire::ZulipError> {
    let msg_type = raw
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("stream");
    match msg_type {
        "stream" => {
            let stream = raw
                .get("display_recipient")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| super::wire::ZulipError::MalformedResponse {
                    detail: "stream message missing string `display_recipient`".to_owned(),
                })?
                .to_owned();
            let topic = raw
                .get("subject")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            Ok(super::payloads::MessageRecipient::Stream { stream, topic })
        }
        "private" | "direct" => {
            let recipients = raw
                .get("display_recipient")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|u| {
                            u.get("email")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| vec![sender_email.to_owned()]);
            Ok(super::payloads::MessageRecipient::Direct { recipients })
        }
        other => Err(super::wire::ZulipError::MalformedResponse {
            detail: format!("unsupported message type `{other}`"),
        }),
    }
}
