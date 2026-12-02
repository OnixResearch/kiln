//! Pure in-memory `MessagingPort` test double with fail-closed capability checks.

/// Pure in-memory [`kiln_provider_api::messaging::MessagingPort`] test double with
/// configurable capabilities.
///
/// Enforces every [`kiln_provider_api::messaging::MessagingCapabilities`] preflight check
/// fail-closed before mutating state so tests can exercise both supported and unsupported
/// provider profiles without any network sockets.
#[derive(Clone, Debug)]
pub struct InMemoryMessagingPort {
    provider_namespace: String,
    capabilities: kiln_provider_api::messaging::MessagingCapabilities,
    next_id: u64,
    pub inbound_batches: std::collections::VecDeque<kiln_provider_api::messaging::PollBatch>,
    pub posted: Vec<kiln_provider_api::messaging::OutboundMessage>,
    pub edited: Vec<(kiln_types::ExternalRef, String)>,
    pub reactions: Vec<(kiln_types::ExternalRef, String)>,
}

impl InMemoryMessagingPort {
    /// Construct a new in-memory port with the given capabilities.
    #[must_use]
    pub fn new(
        provider_namespace: impl Into<String>,
        capabilities: kiln_provider_api::messaging::MessagingCapabilities,
    ) -> Self {
        Self {
            provider_namespace: provider_namespace.into(),
            capabilities,
            next_id: 1,
            inbound_batches: std::collections::VecDeque::new(),
            posted: Vec::new(),
            edited: Vec::new(),
            reactions: Vec::new(),
        }
    }

    /// Enqueue one [`kiln_provider_api::messaging::PollBatch`] to be returned by the next
    /// [`kiln_provider_api::messaging::MessagingPort::poll`].
    pub fn push_batch(&mut self, batch: kiln_provider_api::messaging::PollBatch) {
        self.inbound_batches.push_back(batch);
    }
}

impl kiln_provider_api::messaging::MessagingPort for InMemoryMessagingPort {
    fn capabilities(&self) -> kiln_provider_api::messaging::MessagingCapabilities {
        self.capabilities
    }

    fn post(
        &mut self,
        msg: &kiln_provider_api::messaging::OutboundMessage,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::MessageReceipt> {
        self.capabilities.check_post(msg)?;
        let id_num = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let id =
            kiln_types::ExternalRef::new(&self.provider_namespace, "message", &id_num.to_string())?;
        self.posted.push(msg.clone());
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
        self.capabilities.check_edit(id, body)?;
        self.edited.push((id.clone(), body.to_owned()));
        Ok(())
    }

    fn react(
        &mut self,
        id: &kiln_types::ExternalRef,
        emoji: &str,
    ) -> kiln_provider_api::PortResult<()> {
        self.capabilities.check_react(id, emoji)?;
        self.reactions.push((id.clone(), emoji.to_owned()));
        Ok(())
    }

    fn poll(
        &mut self,
        cursor: Option<&kiln_provider_api::messaging::MessageCursor>,
        limit: usize,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::PollBatch> {
        self.capabilities.check_poll(cursor, limit)?;
        if let Some(mut batch) = self.inbound_batches.pop_front() {
            batch.messages.truncate(limit);
            Ok(batch)
        } else {
            Ok(kiln_provider_api::messaging::PollBatch {
                messages: Vec::<kiln_provider_api::messaging::InboundMessage>::new(),
                next_cursor: cursor.cloned(),
                reregistered: false,
            })
        }
    }
}
