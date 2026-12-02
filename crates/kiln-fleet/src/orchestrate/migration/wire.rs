//! Wire-level status, overview, prerequisite, and step-reply models.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMovePrerequisite {
    pub id: String,
    pub owner: String,
    pub satisfied: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveStatus {
    pub plan: kiln_fleet_core::guest_move::GuestMovePlan,
    pub steps: Vec<kiln_fleet_core::guest_move::PlannedGuestMoveStep>,
    pub current_step: Option<kiln_fleet_core::guest_move::GuestMoveStepKind>,
    pub outcome: kiln_fleet_core::guest_move::GuestMoveOutcome,
    pub source_retired: bool,
    pub aspen_grant: Option<kiln_fleet_core::guest_move::DestinationPlacementGrant>,
    pub source_fence: Option<kiln_types::ContentId>,
    pub reconnect: Option<kiln_fleet_core::guest_move::ReconnectConfirmation>,
    pub updated_ms: u64,
}

impl GuestMoveStatus {
    #[must_use]
    pub fn from_state(
        state: &kiln_fleet_core::guest_move::GuestMoveState,
        updated_ms: u64,
    ) -> Self {
        Self {
            plan: state.plan.clone(),
            steps: state.plan.steps.clone(),
            current_step: state.current_step().map(|step| step.kind),
            outcome: state.outcome,
            source_retired: state.source_retired(),
            aspen_grant: state.aspen_grant.clone(),
            source_fence: state.source_fence.clone(),
            reconnect: state.reconnect.clone(),
            updated_ms,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveOverview {
    pub schema: String,
    pub available: bool,
    pub reason: String,
    pub prerequisites: Vec<GuestMovePrerequisite>,
    pub ordered_steps: Vec<kiln_fleet_core::guest_move::GuestMoveStepKind>,
    pub moves: Vec<GuestMoveStatus>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderStepReply<T> {
    Confirmed(T),
    LostReply { cause: String },
    Failed { cause: String },
}
