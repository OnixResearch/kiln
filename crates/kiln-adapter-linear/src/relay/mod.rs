//! Opt-in Linear Live Claim Mirror (pure planning + thin GraphQL shell).
//!
//! Kiln's SQLite ledger remains the sole atomic CAS/fencing/path-overlap/TTL claim
//! authority. When opted in (`enabled: true`), this module mirrors claim lifecycle
//! transitions linked to a Linear issue (`ENG-123`) into Linear via bounded GraphQL
//! mutations. Mirror failures are isolated and never block or corrupt Kiln state.

mod codec;
mod exec;
mod intent;
mod query;
mod settings;

#[cfg(test)]
mod tests;

pub use codec::{
    build_comment_create_request, build_issue_update_request, parse_comment_create_response,
    parse_issue_update_response,
};
pub use exec::{LinearClaimMirror, LinearMirrorTransport, mirror_claim_via_port};
pub use intent::{LinearClaimMirrorEvent, extract_linear_issue_identifier, plan_claim_mirror};
pub use query::{
    LinearIssueLookup, LinearWorkflowState, build_issue_lookup_request,
    parse_issue_lookup_response, resolve_workflow_state_id,
};
pub use settings::LinearMirrorConfig;

/// Pure, deterministic mutation plan derived from a [`LinearClaimMirrorEvent`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearMirrorPlan {
    pub issue_identifier: String,
    /// Target state ID or name to transition the issue to (`None` for renewals).
    pub target_state: Option<String>,
    /// Optional Linear label ID to attach on grant.
    pub attach_label_id: Option<String>,
    /// Structured bounded comment posted to the issue.
    pub comment_body: String,
}

/// Result of executing one mirror event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearMirrorOutcome {
    /// Event was skipped (mirror disabled, team filtered out, or identical-TTL renewal).
    Skipped,
    /// Issue state/labels and comment were mirrored cleanly to Linear.
    Mirrored {
        issue_id: String,
        state_updated: bool,
        comment_id: String,
    },
}

/// Default per-request HTTP timeout for mirror mutations (`10s`).
pub const DEFAULT_MIRROR_TIMEOUT_MS: u64 = 10_000;
/// Maximum allowed mirror HTTP timeout (`60s`).
pub const MAX_MIRROR_TIMEOUT_MS: u64 = 60_000;
/// Maximum byte length for one mirrored comment body.
pub const MAX_MIRROR_COMMENT_BYTES: usize = 2_048;
/// Maximum byte length for one sanitized purpose/reason line in a mirrored comment.
pub const MAX_MIRROR_DETAIL_BYTES: usize = 512;
/// Maximum byte length for a Linear state ID/name or label ID.
pub const MAX_MIRROR_STATE_BYTES: usize = crate::policy::MAX_FILTER_VALUE_BYTES;
/// Maximum entries kept in the in-memory identical-TTL dedup table.
pub(super) const MAX_DEDUP_ENTRIES: usize = 1_024;
/// Maximum team workflow states inspected from one issue lookup.
pub(super) const MAX_TEAM_STATES: usize = 128;
