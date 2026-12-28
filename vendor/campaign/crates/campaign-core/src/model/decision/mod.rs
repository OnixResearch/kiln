#[derive(Clone, Debug, Eq, PartialEq)]
/// Why no candidate can be selected now although the campaign has not stopped; the consumer
/// supplies the named input and asks again.
// r[impl campaign.wait]
pub enum WaitReason {
    /// No candidate is selectable, and a retained candidate without guidance fits every
    /// remaining budget while the guidance-record and control-event bounds leave room to guide
    /// and select it.
    AwaitingGuidance,
    /// No candidate is selectable or awaits guidance, and published selections remain
    /// outstanding: their results or closures can change the frontier.
    AwaitingResults,
    /// A candidate is selectable, but the outstanding-selection bound is full until an
    /// outstanding selection settles.
    AwaitingCapacity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// The core's answer to "what should I try next?": select a candidate, wait, or stop.
///
/// Planning returns the first applicable answer in one fixed precedence: the recorded stop, the
/// selection and control-event bounds, the finding limit, a selection or `AwaitingCapacity`,
/// `AwaitingGuidance`, `AwaitingResults`, then the remaining stops.
// `NextDecision` is the published Campaign core API name of the planner answer.
pub enum NextDecision {
    /// Try this candidate: a selection to publish as a control event before the consumer runs
    /// it. It claims nothing about execution.
    Select(alloc::boxed::Box<super::publication::SelectionDecision>),
    /// Nothing can be selected now, for the given reason.
    Wait(WaitReason),
    /// Selection ends: a new stop decision to publish, or the recorded stop repeated unchanged.
    Stop(alloc::boxed::Box<super::stopping::StopDecision>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// One planned decision with the state it was planned against and the declared policies of the
/// request's selection profile.
// `DecisionPlan` is the published Campaign core API name of the planned decision.
pub struct DecisionPlan {
    /// Campaign the decision is for.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the decision was planned against.
    pub state_id: crate::identity::Id,
    /// The planned answer.
    pub decision: NextDecision,
    /// Scheduling policy identity of the request's selection profile.
    pub scheduling_policy_id: crate::identity::Id,
    /// Admission policy identity of the request's selection profile.
    pub admission_policy_id: crate::identity::Id,
    /// Coalescing policy identity of the request's selection profile.
    pub coalescing_policy_id: crate::identity::Id,
    /// Semantic work the production planner performed for this decision.
    pub work: PlanningWork,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Semantic planning work reported separately from decision fields.
pub struct PlanningWork {
    /// Candidate records inspected for eligibility.
    pub candidates_examined: u64,
    /// Candidates that were eligible for selection.
    pub eligible_candidates: u64,
}

impl PlanningWork {
    /// Work for a decision that examined no candidate.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            candidates_examined: 0,
            eligible_candidates: 0,
        }
    }
}
