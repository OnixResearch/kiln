//! Thin imperative bridge loop built on top of the provider-neutral
//! [`MessagingPort`] trait (`kiln-provider-api`) and [`KilnFleetTransport`].
//!
//! All decision logic (allowlist RBAC, command parsing, intake BLAKE3 identity,
//! secret scrubbing, stream/topic routing, deduplication, and retry rules)
//! lives in the pure core modules. Any `MessagingPort` backend (Zulip, NNTP,
//! Slack, Matrix, Discord, or [`crate::InMemoryMessagingPort`]) plugs into
//! [`ZulipBridge`] with zero duplication.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use kiln_provider_api::PortResult;
use kiln_provider_api::messaging::{
    ChannelRef, InboundMessage, MessageCursor, MessageReceipt, MessagingPort, OutboundMessage,
};
use serde_json::{Value, json};

use crate::client::{KilnFleetTransport, WatchPollOutcome};
use crate::commands::{
    CommandReaction, CommandRouteDecision, PlannedFleetAction, format_command_reply,
    route_inbound_message,
};
use crate::config::ZulipAdapterConfig;
use crate::intake::{IntakeDeduplicator, project_inbound_intake};
use crate::mirror::{
    CoordinationEvent, MirrorDeduplicator, bound_and_scrub_content, project_watch_event,
    route_coordination_event,
};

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
struct InboundDeduplicator {
    capacity: usize,
    order: VecDeque<(String, String)>,
    seen: BTreeSet<(String, String)>,
}

impl InboundDeduplicator {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            seen: BTreeSet::new(),
        }
    }

    fn admit(&mut self, msg: &InboundMessage) -> bool {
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

/// Stateful bridge connecting any [`MessagingPort`] implementation and a
/// [`KilnFleetTransport`].
#[derive(Debug)]
pub struct ZulipBridge<M, K> {
    config: ZulipAdapterConfig,
    messaging: M,
    kiln: K,
    cursor: Option<MessageCursor>,
    reregistration_count: u64,
    inbound_dedup: InboundDeduplicator,
    intake_dedup: IntakeDeduplicator,
    mirror_dedup: MirrorDeduplicator,
    watch_cursor_rv: u64,
}

impl<M, K> ZulipBridge<M, K>
where
    M: MessagingPort,
    K: KilnFleetTransport,
{
    /// Create a new [`ZulipBridge`] with fresh bounded deduplication buffers.
    #[must_use]
    pub fn new(config: ZulipAdapterConfig, messaging: M, kiln: K) -> Self {
        let dedup_cap = config.limits.dedup_capacity;
        Self {
            config,
            messaging,
            kiln,
            cursor: None,
            reregistration_count: 0,
            inbound_dedup: InboundDeduplicator::new(dedup_cap),
            intake_dedup: IntakeDeduplicator::new(dedup_cap),
            mirror_dedup: MirrorDeduplicator::new(dedup_cap),
            watch_cursor_rv: 0,
        }
    }

    #[must_use]
    pub fn config(&self) -> &ZulipAdapterConfig {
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
    pub fn cursor(&self) -> Option<&MessageCursor> {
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

    /// Mirror one explicit structured [`CoordinationEvent`] through [`MessagingPort::post`].
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] if the port rejects or fails the post.
    pub fn mirror_coordination_event(
        &mut self,
        event: &CoordinationEvent,
    ) -> PortResult<MessageReceipt> {
        let routed = route_coordination_event(event, &self.config);
        let mut outbound = routed.to_port_message()?;
        if !self.messaging.capabilities().supports_topics {
            outbound.thread = None;
        }
        self.messaging.post(&outbound)
    }

    /// Execute one [`MessagingPort::poll`] iteration, tracking cursor state,
    /// automatic re-registration counts, and bounded message deduplication.
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] on unrecoverable port failures.
    pub fn step_zulip_events(&mut self, dont_block: bool) -> PortResult<ZulipStepSummary> {
        let mut summary = ZulipStepSummary::default();
        let caps = self.messaging.capabilities();
        let long_poll = !dont_block && caps.supports_long_poll;

        let poll_cursor = match &self.cursor {
            Some(existing) => Some(MessageCursor::new(
                existing.queue_id.clone(),
                existing.position.clone(),
                long_poll,
            )?),
            None => None,
        };

        let batch = self
            .messaging
            .poll(poll_cursor.as_ref(), self.config.limits.max_event_batch)?;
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

    fn handle_inbound_message(&mut self, message: &InboundMessage, summary: &mut ZulipStepSummary) {
        match route_inbound_message(message, &self.config) {
            CommandRouteDecision::IgnoreSelf => {
                summary.self_messages_ignored = summary.self_messages_ignored.saturating_add(1);
            }
            CommandRouteDecision::Denied {
                reply, reaction, ..
            } => {
                summary.commands_denied = summary.commands_denied.saturating_add(1);
                self.try_react(message, reaction);
                let _ = self.reply_to_message(message, &reply);
            }
            CommandRouteDecision::Malformed {
                reply, reaction, ..
            } => {
                self.try_react(message, reaction);
                let _ = self.reply_to_message(message, &reply);
            }
            CommandRouteDecision::Authorized { action, .. } => {
                summary.commands_executed = summary.commands_executed.saturating_add(1);
                self.execute_authorized_action(message, action);
            }
            CommandRouteDecision::NotACommand => {
                self.try_handle_intake(message, summary);
            }
        }
    }

    fn execute_authorized_action(&mut self, message: &InboundMessage, action: PlannedFleetAction) {
        self.try_react(message, CommandReaction::Acknowledged);
        let max_bytes = self
            .config
            .limits
            .max_message_bytes
            .min(self.messaging.capabilities().max_message_bytes);

        let (succeeded, reply) = match action {
            PlannedFleetAction::DirectReply(text) => {
                (true, bound_and_scrub_content(&text, max_bytes))
            }
            PlannedFleetAction::HttpCall {
                method,
                path_and_query,
                body,
                command_kind,
            } => match self.kiln.call_json(method, &path_and_query, body.as_ref()) {
                Ok((status, resp_body)) => {
                    let ok = (200..=299).contains(&status);
                    let formatted =
                        format_command_reply(command_kind, status, &resp_body, max_bytes);
                    (ok, formatted)
                }
                Err(err) => (
                    false,
                    bound_and_scrub_content(
                        &format!("**Kiln `{command_kind}` transport error**: {err}"),
                        max_bytes,
                    ),
                ),
            },
            PlannedFleetAction::ResolveAndReleaseClaim {
                claim_id,
                fence,
                note,
            } => self.execute_release_claim(&claim_id, fence, note.as_deref(), max_bytes),
        };

        let _ = self.reply_to_message(message, &reply);
        let final_reaction = if succeeded {
            CommandReaction::Succeeded
        } else {
            CommandReaction::Failed
        };
        self.try_react(message, final_reaction);
    }

    fn execute_release_claim(
        &self,
        claim_id: &str,
        explicit_fence: Option<u64>,
        note: Option<&str>,
        max_bytes: usize,
    ) -> (bool, String) {
        let resolved_fence = match explicit_fence {
            Some(f) => f,
            None => match self.lookup_claim_fence(claim_id) {
                Ok(f) => f,
                Err(err) => return (false, bound_and_scrub_content(&err, max_bytes)),
            },
        };
        let mut body = json!({ "fence": resolved_fence });
        if let Some(note_text) = note
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("note".to_owned(), json!(note_text));
        }
        let path = format!("/v1/claims/{claim_id}/release");
        match self.kiln.call_json("POST", &path, Some(&body)) {
            Ok((status, resp)) => (
                (200..=299).contains(&status),
                format_command_reply("release", status, &resp, max_bytes),
            ),
            Err(err) => (
                false,
                bound_and_scrub_content(
                    &format!("**Kiln `release` transport error**: {err}"),
                    max_bytes,
                ),
            ),
        }
    }

    fn lookup_claim_fence(&self, claim_id: &str) -> Result<u64, String> {
        let (status, body) = self.kiln.call_json("GET", "/v1/claims", None)?;
        if !(200..=299).contains(&status) {
            return Err(format!(
                "Cannot resolve fence for claim `{claim_id}` (GET /v1/claims returned HTTP {status})"
            ));
        }
        let claims = body
            .get("claims")
            .and_then(Value::as_array)
            .or_else(|| body.as_array())
            .ok_or_else(|| "GET /v1/claims did not return a claims array".to_owned())?;
        for claim in claims {
            let matches_id = claim
                .get("id")
                .or_else(|| claim.get("claim_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| id == claim_id);
            if matches_id && let Some(fence) = claim.get("fence").and_then(Value::as_u64) {
                return Ok(fence);
            }
        }
        Err(format!(
            "Claim `{claim_id}` not found in active claims; pass `--fence <n>` explicitly if known"
        ))
    }

    fn try_handle_intake(&mut self, message: &InboundMessage, summary: &mut ZulipStepSummary) {
        let max_bytes = self
            .config
            .limits
            .max_message_bytes
            .min(self.messaging.capabilities().max_message_bytes);
        let projection = match project_inbound_intake(message, &self.config) {
            Ok(Some(proj)) => proj,
            Ok(None) => return,
            Err(err) => {
                self.try_react(message, CommandReaction::Failed);
                let reply =
                    bound_and_scrub_content(&format!("**Kiln intake rejected**: {err}"), max_bytes);
                let _ = self.reply_to_message(message, &reply);
                return;
            }
        };

        if !self.intake_dedup.admit(&projection) {
            summary.duplicates_skipped = summary.duplicates_skipped.saturating_add(1);
            return;
        }

        let payload = match serde_json::to_value(&projection.request) {
            Ok(val) => val,
            Err(err) => {
                let _ =
                    self.reply_to_message(message, &format!("**Kiln intake encode error**: {err}"));
                return;
            }
        };

        match self
            .kiln
            .call_json("POST", "/v1/work/admit", Some(&payload))
        {
            Ok((status, resp)) if (200..=299).contains(&status) => {
                summary.intakes_admitted = summary.intakes_admitted.saturating_add(1);
                let work_id = resp
                    .get("work_id")
                    .and_then(Value::as_str)
                    .unwrap_or("admitted");
                let outcome = resp
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("admitted");
                let reply = bound_and_scrub_content(
                    &format!(
                        "**Kiln Work Intake** (`{outcome}`)\n- repo: `{}`\n- work_id: `{work_id}`\n- content_id: `{}`\n- ref: `{}:{}:{}`",
                        projection.request.repository.as_str(),
                        projection.content_id.as_str(),
                        projection.external_ref.provider_namespace.as_str(),
                        projection.external_ref.native_kind.as_str(),
                        projection.external_ref.native_id.as_str(),
                    ),
                    max_bytes,
                );
                let _ = self.reply_to_message(message, &reply);
                self.try_react(message, CommandReaction::Succeeded);
            }
            Ok((status, resp)) => {
                let reply = format_command_reply("intake", status, &resp, max_bytes);
                let _ = self.reply_to_message(message, &reply);
                self.try_react(message, CommandReaction::Failed);
            }
            Err(err) => {
                let reply = bound_and_scrub_content(
                    &format!("**Kiln intake transport error**: {err}"),
                    max_bytes,
                );
                let _ = self.reply_to_message(message, &reply);
                self.try_react(message, CommandReaction::Failed);
            }
        }
    }

    fn try_react(&mut self, message: &InboundMessage, reaction: CommandReaction) {
        if self.messaging.capabilities().supports_reactions {
            let _ = self.messaging.react(&message.id, reaction.emoji_name());
        }
    }

    fn reply_to_message(&mut self, original: &InboundMessage, content: &str) -> PortResult<()> {
        let caps = self.messaging.capabilities();
        let channel = match &original.channel {
            ChannelRef::Channel { .. } => original.channel.clone(),
            ChannelRef::Direct { .. } => {
                ChannelRef::direct(vec![original.sender_id.as_str().to_owned()])?
            }
        };
        let thread = if caps.supports_topics {
            original.thread.clone()
        } else {
            None
        };
        let outbound = OutboundMessage::new(channel, thread, content);
        let _ = self.messaging.post(&outbound)?;
        Ok(())
    }

    /// Execute one Kiln Fleet `/v1/watch` poll and mirror any new events through
    /// [`MessagingPort::post`].
    ///
    /// Individual send failures are isolated and counted in `mirror_failures`
    /// so a transient outage never halts watch cursor advancement or crashes
    /// the bridge.
    ///
    /// # Errors
    /// Returns a diagnostic if polling Kiln `/v1/watch` fails.
    pub fn step_fleet_watch(&mut self, wait_ms: u64) -> Result<WatchStepSummary, String> {
        let mut summary = WatchStepSummary::default();
        let supports_topics = self.messaging.capabilities().supports_topics;
        match self.kiln.watch_since(self.watch_cursor_rv, wait_ms)? {
            WatchPollOutcome::ResyncRequired { current_head_rv } => {
                self.watch_cursor_rv = current_head_rv;
                summary.resynced = true;
                summary.head_rv = current_head_rv;
                Ok(summary)
            }
            WatchPollOutcome::Events { head_rv, events } => {
                for event in &events {
                    if event.rv > self.watch_cursor_rv {
                        self.watch_cursor_rv = event.rv;
                    }
                    if !self.mirror_dedup.admit(event.rv) {
                        continue;
                    }
                    if let Some(routed) = project_watch_event(event, &self.config) {
                        let outbound = match routed.to_port_message() {
                            Ok(mut msg) => {
                                if !supports_topics {
                                    msg.thread = None;
                                }
                                msg
                            }
                            Err(_) => {
                                summary.mirror_failures = summary.mirror_failures.saturating_add(1);
                                continue;
                            }
                        };
                        match self.messaging.post(&outbound) {
                            Ok(_) => {
                                summary.events_mirrored = summary.events_mirrored.saturating_add(1);
                            }
                            Err(_) => {
                                summary.mirror_failures = summary.mirror_failures.saturating_add(1);
                            }
                        }
                    }
                }
                if head_rv > self.watch_cursor_rv {
                    self.watch_cursor_rv = head_rv;
                }
                summary.head_rv = self.watch_cursor_rv;
                Ok(summary)
            }
        }
    }
}

/// Run both the messaging poll loop and the Kiln `/v1/watch` mirror loop
/// concurrently until `shutdown` becomes `true`.
pub fn run_dual_loops<M, K>(
    config: ZulipAdapterConfig,
    messaging: M,
    kiln: K,
    shutdown: &Arc<AtomicBool>,
) where
    M: MessagingPort + Clone + Send + 'static,
    K: KilnFleetTransport + Clone + Send + 'static,
{
    let watch_config = config.clone();
    let watch_messaging = messaging.clone();
    let watch_kiln = kiln.clone();
    let watch_shutdown = Arc::clone(shutdown);

    let watch_handle = thread::spawn(move || {
        let mut watch_bridge = ZulipBridge::new(watch_config.clone(), watch_messaging, watch_kiln);
        let backoff = Duration::from_millis(watch_config.retry.base_backoff_ms);
        let wait_ms = watch_config.limits.watch_wait_ms;
        while !watch_shutdown.load(Ordering::Relaxed) {
            if let Err(err) = watch_bridge.step_fleet_watch(wait_ms) {
                eprintln!("kiln-zulip-bridge watch error: {err}");
                thread::sleep(backoff);
            }
        }
    });

    let mut event_bridge = ZulipBridge::new(config.clone(), messaging, kiln);
    let backoff = Duration::from_millis(config.retry.base_backoff_ms);
    while !shutdown.load(Ordering::Relaxed) {
        if let Err(err) = event_bridge.step_zulip_events(false) {
            eprintln!("kiln-zulip-bridge event-queue error: {err:?}");
            thread::sleep(backoff);
        }
    }

    let _ = watch_handle.join();
}
