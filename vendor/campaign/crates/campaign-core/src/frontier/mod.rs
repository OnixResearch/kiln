mod access;
mod admission;
mod chain;
mod dispatch;
#[cfg(test)]
pub(crate) mod fixture;
mod lookup;
mod replay;
pub(crate) mod reserve;
mod retention;
pub(crate) mod settlement;
pub(crate) mod validation;
pub use replay::{apply_control_event, reconstruct};
/// Depth of every admitted root moment.
pub const ROOT_DEPTH: u64 = 0;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// One moment known to the frontier with its depth below a root.
pub struct KnownMoment {
    /// Root or child moment identity.
    pub moment_id: crate::identity::Id,
    /// Roots have depth zero; a child has the depth of the candidate whose selection produced it.
    pub depth: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// One settled selection and the result or closure identity that settled it.
pub struct Settlement {
    /// Settled selection identity.
    pub selection_id: crate::identity::Id,
    /// Accepted result identity or unobserved-closure identity.
    pub settlement_id: crate::identity::Id,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// One accepted exploration payload and the single child moment or result it belongs to.
pub struct PayloadBinding {
    /// `EventPayload` identity of a child exploration event or of a result.
    pub payload_id: crate::identity::Id,
    /// Child moment or result identity the payload is bound to.
    pub owner_id: crate::identity::Id,
}
#[derive(Clone, Debug, Eq, PartialEq)]
/// The first discovery of one child moment, recorded once by the first accepted result that
/// reported it; later rediscoveries resolve to this same record instead of a new one.
// r[impl campaign.fd.identity]
pub struct StableDiscovery {
    /// The discovered child moment, the key of the record.
    pub child_moment_id: crate::identity::Id,
    /// Stable discovery identity the first reporting child reservation carried.
    pub discovery_id: crate::identity::Id,
    /// `EventPayload` identity of the child exploration event first reported.
    pub event_payload_id: crate::identity::Id,
    /// The accepted result that first discovered the child moment.
    pub first_result_id: crate::identity::Id,
}
#[derive(Clone, Debug, Eq, PartialEq)]
/// One campaign's frontier, reconstructed from its control lineage.
///
/// Only `reconstruct` and `apply_control_event` produce a state: every field is private, and the
/// core exposes read accessors, so a host can neither build nor edit one. A state built with a
/// struct literal does not compile:
///
/// ```compile_fail
/// fn obtain(
///     events: &[campaign_core::CampaignControlEvent],
/// ) -> campaign_core::CampaignResult<campaign_core::FrontierState> {
///     let state = campaign_core::FrontierState { state_id: campaign_core::Id::absent(), ..campaign_core::reconstruct(events)? };
///     Ok(state)
/// }
/// ```
///
/// while the same state obtained from `reconstruct` does:
///
/// ```
/// fn obtain(
///     events: &[campaign_core::CampaignControlEvent],
/// ) -> campaign_core::CampaignResult<campaign_core::FrontierState> {
///     let state = campaign_core::reconstruct(events)?;
///     Ok(state)
/// }
/// ```
///
/// Assigning a field does not compile:
///
/// ```compile_fail
/// fn edit(
///     events: &[campaign_core::CampaignControlEvent],
/// ) -> campaign_core::CampaignResult<campaign_core::Id> {
///     let mut state = campaign_core::reconstruct(events)?;
///     state.state_id = campaign_core::Id::absent();
///     Ok(state.state_id())
/// }
/// ```
///
/// while reading it through its accessor does:
///
/// ```
/// fn edit(
///     events: &[campaign_core::CampaignControlEvent],
/// ) -> campaign_core::CampaignResult<campaign_core::Id> {
///     let mut state = campaign_core::reconstruct(events)?;
///     let _ = state.state_id();
///     Ok(state.state_id())
/// }
/// ```
// r[impl campaign.frontier]
// r[impl campaign.identity.sealed_state]
// r[verify campaign.identity.sealed_state]
// `FrontierState` is the published Campaign core API name of the sealed state.
pub struct FrontierState {
    /// Admitted campaign the lineage starts with.
    admission: crate::model::CampaignAdmission,
    /// Admitted candidates in canonical candidate order.
    candidates: alloc::vec::Vec<crate::model::CandidateState>,
    /// Sum and sample count of accepted rewards, keyed by the selected candidate.
    rewards: alloc::collections::BTreeMap<crate::identity::Id, (u128, u64)>,
    /// Outstanding selections in canonical selection order.
    outstanding: alloc::vec::Vec<crate::model::OutstandingSelection>,
    /// Accepted result identities in canonical order.
    accepted_results: alloc::vec::Vec<crate::identity::Id>,
    /// First discoveries in canonical child-moment order.
    discoveries: alloc::vec::Vec<crate::frontier::StableDiscovery>,
    /// Known root and child moments in canonical moment order.
    known_moments: alloc::vec::Vec<crate::frontier::KnownMoment>,
    /// Settled selections in canonical selection order.
    settled: alloc::vec::Vec<crate::frontier::Settlement>,
    /// Child reservation identities bound by accepted results.
    reservations: alloc::vec::Vec<crate::identity::Id>,
    /// Every accepted child and result payload with the one owner it is bound to.
    payload_bindings: alloc::vec::Vec<crate::frontier::PayloadBinding>,
    /// Accepted findings in canonical finding order.
    findings: alloc::vec::Vec<crate::model::FindingRef>,
    /// Recorded terminal stop.
    stopped: Option<crate::model::StopDecision>,
    /// Every applied control event identity, the admission included.
    control_event_ids: alloc::collections::BTreeSet<crate::identity::Id>,
    /// Reserved costs in canonical dimension order.
    reserved_resources: alloc::vec::Vec<crate::model::ResourceAmount>,
    /// Published selections.
    selection_count: u64,
    /// Consecutive observed settlements with no new child or strict guidance improvement.
    stalled_results: u64,
    /// A guidance improvement occurred after publication of the outstanding selection.
    improved_while_outstanding: bool,
    /// Admitted guidance records.
    guidance_record_count: u64,
    /// Applied control events, the admission included.
    control_event_count: u64,
    /// Rank-vector length fixed by the first admitted guidance record.
    rank_length: Option<usize>,
    /// Chained identity of the lineage that built the state.
    state_id: crate::identity::Id,
}
