use alloc::string::ToString;

impl crate::waves::drive::schema::CampaignState {
    pub fn start(
        contract: crate::waves::drive::schema::CampaignContract,
    ) -> crate::types::CoreResult<Self> {
        contract.validate()?;
        let selection_identity = contract.identity()?;
        Ok(Self {
            contract,
            selection_identity,
            observations: alloc::collections::BTreeMap::new(),
            decisions: alloc::collections::BTreeMap::new(),
            pending_effects: alloc::collections::BTreeMap::new(),
            paused: false,
            cancelled: false,
            revision_history: alloc::vec::Vec::new(),
            attempt_contexts: alloc::collections::BTreeMap::new(),
            impacts: alloc::vec::Vec::new(),
            budget: None,
            selected_work: alloc::collections::BTreeMap::new(),
        })
    }

    pub fn revise(
        &self,
        next: crate::waves::drive::schema::CampaignContract,
        has_explicit_supersession: bool,
    ) -> crate::types::CoreResult<Self> {
        if !has_explicit_supersession
            || next.campaign_id != self.contract.campaign_id
            || next.revision <= self.contract.revision
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_revision_requires_supersession",
                "campaign.revision",
                "scope or policy revision requires explicit supersession and a higher revision",
            ));
        }
        next.validate()?;
        let mut state = Self::start(next)?;
        state.revision_history = self.revision_history.clone();
        state.revision_history.push(self.selection_identity.clone());
        state.observations = self.observations.clone();
        state.decisions = self.decisions.clone();
        state.pending_effects = self.pending_effects.clone();
        state.attempt_contexts = self.attempt_contexts.clone();
        state.impacts = self.impacts.clone();
        state.budget = self.budget.clone();
        state.selected_work = self.selected_work.clone();
        Ok(state)
    }

    pub fn observe(
        &mut self,
        observation: crate::waves::drive::schema::MemberObservation,
    ) -> crate::types::CoreResult<()> {
        self.observe_source(observation, false)
    }

    /// Record one member's typed selected-work read. A bound attempt contract
    /// is never rewritten; a changed cohort returns its refresh or replan.
    // r[impl kiln.selected_work.attempts]
    pub fn observe_selected_work(
        &mut self,
        member: &str,
        intake: crate::selected_work::IntakeProfile,
        observation: crate::selected_work::SelectedWorkObservation,
    ) -> crate::types::CoreResult<Option<crate::selected_work::SelectedWorkTransition>> {
        if !self.contract.members.iter().any(|binding| {
            crate::waves::drive::engine::helpers::selector_key(&binding.selector) == member
        }) {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_selected_work_member",
                "selected_work.member",
                "selected work names a member outside the frozen selection",
            ));
        }
        let mut history = self
            .selected_work
            .get(member)
            .cloned()
            .unwrap_or_else(|| crate::selected_work::SelectedWorkHistory::new(intake));
        if history.intake != intake {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_selected_work_intake",
                "selected_work.intake",
                "a member's intake profile changes only through campaign revision",
            ));
        }
        let transition = history.observe(observation)?;
        self.selected_work.insert(member.to_string(), history);
        Ok(transition)
    }

    /// Retain the exact snapshot and guidance supplied to the member's
    /// current attempt.
    pub fn bind_selected_work_attempt(
        &mut self,
        member: &str,
        contract: crate::selected_work::AttemptSnapshotContract,
    ) -> crate::types::CoreResult<()> {
        let scope = crate::waves::drive::engine::helpers::refusal(
            "campaign_selected_work_attempt_scope",
            "selected_work.contract",
            "contract does not bind the member's retained attempt and work version",
        );
        let Some(observation) = self.observations.get(member) else {
            return Err(scope);
        };
        if observation.attempt_identity.as_ref() != Some(&contract.attempt)
            || observation.work_identity.as_ref() != Some(&contract.work)
        {
            return Err(scope);
        }
        let Some(mut history) = self.selected_work.get(member).cloned() else {
            return Err(scope);
        };
        history.bind(contract)?;
        self.selected_work.insert(member.to_string(), history);
        Ok(())
    }

    pub fn observe_successor(
        &mut self,
        observation: crate::waves::drive::schema::MemberObservation,
        integration_effect: &crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        let effect = self
            .pending_effects
            .get(integration_effect)
            .ok_or_else(|| {
                crate::waves::drive::engine::helpers::refusal(
                    "campaign_successor_unobserved",
                    "observation.source",
                    "source progress has no retained integration effect",
                )
            })?;
        if self.cancelled
            || effect.operation != crate::waves::drive::schema::CampaignOperation::Integrate
            || effect.state != crate::waves::drive::schema::EffectState::ObservedComplete
            || !effect.progress_applied
            || effect.selection_identity != self.selection_identity
            || effect.evidence_identity.is_none()
            || observation.attempt_identity.is_some()
            || self
                .observations
                .get(&observation.member)
                .is_some_and(|old| {
                    matches!(
                        old.stage,
                        crate::waves::drive::schema::MemberStage::Claimed
                            | crate::waves::drive::schema::MemberStage::Executing
                            | crate::waves::drive::schema::MemberStage::Candidate
                            | crate::waves::drive::schema::MemberStage::Verifying
                    )
                })
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_successor_unobserved",
                "observation.source",
                "ordinary source progress requires an exact observed integration and no in-flight replacement",
            ));
        }
        self.observe_source(observation, true)
    }

    // r[impl kiln.implementation.campaign.scope.scenario.freeze]
    fn observe_source(
        &mut self,
        observation: crate::waves::drive::schema::MemberObservation,
        has_observed_progress: bool,
    ) -> crate::types::CoreResult<()> {
        let member = crate::waves::drive::engine::helpers::member_key(&observation.member);
        let binding = self
            .contract
            .members
            .iter()
            .find(|binding| {
                crate::waves::drive::engine::helpers::selector_key(&binding.selector) == member
            })
            .ok_or_else(|| {
                crate::waves::drive::engine::helpers::refusal(
                    "campaign_observation_out_of_scope",
                    "observation.member",
                    "observation is outside frozen selection",
                )
            })?;
        if !self.observations.contains_key(&member)
            && (observation.profile_identity != binding.profile_version
                || observation.policy_identity != binding.policy)
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_native_binding_mismatch",
                "observation.profile_or_policy",
                "initial native observation does not match the selected profile and repository policy bindings",
            ));
        }
        if observation.dependencies.len() > crate::waves::drive::schema::MAX_DEPENDENCIES
            || observation.evidence.len() > crate::waves::drive::schema::MAX_CONTEXT_ITEMS
            || observation.remaining_obligations.len() > crate::waves::drive::schema::MAX_MEMBERS
            || observation
                .remaining_obligations
                .iter()
                .any(|unit| !crate::waves::drive::engine::helpers::is_valid_text(unit))
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_observation_bound",
                "observation",
                "observation exceeds bounds",
            ));
        }
        if let Some(previous) = self.observations.get(&member).cloned()
            && self.record_impact_if_changed(
                &member,
                &previous,
                observation.clone(),
                has_observed_progress,
            )
        {
            return Ok(());
        }
        self.observations.insert(member, observation);
        Ok(())
    }

    fn record_impact_if_changed(
        &mut self,
        member: &str,
        previous: &crate::waves::drive::schema::MemberObservation,
        mut changed: crate::waves::drive::schema::MemberObservation,
        has_observed_progress: bool,
    ) -> bool {
        let is_source_changed = previous.source_identity != changed.source_identity;
        let is_policy_changed = previous.policy_identity != changed.policy_identity
            || previous.profile_identity != changed.profile_identity;
        let is_target_changed = previous.target_freshness != changed.target_freshness
            || previous.integration_target_identity != changed.integration_target_identity;
        let is_context_changed = previous.context_identity != changed.context_identity;
        let is_native_context_changed =
            previous.native_context_identity != changed.native_context_identity;
        if !(is_source_changed
            || is_policy_changed
            || is_target_changed
            || is_context_changed
            || is_native_context_changed)
        {
            return false;
        }
        let should_replan = is_policy_changed
            || is_context_changed
            || (!has_observed_progress
                && (is_source_changed || is_target_changed || is_native_context_changed));
        self.impacts
            .push(crate::waves::drive::schema::ImpactObservation {
                member: member.to_string(),
                source_before: previous.source_identity.clone(),
                source_after: changed.source_identity.clone(),
                policy_before: previous.policy_identity.clone(),
                policy_after: changed.policy_identity.clone(),
                target_freshness_before: previous.target_freshness,
                target_freshness_after: changed.target_freshness,
                context_before: previous.context_identity.clone(),
                context_after: changed.context_identity.clone(),
                target_identity_before: previous.integration_target_identity.clone(),
                target_identity_after: changed.integration_target_identity.clone(),
                native_context_before: previous.native_context_identity.clone(),
                native_context_after: changed.native_context_identity.clone(),
                action: if should_replan {
                    crate::waves::drive::schema::CampaignOperation::Replan
                } else if matches!(
                    changed.stage,
                    crate::waves::drive::schema::MemberStage::Selected
                        | crate::waves::drive::schema::MemberStage::Planning
                ) {
                    crate::waves::drive::schema::CampaignOperation::AuthorArtifact
                } else {
                    crate::waves::drive::schema::CampaignOperation::Code
                },
            });
        if should_replan {
            changed.blockers.push(alloc::format!(
                "impact_replan:source={is_source_changed},policy={is_policy_changed},target={is_target_changed},context={is_context_changed},native={is_native_context_changed}"
            ));
            changed.stage = crate::waves::drive::schema::MemberStage::Blocked;
        }
        self.observations.insert(member.to_string(), changed);
        true
    }
}
