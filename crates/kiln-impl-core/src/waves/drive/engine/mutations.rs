use alloc::string::ToString;

impl crate::waves::drive::schema::CampaignState {
    pub fn retain_attempt_context(
        &mut self,
        context: crate::waves::drive::schema::RetainedAttemptContext,
    ) -> crate::types::CoreResult<()> {
        self.validate_attempt_context(&context)?;
        let retained = self
            .attempt_contexts
            .entry(context.attempt_identity.clone())
            .or_default();
        if let Some(existing) = retained.get(&context.context_identity) {
            if existing != &context {
                return Err(crate::waves::drive::engine::helpers::refusal(
                    "campaign_context_immutable",
                    "attempt.context",
                    "attempt context is immutable once retained",
                ));
            }
            return Ok(());
        }
        let retained_bytes = retained.values().fold(0usize, |total, entry| {
            total.saturating_add(entry.exact_manifest.len())
        });
        if retained_bytes.saturating_add(context.exact_manifest.len())
            > crate::waves::drive::schema::MAX_CONTEXT_MANIFEST_BYTES
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_bound",
                "attempt.context",
                "aggregate retained attempt context exceeds its byte bound",
            ));
        }
        retained.insert(context.context_identity.clone(), context);
        Ok(())
    }

    fn validate_attempt_context(
        &self,
        context: &crate::waves::drive::schema::RetainedAttemptContext,
    ) -> crate::types::CoreResult<()> {
        if context.exact_manifest.is_empty()
            || context.exact_manifest.len()
                > crate::waves::drive::schema::MAX_CONTEXT_MANIFEST_BYTES
            || context.decision_revisions.len() > crate::waves::drive::schema::MAX_CONTEXT_ITEMS
            || context.selection_identity != self.selection_identity
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_bound",
                "attempt.context",
                "attempt context exceeds bounds or belongs to another frozen selection",
            ));
        }
        let observation = self
            .observations
            .values()
            .find(|o| o.attempt_identity.as_ref() == Some(&context.attempt_identity));
        let Some(observation) = observation else {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_attempt_scope",
                "attempt.context",
                "context does not bind a retained attempt and work version",
            ));
        };
        if observation.work_identity.as_ref() != Some(&context.work_identity) {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_attempt_scope",
                "attempt.context",
                "context does not bind a retained attempt and work version",
            ));
        }
        let binding = self
            .contract
            .members
            .iter()
            .find(|m| {
                crate::waves::drive::engine::helpers::selector_key(&m.selector)
                    == observation.member
            })
            .ok_or_else(|| {
                crate::waves::drive::engine::helpers::refusal(
                    "campaign_context_manifest_scope",
                    "attempt.context",
                    "attempt has no selected member binding",
                )
            })?;
        let expected_revisions = binding
            .context
            .iter()
            .filter(|manifest| manifest.projection_identity == context.context_identity)
            .map(|manifest| manifest.revision.clone())
            .collect::<alloc::vec::Vec<_>>();
        if expected_revisions.is_empty() || expected_revisions != context.decision_revisions {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_manifest_scope",
                "attempt.context",
                "attempt context does not match its declared decision projection and revisions",
            ));
        }
        let digest = blake3::hash(&context.exact_manifest).to_hex().to_string();
        if context.context_identity.as_str() != digest {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_identity",
                "attempt.context",
                "exact retained manifest does not match context identity",
            ));
        }
        Ok(())
    }

    /// Whether a decision request still names the member's current scope: the
    /// member is observed under the same policy, and any bound work and
    /// candidate are the observed work and part of the observed evidence.
    #[must_use]
    pub fn decision_in_current_scope(
        &self,
        request: &crate::waves::drive::schema::HumanDecisionRequest,
    ) -> bool {
        self.observations
            .get(&crate::waves::drive::engine::helpers::member_key(
                &request.member,
            ))
            .is_some_and(|o| {
                o.policy_identity == request.policy_identity
                    && request
                        .work_identity
                        .as_ref()
                        .is_none_or(|id| o.work_identity.as_ref() == Some(id))
                    && request
                        .candidate_identity
                        .as_ref()
                        .is_none_or(|id| o.evidence.contains(id))
            })
    }

    pub fn add_decision(
        &mut self,
        request: crate::waves::drive::schema::HumanDecisionRequest,
    ) -> crate::types::CoreResult<()> {
        if request.question.trim().is_empty()
            || request.question.len() > 1_024
            || request.options.is_empty()
            || request.options.len() > 32
            || request
                .options
                .iter()
                .any(|v| !crate::waves::drive::engine::helpers::is_valid_text(v) || v.len() > 512)
            || request
                .recommendation
                .as_ref()
                .is_some_and(|v| v.len() > 512)
            || request
                .pending_reason
                .as_ref()
                .is_some_and(|v| v.len() > 512)
            || !self.decision_in_current_scope(&request)
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_scope",
                "decision.member",
                "decision request is malformed or does not match current retained work/policy/candidate scope",
            ));
        }
        if let Some(existing) = self.decisions.get(&request.identity) {
            let is_same_scope = existing.kind == request.kind
                && existing.member == request.member
                && existing.work_identity == request.work_identity
                && existing.decision_revision == request.decision_revision
                && existing.policy_identity == request.policy_identity
                && existing.candidate_identity == request.candidate_identity
                && existing.question == request.question
                && existing.options == request.options
                && existing.recommendation == request.recommendation
                && existing.priority == request.priority;
            if !is_same_scope {
                return Err(crate::waves::drive::engine::helpers::refusal(
                    "campaign_decision_identity_conflict",
                    "decision.identity",
                    "one decision identity cannot name conflicting question or scope data",
                ));
            }
            return Ok(());
        }
        let outstanding = self
            .decisions
            .values()
            .filter(|r| r.state == crate::waves::drive::schema::DecisionRequestState::Outstanding)
            .count();
        let mut retained = request;
        if retained.state == crate::waves::drive::schema::DecisionRequestState::Outstanding
            && outstanding >= usize::from(self.contract.max_outstanding_decisions)
        {
            retained.state = crate::waves::drive::schema::DecisionRequestState::Unissued;
            retained.pending_reason = Some("configured outstanding decision bound reached".into());
        }
        self.decisions.insert(retained.identity.clone(), retained);
        Ok(())
    }

    pub fn issue_decision(
        &mut self,
        identity: &crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        if self.cancelled || self.paused {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_admission_closed",
                "decision",
                "paused or cancelled campaigns cannot issue new decision requests",
            ));
        }
        let outstanding = self
            .decisions
            .values()
            .filter(|r| r.state == crate::waves::drive::schema::DecisionRequestState::Outstanding)
            .count();
        if outstanding >= usize::from(self.contract.max_outstanding_decisions) {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_queue_full",
                "decision",
                "outstanding decision bound is full",
            ));
        }
        let request = self.decisions.get_mut(identity).ok_or_else(|| {
            crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_unknown",
                "decision.identity",
                "decision request is not retained",
            )
        })?;
        if request.state != crate::waves::drive::schema::DecisionRequestState::Unissued {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_state",
                "decision",
                "only an unissued request can be issued",
            ));
        }
        request.state = crate::waves::drive::schema::DecisionRequestState::Outstanding;
        request.pending_reason = None;
        Ok(())
    }

    pub fn resolve_decision(
        &mut self,
        identity: &crate::types::ContentId,
        work: Option<&crate::types::ContentId>,
        policy: &crate::types::ContentId,
        candidate: Option<&crate::types::ContentId>,
        answer: &str,
    ) -> crate::types::CoreResult<()> {
        let is_in_scope = self
            .decisions
            .get(identity)
            .is_some_and(|request| self.decision_in_current_scope(request));
        let request = self.decisions.get_mut(identity).ok_or_else(|| {
            crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_unknown",
                "decision.identity",
                "decision request is not retained",
            )
        })?;
        if request.state != crate::waves::drive::schema::DecisionRequestState::Outstanding
            || request.work_identity.as_ref() != work
            || &request.policy_identity != policy
            || request.candidate_identity.as_ref() != candidate
            || !request.options.iter().any(|option| option == answer)
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_stale",
                "decision",
                "response is stale, wrong-scope, or not one of the declared options",
            ));
        }
        if !is_in_scope {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_decision_scope_changed",
                "decision",
                "the member's current work, policy or candidate no longer matches this decision",
            ));
        }
        request.resolved_answer = Some(answer.to_string());
        request.state = crate::waves::drive::schema::DecisionRequestState::Resolved;
        Ok(())
    }
}
