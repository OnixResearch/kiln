use alloc::string::ToString;

pub(super) fn id() -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex("a".repeat(64)).unwrap_or_else(|_| unreachable!())
}

pub(super) fn digest(byte: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(byte.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn contract() -> crate::waves::drive::schema::CampaignContract {
    crate::waves::drive::schema::CampaignContract {
        schema: crate::waves::drive::schema::CAMPAIGN_SCHEMA.into(),
        campaign_id: "campaign-1".into(),
        revision: 1,
        repository: "repo-a".into(),
        members: alloc::vec![
            crate::waves::drive::schema::MemberBinding {
                selector: crate::waves::drive::schema::MemberSelector::Tasks {
                    change: "change-a".into(),
                    tasks: alloc::vec!["A".into()],
                },
                profile: crate::waves::drive::schema::WorkflowProfile::SpecDriven,
                profile_version: id(),
                repository_instructions: id(),
                policy: id(),
                required_checks: alloc::vec!["test".into()],
                required_reviews: alloc::vec!["review".into()],
                integration_policy: id(),
                goal: crate::waves::drive::schema::CompletionGoal::NativeLifecycleComplete,
                prerequisite_inclusion: false,
                context: alloc::vec::Vec::new(),
            },
            crate::waves::drive::schema::MemberBinding {
                selector: crate::waves::drive::schema::MemberSelector::Tasks {
                    change: "change-a".into(),
                    tasks: alloc::vec!["B".into()],
                },
                profile: crate::waves::drive::schema::WorkflowProfile::Assurance,
                profile_version: id(),
                repository_instructions: id(),
                policy: id(),
                required_checks: alloc::vec::Vec::new(),
                required_reviews: alloc::vec::Vec::new(),
                integration_policy: id(),
                goal: crate::waves::drive::schema::CompletionGoal::VerifiedCandidate,
                prerequisite_inclusion: false,
                context: alloc::vec::Vec::new(),
            },
            crate::waves::drive::schema::MemberBinding {
                selector: crate::waves::drive::schema::MemberSelector::WholeChange {
                    change: "change-c".into(),
                },
                profile: crate::waves::drive::schema::WorkflowProfile::NoSpecDelta,
                profile_version: id(),
                repository_instructions: id(),
                policy: id(),
                required_checks: alloc::vec::Vec::new(),
                required_reviews: alloc::vec::Vec::new(),
                integration_policy: id(),
                goal: crate::waves::drive::schema::CompletionGoal::VerifiedCandidate,
                prerequisite_inclusion: false,
                context: alloc::vec::Vec::new(),
            },
        ],
        max_concurrency: 2,
        max_outstanding_decisions: 1,
        parent_budget_id: id(),
        agent_definition: id(),
        require_one_writer_per_repository: true,
    }
}

pub(super) fn obs(
    member: &str,
    stage: crate::waves::drive::schema::MemberStage,
    dependencies: alloc::vec::Vec<alloc::string::String>,
) -> crate::waves::drive::schema::MemberObservation {
    crate::waves::drive::schema::MemberObservation {
        member: member.into(),
        stage,
        enumeration: crate::waves::drive::schema::EnumerationState::Complete,
        source_identity: Some(id()),
        policy_identity: id(),
        subject_identity: Some(id()),
        integration_target_identity: None,
        profile_identity: id(),
        dependencies,
        remaining_obligations: alloc::collections::BTreeSet::new(),
        dependency_reason: None,
        canonical_work_key: Some(id()),
        work_identity: Some(id()),
        attempt_identity: None,
        attempt_fence: None,
        context_identity: None,
        native_context_identity: None,
        context_freshness: crate::waves::drive::schema::Freshness::NotApplicable,
        candidate_freshness: crate::waves::drive::schema::Freshness::Current,
        policy_freshness: crate::waves::drive::schema::Freshness::Current,
        verifier_freshness: if matches!(
            stage,
            crate::waves::drive::schema::MemberStage::VerifiedCandidate
                | crate::waves::drive::schema::MemberStage::VerifiedPullRequest
                | crate::waves::drive::schema::MemberStage::Integrated
                | crate::waves::drive::schema::MemberStage::Lifecycle
                | crate::waves::drive::schema::MemberStage::Complete
        ) {
            crate::waves::drive::schema::Freshness::Current
        } else {
            crate::waves::drive::schema::Freshness::Unknown
        },
        target_freshness: crate::waves::drive::schema::Freshness::Unknown,
        evidence: alloc::vec::Vec::new(),
        blockers: alloc::vec::Vec::new(),
        required_checks_satisfied: true,
        required_reviews_satisfied: true,
        delivery_route_supported: None,
        recovery: None,
        consumed_budget: 0,
        reserved_budget: 0,
        unknown_budget: 0,
        cancelled: false,
    }
}

pub(super) fn fixture_member(
    contract: &crate::waves::drive::schema::CampaignContract,
    index: usize,
) -> &crate::waves::drive::schema::MemberBinding {
    contract
        .members
        .get(index)
        .unwrap_or_else(|| unreachable!("fixture member {index}"))
}

pub(super) fn fixture_member_mut(
    contract: &mut crate::waves::drive::schema::CampaignContract,
    index: usize,
) -> &mut crate::waves::drive::schema::MemberBinding {
    contract
        .members
        .get_mut(index)
        .unwrap_or_else(|| unreachable!("fixture member {index}"))
}

pub(super) fn key_at(
    state: &crate::waves::drive::schema::CampaignState,
    index: usize,
) -> alloc::string::String {
    crate::waves::drive::engine::selector_key(&fixture_member(&state.contract, index).selector)
}

pub(super) fn observed<'a>(
    state: &'a crate::waves::drive::schema::CampaignState,
    key: &str,
) -> &'a crate::waves::drive::schema::MemberObservation {
    state
        .observations
        .get(key)
        .unwrap_or_else(|| unreachable!("observation {key}"))
}

pub(super) fn first_impact(
    state: &crate::waves::drive::schema::CampaignState,
) -> &crate::waves::drive::schema::ImpactObservation {
    state
        .impacts
        .first()
        .unwrap_or_else(|| unreachable!("campaign impact"))
}

pub(super) fn context_binding(
    state: &crate::waves::drive::schema::CampaignState,
    ordinal: usize,
) -> &crate::waves::drive::schema::DecisionContextBinding {
    fixture_member(&state.contract, 0)
        .context
        .get(ordinal)
        .unwrap_or_else(|| unreachable!("context binding {ordinal}"))
}

pub(super) fn retained_contexts(
    state: &crate::waves::drive::schema::CampaignState,
) -> &alloc::collections::BTreeMap<
    crate::types::ContentId,
    crate::waves::drive::schema::RetainedAttemptContext,
> {
    state
        .attempt_contexts
        .get(&id())
        .unwrap_or_else(|| unreachable!("retained attempt contexts"))
}

pub(super) fn independence_contract(
    review: &str,
    dependent: &str,
    ready: &str,
) -> crate::waves::drive::schema::CampaignContract {
    let member = |change: &str,
                  goal: crate::waves::drive::schema::CompletionGoal,
                  reviews: alloc::vec::Vec<alloc::string::String>| {
        crate::waves::drive::schema::MemberBinding {
            selector: crate::waves::drive::schema::MemberSelector::WholeChange {
                change: change.into(),
            },
            profile: crate::waves::drive::schema::WorkflowProfile::SpecDriven,
            profile_version: id(),
            repository_instructions: id(),
            policy: id(),
            required_checks: alloc::vec::Vec::new(),
            required_reviews: reviews,
            integration_policy: id(),
            goal,
            prerequisite_inclusion: false,
            context: alloc::vec::Vec::new(),
        }
    };
    let mut selected = contract();
    selected.members = alloc::vec![
        member(
            review,
            crate::waves::drive::schema::CompletionGoal::VerifiedPullRequest,
            alloc::vec!["maintainer".into()],
        ),
        member(
            dependent,
            crate::waves::drive::schema::CompletionGoal::VerifiedCandidate,
            alloc::vec::Vec::new(),
        ),
        member(
            ready,
            crate::waves::drive::schema::CompletionGoal::VerifiedCandidate,
            alloc::vec::Vec::new(),
        ),
    ];
    selected
}

pub(super) fn verified_candidate(member: &str) -> crate::waves::drive::schema::MemberObservation {
    let mut verified = obs(
        member,
        crate::waves::drive::schema::MemberStage::VerifiedCandidate,
        alloc::vec::Vec::new(),
    );
    verified.evidence = alloc::vec![digest('c')];
    verified.delivery_route_supported = Some(true);
    verified
}
