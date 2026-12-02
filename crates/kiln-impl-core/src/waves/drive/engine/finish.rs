impl crate::waves::drive::schema::CampaignState {
    // r[impl kiln.implementation.campaign.completion]
    pub(super) fn member_endpoint_satisfied(
        &self,
        binding: &crate::waves::drive::schema::MemberBinding,
        observation: &crate::waves::drive::schema::MemberObservation,
    ) -> bool {
        observation.enumeration == crate::waves::drive::schema::EnumerationState::Complete
            && binding.goal.reached_by(observation.stage)
            && observation.remaining_obligations.is_empty()
            && observation.blockers.is_empty()
            && !observation.cancelled
            && (binding.required_checks.is_empty() || observation.required_checks_satisfied)
            && (binding.required_reviews.is_empty() || observation.required_reviews_satisfied)
            && [
                observation.candidate_freshness,
                observation.policy_freshness,
                observation.verifier_freshness,
            ]
            .iter()
            .all(|freshness| *freshness == crate::waves::drive::schema::Freshness::Current)
            && ![
                observation.context_freshness,
                observation.candidate_freshness,
                observation.policy_freshness,
                observation.verifier_freshness,
                observation.target_freshness,
            ]
            .contains(&crate::waves::drive::schema::Freshness::Stale)
            && (!binding.context.iter().any(|context| context.required)
                || (observation.context_identity.is_some()
                    && observation.context_freshness
                        == crate::waves::drive::schema::Freshness::Current))
            && self.required_context_retained(binding, observation)
            && !self.decisions.values().any(|request| {
                request.member == observation.member
                    && request.kind == crate::waves::drive::schema::DecisionKind::RequiredReview
                    && request.state != crate::waves::drive::schema::DecisionRequestState::Resolved
            })
    }

    pub(super) fn required_context_retained(
        &self,
        binding: &crate::waves::drive::schema::MemberBinding,
        observation: &crate::waves::drive::schema::MemberObservation,
    ) -> bool {
        binding
            .context
            .iter()
            .filter(|entry| entry.required)
            .all(|entry| {
                observation
                    .attempt_identity
                    .as_ref()
                    .and_then(|attempt| self.attempt_contexts.get(attempt))
                    .and_then(|contexts| contexts.get(&entry.projection_identity))
                    .is_some_and(|retained| {
                        retained.selection_identity == self.selection_identity
                            && Some(&retained.work_identity) == observation.work_identity.as_ref()
                    })
            })
    }

    pub(super) fn dependency_satisfied(&self, member: &str) -> bool {
        let Some(observation) = self.observations.get(member) else {
            return false;
        };
        let Some(binding) = self.contract.members.iter().find(|binding| {
            crate::waves::drive::engine::helpers::selector_key(&binding.selector) == member
        }) else {
            return false;
        };
        self.member_endpoint_satisfied(binding, observation)
    }

    pub fn complete(&self) -> bool {
        !self.cancelled
            && self
                .pending_effects
                .values()
                .all(|effect| effect.progress_applied)
            && self.contract.members.iter().all(|binding| {
                self.observations
                    .get(&crate::waves::drive::engine::helpers::selector_key(
                        &binding.selector,
                    ))
                    .is_some_and(|observation| {
                        self.member_endpoint_satisfied(binding, observation)
                            && observation
                                .dependencies
                                .iter()
                                .all(|dependency| self.dependency_satisfied(dependency))
                    })
            })
    }
}

pub(super) fn select_stage_operation(
    obs: &crate::waves::drive::schema::MemberObservation,
    goal: crate::waves::drive::schema::CompletionGoal,
) -> Option<crate::waves::drive::schema::CampaignOperation> {
    let op = match obs.stage {
        crate::waves::drive::schema::MemberStage::Blocked => match obs.recovery {
            Some(crate::waves::drive::schema::RecoveryDisposition::ArtifactRepair) => {
                crate::waves::drive::schema::CampaignOperation::RepairArtifact
            }
            Some(crate::waves::drive::schema::RecoveryDisposition::CodingRepair) => {
                crate::waves::drive::schema::CampaignOperation::RepairCode
            }
            Some(crate::waves::drive::schema::RecoveryDisposition::InfrastructureRetry) => {
                crate::waves::drive::schema::CampaignOperation::RetryInfrastructure
            }
            Some(crate::waves::drive::schema::RecoveryDisposition::UnknownOutcome) => {
                crate::waves::drive::schema::CampaignOperation::Reconcile
            }
            Some(crate::waves::drive::schema::RecoveryDisposition::SemanticReplan) | None => {
                crate::waves::drive::schema::CampaignOperation::Replan
            }
        },
        crate::waves::drive::schema::MemberStage::Ready => {
            crate::waves::drive::schema::CampaignOperation::Code
        }
        crate::waves::drive::schema::MemberStage::Claimed
        | crate::waves::drive::schema::MemberStage::Executing
        | crate::waves::drive::schema::MemberStage::Verifying => {
            crate::waves::drive::schema::CampaignOperation::Wait
        }
        crate::waves::drive::schema::MemberStage::Candidate => {
            crate::waves::drive::schema::CampaignOperation::Verify
        }
        crate::waves::drive::schema::MemberStage::VerifiedCandidate
            if goal == crate::waves::drive::schema::CompletionGoal::VerifiedCandidate =>
        {
            crate::waves::drive::schema::CampaignOperation::Complete
        }
        crate::waves::drive::schema::MemberStage::VerifiedCandidate
            if goal == crate::waves::drive::schema::CompletionGoal::VerifiedPullRequest =>
        {
            crate::waves::drive::schema::CampaignOperation::Publish
        }
        crate::waves::drive::schema::MemberStage::VerifiedCandidate => {
            crate::waves::drive::schema::CampaignOperation::Integrate
        }
        crate::waves::drive::schema::MemberStage::VerifiedPullRequest
            if goal == crate::waves::drive::schema::CompletionGoal::VerifiedPullRequest =>
        {
            crate::waves::drive::schema::CampaignOperation::Complete
        }
        crate::waves::drive::schema::MemberStage::VerifiedPullRequest => {
            crate::waves::drive::schema::CampaignOperation::Integrate
        }
        crate::waves::drive::schema::MemberStage::Integrated
            if goal == crate::waves::drive::schema::CompletionGoal::IntegratedChange =>
        {
            crate::waves::drive::schema::CampaignOperation::Complete
        }
        crate::waves::drive::schema::MemberStage::Integrated
        | crate::waves::drive::schema::MemberStage::Lifecycle => {
            crate::waves::drive::schema::CampaignOperation::Lifecycle
        }
        crate::waves::drive::schema::MemberStage::Selected
        | crate::waves::drive::schema::MemberStage::Planning
        | crate::waves::drive::schema::MemberStage::Missing
        | crate::waves::drive::schema::MemberStage::Complete
        | crate::waves::drive::schema::MemberStage::Cancelled => return None,
    };
    Some(op)
}
