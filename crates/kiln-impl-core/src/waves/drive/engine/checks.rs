use alloc::string::ToString;

impl crate::waves::drive::schema::CampaignContract {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.validate_bounds()?;
        self.parent_budget_id.validate()?;
        self.agent_definition.validate()?;
        for binding in &self.members {
            validate_member_binding(binding)?;
        }
        let mut selectors = alloc::collections::BTreeSet::new();
        if self
            .members
            .iter()
            .any(|m| !selectors.insert(m.selector.clone()))
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_selection_duplicate",
                "campaign.members",
                "duplicate member selector",
            ));
        }
        Ok(())
    }

    fn validate_bounds(&self) -> crate::types::CoreResult<()> {
        if self.schema != crate::waves::drive::schema::CAMPAIGN_SCHEMA
            || !crate::waves::drive::engine::helpers::is_valid_text(&self.campaign_id)
            || !crate::waves::drive::engine::helpers::is_valid_text(&self.repository)
            || self.revision == 0
            || self.members.is_empty()
            || self.members.len() > crate::waves::drive::schema::MAX_MEMBERS
            || self.max_concurrency == 0
            || usize::from(self.max_concurrency) > crate::waves::drive::schema::MAX_MEMBERS
            || usize::from(self.max_outstanding_decisions)
                > crate::waves::drive::schema::MAX_OUTSTANDING_DECISIONS
            || !self.require_one_writer_per_repository
            || self.members.iter().any(|m| {
                !crate::waves::drive::engine::helpers::is_selector_valid(&m.selector)
                    || m.context.len() > crate::waves::drive::schema::MAX_CONTEXT_ITEMS
                    || m.required_checks.len() > 128
                    || m.required_reviews.len() > 128
                    || m.context.iter().any(|c| {
                        !crate::waves::drive::engine::helpers::is_valid_text(&c.decision_id)
                            || !crate::waves::drive::engine::helpers::is_valid_text(&c.revision)
                            || !crate::waves::drive::engine::helpers::is_valid_text(
                                &c.selected_alternative,
                            )
                            || c.evidence.len() > crate::waves::drive::schema::MAX_CONTEXT_ITEMS
                            || c.supersedes.len() > crate::waves::drive::schema::MAX_CONTEXT_ITEMS
                    })
            })
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_contract_invalid",
                "campaign",
                "campaign contract is malformed or exceeds a declared bound",
            ));
        }
        Ok(())
    }

    pub fn identity(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| {
            crate::waves::drive::engine::helpers::refusal(
                "campaign_encoding",
                "campaign",
                "campaign identity encoding failed",
            )
        })?;
        crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
    }
}

fn validate_member_binding(
    binding: &crate::waves::drive::schema::MemberBinding,
) -> crate::types::CoreResult<()> {
    binding.profile_version.validate()?;
    binding.repository_instructions.validate()?;
    binding.policy.validate()?;
    binding.integration_policy.validate()?;
    if binding
        .required_checks
        .iter()
        .chain(&binding.required_reviews)
        .any(|value| {
            !crate::waves::drive::engine::helpers::is_valid_text(value) || value.len() > 512
        })
    {
        return Err(crate::waves::drive::engine::helpers::refusal(
            "campaign_policy_binding",
            "campaign.policy",
            "check or review binding is empty, oversized, or malformed",
        ));
    }
    for context in &binding.context {
        context.projection_identity.validate()?;
        for evidence in &context.evidence {
            evidence.validate()?;
        }
        if context
            .native_adr_id
            .as_ref()
            .is_some_and(|id| !crate::waves::drive::engine::helpers::is_valid_text(id))
            || context
                .supersedes
                .iter()
                .any(|id| !crate::waves::drive::engine::helpers::is_valid_text(id))
        {
            return Err(crate::waves::drive::engine::helpers::refusal(
                "campaign_context_binding",
                "campaign.context",
                "decision or ADR identity is malformed",
            ));
        }
    }
    Ok(())
}

impl crate::waves::drive::schema::MemberObservation {
    /// Under the typed intake, a pre-attempt member's stage, blockers and
    /// enumeration follow the admitted snapshot's native readiness rather
    /// than the legacy projections. Artifact authoring or repair the legacy
    /// reader selected may stand only while the snapshot itself holds a
    /// planning phase; implementation is selectable only when the snapshot
    /// is ready. In-flight members and the legacy intake are unchanged.
    // r[impl kiln.selected_work.stages]
    pub fn apply_intake_readiness(
        &mut self,
        intake: crate::selected_work::IntakeProfile,
        typed: &crate::selected_work::SelectedWorkObservation,
    ) {
        if intake != crate::selected_work::IntakeProfile::TypedSnapshotV1
            || !matches!(
                self.stage,
                crate::waves::drive::schema::MemberStage::Missing
                    | crate::waves::drive::schema::MemberStage::Selected
                    | crate::waves::drive::schema::MemberStage::Planning
                    | crate::waves::drive::schema::MemberStage::Blocked
                    | crate::waves::drive::schema::MemberStage::Ready
            )
        {
            return;
        }
        let is_legacy_artifact = matches!(
            self.stage,
            crate::waves::drive::schema::MemberStage::Selected
                | crate::waves::drive::schema::MemberStage::Planning
        );
        let hold = |member: &mut Self, blockers: alloc::vec::Vec<alloc::string::String>| {
            member.stage = crate::waves::drive::schema::MemberStage::Blocked;
            member.blockers = blockers;
        };
        match crate::selected_work::typed_readiness(typed) {
            crate::selected_work::TypedReadiness::Ready if is_legacy_artifact => hold(
                self,
                alloc::vec::Vec::from([
                    "selected_work.planning_passes_legacy_artifact_work_superseded".into(),
                ]),
            ),
            crate::selected_work::TypedReadiness::Ready if self.work_identity.is_none() => {
                hold(
                    self,
                    alloc::vec::Vec::from(["selected_work.ready_without_canonical_work".into()]),
                );
            }
            crate::selected_work::TypedReadiness::Ready => {
                self.stage = crate::waves::drive::schema::MemberStage::Ready;
                self.blockers.clear();
                self.enumeration = crate::waves::drive::schema::EnumerationState::Complete;
            }
            crate::selected_work::TypedReadiness::CompletionOnly => {
                self.enumeration = crate::waves::drive::schema::EnumerationState::Complete;
                if is_legacy_artifact
                    || self.stage == crate::waves::drive::schema::MemberStage::Ready
                {
                    hold(
                        self,
                        alloc::vec::Vec::from(["selected_work.no_implementation_remaining".into()]),
                    );
                }
            }
            crate::selected_work::TypedReadiness::Held { reason, blockers } => {
                self.enumeration = match reason {
                    crate::selected_work::HoldReason::Unobserved
                    | crate::selected_work::HoldReason::Unavailable => {
                        crate::waves::drive::schema::EnumerationState::NotObserved
                    }
                    crate::selected_work::HoldReason::IncompleteEnumeration => {
                        crate::waves::drive::schema::EnumerationState::IncompleteLimit
                    }
                    crate::selected_work::HoldReason::PhaseBlocked
                    | crate::selected_work::HoldReason::UnitBlocked
                    | crate::selected_work::HoldReason::DependencyBlocked => {
                        crate::waves::drive::schema::EnumerationState::Complete
                    }
                };
                if !(is_legacy_artifact && reason == crate::selected_work::HoldReason::PhaseBlocked)
                {
                    hold(self, blockers);
                }
            }
        }
    }
}
