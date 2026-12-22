//! Pure planning and ordered step transitions for moving one running guest attempt.

mod advance;
mod build;
mod coding_agent;
mod machine;
mod overlay;
#[cfg(test)]
mod tests;
mod types;

pub use build::plan_guest_move;
pub use coding_agent::{
    CODING_AGENT_HANDOFF_SCHEMA, ClaimLeaseToken, CodingAgentHandoffInput,
    CodingAgentSessionHandoff, MAX_CLAIM_SCOPE_BYTES, MAX_HANDOFF_CLAIMS, MAX_JJ_OP_ID_BYTES,
    MAX_PTY_SCROLLBACK_BYTES,
};
pub use overlay::{
    DEFAULT_OVERLAY_MTU, GUEST_OVERLAY_SCHEMA, GuestOverlayEndpoint, MAX_OVERLAY_ADDR_BYTES,
    MAX_OVERLAY_ATTACHMENT_BYTES, MAX_OVERLAY_MTU, MIN_OVERLAY_MTU, OverlayRouteAttachment,
    is_aspen_native_fabric_ip, is_tailscale_ip, parse_aspen_native_http_reconnect_addr,
    validate_aspen_native_reconnect_socket_addr,
};
pub use types::{
    DestinationAdmission, DestinationPlacementGrant, GuestCompatibilityProfile, GuestMovePlan,
    GuestMoveRequest, GuestMoveSource, GuestMoveStepKind, GuestMoveStepStatus, GuestMoveSubmit,
    GuestRunState, GuestSourceKind, PlannedGuestMoveStep, ReconnectConfirmation,
};

pub const GUEST_MOVE_PLAN_SCHEMA: &str = "kiln.fleet-guest-move-plan.v1";
pub const GUEST_MOVE_STEP_SCHEMA: &str = "kiln.fleet-guest-move-step.v1";
pub const MAX_GUEST_MOVE_HOST_BYTES: usize = 128;
pub const MAX_GUEST_MOVE_VERSION_BYTES: usize = 64;
pub const MAX_GUEST_MOVE_DIAGNOSTIC_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestMoveOutcome {
    Planned,
    InProgress,
    Completed,
    Uncertain,
    RestoreFailedPaused,
    Aborted,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveEffect {
    pub plan: crate::types::ContentId,
    pub step_identity: crate::types::ContentId,
    pub kind: GuestMoveStepKind,
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub fence: u64,
    pub source_host: alloc::string::String,
    pub destination_host: alloc::string::String,
    pub target_placement_version: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GuestMoveStepObservation {
    Confirmed { evidence: crate::types::ContentId },
    LostReply { cause: alloc::string::String },
    Failed { cause: alloc::string::String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GuestMoveReconcileObservation {
    Observed { evidence: crate::types::ContentId },
    Failed { cause: alloc::string::String },
    StillUnknown { cause: alloc::string::String },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveState {
    pub plan: GuestMovePlan,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub aspen_grant: Option<DestinationPlacementGrant>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_fence: Option<crate::types::ContentId>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reconnect: Option<ReconnectConfirmation>,
    pub outcome: GuestMoveOutcome,
}
