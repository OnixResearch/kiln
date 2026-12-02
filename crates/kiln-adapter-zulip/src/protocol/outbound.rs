//! Pure Zulip REST API v1 request encoders for messages and reactions.

/// Encode `POST /api/v1/messages` for a stream/channel message.
///
/// # Errors
/// Returns [`super::ZulipError::InvalidInput`] or [`super::ZulipError::PayloadTooLarge`] on bound violations.
pub fn encode_send_stream_message(
    stream: &str,
    topic: &str,
    content: &str,
    limits: &crate::settings::LimitsConfig,
    topics: &crate::settings::TopicFormattingConfig,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    let stream_trimmed = stream.trim();
    if stream_trimmed.is_empty() || stream_trimmed.chars().any(char::is_control) {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "stream",
            detail: "stream must be non-empty single-line text".to_owned(),
        });
    }
    let topic_trimmed = topic.trim();
    if topic_trimmed.is_empty() || topic_trimmed.chars().any(char::is_control) {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "topic",
            detail: "topic must be non-empty single-line text".to_owned(),
        });
    }
    if topic_trimmed.len() > usize::from(topics.max_topic_bytes) {
        return Err(super::wire::ZulipError::PayloadTooLarge {
            field: "topic",
            actual: topic_trimmed.len(),
            max: usize::from(topics.max_topic_bytes),
        });
    }
    validate_content(content, limits)?;
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Post,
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
/// Returns [`super::ZulipError`] when recipients are empty or content exceeds bounds.
pub fn encode_send_direct_message(
    to_emails: &[String],
    content: &str,
    limits: &crate::settings::LimitsConfig,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    if to_emails.is_empty() {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "to",
            detail: "direct message requires at least one recipient".to_owned(),
        });
    }
    for email in to_emails {
        if email.trim().is_empty() || !email.contains('@') {
            return Err(super::wire::ZulipError::InvalidInput {
                field: "to",
                detail: "recipient must be a valid email address".to_owned(),
            });
        }
    }
    validate_content(content, limits)?;
    let to_json =
        serde_json::to_string(to_emails).map_err(|err| super::wire::ZulipError::InvalidInput {
            field: "to",
            detail: err.to_string(),
        })?;
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Post,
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
/// Returns [`super::ZulipError`] when neither content nor topic is supplied or bounds fail.
pub fn encode_edit_message(
    message_id: u64,
    new_content: Option<&str>,
    new_topic: Option<&str>,
    limits: &crate::settings::LimitsConfig,
    topics: &crate::settings::TopicFormattingConfig,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    if message_id == 0 {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    if new_content.is_none() && new_topic.is_none() {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "edit",
            detail: "at least one of content or topic must be provided".to_owned(),
        });
    }
    let mut fields = Vec::with_capacity(2);
    if let Some(topic) = new_topic {
        let trimmed = topic.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(super::wire::ZulipError::InvalidInput {
                field: "topic",
                detail: "topic must be non-empty single-line text".to_owned(),
            });
        }
        if trimmed.len() > usize::from(topics.max_topic_bytes) {
            return Err(super::wire::ZulipError::PayloadTooLarge {
                field: "topic",
                actual: trimmed.len(),
                max: usize::from(topics.max_topic_bytes),
            });
        }
        fields.push(("topic".to_owned(), trimmed.to_owned()));
    }
    if let Some(content) = new_content {
        validate_content(content, limits)?;
        fields.push(("content".to_owned(), content.to_owned()));
    }
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Patch,
        path_and_query: format!("/api/v1/messages/{message_id}"),
        form_fields: fields,
    })
}

/// Encode `GET /api/v1/messages` to fetch message history around an anchor with optional narrow.
///
/// # Errors
/// Returns [`super::ZulipError`] when anchor is empty or counts exceed `limits.max_event_batch`.
pub fn encode_fetch_messages(
    anchor: &str,
    num_before: u32,
    num_after: u32,
    narrow: &[super::wire::NarrowTerm],
    limits: &crate::settings::LimitsConfig,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    let anchor_trimmed = anchor.trim();
    if anchor_trimmed.is_empty() || anchor_trimmed.chars().any(char::is_control) {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "anchor",
            detail: "anchor must be non-empty".to_owned(),
        });
    }
    let total = u64::from(num_before).saturating_add(u64::from(num_after));
    if total > u64::from(limits.max_event_batch) {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "num_before/num_after",
            detail: format!(
                "requested message count exceeds max_event_batch ({})",
                limits.max_event_batch
            ),
        });
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("anchor", anchor_trimmed);
    query.append_pair("num_before", &num_before.to_string());
    query.append_pair("num_after", &num_after.to_string());
    query.append_pair("apply_markdown", "false");
    if !narrow.is_empty() {
        let encoded_narrow =
            serde_json::to_string(narrow).map_err(|err| super::wire::ZulipError::InvalidInput {
                field: "narrow",
                detail: err.to_string(),
            })?;
        query.append_pair("narrow", &encoded_narrow);
    }
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Get,
        path_and_query: format!("/api/v1/messages?{}", query.finish()),
        form_fields: Vec::new(),
    })
}

/// Encode `POST /api/v1/messages/{id}/reactions` to add an emoji reaction.
///
/// # Errors
/// Returns [`super::ZulipError::InvalidInput`] for zero message ID or invalid emoji name.
pub fn encode_add_reaction(
    message_id: u64,
    emoji_name: &str,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    encode_reaction_request(super::wire::HttpVerb::Post, message_id, emoji_name)
}

/// Encode `DELETE /api/v1/messages/{id}/reactions` to remove an emoji reaction.
///
/// # Errors
/// Returns [`super::ZulipError::InvalidInput`] for zero message ID or invalid emoji name.
pub fn encode_remove_reaction(
    message_id: u64,
    emoji_name: &str,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    encode_reaction_request(super::wire::HttpVerb::Delete, message_id, emoji_name)
}

fn encode_reaction_request(
    method: super::wire::HttpVerb,
    message_id: u64,
    emoji_name: &str,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    if message_id == 0 {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "message_id",
            detail: "message_id must be positive".to_owned(),
        });
    }
    let trimmed = emoji_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > super::wire::MAX_EMOJI_NAME_BYTES
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
    {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "emoji_name",
            detail: "emoji_name must be bounded ASCII `[A-Za-z0-9_+-]`".to_owned(),
        });
    }
    Ok(super::wire::EncodedZulipRequest {
        method,
        path_and_query: format!("/api/v1/messages/{message_id}/reactions"),
        form_fields: vec![("emoji_name".to_owned(), trimmed.to_owned())],
    })
}

fn validate_content(
    content: &str,
    limits: &crate::settings::LimitsConfig,
) -> Result<(), super::wire::ZulipError> {
    if content.trim().is_empty() {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "content",
            detail: "message content must not be empty".to_owned(),
        });
    }
    if content.len() > usize::from(limits.max_message_bytes) {
        return Err(super::wire::ZulipError::PayloadTooLarge {
            field: "content",
            actual: content.len(),
            max: usize::from(limits.max_message_bytes),
        });
    }
    Ok(())
}
