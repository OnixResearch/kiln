impl crate::waves::drive::schema::CampaignState {
    /// One member's admissible owner action or member-local hold. Only writer
    /// claims consult state outside the member: the shared writer slot.
    pub(super) fn evaluate_member(
        &self,
        key: &str,
        binding: &crate::waves::drive::schema::MemberBinding,
        obs: &crate::waves::drive::schema::MemberObservation,
        is_writer_slot_free: bool,
    ) -> crate::waves::drive::schema::model::MemberEvaluation {
        if let Some(early) = self.evaluate_member_prechecks(key, binding, obs, is_writer_slot_free)
        {
            return early;
        }
        let Some(operation) =
            crate::waves::drive::engine::finish::select_stage_operation(obs, binding.goal)
        else {
            return crate::waves::drive::engine::helpers::deferred(
                crate::waves::drive::schema::CampaignOperation::Blocked,
                key,
                "the observed stage admits no campaign action; its obligations and blockers remain visible",
                "campaign-policy",
            );
        };
        if let Some(gated) = self.evaluate_endpoint_gates(key, binding, obs, operation) {
            return gated;
        }
        let reason = "next action derived from current owner observations and member endpoint";
        if operation.is_owner_effect() {
            crate::waves::drive::engine::helpers::owner_action(
                operation,
                key,
                reason,
                is_writer_slot_free,
            )
        } else {
            crate::waves::drive::engine::helpers::hold(
                operation,
                key,
                reason,
                operation.owner(),
                None,
            )
        }
    }

    fn evaluate_member_prechecks(
        &self,
        key: &str,
        binding: &crate::waves::drive::schema::MemberBinding,
        obs: &crate::waves::drive::schema::MemberObservation,
        is_writer_slot_free: bool,
    ) -> Option<crate::waves::drive::schema::model::MemberEvaluation> {
        if obs
            .dependencies
            .iter()
            .any(|dependency| !self.dependency_satisfied(dependency))
        {
            return Some(crate::waves::drive::engine::helpers::deferred(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "an unsatisfied selected dependency keeps this member waiting; the dependency is evaluated in its own scope",
                "campaign-policy",
            ));
        }
        if obs.enumeration != crate::waves::drive::schema::EnumerationState::Complete
            || obs.stage == crate::waves::drive::schema::MemberStage::Missing
        {
            return Some(crate::waves::drive::engine::helpers::deferred(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "native enumeration is incomplete or the member source is missing; selection needs a complete owner observation",
                "native-source-owner",
            ));
        }
        if [
            obs.context_freshness,
            obs.policy_freshness,
            obs.candidate_freshness,
            obs.verifier_freshness,
            obs.target_freshness,
        ]
        .contains(&crate::waves::drive::schema::Freshness::Stale)
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Replan,
                key,
                "source/policy/context/candidate/verifier/target freshness requires explicit impact and replan",
                "campaign-policy",
                None,
            ));
        }
        if binding.context.iter().any(|context| context.required)
            && (obs.context_identity.is_none()
                || obs.context_freshness != crate::waves::drive::schema::Freshness::Current)
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Blocked,
                key,
                "required decision context is missing or unobserved; optional context remains nonblocking",
                "decision-context-owner",
                None,
            ));
        }
        if let Some((identity, reason)) = self.find_required_review_wait(key) {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                reason,
                "review-owner",
                Some(identity),
            ));
        }
        if matches!(
            obs.stage,
            crate::waves::drive::schema::MemberStage::Selected
                | crate::waves::drive::schema::MemberStage::Planning
        ) {
            let operation = if obs.stage == crate::waves::drive::schema::MemberStage::Selected {
                crate::waves::drive::schema::CampaignOperation::AuthorArtifact
            } else {
                crate::waves::drive::schema::CampaignOperation::RepairArtifact
            };
            return Some(crate::waves::drive::engine::helpers::owner_action(
                operation,
                key,
                "native planning artifact obligation; artifact-scoped only",
                is_writer_slot_free,
            ));
        }
        let has_remaining = !obs.remaining_obligations.is_empty();
        if has_remaining
            && crate::waves::drive::engine::helpers::is_terminal_for(
                obs.stage,
                binding.goal.unit_goal(has_remaining),
            )
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "the current native unit reached its milestone; selected successor obligations await fresh native observation",
                "native-source-owner",
                None,
            ));
        }
        None
    }

    fn find_required_review_wait(
        &self,
        key: &str,
    ) -> Option<(crate::types::ContentId, &'static str)> {
        self.decisions.values().find_map(|request| {
            if request.member != key
                || request.kind != crate::waves::drive::schema::DecisionKind::RequiredReview
            {
                return None;
            }
            crate::waves::drive::engine::helpers::review_wait(&request.state)
                .map(|reason| (request.identity.clone(), reason))
        })
    }

    fn evaluate_endpoint_gates(
        &self,
        key: &str,
        binding: &crate::waves::drive::schema::MemberBinding,
        obs: &crate::waves::drive::schema::MemberObservation,
        operation: crate::waves::drive::schema::CampaignOperation,
    ) -> Option<crate::waves::drive::schema::model::MemberEvaluation> {
        if matches!(
            operation,
            crate::waves::drive::schema::CampaignOperation::Publish
                | crate::waves::drive::schema::CampaignOperation::Integrate
        ) && binding.goal != crate::waves::drive::schema::CompletionGoal::VerifiedCandidate
            && obs.delivery_route_supported != Some(true)
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                if obs.delivery_route_supported == Some(false) {
                    crate::waves::drive::schema::CampaignOperation::Blocked
                } else {
                    crate::waves::drive::schema::CampaignOperation::Wait
                },
                key,
                "selected repository delivery route is unsupported or not yet capability-observed; no fallback is permitted",
                "integration-capability-owner",
                None,
            ));
        }
        let is_endpoint = matches!(
            operation,
            crate::waves::drive::schema::CampaignOperation::Publish
                | crate::waves::drive::schema::CampaignOperation::Integrate
                | crate::waves::drive::schema::CampaignOperation::Lifecycle
                | crate::waves::drive::schema::CampaignOperation::Complete
        );
        if !is_endpoint {
            return None;
        }
        if [
            obs.candidate_freshness,
            obs.policy_freshness,
            obs.verifier_freshness,
        ]
        .iter()
        .any(|freshness| *freshness != crate::waves::drive::schema::Freshness::Current)
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "selected endpoint lacks current candidate, policy or verification owner evidence",
                "verification-review-owner",
                None,
            ));
        }
        if (!binding.required_checks.is_empty() && !obs.required_checks_satisfied)
            || (!binding.required_reviews.is_empty() && !obs.required_reviews_satisfied)
        {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "selected checks or required review lack current owner evidence",
                "verification-review-owner",
                None,
            ));
        }
        if !self.required_context_retained(binding, obs) {
            return Some(crate::waves::drive::engine::helpers::hold(
                crate::waves::drive::schema::CampaignOperation::Wait,
                key,
                "required decision projection was not retained for the exact selected work and attempt",
                "decision-context-owner",
                None,
            ));
        }
        None
    }
}
