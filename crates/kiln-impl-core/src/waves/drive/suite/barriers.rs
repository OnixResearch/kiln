pub(super) fn review_request(
    state: &crate::waves::drive::schema::CampaignState,
    member: &str,
) -> crate::waves::drive::schema::HumanDecisionRequest {
    crate::waves::drive::schema::HumanDecisionRequest {
        identity: crate::waves::drive::suite::fixtures::digest('e'),
        kind: crate::waves::drive::schema::DecisionKind::RequiredReview,
        member: member.into(),
        work_identity: crate::waves::drive::suite::fixtures::observed(state, member)
            .work_identity
            .clone(),
        decision_revision: None,
        policy_identity: crate::waves::drive::suite::fixtures::observed(state, member)
            .policy_identity
            .clone(),
        candidate_identity: Some(crate::waves::drive::suite::fixtures::digest('c')),
        state: crate::waves::drive::schema::DecisionRequestState::Outstanding,
        created_ms: 1,
        question: "review the verified candidate".into(),
        options: alloc::vec!["approve".into(), "reject".into()],
        recommendation: None,
        priority: 1,
        pending_reason: None,
        resolved_answer: None,
        active_effort_ms: None,
    }
}

pub(super) fn awaiting_review(
    review: &str,
    dependent: &str,
    ready: &str,
) -> (
    crate::waves::drive::schema::CampaignState,
    [alloc::string::String; 3],
) {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::independence_contract(review, dependent, ready),
    )
    .unwrap_or_else(|_| unreachable!());
    let keys = [0, 1, 2].map(|index| crate::waves::drive::suite::fixtures::key_at(&state, index));
    let [a, b, c] = &keys;
    let mut awaiting = crate::waves::drive::suite::fixtures::verified_candidate(a);
    awaiting.required_reviews_satisfied = false;
    state.observe(awaiting).unwrap_or_else(|_| unreachable!());
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            b,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec![a.clone()],
        ))
        .unwrap_or_else(|_| unreachable!());
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            c,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let request = review_request(&state, a);
    state
        .add_decision(request)
        .unwrap_or_else(|_| unreachable!());
    (state, keys)
}

fn assert_writer_slot_constrains_variants(
    state: &crate::waves::drive::schema::CampaignState,
    a: &str,
    b: &str,
    c: &str,
) {
    let mut writer = state.clone();
    writer
        .observe(crate::waves::drive::suite::fixtures::obs(
            b,
            crate::waves::drive::schema::MemberStage::Executing,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    let specs = [
        (crate::waves::drive::schema::MemberStage::Ready, None),
        (crate::waves::drive::schema::MemberStage::Selected, None),
        (
            crate::waves::drive::schema::MemberStage::Blocked,
            Some(crate::waves::drive::schema::RecoveryDisposition::CodingRepair),
        ),
        (
            crate::waves::drive::schema::MemberStage::Blocked,
            Some(crate::waves::drive::schema::RecoveryDisposition::InfrastructureRetry),
        ),
    ];
    let mut variants = alloc::vec::Vec::with_capacity(specs.len());
    for (stage, recovery) in specs {
        let mut variant = writer.clone();
        let mut current =
            crate::waves::drive::suite::fixtures::obs(c, stage, alloc::vec::Vec::new());
        current.recovery = recovery;
        variant.observe(current).unwrap_or_else(|_| unreachable!());
        variants.push(variant);
    }
    for variant in variants {
        let evaluation = variant.evaluate();
        assert_eq!(
            evaluation.basis,
            crate::waves::drive::schema::SelectionBasis::MemberHold
        );
        assert_eq!(
            &evaluation.decision,
            crate::waves::drive::suite::indep::hold_of(&evaluation, a)
        );
        assert!(
            crate::waves::drive::suite::indep::hold_of(&evaluation, c)
                .reason
                .contains("writer slot")
        );
        let active = crate::waves::drive::suite::indep::hold_of(&evaluation, b);
        assert_eq!(
            active.operation,
            crate::waves::drive::schema::CampaignOperation::Wait
        );
        assert_eq!(active.owner.as_deref(), Some("campaign-policy"));
    }
}

#[test]
// r[verify kiln.implementation.campaign.independent_progress.scenario.barriers]
fn writer_pause_cancel_and_uncertain_effects_still_constrain_independent_work() {
    let (state, [a, b, c]) = awaiting_review("change-a", "change-b", "change-c");
    assert_writer_slot_constrains_variants(&state, &a, &b, &c);

    let mut paused = state.clone();
    paused.pause();
    let evaluation = paused.evaluate();
    assert_eq!(
        evaluation.basis,
        crate::waves::drive::schema::SelectionBasis::CampaignBarrier
    );
    assert_eq!(
        evaluation.decision.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert_eq!(evaluation.decision.member, None);
    crate::waves::drive::suite::indep::assert_review_wait(&evaluation, &a);

    let mut cancelled = state.clone();
    cancelled.cancel();
    let evaluation = cancelled.evaluate();
    assert_eq!(
        evaluation.basis,
        crate::waves::drive::schema::SelectionBasis::CampaignBarrier
    );
    assert_eq!(
        evaluation.decision.operation,
        crate::waves::drive::schema::CampaignOperation::Blocked
    );

    let mut uncertain = state;
    let current = crate::waves::drive::suite::fixtures::observed(&uncertain, &c).clone();
    let effect_id = crate::waves::drive::suite::fixtures::digest('b');
    uncertain.pending_effects.insert(
        effect_id.clone(),
        crate::waves::drive::schema::PendingEffect {
            effect_id: effect_id.clone(),
            member: c.clone(),
            operation: crate::waves::drive::schema::CampaignOperation::Code,
            owner: "work-attempt-owner".into(),
            intent_identity: effect_id,
            state: crate::waves::drive::schema::EffectState::Unknown,
            progress_applied: false,
            selection_identity: uncertain.selection_identity.clone(),
            source_identity: current.source_identity,
            work_identity: current.work_identity,
            attempt_identity: current.attempt_identity,
            attempt_fence: current.attempt_fence,
            subject_identity: current.subject_identity,
            policy_identity: current.policy_identity,
            context_identity: current.context_identity,
            native_context_identity: current.native_context_identity,
            profile_identity: current.profile_identity,
            evidence_identity: None,
            integration_target_identity: current.integration_target_identity,
        },
    );
    let evaluation = uncertain.evaluate();
    assert_eq!(
        evaluation.basis,
        crate::waves::drive::schema::SelectionBasis::CampaignBarrier
    );
    assert_eq!(
        evaluation.decision.operation,
        crate::waves::drive::schema::CampaignOperation::Reconcile
    );
    assert_eq!(evaluation.decision.member.as_deref(), Some(c.as_str()));
    crate::waves::drive::suite::indep::assert_review_wait(&evaluation, &a);
}
