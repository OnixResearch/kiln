//! Read accessors and keyed lookups of the sealed frontier state.

impl crate::frontier::FrontierState {
    /// The admitted campaign the lineage starts with.
    #[must_use]
    pub const fn admission(&self) -> &crate::model::CampaignAdmission {
        &self.admission
    }
    /// Admitted candidates in canonical candidate order.
    #[must_use]
    pub fn candidates(&self) -> &[crate::model::CandidateState] {
        &self.candidates
    }
    /// Sum and count of accepted reward samples for a candidate, or `(0, 0)` without samples.
    #[must_use]
    pub fn reward_tally(&self, candidate_id: crate::identity::Id) -> (u128, u64) {
        self.rewards.get(&candidate_id).copied().unwrap_or_default()
    }
    /// Outstanding selections in canonical selection order.
    #[must_use]
    pub fn outstanding(&self) -> &[crate::model::OutstandingSelection] {
        &self.outstanding
    }
    /// Accepted result identities in canonical order.
    #[must_use]
    pub fn accepted_results(&self) -> &[crate::identity::Id] {
        &self.accepted_results
    }
    /// First discoveries in canonical child-moment order.
    #[must_use]
    pub fn discoveries(&self) -> &[crate::frontier::StableDiscovery] {
        &self.discoveries
    }
    /// Known root and child moments in canonical moment order.
    #[must_use]
    pub fn known_moments(&self) -> &[crate::frontier::KnownMoment] {
        &self.known_moments
    }
    /// Settled selections in canonical selection order.
    #[must_use]
    pub fn settled(&self) -> &[crate::frontier::Settlement] {
        &self.settled
    }
    /// Child reservation identities bound by accepted results, in canonical order.
    #[must_use]
    pub fn reservations(&self) -> &[crate::identity::Id] {
        &self.reservations
    }
    /// Every accepted child and result payload with its one owner, in canonical payload order.
    #[must_use]
    pub fn payload_bindings(&self) -> &[crate::frontier::PayloadBinding] {
        &self.payload_bindings
    }
    /// Accepted findings in canonical finding order.
    #[must_use]
    pub fn findings(&self) -> &[crate::model::FindingRef] {
        &self.findings
    }
    /// Number of consecutive observed results without a new child or strict guidance improvement.
    ///
    /// Available only for campaigns admitted with `max_outstanding == 1`. A closure is unknown
    /// evidence and resets the run; a repeat observation of an already known child does not.
    #[must_use]
    pub const fn stalled_results(&self) -> Option<u64> {
        if self.admission.bounds.max_outstanding == 1 {
            Some(self.stalled_results)
        } else {
            None
        }
    }
    /// Reserved costs in canonical dimension order.
    #[must_use]
    pub fn reserved_resources(&self) -> &[crate::model::ResourceAmount] {
        &self.reserved_resources
    }
    /// The recorded terminal stop, if any.
    #[must_use]
    pub const fn stopped(&self) -> Option<&crate::model::StopDecision> {
        self.stopped.as_ref()
    }
}
