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

pub mod bridge;
pub mod client;
pub mod commands;
pub mod config;
pub mod intake;
pub mod mirror;
pub mod protocol;

pub use bridge::{WatchStepSummary, ZulipBridge, ZulipStepSummary, run_dual_loops};
pub use client::{
    InMemoryMessagingPort, KilnFleetHttpClient, KilnFleetTransport, WatchPollOutcome,
    ZulipHttpClient, ZulipTransport, load_secret_file,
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
