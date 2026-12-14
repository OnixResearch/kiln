//! Provider-neutral `MessagingPort` implementation for [`super::ZulipHttpClient`].

use super::traits::{ZulipEventTransport as _, ZulipMessageTransport as _};

impl super::rest::ZulipHttpClient {
    fn with_message_id(
        &self,
        id: &kiln_types::ExternalRef,
        action: impl FnOnce(u64) -> Result<(), crate::protocol::ZulipError>,
    ) -> kiln_provider_api::PortResult<()> {
        let message_id = crate::protocol::parse_zulip_message_id(id)?;
        action(message_id).map_err(crate::protocol::zulip_error_to_port_failure)
    }
}

impl kiln_provider_api::messaging::MessagingPort for super::rest::ZulipHttpClient {
    fn capabilities(&self) -> kiln_provider_api::messaging::MessagingCapabilities {
        kiln_provider_api::messaging::MessagingCapabilities {
            contract_version: kiln_provider_api::messaging::MESSAGING_PORT_CONTRACT_VERSION_V1,
            supports_topics: true,
            supports_edit: true,
            supports_reactions: true,
            supports_long_poll: true,
            supports_direct_messages: true,
            max_message_bytes: usize::from(self.config().limits.max_message_bytes),
            max_topic_bytes: usize::from(self.config().topics.max_topic_bytes),
        }
    }

    fn post(
        &mut self,
        msg: &kiln_provider_api::messaging::OutboundMessage,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::MessageReceipt> {
        self.capabilities().check_post(msg)?;
        let receipt = match &msg.channel {
            kiln_provider_api::messaging::ChannelRef::Channel { name } => {
                let topic = msg.thread.as_ref().map_or("general", |t| t.as_str());
                self.send_stream_message(name.as_str(), topic, &msg.body)
                    .map_err(crate::protocol::zulip_error_to_port_failure)?
            }
            kiln_provider_api::messaging::ChannelRef::Direct { recipients } => {
                let emails: Vec<String> =
                    recipients.iter().map(|r| r.as_str().to_owned()).collect();
                self.send_direct_message(&emails, &msg.body)
                    .map_err(crate::protocol::zulip_error_to_port_failure)?
            }
        };
        let id = crate::protocol::zulip_message_external_ref(receipt.id)
            .map_err(crate::protocol::zulip_error_to_port_failure)?;
        Ok(kiln_provider_api::messaging::MessageReceipt {
            id,
            channel: msg.channel.clone(),
            thread: msg.thread.clone(),
        })
    }

    fn edit(
        &mut self,
        id: &kiln_types::ExternalRef,
        body: &str,
    ) -> kiln_provider_api::PortResult<()> {
        self.capabilities().check_edit(id, body)?;
        self.with_message_id(id, |message_id| {
            self.edit_message(message_id, Some(body), None)
        })
    }

    fn react(
        &mut self,
        id: &kiln_types::ExternalRef,
        emoji: &str,
    ) -> kiln_provider_api::PortResult<()> {
        self.capabilities().check_react(id, emoji)?;
        self.with_message_id(id, |message_id| self.add_reaction(message_id, emoji))
    }

    fn poll(
        &mut self,
        cursor: Option<&kiln_provider_api::messaging::MessageCursor>,
        limit: usize,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::PollBatch> {
        self.capabilities().check_poll(cursor, limit)?;
        let is_long_poll = cursor.is_some_and(|c| c.long_poll);
        let is_non_blocking = !is_long_poll;
        let (queue_id, last_event_id) = resolve_poll_cursor(self, cursor)?;
        let fetched = fetch_events_or_reregister(self, &queue_id, last_event_id, is_non_blocking)?;
        let mut last_event_id = fetched.last_event_id;

        let mut messages = Vec::with_capacity(limit.min(fetched.response.events.len()));
        for event in fetched.response.events {
            let eid = event.event_id();
            if eid > last_event_id {
                last_event_id = eid;
            }
            if let crate::protocol::ZulipEvent::Message { id, message } = event {
                if messages.len() >= limit {
                    continue;
                }
                let inbound = message
                    .to_inbound_message(Some(id))
                    .map_err(crate::protocol::zulip_error_to_port_failure)?;
                messages.push(inbound);
            }
        }

        let next_cursor = kiln_provider_api::messaging::MessageCursor::new(
            Some(fetched.queue_id),
            last_event_id.to_string(),
            is_long_poll,
        )?;
        Ok(kiln_provider_api::messaging::PollBatch {
            messages,
            next_cursor: Some(next_cursor),
            reregistered: fetched.was_reregistered,
        })
    }
}

struct PollFetchOutcome {
    response: crate::protocol::EventsResponse,
    queue_id: String,
    last_event_id: i64,
    was_reregistered: bool,
}

fn resolve_poll_cursor(
    client: &super::rest::ZulipHttpClient,
    cursor: Option<&kiln_provider_api::messaging::MessageCursor>,
) -> kiln_provider_api::PortResult<(String, i64)> {
    match cursor.and_then(|c| c.queue_id.as_deref()) {
        Some(qid) => {
            let pos = cursor
                .map(|c| c.position.as_str())
                .unwrap_or("-1")
                .parse::<i64>()
                .map_err(|_| {
                    kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                        "invalid_cursor",
                        "cursor.position",
                        "zulip cursor position must be a signed integer",
                    ))
                })?;
            Ok((qid.to_owned(), pos))
        }
        None => {
            let reg = client
                .register_queue(&["message", "reaction"], &[])
                .map_err(crate::protocol::zulip_error_to_port_failure)?;
            Ok((reg.queue_id, reg.last_event_id))
        }
    }
}

fn fetch_events_or_reregister(
    client: &super::rest::ZulipHttpClient,
    queue_id: &str,
    last_event_id: i64,
    is_non_blocking: bool,
) -> kiln_provider_api::PortResult<PollFetchOutcome> {
    match client.get_events(queue_id, last_event_id, is_non_blocking) {
        Ok(response) => Ok(PollFetchOutcome {
            response,
            queue_id: queue_id.to_owned(),
            last_event_id,
            was_reregistered: false,
        }),
        Err(crate::protocol::ZulipError::BadEventQueueId { .. }) => {
            let reg = client
                .register_queue(&["message", "reaction"], &[])
                .map_err(crate::protocol::zulip_error_to_port_failure)?;
            let response = client
                .get_events(&reg.queue_id, reg.last_event_id, is_non_blocking)
                .map_err(crate::protocol::zulip_error_to_port_failure)?;
            Ok(PollFetchOutcome {
                response,
                queue_id: reg.queue_id,
                last_event_id: reg.last_event_id,
                was_reregistered: true,
            })
        }
        Err(other) => Err(crate::protocol::zulip_error_to_port_failure(other)),
    }
}
