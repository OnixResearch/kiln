const LABEL_SELECTION: &[u8] = b"selection";

const LABEL_OPERATION: &[u8] = b"operation";

#[derive(Clone, Debug, Eq, PartialEq)]
/// A published selection awaiting its settlement by one result or unobserved closure.
///
/// The frontier keeps these in canonical selection-identity order and counts them against the
/// outstanding-selection bound; a pick that has not reported back makes the planner `Wait`.
pub struct OutstandingSelection {
    /// Selection identity a result or closure must name to settle this entry.
    pub selection_id: crate::identity::Id,
    /// Candidate the selection chose.
    pub candidate_id: crate::identity::Id,
    /// Parent moment the operation explores from; a result must name the same parent.
    pub parent_moment_id: crate::identity::Id,
    /// Generated operation identity the consumer executes; a result must name the same operation.
    pub operation_id: crate::identity::Id,
    /// Campaign-wide selection ordinal, counting published selections from 1.
    pub ordinal: u64,
    /// The candidate's declared costs, charged to the campaign budgets when the selection was
    /// published, in canonical dimension order.
    pub reserved_costs: alloc::vec::Vec<super::bounds::ResourceAmount>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Generation-fenced control-branch update that publishes one selection event.
///
/// The consumer may execute the selected operation only after the host durably admits the event
/// and commits this exact branch update (`r[campaign.publication_fence]`).
// `PublicationPlan` is the published Campaign core API name of a selection's branch fence.
pub struct PublicationPlan {
    /// Identity of the `SelectionPublished` control event, derived by
    /// [`SelectionDecision::derive`].
    pub event_id: crate::identity::Id,
    /// Campaign the event belongs to, copied from the decision.
    pub campaign_id: crate::identity::Id,
    /// Choregraph control branch to update, from the consumer's planning inputs.
    pub control_branch_id: crate::identity::Id,
    /// Branch head the update must build on; when the head moved, the host rejects the plan and
    /// Campaign replans from a fresh projection.
    pub expected_head_id: crate::identity::Id,
    /// Branch generation the compare-and-set update expects.
    pub expected_generation: u64,
    /// Frontier state the selection was planned against, copied from the decision.
    pub state_before_id: crate::identity::Id,
    /// Selection the event publishes, copied from the decision.
    pub selection_id: crate::identity::Id,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// The `Select` answer: one deterministic pick of a candidate, its generated operation, and the
/// plan that publishes it.
///
/// The core builds it while planning; it claims nothing about execution
/// (`r[campaign.selection.non_claim]`).
// r[impl campaign.selection]
pub struct SelectionDecision {
    /// Selection identity, derived from the planning inputs and branch fence this decision binds.
    pub selection_id: crate::identity::Id,
    /// Campaign-wide selection ordinal: one more than the selections already published.
    pub ordinal: u64,
    /// Campaign the selection belongs to.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the selection was planned against; publication applies to that state only.
    pub state_before_id: crate::identity::Id,
    /// Candidate chosen from the frontier.
    pub candidate_id: crate::identity::Id,
    /// The candidate's parent moment, which the operation explores from.
    pub parent_moment_id: crate::identity::Id,
    /// Operation identity the consumer executes, derived from the selection, candidate, and
    /// ordinal so each reuse of a candidate gets a distinct operation.
    pub operation_id: crate::identity::Id,
    /// Guidance record whose ranks the choice used; newer guidance makes the decision stale.
    pub guidance_id: crate::identity::Id,
    /// Selection profile that decided how to pick.
    pub profile_id: crate::identity::Id,
    /// Entropy ticket of an exploratory pick; `None` for a ranked pick.
    pub entropy_id: Option<crate::identity::Id>,
    /// The candidate's declared costs, charged to the budgets on publication, in canonical
    /// dimension order.
    pub reserved_costs: alloc::vec::Vec<super::bounds::ResourceAmount>,
    /// Branch update the host must durably commit before the operation may run.
    pub publication_plan: PublicationPlan,
}

impl SelectionDecision {
    /// Completes a planned decision: sorts `reserved_costs` by dimension, copies the campaign and
    /// state into the plan, and derives the selection, operation, and event identities.
    ///
    /// It checks nothing against the frontier; publication replays those checks.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `campaign_id` is absent or not a
    /// campaign identity, and `ArithmeticOverflow` when the cost list length has no `u64`
    /// representation.
    // r[impl campaign.selection]
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.reserved_costs.sort_by_key(|cost| cost.dimension_id);
        self.publication_plan.campaign_id = self.campaign_id;
        self.publication_plan.state_before_id = self.state_before_id;
        self.selection_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Selection,
            LABEL_SELECTION,
            |mut writer| {
                writer = writer.id(self.campaign_id);
                writer = writer.id(self.state_before_id);
                writer = writer.u64(self.ordinal);
                writer = writer.id(self.candidate_id);
                writer = writer.id(self.parent_moment_id);
                writer = writer.id(self.guidance_id);
                writer = writer.id(self.profile_id);
                writer = writer.id(self.publication_plan.control_branch_id);
                writer = writer.id(self.publication_plan.expected_head_id);
                writer = writer.u64(self.publication_plan.expected_generation);
                writer = writer.option_id(self.entropy_id);
                writer = super::bounds::write_resources(writer, &self.reserved_costs)?;
                Ok(writer)
            },
        )?;
        self.operation_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Operation,
            LABEL_OPERATION,
            |mut writer| {
                writer = writer.id(self.selection_id);
                writer = writer.id(self.candidate_id);
                writer = writer.u64(self.ordinal);
                Ok(writer)
            },
        )?;
        self.publication_plan.selection_id = self.selection_id;
        self.publication_plan.event_id = super::events::derive_event_id(
            &super::events::ControlEventKind::SelectionPublished,
            self.campaign_id,
            self.state_before_id,
            &[self.selection_id],
        )?;
        Ok(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Published selection with the exact policy inputs replay re-validates.
pub struct SelectionEvent {
    /// Identity of this `SelectionPublished` control event, equal to the plan's `event_id`.
    pub event_id: crate::identity::Id,
    /// The published decision.
    pub decision: SelectionDecision,
    /// Selection profile that planned the decision; its identity is the decision's `profile_id`.
    pub profile: alloc::boxed::Box<super::selection::SelectionProfile>,
    /// Explicit entropy ticket of an exploratory decision; its identity is the decision's
    /// `entropy_id`. Ranked decisions carry none.
    pub entropy: Option<super::entropy::EntropyTicket>,
}

impl SelectionEvent {
    /// Builds the publication event of one planned selection with the profile and entropy ticket
    /// of the request that planned it.
    ///
    /// # Errors
    ///
    /// Returns `CrossedIdentity` when the profile or ticket identity differs from the one the
    /// decision names.
    pub fn new(
        decision: SelectionDecision,
        profile: super::selection::SelectionProfile,
        entropy: Option<super::entropy::EntropyTicket>,
    ) -> crate::error::CampaignResult<Self> {
        let event = Self {
            event_id: decision.publication_plan.event_id,
            decision,
            profile: alloc::boxed::Box::new(profile),
            entropy,
        };
        event.check_policy_inputs()?;
        debug_assert_eq!(event.event_id, event.decision.publication_plan.event_id);
        Ok(event)
    }

    /// Checks that the carried profile and ticket are the ones the decision names.
    ///
    /// # Errors
    ///
    /// Returns `CrossedIdentity` when the profile or ticket identity differs from the decision.
    pub fn check_policy_inputs(&self) -> crate::error::CampaignResult<()> {
        let ticket_id = self.entropy.as_ref().map(|ticket| ticket.entropy_id);
        if self.profile.profile_id != self.decision.profile_id
            || ticket_id != self.decision.entropy_id
        {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        Ok(())
    }
}
