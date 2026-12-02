//! Bridge step summaries, bounded inbound deduplicator, and ZulipBridge core state.

/// Summary returned by a single messaging poll step.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ZulipStepSummary {
    pub reregistered: bool,
    pub events_processed: usize,
    pub commands_executed: usize,
    pub commands_denied: usize,
    pub intakes_admitted: usize,
    pub self_messages_ignored: usize,
    pub duplicates_skipped: usize,
}

/// Summary returned by a single Kiln `/v1/watch` mirror step.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchStepSummary {
    pub resynced: bool,
    pub head_rv: u64,
    pub events_mirrored: usize,
    pub mirror_failures: usize,
}

/// Bounded provider-neutral message deduplicator keyed by `(provider_namespace, native_id)`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct InboundDeduplicator {
    capacity: usize,
    order: std::collections::VecDeque<(String, String)>,
    seen: std::collections::BTreeSet<(String, String)>,
}

impl InboundDeduplicator {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: std::collections::VecDeque::new(),
            seen: std::collections::BTreeSet::new(),
        }
    }

    pub(super) fn admit(&mut self, msg: &kiln_provider_api::messaging::InboundMessage) -> bool {
        let key = (
            msg.id.provider_namespace.as_str().to_owned(),
            msg.id.native_id.as_str().to_owned(),
        );
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
            }
        }
        true
    }
}

/// Stateful bridge connecting any [`kiln_provider_api::messaging::MessagingPort`]
/// implementation and a [`crate::client::KilnFleetTransport`].
#[derive(Debug)]
pub struct ZulipBridge<M, K> {
    pub(super) config: crate::settings::ZulipAdapterConfig,
    pub(super) messaging: M,
    pub(super) kiln: K,
    pub(super) cursor: Option<kiln_provider_api::messaging::MessageCursor>,
    pub(super) reregistration_count: u64,
    pub(super) inbound_dedup: InboundDeduplicator,
    pub(super) intake_dedup: crate::ingest::IntakeDeduplicator,
    pub(super) mirror_dedup: crate::relay::MirrorDeduplicator,
    pub(super) watch_cursor_rv: u64,
}

impl<M, K> ZulipBridge<M, K>
where
    M: kiln_provider_api::messaging::MessagingPort,
    K: crate::gateway::KilnFleetTransport,
{
    /// Create a new [`ZulipBridge`] with fresh bounded deduplication buffers.
    #[must_use]
    pub fn new(config: crate::settings::ZulipAdapterConfig, messaging: M, kiln: K) -> Self {
        let dedup_cap = config.limits.dedup_capacity;
        Self {
            config,
            messaging,
            kiln,
            cursor: None,
            reregistration_count: 0,
            inbound_dedup: InboundDeduplicator::new(usize::from(dedup_cap)),
            intake_dedup: crate::ingest::IntakeDeduplicator::new(u32::from(dedup_cap)),
            mirror_dedup: crate::relay::MirrorDeduplicator::new(u32::from(dedup_cap)),
            watch_cursor_rv: 0,
        }
    }

    #[must_use]
    pub fn config(&self) -> &crate::settings::ZulipAdapterConfig {
        &self.config
    }

    #[must_use]
    pub fn messaging(&self) -> &M {
        &self.messaging
    }

    #[must_use]
    pub fn messaging_mut(&mut self) -> &mut M {
        &mut self.messaging
    }

    #[must_use]
    pub fn cursor(&self) -> Option<&kiln_provider_api::messaging::MessageCursor> {
        self.cursor.as_ref()
    }

    #[must_use]
    pub const fn reregistration_count(&self) -> u64 {
        self.reregistration_count
    }

    #[must_use]
    pub const fn watch_cursor_rv(&self) -> u64 {
        self.watch_cursor_rv
    }

    /// Mirror one explicit structured [`crate::mirror::CoordinationEvent`] through
    /// [`kiln_provider_api::messaging::MessagingPort::post`].
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] if the port rejects or fails the post.
    pub fn mirror_coordination_event(
        &mut self,
        event: &crate::relay::CoordinationEvent,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::MessageReceipt> {
        let routed = crate::relay::route_coordination_event(event, &self.config);
        let mut outbound = routed.to_port_message()?;
        if !self.messaging.capabilities().supports_topics {
            outbound.thread = None;
        }
        self.messaging.post(&outbound)
    }

    /// Execute one [`kiln_provider_api::messaging::MessagingPort::poll`] iteration,
    /// tracking cursor state, automatic re-registration counts, and bounded deduplication.
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] on unrecoverable port failures.
    pub fn step_zulip_events(
        &mut self,
        dont_block: bool,
    ) -> kiln_provider_api::PortResult<ZulipStepSummary> {
        let mut summary = ZulipStepSummary::default();
        let caps = self.messaging.capabilities();
        let is_long_poll = !dont_block && caps.supports_long_poll;

        let poll_cursor = match &self.cursor {
            Some(existing) => Some(kiln_provider_api::messaging::MessageCursor::new(
                existing.queue_id.clone(),
                existing.position.clone(),
                is_long_poll,
            )?),
            None => None,
        };

        let batch = self.messaging.poll(
            poll_cursor.as_ref(),
            usize::from(self.config.limits.max_event_batch),
        )?;
        if batch.reregistered {
            self.reregistration_count = self.reregistration_count.saturating_add(1);
            summary.reregistered = true;
        }
        if let Some(next) = batch.next_cursor {
            self.cursor = Some(next);
        }

        for message in batch.messages {
            if !self.inbound_dedup.admit(&message) {
                summary.duplicates_skipped = summary.duplicates_skipped.saturating_add(1);
                continue;
            }
            summary.events_processed = summary.events_processed.saturating_add(1);
            self.handle_inbound_message(&message, &mut summary);
        }

        Ok(summary)
    }
}
