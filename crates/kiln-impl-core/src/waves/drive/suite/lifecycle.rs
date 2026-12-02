#[test]
fn explicit_recovery_class_is_not_conflated() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut blocked = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Blocked,
        alloc::vec::Vec::new(),
    );
    blocked.recovery = Some(crate::waves::drive::schema::RecoveryDisposition::InfrastructureRetry);
    state.observe(blocked).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::RetryInfrastructure
    );
}

#[test]
fn required_review_waits_across_outstanding_and_expired_states() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &key,
            crate::waves::drive::schema::MemberStage::Candidate,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let request = crate::waves::drive::schema::HumanDecisionRequest {
        identity: crate::waves::drive::suite::fixtures::id(),
        kind: crate::waves::drive::schema::DecisionKind::RequiredReview,
        member: key.clone(),
        work_identity: crate::waves::drive::suite::fixtures::observed(&state, &key)
            .work_identity
            .clone(),
        decision_revision: None,
        policy_identity: crate::waves::drive::suite::fixtures::observed(&state, &key)
            .policy_identity
            .clone(),
        candidate_identity: None,
        state: crate::waves::drive::schema::DecisionRequestState::Outstanding,
        created_ms: 1,
        question: "review candidate".into(),
        options: alloc::vec!["approve".into(), "reject".into()],
        recommendation: None,
        priority: 1,
        pending_reason: None,
        resolved_answer: None,
        active_effort_ms: None,
    };
    let identity = request.identity.clone();
    state
        .add_decision(request)
        .unwrap_or_else(|_| unreachable!());
    let decision = state.next_action().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        decision.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert_eq!(decision.effect_intent, Some(identity.clone()));
    state
        .decisions
        .get_mut(&identity)
        .unwrap_or_else(|| unreachable!())
        .state = crate::waves::drive::schema::DecisionRequestState::Expired;
    let decision = state.next_action().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        decision.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert!(decision.reason.contains("expired unresolved"));
}

#[test]
fn one_decision_identity_cannot_alias_another_scope() {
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
    let request = crate::waves::drive::schema::HumanDecisionRequest {
        identity: crate::waves::drive::suite::fixtures::id(),
        kind: crate::waves::drive::schema::DecisionKind::Preference,
        member: key.clone(),
        work_identity: crate::waves::drive::suite::fixtures::observed(&state, &key)
            .work_identity
            .clone(),
        decision_revision: None,
        policy_identity: crate::waves::drive::suite::fixtures::observed(&state, &key)
            .policy_identity
            .clone(),
        candidate_identity: None,
        state: crate::waves::drive::schema::DecisionRequestState::Outstanding,
        created_ms: 1,
        question: "choose".into(),
        options: alloc::vec!["a".into(), "b".into()],
        recommendation: None,
        priority: 1,
        pending_reason: None,
        resolved_answer: None,
        active_effort_ms: None,
    };
    state
        .add_decision(request.clone())
        .unwrap_or_else(|_| unreachable!());
    let mut conflicting = request;
    conflicting.question = "different question".into();
    assert!(state.add_decision(conflicting).is_err());
    assert_eq!(state.decisions.len(), 1);
}

#[test]
fn native_unit_obligations_outlive_current_milestone() {
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut current = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Integrated,
        alloc::vec::Vec::new(),
    );
    current.verifier_freshness = crate::waves::drive::schema::Freshness::Current;
    current
        .remaining_obligations
        .insert("change-a/tasks/B".into());
    state
        .observe(current.clone())
        .unwrap_or_else(|_| unreachable!());
    assert!(!state.complete());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    current.remaining_obligations.clear();
    state
        .observe(current.clone())
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Lifecycle
    );
    current.stage = crate::waves::drive::schema::MemberStage::Complete;
    state.observe(current).unwrap_or_else(|_| unreachable!());
    assert!(state.complete());
}

#[test]
fn endpoint_requires_current_owner_evidence() {
    for (goal, stage) in [
        (
            crate::waves::drive::schema::CompletionGoal::VerifiedCandidate,
            crate::waves::drive::schema::MemberStage::VerifiedCandidate,
        ),
        (
            crate::waves::drive::schema::CompletionGoal::VerifiedPullRequest,
            crate::waves::drive::schema::MemberStage::VerifiedPullRequest,
        ),
        (
            crate::waves::drive::schema::CompletionGoal::IntegratedChange,
            crate::waves::drive::schema::MemberStage::Integrated,
        ),
        (
            crate::waves::drive::schema::CompletionGoal::NativeLifecycleComplete,
            crate::waves::drive::schema::MemberStage::Complete,
        ),
    ] {
        let mut c = crate::waves::drive::suite::fixtures::contract();
        c.members.truncate(1);
        crate::waves::drive::suite::fixtures::fixture_member_mut(&mut c, 0).goal = goal;
        let mut state =
            crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
        let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
        let mut current =
            crate::waves::drive::suite::fixtures::obs(&key, stage, alloc::vec::Vec::new());
        current.verifier_freshness = crate::waves::drive::schema::Freshness::Current;
        current.target_freshness = crate::waves::drive::schema::Freshness::Current;
        state.observe(current).unwrap_or_else(|_| unreachable!());
        assert!(state.complete());
        for field in ["candidate", "policy", "verifier", "checks", "reviews"] {
            let mut missing = state.clone();
            let member = missing
                .observations
                .get_mut(&key)
                .unwrap_or_else(|| unreachable!());
            match field {
                "candidate" => {
                    member.candidate_freshness = crate::waves::drive::schema::Freshness::Unknown;
                }
                "policy" => {
                    member.policy_freshness = crate::waves::drive::schema::Freshness::Unknown;
                }
                "verifier" => {
                    member.verifier_freshness = crate::waves::drive::schema::Freshness::Unknown;
                }
                "checks" => member.required_checks_satisfied = false,
                "reviews" => member.required_reviews_satisfied = false,
                _ => unreachable!(),
            }
            assert!(
                !missing.complete(),
                "{goal:?} accepted missing {field} evidence"
            );
            assert_ne!(
                missing
                    .next_action()
                    .unwrap_or_else(|_| unreachable!())
                    .operation,
                crate::waves::drive::schema::CampaignOperation::Complete
            );
        }
    }
}
