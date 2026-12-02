//! Pure Swarm coordination & Kiln Fleet mirror formatting, parsing,
//! secret-token scrubbing, stream/topic routing, and `/v1/watch` projection.
//!
//! Performs zero network or filesystem I/O. Every mirrored body passes through
//! [`scrub_secrets`] and bounded UTF-8 truncation so secrets and oversized
//! payloads can never leak to Zulip.

mod broadcast;
mod dispatch;
mod feed;
mod records;
mod sanitize;
#[cfg(test)]
mod tests;

pub use dispatch::route_coordination_event;
pub use feed::project_watch_event;
pub use records::{
    CoordinationEvent, CoordinationVerb, MirrorDeduplicator, ParsedCoordinationMessage,
    ZulipOutboundMessage, parse_coordination_message,
};
pub use sanitize::{
    MIN_SECRET_TOKEN_RUN, REDACTED_TOKEN, bound_and_scrub_content, contains_secret_marker,
    format_topic, scrub_secrets, truncate_utf8_bytes,
};
