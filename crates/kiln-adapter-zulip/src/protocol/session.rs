//! Pure event-queue registration/polling encoders and idempotent cursor state machine.

/// Encode `POST /api/v1/register` to register a Zulip real-time event queue.
///
/// Requests raw Markdown (`apply_markdown=false`) so command parsing never has
/// to strip HTML tags.
///
/// # Errors
/// Returns [`super::ZulipError::InvalidInput`] if `event_types` is empty.
pub fn encode_register_queue(
    event_types: &[&str],
    narrow: &[super::wire::NarrowTerm],
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    if event_types.is_empty() {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "event_types",
            detail: "must request at least one Zulip event type".to_owned(),
        });
    }
    let types_json = serde_json::to_string(event_types).map_err(|err| {
        super::wire::ZulipError::InvalidInput {
            field: "event_types",
            detail: err.to_string(),
        }
    })?;
    let mut form_fields = vec![
        ("event_types".to_owned(), types_json),
        ("apply_markdown".to_owned(), "false".to_owned()),
    ];
    if !narrow.is_empty() {
        let pairs: Vec<serde_json::Value> = narrow
            .iter()
            .map(|term| serde_json::json!([term.operator, term.operand]))
            .collect();
        let narrow_json =
            serde_json::to_string(&pairs).map_err(|err| super::wire::ZulipError::InvalidInput {
                field: "narrow",
                detail: err.to_string(),
            })?;
        form_fields.push(("narrow".to_owned(), narrow_json));
    }
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Post,
        path_and_query: "/api/v1/register".to_owned(),
        form_fields,
    })
}

/// Encode `GET /api/v1/events` to long-poll (or immediately poll) a registered queue.
///
/// # Errors
/// Returns [`super::ZulipError::InvalidInput`] if `queue_id` is empty or oversized.
pub fn encode_get_events(
    queue_id: &str,
    last_event_id: i64,
    dont_block: bool,
) -> Result<super::wire::EncodedZulipRequest, super::wire::ZulipError> {
    let trimmed = queue_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > super::wire::MAX_QUEUE_ID_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err(super::wire::ZulipError::InvalidInput {
            field: "queue_id",
            detail: "queue_id must be non-empty single-line text".to_owned(),
        });
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("queue_id", trimmed);
    query.append_pair("last_event_id", &last_event_id.to_string());
    query.append_pair("dont_block", if dont_block { "true" } else { "false" });
    Ok(super::wire::EncodedZulipRequest {
        method: super::wire::HttpVerb::Get,
        path_and_query: format!("/api/v1/events?{}", query.finish()),
        form_fields: Vec::new(),
    })
}

/// Pure state machine tracking an active Zulip event queue, monotonic cursor,
/// and bounded idempotent event/message deduplication across replays and
/// `BAD_EVENT_QUEUE_ID` re-registrations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventQueueCursor {
    queue_id: Option<String>,
    last_event_id: i64,
    dedup_capacity: u32,
    seen_message_count: u32,
    seen_message_order: std::collections::VecDeque<u64>,
    seen_messages: std::collections::BTreeSet<u64>,
    seen_event_count: u32,
    seen_event_order: std::collections::VecDeque<(String, i64)>,
    seen_events: std::collections::BTreeSet<(String, i64)>,
    reregistration_count: u64,
}

impl EventQueueCursor {
    #[must_use]
    pub fn new(dedup_capacity: u32) -> Self {
        Self {
            queue_id: None,
            last_event_id: -1,
            dedup_capacity: dedup_capacity.max(1),
            seen_message_count: 0,
            seen_message_order: std::collections::VecDeque::new(),
            seen_messages: std::collections::BTreeSet::new(),
            seen_event_count: 0,
            seen_event_order: std::collections::VecDeque::new(),
            seen_events: std::collections::BTreeSet::new(),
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
    pub fn on_registered(&mut self, response: &super::payloads::RegisterQueueResponse) {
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
    pub fn ingest_events(
        &mut self,
        events: Vec<super::payloads::ZulipEvent>,
    ) -> Vec<super::payloads::ZulipEvent> {
        let active_queue = self.queue_id.clone().unwrap_or_default();
        let mut fresh = Vec::with_capacity(events.len());
        for event in events {
            let eid = event.event_id();
            if eid > self.last_event_id {
                self.last_event_id = eid;
            }
            let event_key = (active_queue.clone(), eid);
            if !self.record_seen_event(event_key) {
                continue;
            }
            if let super::payloads::ZulipEvent::Message { ref message, .. } = event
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
        self.seen_event_count = self.seen_event_count.saturating_add(1);
        while self.seen_event_count > self.dedup_capacity {
            if let Some(evicted) = self.seen_event_order.pop_front() {
                self.seen_events.remove(&evicted);
                self.seen_event_count = self.seen_event_count.saturating_sub(1);
            } else {
                break;
            }
        }
        true
    }

    fn record_seen_message(&mut self, message_id: u64) -> bool {
        if !self.seen_messages.insert(message_id) {
            return false;
        }
        self.seen_message_order.push_back(message_id);
        self.seen_message_count = self.seen_message_count.saturating_add(1);
        while self.seen_message_count > self.dedup_capacity {
            if let Some(evicted) = self.seen_message_order.pop_front() {
                self.seen_messages.remove(&evicted);
                self.seen_message_count = self.seen_message_count.saturating_sub(1);
            } else {
                break;
            }
        }
        true
    }
}
