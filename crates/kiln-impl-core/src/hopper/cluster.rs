//! Swarm news claim coordination over renews/iroh, pure rules.
//!
//! Agents coordinate exclusive work by posting `CLAIM <repository> <scope>` and
//! later `RELEASE <same scope>` with `References` set to the claim's message id.
//! Articles are untrusted data: only the subject verb, the two scope fields and
//! `References` are parsed. Bodies are never interpreted.
//!
//! This module formats and parses claims, enforces body redaction, and decides
//! overlap. It performs no I/O and holds no credentials.

mod codec;
mod model;
mod rules;
#[cfg(test)]
mod suite;

pub use codec::{
    admit_body, claim_subject, format_claim_body, format_fleet_claim_body,
    format_fleet_release_body, format_release_body, parse_subject, release_subject,
};
pub use model::{
    ArticleView, AttemptSnapshot, ClaimArticle, ClaimBodyFacts, ClaimScope, FleetClaimBodyFacts,
    FleetReleaseBodyFacts, FleetSignature, MAX_BODY_BYTES, MAX_MESSAGE_ID_BYTES, MAX_REFERENCES,
    MAX_REPOSITORY_BYTES, MAX_SCOPE_BYTES, MAX_SUBJECT_BYTES, MAX_TOKEN_RUN, OverlapDecision,
    SIGNATURE_SESSION_CHARS, STALE_CLAIM_MS,
};
pub use rules::{evaluate_overlap, from_address, parse_rfc2822_ms};
