use alloc::string::ToString;

fn state_with_unissued_decision() -> crate::waves::drive::schema::CampaignState {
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
    state
        .add_decision(crate::waves::drive::schema::HumanDecisionRequest {
            identity: crate::waves::drive::suite::fixtures::id(),
            kind: crate::waves::drive::schema::DecisionKind::Preference,
            member: key,
            work_identity: Some(crate::waves::drive::suite::fixtures::id()),
            decision_revision: None,
            policy_identity: crate::waves::drive::suite::fixtures::id(),
            candidate_identity: None,
            state: crate::waves::drive::schema::DecisionRequestState::Unissued,
            created_ms: 1,
            question: "choose".into(),
            options: alloc::vec!["a".into(), "b".into()],
            recommendation: None,
            priority: 1,
            pending_reason: None,
            resolved_answer: None,
            active_effort_ms: None,
        })
        .unwrap_or_else(|_| unreachable!());
    state
}

#[test]
// r[verify kiln.implementation.campaign.context.scenario.backpressure]
fn paused_campaign_holds_unissued_decisions() {
    let mut state = state_with_unissued_decision();
    let id = crate::waves::drive::suite::fixtures::id();
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::RequestDecision
    );
    state.pause();
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    assert!(state.issue_decision(&id).is_err());
    state.continue_admission();
    state.issue_decision(&id).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        state
            .decisions
            .get(&id)
            .unwrap_or_else(|| unreachable!("issued decision"))
            .state,
        crate::waves::drive::schema::DecisionRequestState::Outstanding
    );
    state
        .decisions
        .get_mut(&id)
        .unwrap_or_else(|| unreachable!())
        .state = crate::waves::drive::schema::DecisionRequestState::Unissued;
    state.cancel();
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Blocked
    );
    assert!(state.issue_decision(&id).is_err());
}

#[test]
fn active_repository_writer_blocks_independent_admission() {
    let mut state = crate::waves::drive::schema::CampaignState::start(
        crate::waves::drive::suite::fixtures::contract(),
    )
    .unwrap_or_else(|_| unreachable!());
    let ready = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let active = crate::waves::drive::suite::fixtures::key_at(&state, 1);
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &ready,
            crate::waves::drive::schema::MemberStage::Ready,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    state
        .observe(crate::waves::drive::suite::fixtures::obs(
            &active,
            crate::waves::drive::schema::MemberStage::Executing,
            alloc::vec::Vec::new(),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    state
        .observations
        .get_mut(&active)
        .unwrap_or_else(|| unreachable!())
        .stage = crate::waves::drive::schema::MemberStage::Blocked;
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Code
    );
}

fn push_context_bindings(
    c: &mut crate::waves::drive::schema::CampaignContract,
    manifests: &[&[u8]],
    is_required: bool,
) {
    let member = crate::waves::drive::suite::fixtures::fixture_member_mut(c, 0);
    member.context.reserve(manifests.len());
    for (ordinal, bytes) in manifests.iter().enumerate() {
        member
            .context
            .push(crate::waves::drive::schema::DecisionContextBinding {
                decision_id: alloc::format!("decision-{ordinal}"),
                native_adr_id: None,
                revision: alloc::format!("revision-{ordinal}"),
                selected_alternative: "chosen".into(),
                evidence: alloc::vec::Vec::new(),
                supersedes: alloc::vec::Vec::new(),
                projection_identity: crate::types::ContentId::from_blake3_hex(
                    blake3::hash(bytes).to_hex().to_string(),
                )
                .unwrap_or_else(|_| unreachable!()),
                required: is_required,
            });
    }
}

#[test]
fn required_projections_preserve_exact_bytes_and_revision_scope() {
    let manifests = [
        b"first native decision".as_slice(),
        b"second native decision".as_slice(),
    ];
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    crate::waves::drive::suite::fixtures::fixture_member_mut(&mut c, 0).goal =
        crate::waves::drive::schema::CompletionGoal::VerifiedCandidate;
    push_context_bindings(&mut c, &manifests, true);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut current = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::VerifiedCandidate,
        alloc::vec::Vec::new(),
    );
    current.attempt_identity = Some(crate::waves::drive::suite::fixtures::id());
    current.context_identity = Some(crate::waves::drive::suite::fixtures::id());
    current.context_freshness = crate::waves::drive::schema::Freshness::Unknown;
    state
        .observe(current.clone())
        .unwrap_or_else(|_| unreachable!());
    assert!(!state.complete());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Blocked
    );
    current.context_freshness = crate::waves::drive::schema::Freshness::Current;
    state.observe(current).unwrap_or_else(|_| unreachable!());
    assert!(!state.complete());
    assert_eq!(
        state
            .next_action()
            .unwrap_or_else(|_| unreachable!())
            .operation,
        crate::waves::drive::schema::CampaignOperation::Wait
    );
    verify_retained_manifests(&mut state, &manifests);
    assert!(state.complete());
}

fn verify_retained_manifests(
    state: &mut crate::waves::drive::schema::CampaignState,
    manifests: &[&[u8]],
) {
    let id = crate::waves::drive::suite::fixtures::id();
    for (ordinal, bytes) in manifests.iter().enumerate() {
        let projection =
            crate::waves::drive::suite::fixtures::context_binding(state, ordinal).clone();
        let context = crate::waves::drive::schema::RetainedAttemptContext {
            attempt_identity: id.clone(),
            work_identity: id.clone(),
            selection_identity: state.selection_identity.clone(),
            context_identity: projection.projection_identity.clone(),
            decision_revisions: alloc::vec![projection.revision],
            exact_manifest: bytes.to_vec(),
        };
        let mut wrong_revision = context.clone();
        wrong_revision.decision_revisions = alloc::vec!["another-revision".into()];
        assert!(state.retain_attempt_context(wrong_revision).is_err());
        let mut changed_bytes = context.clone();
        changed_bytes.exact_manifest.push(b'!');
        assert!(state.retain_attempt_context(changed_bytes).is_err());
        state
            .retain_attempt_context(context.clone())
            .unwrap_or_else(|_| unreachable!());
        state
            .retain_attempt_context(context)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            crate::waves::drive::suite::fixtures::retained_contexts(state)
                .get(&projection.projection_identity)
                .unwrap_or_else(|| unreachable!("retained projection {ordinal}"))
                .exact_manifest
                .as_slice(),
            *bytes
        );
    }
}

#[test]
fn aggregate_attempt_projection_bytes_are_bounded() {
    let first = alloc::vec![0; crate::waves::drive::schema::MAX_CONTEXT_MANIFEST_BYTES];
    let second = alloc::vec![1];
    let mut c = crate::waves::drive::suite::fixtures::contract();
    c.members.truncate(1);
    push_context_bindings(&mut c, &[first.as_slice(), second.as_slice()], false);
    let mut state =
        crate::waves::drive::schema::CampaignState::start(c).unwrap_or_else(|_| unreachable!());
    let key = crate::waves::drive::suite::fixtures::key_at(&state, 0);
    let mut current = crate::waves::drive::suite::fixtures::obs(
        &key,
        crate::waves::drive::schema::MemberStage::Ready,
        alloc::vec::Vec::new(),
    );
    current.attempt_identity = Some(crate::waves::drive::suite::fixtures::id());
    state.observe(current).unwrap_or_else(|_| unreachable!());
    for (ordinal, bytes) in [first, second].into_iter().enumerate() {
        let projection = crate::waves::drive::suite::fixtures::context_binding(&state, ordinal);
        let context = crate::waves::drive::schema::RetainedAttemptContext {
            attempt_identity: crate::waves::drive::suite::fixtures::id(),
            work_identity: crate::waves::drive::suite::fixtures::id(),
            selection_identity: state.selection_identity.clone(),
            context_identity: projection.projection_identity.clone(),
            decision_revisions: alloc::vec![projection.revision.clone()],
            exact_manifest: bytes,
        };
        if ordinal == 0 {
            state
                .retain_attempt_context(context)
                .unwrap_or_else(|_| unreachable!());
        } else {
            assert!(state.retain_attempt_context(context).is_err());
        }
    }
    let projection =
        &crate::waves::drive::suite::fixtures::context_binding(&state, 0).projection_identity;
    assert_eq!(
        crate::waves::drive::suite::fixtures::retained_contexts(&state)
            .get(projection)
            .unwrap_or_else(|| unreachable!("retained first projection"))
            .exact_manifest,
        alloc::vec![0; crate::waves::drive::schema::MAX_CONTEXT_MANIFEST_BYTES]
    );
    assert!(
        !crate::waves::drive::suite::fixtures::retained_contexts(&state).contains_key(
            &crate::waves::drive::suite::fixtures::context_binding(&state, 1).projection_identity
        )
    );
}
