//! Admission of a reviewed proposal's actions through the existing entry points, each against
//! the state the previous admitted event produced.

/// Frontier state and control events of a review in progress.
pub(super) struct Scratch {
    /// State after every event admitted so far.
    pub(super) state: crate::frontier::FrontierState,
    /// Admitted events in publication order.
    pub(super) events: alloc::vec::Vec<crate::model::CampaignControlEvent>,
}

impl Scratch {
    /// Applies one admitted event to the scratch state and appends it.
    fn applied(
        mut self,
        event: crate::model::CampaignControlEvent,
    ) -> crate::error::CampaignResult<Self> {
        self.state = crate::frontier::apply_control_event(self.state, &event)?;
        self.events.push(event);
        Ok(self)
    }
}

/// Admits the proposal's candidate batch, if it holds one.
pub(super) fn admit_batch(
    scratch: Scratch,
    candidates: alloc::vec::Vec<crate::model::CandidateRecord>,
    admission_rule: crate::model::AdmissionRule,
    coalescing_policy_id: crate::identity::Id,
) -> crate::error::CampaignResult<Scratch> {
    if candidates.is_empty() {
        return Ok(scratch);
    }
    let event = crate::policy::admit_candidates(
        &scratch.state,
        candidates,
        admission_rule,
        coalescing_policy_id,
    )?;
    scratch.applied(event)
}

/// Admits every guidance record, then every explicit revision.
pub(super) fn admit_scores(
    mut scratch: Scratch,
    guidance: alloc::vec::Vec<crate::model::GuidanceRecord>,
    revisions: alloc::vec::Vec<crate::model::GuidanceRevisionRequest>,
) -> crate::error::CampaignResult<Scratch> {
    for record in guidance {
        let event = crate::policy::admit_guidance(&scratch.state, record)?;
        scratch = scratch.applied(event)?;
    }
    for request in revisions {
        let event = crate::policy::revise_guidance(&scratch.state, request)?;
        scratch = scratch.applied(event)?;
    }
    Ok(scratch)
}

/// Admits every retirement with consumer origin.
pub(super) fn admit_retirements(
    mut scratch: Scratch,
    retirements: alloc::vec::Vec<crate::advisory::AdvisoryRetirement>,
) -> crate::error::CampaignResult<Scratch> {
    for retirement in retirements {
        let admission = scratch.state.admission();
        let request = crate::model::RetirementRequest {
            campaign_id: admission.campaign_id,
            state_id: scratch.state.state_id(),
            policy_id: admission.policy_id,
            adapter_id: admission.adapter_id,
            candidate_id: retirement.candidate_id,
            reason_id: retirement.reason_id,
            origin: crate::model::RetirementOrigin::Consumer,
        };
        let event = crate::policy::retire_candidate(&scratch.state, request)?;
        scratch = scratch.applied(event)?;
    }
    Ok(scratch)
}

/// Admits the explicit prune, if the proposal holds one, as a caller list without a retention
/// profile and without deletion or rewrite claims.
pub(super) fn admit_prune(
    scratch: Scratch,
    prune: Option<crate::advisory::AdvisoryPrune>,
) -> crate::error::CampaignResult<Scratch> {
    let Some(prune) = prune else {
        return Ok(scratch);
    };
    let request = crate::model::PruneRequest {
        prune_plan_id: crate::identity::Id::absent(),
        campaign_id: scratch.state.admission().campaign_id,
        state_id: scratch.state.state_id(),
        candidates: prune.candidates,
        reason_id: prune.reason_id,
        retention_profile_id: None,
        rank_order: alloc::vec::Vec::new(),
        depth_band_width: None,
        claims_artifact_deletion: false,
        claims_history_rewrite: false,
        claims_safe_deletion: false,
    };
    let event = crate::policy::prune_frontier(&scratch.state, request)?;
    debug_assert_eq!(event.state_before_id(), Some(scratch.state.state_id()));
    debug_assert_eq!(event.event_id().kind, crate::identity::IdKind::Event);
    scratch.applied(event)
}

/// Admits the stop request, if the proposal holds one, as a `ConsumerRequested` stop.
pub(super) fn admit_stop_request(
    scratch: Scratch,
    stop_reason_id: Option<crate::identity::Id>,
) -> crate::error::CampaignResult<Scratch> {
    let Some(reason_id) = stop_reason_id else {
        return Ok(scratch);
    };
    let reason = crate::model::StopReason::ConsumerRequested { reason_id };
    let event = crate::policy::admit_stop(&scratch.state, reason)?;
    scratch.applied(event)
}
