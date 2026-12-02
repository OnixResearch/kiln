//! Pure Zulip REST API v1 and Event-Queue wire protocol encoders, decoders,
//! error classification, retry backoff decisions, and idempotent cursor state.
//!
//! Performs zero network or filesystem I/O.

mod inbound;
mod outbound;
mod payloads;
mod session;
#[cfg(test)]
mod tests;
mod triage;
mod wire;

pub use inbound::{
    decode_events_response, decode_fetch_messages_response, decode_register_queue_response,
    decode_send_message_response,
};
pub use outbound::{
    encode_add_reaction, encode_edit_message, encode_fetch_messages, encode_remove_reaction,
    encode_send_direct_message, encode_send_stream_message,
};
pub use payloads::{
    EventsResponse, FetchMessagesResponse, MessageRecipient, RegisterQueueResponse,
    SendMessageResponse, ZulipEvent, ZulipMessage, parse_zulip_message_id,
    zulip_message_external_ref,
};
pub use session::{EventQueueCursor, encode_get_events, encode_register_queue};
pub use triage::{classify_http_response, classify_retry, zulip_error_to_port_failure};
pub use wire::{
    AuthHeader, EncodedZulipRequest, HttpVerb, MAX_EMOJI_NAME_BYTES, MAX_QUEUE_ID_BYTES,
    NarrowTerm, RetryDecision, ZULIP_CODE_BAD_EVENT_QUEUE_ID, ZULIP_CODE_RATE_LIMIT_HIT,
    ZulipError,
};
