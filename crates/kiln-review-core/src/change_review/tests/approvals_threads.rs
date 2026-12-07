use super::*;

// r[verify kiln.untrusted.review]
// r[verify kiln.untrusted.review.scenario.checklist]
#[test]
fn untrusted_approval_never_flips_checklist_items_and_counts_only_by_policy() -> ReviewResult<()> {
    let (state, mut facts) = setup()?;
    let met = |facts: &Facts, key: &str| -> ReviewResult<bool> {
        Ok(checklist(&state, "c", facts)?
            .items
            .iter()
            .find(|item| item.key == key)
            .required()?
            .satisfied)
    };
    let commit = facts.ci.first().required()?.revision.clone();
    let trusted_ci = met(&facts, "ci")?;
    assert!(trusted_ci, "trusted exact success satisfies CI");
    assert!(!met(&facts, "approvals")?);
    let summary = |counts: bool, approved: Option<&str>| crate::untrusted::UntrustedSummary {
        state: if approved.is_some() {
            crate::untrusted::UntrustedState::Approved
        } else {
            crate::untrusted::UntrustedState::AwaitingApproval
        },
        reason: crate::untrusted::UntrustedReason::Fork,
        pull_request: 7,
        head_repository: "outside/source".into(),
        source_commit: commit.clone(),
        approved_by: approved.map(|_| "Operator".into()),
        approved_by_id: approved.map(|_| "operator".into()),
        approved_commit: approved.map(Into::into),
        approved_at_ms: approved.map(|_| 1),
        counts_for_required_ci: counts,
        superseded_by: None,
    };
    // Approved, successful, exact commit, but policy does not count it.
    facts.ci.first_mut().required()?.untrusted = Some(summary(false, Some(&commit)));
    assert!(!met(&facts, "ci")?);
    assert!(!met(&facts, "approvals")?);
    assert!(!checklist(&state, "c", &facts)?.ready);
    // A projection claiming to count without an exact approval never does.
    facts.ci.first_mut().required()?.untrusted = Some(summary(true, None));
    assert!(!met(&facts, "ci")?);
    facts.ci.first_mut().required()?.untrusted = Some(summary(true, Some("other-commit")));
    assert!(!met(&facts, "ci")?);
    // Policy counts the exact approved commit: CI only; approvals stay unmet.
    facts.ci.first_mut().required()?.untrusted = Some(summary(true, Some(&commit)));
    assert!(met(&facts, "ci")?);
    assert!(!met(&facts, "approvals")?);
    assert!(!checklist(&state, "c", &facts)?.ready);
    Ok(())
}

#[test]
fn overlapping_ownership_rules_each_require_their_owner() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let policy = facts.policy.as_mut().required()?;
    policy.ownership.rules.push(OwnershipRule {
        id: "security".into(),
        paths: vec!["**/*.rs".into()],
        owners: ["carol".into()].into_iter().collect(),
        teams: BTreeSet::new(),
        target_refs: BTreeSet::new(),
        required_evidence: Vec::new(),
        approval: BTreeMap::new(),
        project: None,
        interface: Vec::new(),
    });
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    assert!(!checklist(&state, "c", &facts)?.ready);
    vote(&mut state, &mut facts, "carol", VoteValue::Approve)?;
    assert!(checklist(&state, "c", &facts)?.ready);
    Ok(())
}

#[test]
fn immutable_upload_invalidates_current_approvals_and_actor_file_markers() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    facts.hunks = Some(vec![HunkFact {
        file: "src/lib.rs".into(),
        digest: "hunk-1".into(),
    }]);
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::MarkReviewed {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            file: "src/lib.rs".into(),
            reviewed: true,
        },
    )
    .required()?;
    assert_eq!(
        reviewed_hunks(state.changes.get("c").required()?, "bob")
            .next()
            .required()?
            .revision,
        "c-r1"
    );
    assert!(
        reviewed(state.changes.get("c").required()?, "bob")
            .next()
            .is_none()
    );
    facts.hunks = None;
    assert!(
        reviewed_hunks(state.changes.get("c").required()?, "alice")
            .next()
            .is_none()
    );
    prepare(&mut state, &mut facts, "candidate-old").required()?;
    let original = state.changes.get("c").required()?.current()?.clone();
    facts.source.as_mut().required()?.commit = "commit-new".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: revision("c-r2", 2, "commit-new"),
        },
    )
    .required()?;
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .revisions
            .first()
            .required()?
            .clone(),
        original
    );
    assert_eq!(state.changes.get("c").required()?.revisions.len(), 2);
    assert!(state.changes.get("c").required()?.candidate.is_none());
    assert!(state.changes.get("c").required()?.reviewed.is_empty());
    assert!(state.changes.get("c").required()?.reviewed_hunks.is_empty());
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    let before = state.clone();
    assert_eq!(
        vote(&mut state, &mut facts, "bob", VoteValue::Approve)
            .err()
            .required()?
            .code,
        "stale_revision"
    );
    assert_eq!(state, before);
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::Upload {
                change: "c".into(),
                expected_revision: "c-r2".into(),
                revision: revision("c-r3", 3, "commit-new")
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn role_eligibility_non_author_approval_and_veto_are_enforced() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    assert_eq!(
        vote(&mut state, &mut facts, "alice", VoteValue::Approve)
            .err()
            .required()?
            .code,
        "ineligible_vote"
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetReviewer {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            principal: "dave".into(),
            role: Some(ReviewerRole::Cc),
        },
    )
    .required()?;
    assert!(vote(&mut state, &mut facts, "dave", VoteValue::Veto).is_err());
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    assert!(checklist(&state, "c", &facts).required()?.ready);
    vote(&mut state, &mut facts, "carol", VoteValue::Veto).required()?;
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    vote(&mut state, &mut facts, "carol", VoteValue::Abstain).required()?;
    assert!(checklist(&state, "c", &facts).required()?.ready);
    vote(&mut state, &mut facts, "carol", VoteValue::NeedsRevision).required()?;
    assert_eq!(
        search(
            &state,
            "alice",
            &SearchQuery {
                kind: SearchKind::OwnedNeedsRevision,
                text: String::new(),
                status: None,
                advisory: None,
                agent: None,
                agent_harness: None,
                agent_model: None,
            }
        )
        .first()
        .required()?
        .id,
        "c"
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetReviewer {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            principal: "bob".into(),
            role: None,
        },
    )
    .required()?;
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    assert!(vote(&mut state, &mut facts, "bob", VoteValue::Approve).is_err());
    Ok(())
}

#[test]
fn private_drafts_publish_atomically_with_vote_and_single_principal_notifications()
-> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let inbox_before = project(&state, "alice").inbox.to_vec();
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::SaveDraft {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            draft: draft("draft-1")?,
        },
    )
    .required()?;
    assert_eq!(project(&state, "alice").inbox, inbox_before);
    assert!(project(&state, "alice").drafts.is_empty());
    assert_eq!(
        project(&state, "bob").drafts.first().required()?.body,
        "This needs explanation"
    );
    let before = state.clone();
    assert!(
        send(
            &mut state,
            &mut facts,
            "bob",
            Command::Publish {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                draft_ids: vec!["draft-1".into(), "missing".into()],
                vote: Some(VoteValue::Approve)
            }
        )
        .is_err()
    );
    assert_eq!(state, before);
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Publish {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            draft_ids: vec!["draft-1".into()],
            vote: Some(VoteValue::Approve),
        },
    )
    .required()?;
    assert!(project(&state, "bob").drafts.is_empty());
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .threads
            .first()
            .required()?
            .comments
            .first()
            .required()?
            .author,
        "bob"
    );
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .votes
            .first()
            .required()?
            .value,
        VoteValue::Approve
    );
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    let notification = project(&state, "alice").inbox.last().required()?.clone();
    assert_eq!(notification.kind, "review_published");
    assert!(
        send(
            &mut state,
            &mut facts,
            "mallory",
            Command::ReadNotification {
                id: notification.id.clone(),
                read: true
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::ReadNotification {
            id: notification.id,
            read: true,
        },
    )
    .required()?;
    assert!(project(&state, "alice").inbox.last().required()?.read);
    assert!(!project(&state, "carol").inbox.last().required()?.read);
    Ok(())
}

#[test]
fn anchors_resolution_replies_and_attention_preserve_thread_authority() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let mut bad = facts.anchors.first().required()?.clone();
    bad.end_line = 999;
    assert!(
        send(
            &mut state,
            &mut facts,
            "bob",
            Command::StartThread {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                id: "thread-1".into(),
                comment_id: "comment-1".into(),
                anchor: bad,
                body: "Bad range".into(),
                blocking: true
            }
        )
        .is_err()
    );
    let anchor = facts.anchors.first().required()?.clone();
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::StartThread {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            id: "thread-1".into(),
            comment_id: "comment-1".into(),
            anchor,
            body: "Explain this".into(),
            blocking: true,
        },
    )
    .required()?;
    assert!(
        state
            .changes
            .get("c")
            .required()?
            .attention
            .contains("alice")
    );
    assert!(!state.changes.get("c").required()?.attention.contains("bob"));
    assert!(
        send(
            &mut state,
            &mut facts,
            "carol",
            Command::Resolve {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                thread: "thread-1".into(),
                resolved: true
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Reply {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            thread: "thread-1".into(),
            comment_id: "comment-2".into(),
            body: "Here is why".into(),
        },
    )
    .required()?;
    assert!(state.changes.get("c").required()?.attention.contains("bob"));
    assert!(
        !state
            .changes
            .get("c")
            .required()?
            .attention
            .contains("alice")
    );
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Resolve {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            thread: "thread-1".into(),
            resolved: true,
        },
    )
    .required()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    assert!(checklist(&state, "c", &facts).required()?.ready);
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Resolve {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            thread: "thread-1".into(),
            resolved: false,
        },
    )
    .required()?;
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .threads
            .first()
            .required()?
            .comments
            .get(1)
            .required()?
            .body,
        "Here is why"
    );
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    Ok(())
}
