//! Stable Campaign model API, composed from capability-owned contracts.

mod admission;
mod bounds;
mod caches;
mod candidates;
mod decision;
mod entropy;
mod events;
mod guidance;
mod observation;
mod projection;
mod pruning;
mod publication;
mod receipts;
mod selection;
mod snapshots;
mod stopping;
mod termination;

pub use admission::{CampaignAdmission, derive_campaign_event_id};
pub use bounds::{
    ExplorationBound, ExplorationBounds, MAX_RANK_MAGNITUDE, MIN_CONTROL_EVENTS, ResourceAmount,
    check_len, check_len_at_least_one, write_resources,
};
pub use caches::{CacheProjection, derive_cache_id};
pub use candidates::{
    AdmissionDecision, AdmissionOutcome, AdmissionRefusal, AdmissionRefusalReason, AdmissionRule,
    CandidateBatchEvent, CandidateRecord, CandidateState, CandidateStatus, DuplicateCandidateRule,
    DuplicateOrigin, derive_admission_outcomes_id,
};
pub use decision::{DecisionPlan, NextDecision, PlanningWork, WaitReason};
pub use entropy::EntropyTicket;
pub use events::{CampaignControlEvent, ControlEventKind, derive_event_id};
pub use guidance::{
    GuidanceDynamics, GuidanceEvent, GuidanceRecord, GuidanceRevisionRequest,
    derive_revision_invalidation_id,
};
pub use observation::{ChildObservation, FindingRef, ResultEvent, ResultObservation};
pub use projection::{ProjectionBinding, RootMoment};
pub use pruning::{
    PruneEvent, PruneRequest, RetentionPlanRequest, derive_prune_invalidation_id,
    derive_prune_plan_id,
};
pub use publication::{OutstandingSelection, PublicationPlan, SelectionDecision, SelectionEvent};
pub use receipts::{
    CampaignReceipt, EventReceiptRequest, NON_CLAIM_COUNT, NonClaim, ReceiptClaims,
    RefusalReceiptRequest, derive_cost_reservation_id, derive_receipt_id,
};
pub use selection::{
    SelectionCountDecay, SelectionMode, SelectionProfile, SelectionRequest, StoppingRule,
};
pub use snapshots::write_ids;
pub use stopping::{
    DiscoveryStatistics, ResidualDiscoveryReceipt, StopDecision, StopEvent, StopReason,
    derive_stop_id, report_residual_discovery,
};
pub use termination::{
    ClosureEvent, RetirementEvent, RetirementOrigin, RetirementRequest, UnobservedClosure,
    derive_closure_id, derive_retirement_invalidation_id,
};

/// Admission schema version this core accepts; `CampaignAdmission::schema_version` must equal
/// it, or admission fails with `UnsupportedVersion`. It is framed into the campaign identity.
pub const CAMPAIGN_SCHEMA_VERSION: u32 = 1;

/// Parts-per-million scale of the exploratory threshold: `threshold_parts_per_million` is at
/// most this value, and the explore branch runs when the explore draw modulo it is below the
/// threshold.
pub const ENTROPY_SCALE: u64 = 1_000_000;

/// Width in bytes of one entropy draw window: each draw reads a little-endian `u64` from the
/// ticket bytes, the explore draw from `0..8` and the index draw from `8..16`.
pub const ENTROPY_PREFIX_BYTES: usize = 8;

/// Exclusive end of the entropy ticket index-draw window.
pub const ENTROPY_INDEX_DRAW_END: usize = 16;

/// Index of the first rank dimension: the most significant rank, and the one that
/// `SubtractFromFirstRank` decay lowers.
pub const RANK_FIRST_DIMENSION: usize = 0;

/// Length of an empty collection; `check_len_at_least_one` refuses it.
pub const EMPTY_COUNT: usize = 0;

/// Selection count of a never-selected candidate; also the starting selection and
/// guidance-record counts and the reserved amount of a dimension without reservations.
pub const NO_SELECTIONS: u64 = 0;

/// Step of one: the increment of every checked counter, such as a selection ordinal, a
/// candidate depth below its parent, or the control-event count.
pub const UNIT_COST: u64 = 1;
