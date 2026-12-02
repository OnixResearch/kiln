impl crate::waves::drive::schema::CampaignState {
    pub fn observe_budget(
        &mut self,
        budget: crate::waves::drive::schema::CampaignBudgetObservation,
    ) -> crate::types::CoreResult<()> {
        if budget.parent_budget_identity != self.contract.parent_budget_id {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_budget_scope",
                "campaign.budget",
                "budget observation does not match the configured parent lineage",
            ));
        }
        budget.owner_observation_identity.validate()?;
        if self.budget.as_ref().is_some_and(|previous| {
            previous.owner_observation_identity == budget.owner_observation_identity
                && previous != &budget
        }) {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_budget_conflict",
                "campaign.budget",
                "one parent-budget observation identity has conflicting accounting values",
            ));
        }
        self.budget = Some(budget);
        Ok(())
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.paused = true;
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn continue_admission(&mut self) {
        if !self.cancelled {
            self.paused = false;
        }
    }

    /// The selected decision of [`Self::evaluate`].
    pub fn next_action(
        &self,
    ) -> crate::types::CoreResult<crate::waves::drive::schema::CampaignDecision> {
        Ok(self.evaluate().decision)
    }

    // r[impl kiln.implementation.campaign.independent_progress]
    /// Evaluate every selected member into an admissible owner action or a
    /// member-local hold, then select one decision. Campaign barriers come
    /// first. Otherwise the first member action in deterministic order wins,
    /// so one member's review, context, replan or delivery hold cannot
    /// suppress another member's eligible work. A hold is surfaced only when
    /// no member can act, and every hold is retained beside the selection.
    pub fn evaluate(&self) -> crate::waves::drive::schema::CampaignEvaluation {
        let mut action = None;
        let mut surfaced = None;
        let evaluated = self.evaluate_members();
        let mut holds = alloc::vec::Vec::with_capacity(evaluated.len());
        for member in evaluated {
            match member {
                crate::waves::drive::schema::model::MemberEvaluation::Action(decision) => {
                    if action.is_none() {
                        action = Some(decision);
                    }
                }
                crate::waves::drive::schema::model::MemberEvaluation::Hold(decision) => {
                    if surfaced.is_none() {
                        surfaced = Some(decision.clone());
                    }
                    holds.push(decision);
                }
                crate::waves::drive::schema::model::MemberEvaluation::Deferred(decision) => {
                    holds.push(decision);
                }
            }
        }
        let (decision, basis) = if let Some(barrier) = self.campaign_barrier() {
            (
                barrier,
                crate::waves::drive::schema::SelectionBasis::CampaignBarrier,
            )
        } else if let Some(action) = action {
            (
                action,
                crate::waves::drive::schema::SelectionBasis::MemberAction,
            )
        } else if let Some(hold) = surfaced {
            (
                hold,
                crate::waves::drive::schema::SelectionBasis::MemberHold,
            )
        } else {
            (
                self.no_eligible_member(),
                crate::waves::drive::schema::SelectionBasis::NoEligibleMember,
            )
        };
        crate::waves::drive::schema::CampaignEvaluation {
            decision,
            basis,
            holds,
        }
    }

    /// Campaign-wide conditions that precede every member action.
    // r[impl kiln.implementation.campaign.controller.scenario.restart]
    fn campaign_barrier(&self) -> Option<crate::waves::drive::schema::CampaignDecision> {
        if let Some(effect) = self.pending_effects.values().find(|e| !e.progress_applied) {
            let reason = if matches!(
                effect.state,
                crate::waves::drive::schema::EffectState::IntentPersisted
                    | crate::waves::drive::schema::EffectState::Unknown
            ) {
                "pending/uncertain owner effect must reconcile before a new admission"
            } else {
                "observed owner result must be atomically applied to member progress before a new action"
            };
            return Some(crate::waves::drive::engine::helpers::decision(
                crate::waves::drive::schema::CampaignOperation::Reconcile,
                Some(effect.member.clone()),
                reason,
                Some(effect.owner.clone()),
                Some(effect.intent_identity.clone()),
            ));
        }
        if self.cancelled {
            return Some(crate::waves::drive::engine::helpers::decision(
                crate::waves::drive::schema::CampaignOperation::Blocked,
                None,
                "campaign cancelled; successor admission is closed and provider cleanup is unobserved",
                None,
                None,
            ));
        }
        if self.complete() {
            return Some(crate::waves::drive::engine::helpers::decision(
                crate::waves::drive::schema::CampaignOperation::Complete,
                None,
                "every required selected member reached its configured endpoint",
                None,
                None,
            ));
        }
        if self.paused {
            return Some(crate::waves::drive::engine::helpers::decision(
                crate::waves::drive::schema::CampaignOperation::Wait,
                None,
                "successor admission paused by operator",
                None,
                None,
            ));
        }
        let issued = self
            .decisions
            .values()
            .filter(|r| r.state == crate::waves::drive::schema::DecisionRequestState::Outstanding)
            .count();
        if issued >= usize::from(self.contract.max_outstanding_decisions) {
            return None;
        }
        self.decisions
            .values()
            .find(|r| r.state == crate::waves::drive::schema::DecisionRequestState::Unissued)
            .map(|request| {
                crate::waves::drive::engine::helpers::decision(
                    crate::waves::drive::schema::CampaignOperation::RequestDecision,
                    Some(request.member.clone()),
                    "human-decision demand is retained and available under the configured outstanding bound",
                    Some("review-owner".into()),
                    Some(request.identity.clone()),
                )
            })
    }

    fn no_eligible_member(&self) -> crate::waves::drive::schema::CampaignDecision {
        let has_absent =
            self.contract.members.iter().any(|m| {
                !self.observations.contains_key(
                    &crate::waves::drive::engine::helpers::selector_key(&m.selector),
                )
            });
        crate::waves::drive::engine::helpers::decision(
            if has_absent {
                crate::waves::drive::schema::CampaignOperation::Wait
            } else {
                crate::waves::drive::schema::CampaignOperation::Blocked
            },
            None,
            if has_absent {
                "selected member awaits source/readiness observation"
            } else {
                "no currently eligible action; obligations and blockers remain visible"
            },
            None,
            None,
        )
    }

    /// Every unsatisfied selected member in deterministic selection order:
    /// unblocked before blocked, then by canonical member key.
    // r[impl kiln.implementation.campaign.controller]
    fn evaluate_members(
        &self,
    ) -> alloc::vec::Vec<crate::waves::drive::schema::model::MemberEvaluation> {
        let active = self
            .observations
            .values()
            .filter(|o| {
                matches!(
                    o.stage,
                    crate::waves::drive::schema::MemberStage::Claimed
                        | crate::waves::drive::schema::MemberStage::Executing
                        | crate::waves::drive::schema::MemberStage::Candidate
                        | crate::waves::drive::schema::MemberStage::Verifying
                )
            })
            .count();
        let writing_limit = if self.contract.require_one_writer_per_repository {
            1
        } else {
            usize::from(self.contract.max_concurrency)
        };
        let is_writer_slot_free = active < writing_limit;
        let mut members: alloc::vec::Vec<_> = self
            .contract
            .members
            .iter()
            .filter_map(|binding| {
                let key = crate::waves::drive::engine::helpers::selector_key(&binding.selector);
                let Some(observation) = self.observations.get(&key) else {
                    let wait = crate::waves::drive::engine::helpers::deferred(
                        crate::waves::drive::schema::CampaignOperation::Wait,
                        &key,
                        "selected member awaits its first source/readiness observation",
                        "native-source-owner",
                    );
                    return Some((false, key, wait));
                };
                if observation.cancelled || self.member_endpoint_satisfied(binding, observation) {
                    return None;
                }
                let evaluation =
                    self.evaluate_member(&key, binding, observation, is_writer_slot_free);
                Some((
                    observation.stage == crate::waves::drive::schema::MemberStage::Blocked,
                    key,
                    evaluation,
                ))
            })
            .collect();
        members.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        members
            .into_iter()
            .map(|(_, _, evaluation)| evaluation)
            .collect()
    }
}
