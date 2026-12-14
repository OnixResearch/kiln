pub(super) fn hold_of<'a>(
    evaluation: &'a crate::waves::drive::schema::CampaignEvaluation,
    member: &str,
) -> &'a crate::waves::drive::schema::CampaignDecision {
    evaluation
        .holds
        .iter()
        .find(|hold| hold.member.as_deref() == Some(member))
        .unwrap_or_else(|| unreachable!("hold for {member}"))
}

pub(super) fn assert_selected(
    evaluation: &crate::waves::drive::schema::CampaignEvaluation,
    operation: crate::waves::drive::schema::CampaignOperation,
    member: &str,
) {
    assert_eq!(
        evaluation.basis,
        crate::waves::drive::schema::SelectionBasis::MemberAction
    );
    assert_eq!(evaluation.decision.operation, operation);
    assert_eq!(evaluation.decision.member.as_deref(), Some(member));
}

fn assert_wait_hold<'a>(
    evaluation: &'a crate::waves::drive::schema::CampaignEvaluation,
    member: &str,
    expected_reason: &str,
) -> &'a crate::waves::drive::schema::CampaignDecision {
    let hold = hold_of(evaluation, member);
    assert_eq!(
        hold.operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert!(hold.reason.contains(expected_reason), "{}", hold.reason);
    hold
}

pub(super) fn assert_review_wait(
    evaluation: &crate::waves::drive::schema::CampaignEvaluation,
    member: &str,
) {
    let review = assert_wait_hold(evaluation, member, "outstanding");
    assert_eq!(review.owner.as_deref(), Some("review-owner"));
    assert_eq!(
        review.effect_intent,
        Some(crate::waves::drive::suite::fixtures::digest('e'))
    );
}

pub(super) fn assert_dependency_wait(
    evaluation: &crate::waves::drive::schema::CampaignEvaluation,
    member: &str,
) {
    assert_wait_hold(evaluation, member, "dependency");
}

#[test]
// r[verify kiln.implementation.campaign.independent_progress.scenario.review_wait]
fn review_wait_stays_in_scope_while_independent_work_progresses() {
    let (state, [a, b, c]) =
        crate::waves::drive::suite::barriers::awaiting_review("change-a", "change-b", "change-c");
    let evaluation = state.evaluate();
    assert_selected(
        &evaluation,
        crate::waves::drive::schema::CampaignOperation::Code,
        &c,
    );
    assert_review_wait(&evaluation, &a);
    assert_dependency_wait(&evaluation, &b);
    assert_eq!(evaluation.holds.len(), 2);
    assert_eq!(
        state.next_action().unwrap_or_else(|_| unreachable!()),
        evaluation.decision
    );
}

#[test]
// r[verify kiln.implementation.campaign.independent_progress.scenario.permutation]
fn member_identity_order_cannot_let_a_review_wait_suppress_eligible_work() {
    for [review, dependent, ready] in [
        ["change-a", "change-m", "change-z"],
        ["change-a", "change-z", "change-m"],
        ["change-m", "change-a", "change-z"],
        ["change-m", "change-z", "change-a"],
        ["change-z", "change-a", "change-m"],
        ["change-z", "change-m", "change-a"],
    ] {
        let (state, [a, b, c]) =
            crate::waves::drive::suite::barriers::awaiting_review(review, dependent, ready);
        let evaluation = state.evaluate();
        assert_selected(
            &evaluation,
            crate::waves::drive::schema::CampaignOperation::Code,
            &c,
        );
        assert_review_wait(&evaluation, &a);
        assert_dependency_wait(&evaluation, &b);
    }
}

type LocalHoldAdjust = fn(
    &mut crate::waves::drive::schema::MemberBinding,
    &mut crate::waves::drive::schema::MemberObservation,
);

type LocalHoldCase = (
    &'static str,
    LocalHoldAdjust,
    crate::waves::drive::schema::CampaignOperation,
    &'static str,
);

fn local_hold_context_cases() -> [LocalHoldCase; 4] {
    [
        (
            "missing required context",
            |binding, _| {
                binding
                    .context
                    .push(crate::waves::drive::schema::DecisionContextBinding {
                        decision_id: "decision".into(),
                        native_adr_id: None,
                        revision: "revision".into(),
                        selected_alternative: "chosen".into(),
                        evidence: alloc::vec::Vec::new(),
                        supersedes: alloc::vec::Vec::new(),
                        projection_identity: crate::waves::drive::suite::fixtures::digest('d'),
                        required: true,
                    });
            },
            crate::waves::drive::schema::CampaignOperation::Blocked,
            "decision-context-owner",
        ),
        (
            "stale policy",
            |_, observation| {
                observation.policy_freshness = crate::waves::drive::schema::Freshness::Stale;
            },
            crate::waves::drive::schema::CampaignOperation::Replan,
            "campaign-policy",
        ),
        (
            "unsupported delivery route",
            |_, observation| observation.delivery_route_supported = Some(false),
            crate::waves::drive::schema::CampaignOperation::Blocked,
            "integration-capability-owner",
        ),
        (
            "unobserved delivery route",
            |_, observation| observation.delivery_route_supported = None,
            crate::waves::drive::schema::CampaignOperation::Wait,
            "integration-capability-owner",
        ),
    ]
}

fn local_hold_evidence_cases() -> [LocalHoldCase; 4] {
    [
        (
            "semantic replan",
            |_, observation| {
                observation.stage = crate::waves::drive::schema::MemberStage::Blocked;
                observation.recovery =
                    Some(crate::waves::drive::schema::RecoveryDisposition::SemanticReplan);
            },
            crate::waves::drive::schema::CampaignOperation::Replan,
            "campaign-policy",
        ),
        (
            "successor milestone",
            |_, observation| {
                observation.stage = crate::waves::drive::schema::MemberStage::VerifiedPullRequest;
                observation
                    .remaining_obligations
                    .insert("change/tasks/next".into());
            },
            crate::waves::drive::schema::CampaignOperation::Wait,
            "native-source-owner",
        ),
        (
            "missing endpoint evidence",
            |_, observation| {
                observation.candidate_freshness = crate::waves::drive::schema::Freshness::Unknown;
            },
            crate::waves::drive::schema::CampaignOperation::Wait,
            "verification-review-owner",
        ),
        (
            "missing review evidence",
            |_, observation| observation.required_reviews_satisfied = false,
            crate::waves::drive::schema::CampaignOperation::Wait,
            "verification-review-owner",
        ),
    ]
}

fn start_local_hold_case(
    adjust: Option<LocalHoldAdjust>,
    is_ready_dependent: bool,
) -> crate::waves::drive::schema::CampaignState {
    let mut selected = crate::waves::drive::suite::fixtures::independence_contract(
        "change-a", "change-b", "change-c",
    );
    let mut current = crate::waves::drive::suite::fixtures::verified_candidate("change-a/*");
    if let Some(adjust) = adjust {
        adjust(
            crate::waves::drive::suite::fixtures::fixture_member_mut(&mut selected, 0),
            &mut current,
        );
    }
    let mut state = crate::waves::drive::schema::CampaignState::start(selected)
        .unwrap_or_else(|_| unreachable!());
    state.observe(current).unwrap_or_else(|_| unreachable!());
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            "change-b/*",
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec!["change-a/*".into()],
        ))
        .unwrap_or_else(|_| unreachable!());
    let dependencies = if is_ready_dependent {
        alloc::vec!["change-a/*".into()]
    } else {
        alloc::vec::Vec::new()
    };
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            "change-c/*",
            crate::waves::drive::schema::MemberStage::Ready,
            dependencies,
        ))
        .unwrap_or_else(|_| unreachable!());
    state
}

#[test]
// r[verify kiln.implementation.campaign.independent_progress.scenario.local_scope]
fn member_local_holds_stay_in_scope_unless_policy_makes_work_dependent() {
    assert_selected(
        &start_local_hold_case(None, false).evaluate(),
        crate::waves::drive::schema::CampaignOperation::Publish,
        "change-a/*",
    );
    for (label, adjust, operation, owner) in local_hold_context_cases()
        .into_iter()
        .chain(local_hold_evidence_cases())
    {
        let evaluation = start_local_hold_case(Some(adjust), false).evaluate();
        assert_selected(
            &evaluation,
            crate::waves::drive::schema::CampaignOperation::Code,
            "change-c/*",
        );
        let local = hold_of(&evaluation, "change-a/*");
        assert_eq!(local.operation, operation, "{label}");
        assert_eq!(local.owner.as_deref(), Some(owner), "{label}");
        assert_dependency_wait(&evaluation, "change-b/*");

        let dependent = start_local_hold_case(Some(adjust), true).evaluate();
        assert_eq!(
            dependent.basis,
            crate::waves::drive::schema::SelectionBasis::MemberHold,
            "{label}"
        );
        assert_eq!(&dependent.decision, local, "{label}");
        assert_dependency_wait(&dependent, "change-c/*");
    }
}
