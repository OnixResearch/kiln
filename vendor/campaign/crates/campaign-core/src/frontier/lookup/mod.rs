//! Counters, identities, and keyed lookups of the sealed frontier state.

impl crate::frontier::FrontierState {
    /// Published selections.
    #[must_use]
    pub const fn selection_count(&self) -> u64 {
        self.selection_count
    }
    /// Admitted guidance records.
    #[must_use]
    pub const fn guidance_record_count(&self) -> u64 {
        self.guidance_record_count
    }
    /// Applied control events, the admission included.
    #[must_use]
    pub const fn control_event_count(&self) -> u64 {
        self.control_event_count
    }
    /// The chained identity of the control lineage that built the state.
    #[must_use]
    pub const fn state_id(&self) -> crate::identity::Id {
        self.state_id
    }
    /// Whether the control event `event_id` is applied to the state, the admission included.
    #[must_use]
    pub fn has_control_event(&self, event_id: crate::identity::Id) -> bool {
        self.control_event_ids.contains(&event_id)
    }
    /// Every applied control event identity, the admission included, in canonical order.
    #[must_use]
    pub fn control_event_ids(
        &self,
    ) -> impl ExactSizeIterator<Item = crate::identity::Id> + DoubleEndedIterator + '_ {
        self.control_event_ids.iter().copied()
    }
    /// The campaign's guidance rank-vector length, fixed by its first admitted guidance record.
    #[must_use]
    pub(crate) const fn rank_length(&self) -> Option<usize> {
        self.rank_length
    }
    /// Requires a request or event built for this campaign's current state.
    ///
    /// # Errors
    ///
    /// Returns `StaleState` without identities for another campaign, and `StaleState` naming the
    /// current and the presented state for another state of this campaign.
    // r[impl campaign.errors.context]
    pub(crate) fn require_current_state(
        &self,
        campaign_id: crate::identity::Id,
        state_id: crate::identity::Id,
    ) -> crate::error::CampaignResult<()> {
        if campaign_id != self.admission.campaign_id {
            return Err(crate::error::CampaignError::StaleState {
                current: None,
                presented: None,
            });
        }
        if state_id != self.state_id {
            return Err(crate::error::CampaignError::StaleState {
                current: Some(self.state_id),
                presented: Some(state_id),
            });
        }
        Ok(())
    }
    /// Returns the one stable discovery of a child moment, shared by every path that found it.
    ///
    /// This and the other keyed lookups (`payload_owner`, `candidate`, `known_moment_depth`) binary
    /// search the canonical (sorted) order every state carries.
    #[must_use]
    // r[impl campaign.fd.identity]
    pub fn discovery(
        &self,
        child_moment_id: crate::identity::Id,
    ) -> Option<&crate::frontier::StableDiscovery> {
        crate::identity::collection::sorted_position(
            &self.discoveries,
            child_moment_id,
            |discovery| discovery.child_moment_id,
        )
        .map(|index| &self.discoveries[index])
    }
    /// Returns the child moment or result an accepted payload is bound to.
    #[must_use]
    pub fn payload_owner(&self, payload_id: crate::identity::Id) -> Option<crate::identity::Id> {
        crate::identity::collection::sorted_position(
            &self.payload_bindings,
            payload_id,
            |binding| binding.payload_id,
        )
        .map(|index| self.payload_bindings[index].owner_id)
    }
    /// Returns the admitted candidate `candidate_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingCandidate` when no admitted candidate has that identity.
    pub fn candidate(
        &self,
        candidate_id: crate::identity::Id,
    ) -> crate::error::CampaignResult<&crate::model::CandidateState> {
        crate::identity::collection::sorted_position(&self.candidates, candidate_id, |candidate| {
            candidate.candidate.candidate_id
        })
        .map(|index| &self.candidates[index])
        .ok_or(crate::error::CampaignError::MissingCandidate {
            candidate_id: Some(candidate_id),
        })
    }
    /// Whether `moment_id` is a known root or child moment.
    #[must_use]
    pub fn has_known_moment(&self, moment_id: crate::identity::Id) -> bool {
        self.known_moment_depth(moment_id).is_some()
    }
    /// Returns the depth of a known root or child moment.
    #[must_use]
    pub fn known_moment_depth(&self, moment_id: crate::identity::Id) -> Option<u64> {
        crate::identity::collection::sorted_position(&self.known_moments, moment_id, |moment| {
            moment.moment_id
        })
        .map(|index| self.known_moments[index].depth)
    }
    /// Whether some outstanding selection selected `candidate_id`.
    #[must_use]
    pub fn has_outstanding_for_candidate(&self, candidate_id: crate::identity::Id) -> bool {
        self.outstanding
            .iter()
            .any(|selection| selection.candidate_id == candidate_id)
    }
    /// Candidate identities of every outstanding selection in canonical order (a candidate with
    /// several outstanding selections repeats), built once so a loop over candidates tests each
    /// for outstanding work by binary search instead of scanning `outstanding`.
    #[must_use]
    pub(crate) fn outstanding_candidate_ids(&self) -> alloc::vec::Vec<crate::identity::Id> {
        let mut candidate_ids: alloc::vec::Vec<crate::identity::Id> = self
            .outstanding
            .iter()
            .map(|selection| selection.candidate_id)
            .collect();
        candidate_ids.sort_unstable();
        debug_assert_eq!(candidate_ids.len(), self.outstanding.len());
        candidate_ids
    }
}
