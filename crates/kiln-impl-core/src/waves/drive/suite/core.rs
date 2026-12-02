#[test]
fn first_native_observation_must_match_selected_profile_and_policy() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let profile = crate::waves::drive::suite::fixtures::fixture_member(&state.contract, 0)
        .profile_version
        .clone();
    let policy = crate::waves::drive::suite::fixtures::fixture_member(&state.contract, 0)
        .policy
        .clone();
    let wrong =
        crate::types::ContentId::from_blake3_hex("b".repeat(64)).unwrap_or_else(|_| unreachable!());
    for (observed_profile, observed_policy) in
        [(wrong.clone(), policy.clone()), (profile.clone(), wrong)]
    {
        let mut observation = crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        );
        observation.profile_identity = observed_profile;
        observation.policy_identity = observed_policy;
        let error = state
            .observe(observation)
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(error.code, "campaign_native_binding_mismatch");
        assert!(!state.observations.contains_key(&key));
    }
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let retained = state
        .observations
        .get(&key)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(retained.profile_identity, profile);
    assert_eq!(retained.policy_identity, policy);
}

#[test]
fn partial_obligations_prevent_empty_success() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    let a = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &a,
            crate::waves::drive::schema::MemberStage::Blocked,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert!(!state.complete());
}

#[test]
// r[verify kiln.implementation.campaign.controller.scenario.dependencies]
fn independent_member_can_progress_when_dependency_waits() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    let a = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let b = crate::waves::drive::suite::fixtures::key_at(&state, 1);
    let c = crate::waves::drive::suite::fixtures::key_at(&state, 2);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &a,
            crate::waves::drive::schema::MemberStage::Blocked,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let mut dependent = crate::waves::drive::suite::fixtures::obs(
        &b,
        crate::waves::drive::schema::MemberStage::Ready,
        alloc::vec![a],
    );
    dependent.enumeration = crate::waves::drive::schema::EnumerationState::Complete;
    state.observe(dependent).unwrap_or_else(|_| unreachable!());
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &c,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let action = state.next_action().unwrap_or_else(|_| unreachable!());
    assert_eq!(action.member.as_deref(), Some(c.as_str()));
    assert_eq!(
        action.operation,
        crate::waves::drive::schema::CampaignOperation::Code
    );
}

#[test]
// r[verify kiln.implementation.campaign.context.scenario.drift]
fn decision_context_drift_is_not_candidate_drift() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 1);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let mut changed = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Ready,
        alloc::vec::Vec::new(),
    );
    changed.context_identity = Some(crate::waves::drive::suite::fixtures::id());
    state.observe(changed).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::waves::drive::suite::fixtures::observed(&state, &key).candidate_freshness,
        crate::waves::drive::schema::Freshness::Current
    );
    assert_eq!(
        crate::waves::drive::suite::fixtures::observed(&state, &key).stage,
        crate::waves::drive::schema::MemberStage::Blocked
    );
    let impact = crate::waves::drive::suite::fixtures::first_impact(&state);
    assert_eq!(impact.context_before, None);
    assert_eq!(
        impact.context_after,
        Some(crate::waves::drive::suite::fixtures::id())
    );
    assert_eq!(
        impact.action,
        crate::waves::drive::schema::CampaignOperation::Replan
    );
}

#[test]
fn cancellation_closes_successor_admission() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    state.cancel();
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Blocked
    );
}

#[test]
// r[verify kiln.implementation.campaign.scope.scenario.partial]
fn incomplete_enumeration_and_missing_member_never_complete() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut observation = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Ready,
        alloc::vec::Vec::new(),
    );
    observation.enumeration = crate::waves::drive::schema::EnumerationState::IncompleteLimit;
    state
        .observe(observation)
        .unwrap_or_else(|_| unreachable!());
    assert!(!state.complete());
    assert_ne!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Code
    );
}

#[test]
// r[verify kiln.implementation.campaign.completion.scenario.endpoint]
fn verified_pr_and_lifecycle_goals_are_distinct() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    crate::waves::drive::suite::fixtures::fixture_member_mut(&mut c, 0).goal =
        crate::waves::drive::schema::CompletionGoal::VerifiedPullRequest;
    let mut state = crate::waves::drive::schema::CampaignState::start(c.clone())
        .unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::engine::selector_key(
        &crate::waves::drive::suite::fixtures::fixture_member(&c, 0).selector,
    );
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::VerifiedPullRequest,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert!(state.complete());
    crate::waves::drive::suite::fixtures::fixture_member_mut(&mut c, 0).goal =
        crate::waves::drive::schema::CompletionGoal::NativeLifecycleComplete;
    let mut lifecycle =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    lifecycle
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::VerifiedPullRequest,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert!(!lifecycle.complete());
}

#[test]
fn target_movement_records_replan_impact_separately() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let mut moved = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Ready,
        alloc::vec::Vec::new(),
    );
    moved.integration_target_identity = Some(crate::waves::drive::suite::fixtures::id());
    state.observe(moved).unwrap_or_else(|_| unreachable!());
    assert_eq!(state.impacts.len(), 1);
    assert_eq!(
        crate::waves::drive::suite::fixtures::first_impact(&state).target_identity_after,
        Some(crate::waves::drive::suite::fixtures::id())
    );
    assert_eq!(
        crate::waves::drive::suite::fixtures::first_impact(&state).action,
        crate::waves::drive::schema::CampaignOperation::Replan
    );
}
