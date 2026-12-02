//! Synthetic selected-campaign database seeder (contract, member observations, and decisions).

fn build_contract() -> crate::app::Result<kiln_core::implementation::campaign::CampaignContract> {
    Ok(kiln_core::implementation::campaign::CampaignContract {
        schema: kiln_core::implementation::campaign::CAMPAIGN_SCHEMA.into(),
        campaign_id: crate::state::camp::SELECTED_ID.into(),
        revision: 1,
        repository: crate::state::camp::REPOSITORY.into(),
        members: vec![
            crate::state::camp::member(
                kiln_core::implementation::campaign::MemberSelector::WholeChange {
                    change: "synthetic-planning".into(),
                },
                kiln_core::implementation::campaign::WorkflowProfile::SpecDriven,
                kiln_core::implementation::campaign::CompletionGoal::NativeLifecycleComplete,
            )?,
            crate::state::camp::member(
                kiln_core::implementation::campaign::MemberSelector::Tasks {
                    change: "synthetic-assurance".into(),
                    tasks: vec!["task-review".into()],
                },
                kiln_core::implementation::campaign::WorkflowProfile::Assurance,
                kiln_core::implementation::campaign::CompletionGoal::VerifiedPullRequest,
            )?,
            crate::state::camp::member(
                kiln_core::implementation::campaign::MemberSelector::WholeChange {
                    change: "synthetic-lifecycle".into(),
                },
                kiln_core::implementation::campaign::WorkflowProfile::NoSpecDelta,
                kiln_core::implementation::campaign::CompletionGoal::NativeLifecycleComplete,
            )?,
            crate::state::camp::member(
                kiln_core::implementation::campaign::MemberSelector::WholeChange {
                    change: "synthetic-ready".into(),
                },
                kiln_core::implementation::campaign::WorkflowProfile::NoSpecDelta,
                kiln_core::implementation::campaign::CompletionGoal::VerifiedCandidate,
            )?,
        ],
        max_concurrency: crate::state::camp::EXAMPLE_CONCURRENCY,
        max_outstanding_decisions: crate::state::camp::EXAMPLE_OUTSTANDING_DECISIONS,
        parent_budget_id: crate::state::camp::identity("synthetic-parent-budget-not-observed")?,
        agent_definition: crate::state::camp::identity("synthetic-agent-definition")?,
        require_one_writer_per_repository: true,
    })
}

struct ObsSpec {
    stage: kiln_core::implementation::campaign::MemberStage,
    enumeration: kiln_core::implementation::campaign::EnumerationState,
    blocker: Option<&'static str>,
}

fn build_observation(
    binding: &kiln_core::implementation::campaign::MemberBinding,
    spec: ObsSpec,
    prerequisite: &str,
    stale_binding: &(kiln_core::types::ContentId, kiln_core::types::ContentId),
) -> crate::app::Result<kiln_core::implementation::campaign::MemberObservation> {
    let is_blocked = spec.stage == kiln_core::implementation::campaign::MemberStage::Blocked;
    let is_ready = spec.stage == kiln_core::implementation::campaign::MemberStage::Ready;
    Ok(kiln_core::implementation::campaign::MemberObservation {
        member: kiln_core::implementation::campaign::selector_key(&binding.selector),
        stage: spec.stage,
        enumeration: spec.enumeration,
        source_identity: Some(crate::state::camp::identity(
            "synthetic-cairn-source-observation",
        )?),
        policy_identity: binding.policy.clone(),
        subject_identity: None,
        integration_target_identity: None,
        profile_identity: binding.profile_version.clone(),
        dependencies: if is_blocked {
            vec![prerequisite.to_owned()]
        } else {
            Vec::new()
        },
        remaining_obligations: std::collections::BTreeSet::new(),
        dependency_reason: is_blocked
            .then(|| "Synthetic planning prerequisite is unfinished".into()),
        canonical_work_key: is_ready.then(|| stale_binding.0.clone()),
        work_identity: is_ready.then(|| stale_binding.1.clone()),
        attempt_identity: None,
        attempt_fence: None,
        context_identity: None,
        native_context_identity: None,
        context_freshness: kiln_core::implementation::campaign::Freshness::NotApplicable,
        candidate_freshness: if is_blocked {
            kiln_core::implementation::campaign::Freshness::Stale
        } else {
            kiln_core::implementation::campaign::Freshness::Unknown
        },
        policy_freshness: kiln_core::implementation::campaign::Freshness::Current,
        verifier_freshness: kiln_core::implementation::campaign::Freshness::Unknown,
        target_freshness: kiln_core::implementation::campaign::Freshness::Unknown,
        evidence: Vec::new(),
        blockers: spec.blocker.map(Into::into).into_iter().collect(),
        required_checks_satisfied: false,
        required_reviews_satisfied: false,
        delivery_route_supported: Some(false),
        recovery: None,
        consumed_budget: 0,
        reserved_budget: 0,
        unknown_budget: 0,
        cancelled: false,
    })
}

fn populate_observations(
    store: &mut kiln_implementer::campaign::CampaignStore,
    state: &kiln_core::implementation::campaign::CampaignState,
    stale_binding: &(kiln_core::types::ContentId, kiln_core::types::ContentId),
) -> crate::app::Result {
    let prerequisite = state
        .contract
        .members
        .first()
        .map(|binding| kiln_core::implementation::campaign::selector_key(&binding.selector))
        .ok_or("synthetic selection has no prerequisite")?;
    let specs = [
        ObsSpec {
            stage: kiln_core::implementation::campaign::MemberStage::Planning,
            enumeration: kiln_core::implementation::campaign::EnumerationState::IncompleteLimit,
            blocker: Some("Synthetic planning artifact missing; enumeration is partial"),
        },
        ObsSpec {
            stage: kiln_core::implementation::campaign::MemberStage::Blocked,
            enumeration: kiln_core::implementation::campaign::EnumerationState::Complete,
            blocker: Some("Synthetic independent <review> and current checks are missing"),
        },
        ObsSpec {
            stage: kiln_core::implementation::campaign::MemberStage::Lifecycle,
            enumeration: kiln_core::implementation::campaign::EnumerationState::Complete,
            blocker: Some(
                "Synthetic completion-only work; no qualified integration/lifecycle route",
            ),
        },
        // Depends on no held member, so it is the proposed next action.
        ObsSpec {
            stage: kiln_core::implementation::campaign::MemberStage::Ready,
            enumeration: kiln_core::implementation::campaign::EnumerationState::Complete,
            blocker: None,
        },
    ];
    for (binding, spec) in state.contract.members.iter().zip(specs) {
        let observation = build_observation(binding, spec, &prerequisite, stale_binding)?;
        let version = store
            .version(crate::state::camp::SELECTED_ID)?
            .ok_or("synthetic campaign disappeared")?;
        store.observe(crate::state::camp::SELECTED_ID, version, observation)?;
    }
    Ok(())
}

struct DecisionSpec {
    member: String,
    kind: kiln_core::implementation::campaign::DecisionKind,
    question: &'static str,
    options: [&'static str; 2],
    recommendation: Option<&'static str>,
    priority: u8,
}

fn decision_specs(
    state: &kiln_core::implementation::campaign::CampaignState,
) -> crate::app::Result<[DecisionSpec; 3]> {
    let key = |index: usize| {
        state
            .contract
            .members
            .get(index)
            .map(|binding| kiln_core::implementation::campaign::selector_key(&binding.selector))
            .ok_or("synthetic member missing")
    };
    Ok([
        DecisionSpec {
            member: key(1)?,
            kind: kiln_core::implementation::campaign::DecisionKind::RequiredReview,
            question: "Does the synthetic assurance plan satisfy the independent review?",
            options: ["approve", "request_changes"],
            recommendation: None,
            priority: 2,
        },
        DecisionSpec {
            member: key(2)?,
            kind: kiln_core::implementation::campaign::DecisionKind::Preference,
            question: "Which native lifecycle receipt should the completion-only member record?",
            options: ["sync", "archive"],
            recommendation: Some("archive"),
            priority: 1,
        },
        DecisionSpec {
            member: key(3)?,
            kind: kiln_core::implementation::campaign::DecisionKind::EmpiricalUncertainty,
            question: "Is the ready member's intermittent synthetic check worth a separate experiment?",
            options: ["propose_experiment", "accept_current_evidence"],
            recommendation: None,
            priority: 1,
        },
    ])
}

fn populate_decisions(
    store: &mut kiln_implementer::campaign::CampaignStore,
    state: &kiln_core::implementation::campaign::CampaignState,
) -> crate::app::Result {
    // Two outstanding questions fill the bound, so the third waits unissued and
    // the independent ready member stays the proposed next action.
    for (index, spec) in decision_specs(state)?.into_iter().enumerate() {
        let version = store
            .version(crate::state::camp::SELECTED_ID)?
            .ok_or("synthetic campaign disappeared")?;
        store.add_decision(
            crate::state::camp::SELECTED_ID,
            version,
            kiln_core::implementation::campaign::HumanDecisionRequest {
                identity: crate::state::camp::identity(&format!("synthetic-decision:{index}"))?,
                kind: spec.kind,
                member: spec.member,
                work_identity: None,
                decision_revision: None,
                policy_identity: crate::state::camp::identity("synthetic-campaign-policy")?,
                candidate_identity: None,
                state: kiln_core::implementation::campaign::DecisionRequestState::Outstanding,
                created_ms: u64::try_from(index)? + 1,
                question: spec.question.into(),
                options: spec.options.into_iter().map(Into::into).collect(),
                recommendation: spec.recommendation.map(Into::into),
                priority: spec.priority,
                pending_reason: None,
                resolved_answer: None,
                active_effort_ms: None,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn run(root: &std::path::Path) -> crate::app::Result<std::path::PathBuf> {
    let database = root.join("synthetic-campaign.sqlite");
    let work = crate::state::camp::tasks::Fixture::new()?;
    // The ready member keeps binding revision 1 after revision 2 supersedes it.
    let stale_binding = (
        crate::state::camp::core_ok(work.build_v1.canonical_key())?,
        crate::state::camp::core_ok(work.build_v1.identity())?,
    );
    let mut store = kiln_implementer::campaign::CampaignStore::open(&database)?;
    let state = store.start(build_contract()?)?;
    populate_observations(&mut store, &state, &stale_binding)?;
    populate_decisions(&mut store, &state)?;
    drop(store);
    work.seed(&database)?;
    Ok(database)
}
