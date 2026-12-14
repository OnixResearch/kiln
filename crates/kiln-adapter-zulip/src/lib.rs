//! Versioned Zulip adapter for Kiln (`kiln-adapter-zulip`) implementing the
//! provider-neutral [`kiln_provider_api::messaging::MessagingPort`] trait.
//!
//! Keeps a strict split between:
//! - **Pure functional core**: [`config`], [`protocol`], [`mirror`],
//!   [`commands`], and [`intake`] — zero I/O, zero ambient clocks, deterministic
//!   routing, secret scrubbing, allowlist RBAC, and BLAKE3 identities.
//! - **Thin imperative shell**: [`client`] and [`bridge`] — secret-file reads,
//!   bounded `ureq` HTTP transport, [`kiln_provider_api::messaging::MessagingPort`]
//!   implementation, retry sleeps, and dual-loop execution.

mod engine;
mod gateway;
mod ingest;
mod relay;
mod settings;

pub mod commands;
pub mod protocol;

pub mod bridge {
    pub use crate::engine::{WatchStepSummary, ZulipBridge, ZulipStepSummary, run_dual_loops};
}

pub mod client {
    pub use crate::gateway::{
        InMemoryMessagingPort, KilnFleetHttpClient, KilnFleetTransport, MAX_SECRET_FILE_BYTES,
        WatchPollOutcome, ZulipEventTransport, ZulipHttpClient, ZulipMessageTransport,
        ZulipTransport, load_secret_file,
    };
}

pub mod config {
    pub use crate::settings::{
        ApiKey, ConfigError, DEFAULT_ANNOUNCE_STREAM, DEFAULT_ANNOUNCE_TOPIC,
        DEFAULT_BASE_BACKOFF_MS, DEFAULT_CLAIMS_STREAM, DEFAULT_COMMAND_PREFIX,
        DEFAULT_DEDUP_CAPACITY, DEFAULT_GENERAL_STREAM, DEFAULT_INTAKE_STREAM,
        DEFAULT_LONG_POLL_TIMEOUT_MS, DEFAULT_MAX_BACKOFF_MS, DEFAULT_MAX_EVENT_BATCH,
        DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_MAX_RETRIES,
        DEFAULT_MAX_TOPIC_BYTES, DEFAULT_MENTION_TRIGGER, DEFAULT_MERGE_TRAIN_STREAM,
        DEFAULT_REQUEST_TIMEOUT_MS, DEFAULT_SWARMS_STREAM, DEFAULT_WATCH_WAIT_MS, LimitsConfig,
        MAX_ALLOWLIST_ENTRIES, MAX_API_KEY_BYTES, MAX_BASE_BACKOFF_MS, MAX_DEDUP_CAPACITY,
        MAX_EMAIL_BYTES, MAX_EVENT_BATCH_LIMIT, MAX_LONG_POLL_TIMEOUT_MS, MAX_MAX_BACKOFF_MS,
        MAX_MESSAGE_BYTES_LIMIT, MAX_REQUEST_TIMEOUT_MS, MAX_RESPONSE_BYTES_LIMIT,
        MAX_RETRIES_LIMIT, MAX_STREAM_NAME_BYTES, MAX_TOPIC_BYTES_LIMIT, MAX_TRIGGER_BYTES,
        MAX_WATCH_WAIT_MS, MIN_BASE_BACKOFF_MS, MIN_DEDUP_CAPACITY, MIN_LONG_POLL_TIMEOUT_MS,
        MIN_MAX_BACKOFF_MS, MIN_MESSAGE_BYTES, MIN_REQUEST_TIMEOUT_MS, MIN_RESPONSE_BYTES,
        MIN_TOPIC_BYTES, MIN_WATCH_WAIT_MS, RetryPolicyConfig, SenderRole, StreamRoutingConfig,
        TopicFormattingConfig, ZULIP_CONFIG_SCHEMA, ZulipAdapterConfig, validate_site_url,
    };
}

pub mod intake {
    pub use crate::ingest::{
        IntakeDeduplicator, IntakeError, MAX_INTAKE_OUTCOME_BYTES, MAX_INTAKE_TITLE_BYTES,
        MAX_PERMITTED_PATHS, ZULIP_INTAKE_IDENTITY_DOMAIN, ZulipIntakeProjection,
        compute_intake_content_id, project_inbound_intake, project_intake_message,
    };
}

pub mod mirror {
    pub use crate::relay::{
        CoordinationEvent, CoordinationVerb, MIN_SECRET_TOKEN_RUN, MirrorDeduplicator,
        ParsedCoordinationMessage, REDACTED_TOKEN, ZulipOutboundMessage, bound_and_scrub_content,
        contains_secret_marker, format_topic, parse_coordination_message, project_watch_event,
        route_coordination_event, scrub_secrets, truncate_utf8_bytes,
    };
}

pub use bridge::{WatchStepSummary, ZulipBridge, ZulipStepSummary, run_dual_loops};
pub use client::{
    InMemoryMessagingPort, KilnFleetHttpClient, KilnFleetTransport, WatchPollOutcome,
    ZulipEventTransport, ZulipHttpClient, ZulipMessageTransport, ZulipTransport, load_secret_file,
};
pub use commands::{
    CommandPrivilege, CommandReaction, CommandRouteDecision, OperatorCommand, PlannedFleetAction,
    concise_help_markdown, format_command_reply, parse_operator_command, plan_fleet_action,
    route_inbound_message, route_operator_message, strip_command_trigger, zulip_actor,
};
pub use config::{
    ApiKey, ConfigError, LimitsConfig, RetryPolicyConfig, SenderRole, StreamRoutingConfig,
    TopicFormattingConfig, ZULIP_CONFIG_SCHEMA, ZulipAdapterConfig,
};
pub use intake::{
    IntakeDeduplicator, IntakeError, ZULIP_INTAKE_IDENTITY_DOMAIN, ZulipIntakeProjection,
    compute_intake_content_id, project_inbound_intake, project_intake_message,
};
pub use mirror::{
    CoordinationEvent, CoordinationVerb, MirrorDeduplicator, ParsedCoordinationMessage,
    REDACTED_TOKEN, ZulipOutboundMessage, bound_and_scrub_content, contains_secret_marker,
    format_topic, parse_coordination_message, project_watch_event, route_coordination_event,
    scrub_secrets, truncate_utf8_bytes,
};
pub use protocol::{
    AuthHeader, EncodedZulipRequest, EventQueueCursor, EventsResponse, FetchMessagesResponse,
    HttpVerb, MessageRecipient, NarrowTerm, RegisterQueueResponse, RetryDecision,
    SendMessageResponse, ZULIP_CODE_BAD_EVENT_QUEUE_ID, ZULIP_CODE_RATE_LIMIT_HIT, ZulipError,
    ZulipEvent, ZulipMessage, classify_http_response, classify_retry, parse_zulip_message_id,
    zulip_error_to_port_failure, zulip_message_external_ref,
};

/// Bounded FIFO deduplicator backed by an ordered queue and `BTreeSet`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BoundedDeduplicator<K: Clone + Ord> {
    capacity: u32,
    count: u32,
    order: std::collections::VecDeque<K>,
    seen: std::collections::BTreeSet<K>,
}

impl<K: Clone + Ord> BoundedDeduplicator<K> {
    #[must_use]
    pub(crate) fn new(capacity: u32) -> Self {
        Self {
            capacity: capacity.max(1),
            count: 0,
            order: std::collections::VecDeque::new(),
            seen: std::collections::BTreeSet::new(),
        }
    }

    pub(crate) fn admit(&mut self, key: K) -> bool {
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        self.count = self.count.saturating_add(1);
        while self.count > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
                self.count = self.count.saturating_sub(1);
            } else {
                break;
            }
        }
        true
    }
}

#[cfg(test)]
pub(crate) fn sample_test_config(with_senders: bool) -> settings::ZulipAdapterConfig {
    let (allowed_senders, admin_senders) = if with_senders {
        (
            std::collections::BTreeSet::from(["alice@onix.dev".to_owned()]),
            std::collections::BTreeSet::from(["britton@onix.dev".to_owned()]),
        )
    } else {
        (
            std::collections::BTreeSet::new(),
            std::collections::BTreeSet::new(),
        )
    };
    settings::ZulipAdapterConfig {
        schema: settings::ZULIP_CONFIG_SCHEMA.to_owned(),
        enabled: true,
        site_url: "https://chat.onix.dev".to_owned(),
        allow_insecure_local_http: false,
        bot_email: "kiln-bot@onix.dev".to_owned(),
        api_key_file: std::path::PathBuf::from("/run/secrets/zulip"),
        streams: settings::StreamRoutingConfig::default(),
        topics: settings::TopicFormattingConfig::default(),
        allowed_senders,
        admin_senders,
        command_prefix: settings::DEFAULT_COMMAND_PREFIX.to_owned(),
        mention_trigger: settings::DEFAULT_MENTION_TRIGGER.to_owned(),
        limits: settings::LimitsConfig::default(),
        retry: settings::RetryPolicyConfig::default(),
    }
}
