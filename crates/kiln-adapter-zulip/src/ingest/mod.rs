//! Pure Zulip-to-Work intake projector with deterministic BLAKE3 content
//! identity and `ExternalRef("zulip", "message", message_id)` deduplication.
//!
//! Performs zero network or filesystem I/O.

mod mapper;
mod state;
#[cfg(test)]
mod tests;

pub use mapper::{compute_intake_content_id, project_inbound_intake, project_intake_message};
pub use state::{
    IntakeDeduplicator, IntakeError, MAX_INTAKE_OUTCOME_BYTES, MAX_INTAKE_TITLE_BYTES,
    MAX_PERMITTED_PATHS, ZULIP_INTAKE_IDENTITY_DOMAIN, ZulipIntakeProjection,
};
