//! Waiter and rich teaching-conflict payloads for fleet claim coordination.

/// The overlapping source that refused an acquisition.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimConflict {
    Claim {
        identity: crate::types::ContentId,
        holder: alloc::string::String,
        scope: alloc::string::String,
    },
    Attempt {
        attempt: crate::types::ContentId,
        scope: alloc::string::String,
    },
    Foreign {
        message_id: alloc::string::String,
        author: alloc::string::String,
        scope: alloc::string::String,
    },
}

/// Registered waiter queued behind an open claim with an auto-carve deadline.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimWaiter {
    pub id: crate::types::ContentId,
    pub claim_identity: crate::types::ContentId,
    pub waiter: super::FleetAgent,
    pub requested_scope: crate::guard::bounds::FleetScope,
    pub requested_at_ms: u64,
    pub auto_carve_at_ms: u64,
}

/// Summary of an open claim on the same target returned inside conflict payloads.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenNeighborView {
    pub identity: crate::types::ContentId,
    pub fence: u64,
    pub holder: alloc::string::String,
    pub scopes: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub touched: alloc::vec::Vec<alloc::string::String>,
    pub expires_ms: u64,
    #[serde(
        default = "crate::defaults::false_flag",
        skip_serializing_if = "crate::defaults::is_false"
    )]
    pub orphaned: bool,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub orphaned_since_ms: Option<u64>,
}

/// Actionable conflict payload teaching the caller who holds the overlap,
/// what paths they actually touched, and which narrower units are available.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeachingConflict {
    pub code: alloc::string::String,
    pub message: alloc::string::String,
    pub conflict: ClaimConflict,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub holder_touched: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub holder_pinned: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub suggested_units: alloc::vec::Vec<alloc::string::String>,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub open_neighbors: alloc::vec::Vec<OpenNeighborView>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub waiter: Option<ClaimWaiter>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_ms: Option<u64>,
    #[serde(
        default = "crate::defaults::false_flag",
        skip_serializing_if = "crate::defaults::is_false"
    )]
    pub orphaned: bool,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub orphaned_since_ms: Option<u64>,
}
