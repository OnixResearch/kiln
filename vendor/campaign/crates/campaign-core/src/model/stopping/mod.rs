mod estimate;

pub use estimate::{DiscoveryStatistics, ResidualDiscoveryReceipt, report_residual_discovery};

const LABEL_STOP: &[u8] = b"stop";

#[derive(Clone, Debug, Eq, PartialEq)]
/// Why policy selection ended: the reason a `Stop` answer or an admitted stop carries.
// r[impl campaign.stop]
pub enum StopReason {
    /// No candidate is selectable or awaits guidance, no selection is outstanding, and no retained
    /// candidate exceeds a remaining budget.
    FrontierExhausted,
    /// No candidate is selectable and some retained candidate's declared cost exceeds a remaining
    /// budget; the dimensions are listed in canonical order.
    BudgetExhausted {
        /// Budget dimensions that block all eligible candidates.
        dimensions: alloc::vec::Vec<crate::identity::Id>,
    },
    /// The consumer stopped the campaign explicitly, including the history adapter's host-capacity stop.
    ConsumerRequested {
        /// Consumer supplied bounded reason identity.
        reason_id: crate::identity::Id,
    },
    /// The selection profile's stopping rule ended the campaign, such as on reaching its finding limit.
    PolicyRequested {
        /// Policy supplied bounded reason identity.
        reason_id: crate::identity::Id,
    },
    /// The non-pipelining campaign has at least the supplied number of stalled results.
    /// Stop admission checks that state fact, not whether a profile declared the threshold.
    SaturationReached {
        /// Positive minimum number of consecutive results without progress.
        stalled_result_count: u64,
    },
    /// The campaign published `max_selections` selections and none remain outstanding.
    SelectionLimitReached,
    /// No selection is outstanding and either no control-event headroom remains for another
    /// selection, its settlement, and a stop, or no eligible candidate exists and an unguided
    /// candidate that fits its budget cannot receive guidance, a selection, that selection's
    /// settlement, and the stop within the control-event bound.
    ControlEventLimitReached,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// A terminal stop decision against one exact frontier state, built by the core.
///
/// After a stop is accepted, no further selection is emitted and new work is refused.
pub struct StopDecision {
    /// Stop identity, derived by [`derive_stop_id`].
    pub stop_id: crate::identity::Id,
    /// Campaign that stops.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the stop was decided against.
    pub state_before_id: crate::identity::Id,
    /// Why selection ended.
    pub reason: StopReason,
    /// Acknowledges that unexplored operations or moments can remain; always `true` for a
    /// decision the core builds, and replay refuses a stop event without it.
    pub incomplete_search_acknowledged: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// `StopAccepted` control event: the recorded form of an admitted [`StopDecision`].
pub struct StopEvent {
    /// Control event identity, derived over the stop identity.
    pub event_id: crate::identity::Id,
    /// Campaign that stops.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the stop was admitted against.
    pub state_before_id: crate::identity::Id,
    /// The admitted stop decision.
    pub stop: StopDecision,
}

/// Derives a stop identity from its campaign, state, reason (budget dimensions canonically
/// sorted), and incomplete-search acknowledgement.
///
/// Identity kinds and the reason's admissibility are not checked here; `admit_stop` does that.
///
/// # Errors
///
/// Returns `ArithmeticOverflow` when the budget-dimension count has no `u64` representation.
pub fn derive_stop_id(stop: &StopDecision) -> crate::error::CampaignResult<crate::identity::Id> {
    crate::identity::derive_id_with(crate::identity::IdKind::Stop, LABEL_STOP, |mut writer| {
        writer = writer.id(stop.campaign_id);
        writer = writer.id(stop.state_before_id);
        writer = match &stop.reason {
            StopReason::FrontierExhausted => writer.u32(STOP_FRONTIER),
            StopReason::BudgetExhausted { dimensions } => {
                let with_reason = writer.u32(STOP_BUDGET);
                let sorted = crate::identity::sorted_copy(dimensions);
                super::snapshots::write_ids(with_reason, &sorted)?
            }
            StopReason::ConsumerRequested { reason_id } => writer.u32(STOP_CONSUMER).id(*reason_id),
            StopReason::PolicyRequested { reason_id } => writer.u32(STOP_POLICY).id(*reason_id),
            StopReason::SelectionLimitReached => writer.u32(STOP_SELECTION_LIMIT),
            StopReason::ControlEventLimitReached => writer.u32(STOP_CONTROL_EVENT_LIMIT),
            StopReason::SaturationReached {
                stalled_result_count,
            } => writer.u32(STOP_SATURATION).u64(*stalled_result_count),
        };
        writer = writer.bool(stop.incomplete_search_acknowledged);
        Ok(writer)
    })
}

const STOP_FRONTIER: u32 = 1;

const STOP_BUDGET: u32 = 2;

const STOP_CONSUMER: u32 = 3;

const STOP_POLICY: u32 = 4;

const STOP_SELECTION_LIMIT: u32 = 5;

const STOP_CONTROL_EVENT_LIMIT: u32 = 6;

const STOP_SATURATION: u32 = 7;
