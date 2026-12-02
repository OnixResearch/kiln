//! Cohesive transport role traits for Zulip REST API v1 and Kiln Fleet `/v1/*`.

/// Message and reaction operations for Zulip REST API v1.
pub trait ZulipMessageTransport {
    /// Send a message to a Zulip stream/topic.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn send_stream_message(
        &self,
        stream: &str,
        topic: &str,
        content: &str,
    ) -> Result<crate::protocol::SendMessageResponse, crate::protocol::ZulipError>;

    /// Send a direct (private) message to one or more Zulip email addresses.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn send_direct_message(
        &self,
        to_emails: &[String],
        content: &str,
    ) -> Result<crate::protocol::SendMessageResponse, crate::protocol::ZulipError>;

    /// Edit an existing Zulip message's content and/or topic.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn edit_message(
        &self,
        message_id: u64,
        new_content: Option<&str>,
        new_topic: Option<&str>,
    ) -> Result<(), crate::protocol::ZulipError>;

    /// Fetch message history around `anchor` with an optional narrow.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn fetch_messages(
        &self,
        anchor: &str,
        num_before: u32,
        num_after: u32,
        narrow: &[crate::protocol::NarrowTerm],
    ) -> Result<crate::protocol::FetchMessagesResponse, crate::protocol::ZulipError>;

    /// Add an emoji reaction to a Zulip message.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn add_reaction(
        &self,
        message_id: u64,
        emoji_name: &str,
    ) -> Result<(), crate::protocol::ZulipError>;

    /// Remove an emoji reaction from a Zulip message.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on validation, auth, rate-limit, or transport failure.
    fn remove_reaction(
        &self,
        message_id: u64,
        emoji_name: &str,
    ) -> Result<(), crate::protocol::ZulipError>;
}

/// Real-time event-queue operations for Zulip REST API v1.
pub trait ZulipEventTransport {
    /// Register a Zulip event queue for the given event types and narrow.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] on auth, rate-limit, malformed response, or transport failure.
    fn register_queue(
        &self,
        event_types: &[&str],
        narrow: &[crate::protocol::NarrowTerm],
    ) -> Result<crate::protocol::RegisterQueueResponse, crate::protocol::ZulipError>;

    /// Poll a registered event queue starting after `last_event_id`.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError::BadEventQueueId`] when the queue expired or other
    /// [`crate::protocol::ZulipError`].
    fn get_events(
        &self,
        queue_id: &str,
        last_event_id: i64,
        dont_block: bool,
    ) -> Result<crate::protocol::EventsResponse, crate::protocol::ZulipError>;
}

/// Combined Zulip REST API v1 transport marker implemented for any type providing
/// both [`ZulipMessageTransport`] and [`ZulipEventTransport`].
pub trait ZulipTransport: ZulipMessageTransport + ZulipEventTransport {}

impl<T: ZulipMessageTransport + ZulipEventTransport> ZulipTransport for T {}

/// Outcome of one `GET /v1/watch` poll against Kiln Fleet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WatchPollOutcome {
    Events {
        head_rv: u64,
        events: Vec<kiln_fleet_core::watch::WatchEvent>,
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
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String>;

    /// Poll `GET /v1/watch?since=<since_rv>&format=json&wait_ms=<wait_ms>`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic on transport or decode failure.
    fn watch_since(&self, since_rv: u64, wait_ms: u64) -> Result<WatchPollOutcome, String>;
}
