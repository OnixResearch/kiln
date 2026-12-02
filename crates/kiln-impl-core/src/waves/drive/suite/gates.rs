#[test]
// r[verify kiln.implementation.campaign.independent_progress.scenario.review_gate]
// r[verify kiln.implementation.campaign.bindings.scenario.review]
fn required_review_holds_its_candidate_until_an_exact_answer_and_owner_evidence() {
    let mut selected = crate::waves::drive::suite::fixtures::independence_contract(
        "change-a", "change-b", "change-c",
    );
    selected.members.truncate(1);
    let mut state = crate::waves::drive::schema::CampaignState::start(selected)
        .unwrap_or_else(|_| unreachable!());
    let a = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut awaiting = crate::waves::drive::suite::fixtures::verified_candidate(&a);
    awaiting.required_reviews_satisfied = false;
    state
        .observe(awaiting.clone())
        .unwrap_or_else(|_| unreachable!());
    let request = crate::waves::drive::suite::barriers::review_request(&state, &a);
    state
        .add_decision(request)
        .unwrap_or_else(|_| unreachable!());
    let review = crate::waves::drive::suite::fixtures::digest('e');
    let work = crate::waves::drive::suite::fixtures::observed(&state, &a)
        .work_identity
        .clone();
    let policy = crate::waves::drive::suite::fixtures::observed(&state, &a)
        .policy_identity
        .clone();
    let candidate = crate::waves::drive::suite::fixtures::digest('c');
    let waiting = state.evaluate();
    assert_eq!(
        waiting.basis,
        crate::waves::drive::schema::SelectionBasis::MemberHold
    );
    assert_eq!(
        &waiting.decision,
        crate::waves::drive::suite::indep::hold_of(&waiting, &a)
    );
    crate::waves::drive::suite::indep::assert_review_wait(&waiting, &a);

    assert_wrong_review_answers_refused(
        &mut state,
        &review,
        work.as_ref(),
        &policy,
        &candidate,
        &waiting,
    );
    assert_expired_and_resolved_review(&mut state, &review, work.as_ref(), &policy, &candidate);

    awaiting.required_reviews_satisfied = true;
    state.observe(awaiting).unwrap_or_else(|_| unreachable!());
    crate::waves::drive::suite::indep::assert_selected(
        &state.evaluate(),
        crate::waves::drive::schema::CampaignOperation::Publish,
        &a,
    );
}

fn assert_wrong_review_answers_refused(
    state: &mut crate::waves::drive::schema::CampaignState,
    review: &crate::types::ContentId,
    work: Option<&crate::types::ContentId>,
    policy: &crate::types::ContentId,
    candidate: &crate::types::ContentId,
    waiting: &crate::waves::drive::schema::CampaignEvaluation,
) {
    let wrong = crate::waves::drive::suite::fixtures::digest('f');
    for (w, p, c, answer) in [
        (work, policy, Some(&wrong), "approve"),
        (work, &wrong, Some(candidate), "approve"),
        (Some(&wrong), policy, Some(candidate), "approve"),
        (work, policy, Some(candidate), "merge anyway"),
    ] {
        let refused = state
            .resolve_decision(review, w, p, c, answer)
            .err()
            .unwrap_or_else(|| unreachable!("wrong-scope answer accepted"));
        assert_eq!(refused.code, "campaign_decision_stale");
        assert_eq!(&state.evaluate(), waiting);
    }
}

fn assert_expired_and_resolved_review(
    state: &mut crate::waves::drive::schema::CampaignState,
    review: &crate::types::ContentId,
    work: Option<&crate::types::ContentId>,
    policy: &crate::types::ContentId,
    candidate: &crate::types::ContentId,
) {
    let request = state
        .decisions
        .get_mut(review)
        .unwrap_or_else(|| unreachable!("retained review"));
    request.state = crate::waves::drive::schema::DecisionRequestState::Expired;
    let expired = state.evaluate();
    assert_eq!(
        expired.decision.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert!(expired.decision.reason.contains("expired unresolved"));
    assert!(
        state
            .resolve_decision(review, work, policy, Some(candidate), "approve")
            .is_err()
    );
    state
        .decisions
        .get_mut(review)
        .unwrap_or_else(|| unreachable!("retained review"))
        .state = crate::waves::drive::schema::DecisionRequestState::Outstanding;
    state
        .resolve_decision(review, work, policy, Some(candidate), "approve")
        .unwrap_or_else(|_| unreachable!());
    let answered = state.evaluate();
    assert_eq!(
        answered.decision.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert_eq!(
        answered.decision.owner.as_deref(),
        Some("verification-review-owner")
    );
}

#[test]
// r[verify kiln.implementation.campaign.controls.scenario.decisions]
fn an_answer_for_a_superseded_candidate_or_policy_is_refused() {
    let (mut state, [a, _, _]) =
        crate::waves::drive::suite::barriers::awaiting_review("change-a", "change-b", "change-c");
    let review = crate::waves::drive::suite::fixtures::digest('e');
    let work = crate::waves::drive::suite::fixtures::observed(&state, &a)
        .work_identity
        .clone();
    let policy = crate::waves::drive::suite::fixtures::observed(&state, &a)
        .policy_identity
        .clone();
    let candidate = crate::waves::drive::suite::fixtures::digest('c');
    let request = state
        .decisions
        .get(&review)
        .cloned()
        .unwrap_or_else(|| unreachable!("retained review"));
    assert!(state.decision_in_current_scope(&request));

    let mut successor = crate::waves::drive::suite::fixtures::verified_candidate(&a);
    successor.required_reviews_satisfied = false;
    successor.evidence = alloc::vec![crate::waves::drive::suite::fixtures::digest('d')];
    state
        .observe(successor.clone())
        .unwrap_or_else(|_| unreachable!());
    assert!(!state.decision_in_current_scope(&request));
    let refused = state
        .resolve_decision(&review, work.as_ref(), &policy, Some(&candidate), "approve")
        .err()
        .unwrap_or_else(|| unreachable!("answer for a superseded candidate accepted"));
    assert_eq!(refused.code, "campaign_decision_scope_changed");
    assert_eq!(
        state.decisions.get(&review).map(|request| &request.state),
        Some(&crate::waves::drive::schema::DecisionRequestState::Outstanding)
    );

    let mut drifted = state.clone();
    let mut repolicied = crate::waves::drive::suite::fixtures::verified_candidate(&a);
    repolicied.required_reviews_satisfied = false;
    repolicied.policy_identity = crate::waves::drive::suite::fixtures::digest('f');
    drifted
        .observe(repolicied)
        .unwrap_or_else(|_| unreachable!());
    successor.evidence = alloc::vec![candidate.clone()];
    assert_eq!(
        drifted
            .resolve_decision(&review, work.as_ref(), &policy, Some(&candidate), "approve")
            .err()
            .map(|refused| refused.code),
        Some("campaign_decision_scope_changed".into())
    );

    state.observe(successor).unwrap_or_else(|_| unreachable!());
    state
        .resolve_decision(&review, work.as_ref(), &policy, Some(&candidate), "approve")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        state.decisions.get(&review).map(|request| &request.state),
        Some(&crate::waves::drive::schema::DecisionRequestState::Resolved)
    );
}
