use super::*;

#[test]
fn saved_queries_draft_deletion_and_attention_are_principal_owned() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let query = SavedQuery {
        id: "view-1".into(),
        name: "My requests".into(),
        query: SearchQuery {
            kind: SearchKind::AwaitingReview,
            text: "review".into(),
            status: Some(ChangeStatus::Open),
            advisory: None,
            agent: Some(false),
            agent_harness: None,
            agent_model: None,
        },
    };
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::SaveQuery {
            query: query.clone(),
        },
    )
    .required()?;
    assert_eq!(
        project(&state, "bob")
            .saved_queries
            .first()
            .required()?
            .clone(),
        query
    );
    assert!(project(&state, "alice").saved_queries.is_empty());
    assert_eq!(
        search(&state, "bob", &query.query).first().required()?.id,
        "c"
    );
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::DeleteQuery {
                id: "view-1".into()
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::DeleteQuery {
            id: "view-1".into(),
        },
    )
    .required()?;
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::SaveDraft {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            draft: draft("draft-delete")?,
        },
    )
    .required()?;
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::DeleteDraft {
                id: "draft-delete".into()
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::DeleteDraft {
            id: "draft-delete".into(),
        },
    )
    .required()?;
    assert!(project(&state, "bob").drafts.is_empty());
    assert!(
        send(
            &mut state,
            &mut facts,
            "carol",
            Command::SetAttention {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                principal: "bob".into(),
                attention: false
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::SetAttention {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            principal: "bob".into(),
            attention: false,
        },
    )
    .required()?;
    assert!(!state.changes.get("c").required()?.attention.contains("bob"));
    Ok(())
}

#[test]
fn maintenance_rebase_registers_exact_new_revision_and_rejects_old_or_forged_outcomes()
-> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    facts.source.as_mut().required()?.commit = "rebased-commit".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: revision("c-r2", 2, "rebased-commit"),
        },
    )
    .required()?;
    let outcome = MaintenanceOutcome {
        operation_id: "rebase-operation".into(),
        kind: MaintenanceKind::Rebase,
        source_revision: "c-r1".into(),
        result_change: "c".into(),
        result_revision: "c-r2".into(),
        result_commit: "rebased-commit".into(),
        actor: "alice".into(),
        created_ms: 0,
    };
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::RecordMaintenance {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                outcome: outcome.clone()
            }
        )
        .is_err()
    );
    let mut forged = outcome.clone();
    forged.result_commit = "unregistered-commit".into();
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::RecordMaintenance {
                change: "c".into(),
                expected_revision: "c-r2".into(),
                outcome: forged
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::RecordMaintenance {
            change: "c".into(),
            expected_revision: "c-r2".into(),
            outcome: outcome.clone(),
        },
    )
    .required()?;
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .maintenance
            .first()
            .required()?
            .source_revision,
        "c-r1"
    );
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::RecordMaintenance {
                change: "c".into(),
                expected_revision: "c-r2".into(),
                outcome
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn historical_drafts_publish_without_retargeting_and_comparison_base_is_exact() -> ReviewResult<()>
{
    let (mut state, mut facts) = setup()?;
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::SaveDraft {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            draft: draft("historical-draft")?,
        },
    )
    .required()?;
    facts.source.as_mut().required()?.commit = "new-commit".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: revision("c-r2", 2, "new-commit"),
        },
    )
    .required()?;
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Publish {
            change: "c".into(),
            expected_revision: "c-r2".into(),
            draft_ids: vec!["historical-draft".into()],
            vote: Some(VoteValue::Approve),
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
            .anchor
            .revision,
        "c-r1"
    );
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .votes
            .first()
            .required()?
            .revision,
        "c-r2"
    );
    let comparison = Anchor {
        revision: "c-r2".into(),
        base_commit: "commit-c".into(),
        file: "old-name.rs".into(),
        side: Side::Base,
        start_line: 4,
        end_line: 4,
    };
    facts.anchors.push(comparison.clone());
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::StartThread {
            change: "c".into(),
            expected_revision: "c-r2".into(),
            id: "comparison-thread".into(),
            comment_id: "comparison-comment".into(),
            anchor: comparison.clone(),
            body: "Old-side rename comment".into(),
            blocking: false,
        },
    )
    .required()?;
    assert_eq!(
        state
            .changes
            .get("c")
            .required()?
            .threads
            .get(1)
            .required()?
            .anchor,
        comparison
    );
    let mut forged = comparison;
    forged.base_commit = "unrelated-old-commit".into();
    facts.anchors.push(forged.clone());
    assert!(
        send(
            &mut state,
            &mut facts,
            "bob",
            Command::StartThread {
                change: "c".into(),
                expected_revision: "c-r2".into(),
                id: "forged-thread".into(),
                comment_id: "forged-comment".into(),
                anchor: forged,
                body: "Wrong comparison".into(),
                blocking: false
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn prepared_candidate_rechecks_exact_target_and_current_ci_before_effects() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    prepare(&mut state, &mut facts, "candidate-1").required()?;
    validate_candidate(&state, "c", "c-r1", "candidate-1", "alice", &facts).required()?;
    assert!(validate_candidate(&state, "c", "c-r1", "candidate-1", "bob", &facts).is_err());
    facts.source.as_mut().required()?.current_target = "new-target".into();
    assert!(validate_candidate(&state, "c", "c-r1", "candidate-1", "alice", &facts).is_err());
    facts.source.as_mut().required()?.current_target = "base".into();
    facts.ci.first_mut().required()?.success = false;
    assert!(validate_candidate(&state, "c", "c-r1", "candidate-1", "alice", &facts).is_err());
    Ok(())
}

#[test]
fn ordered_stack_admits_only_proven_exact_declared_parent_target_moves() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    create(&mut state, &mut facts, "d")?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetReviewer {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            principal: "bob".into(),
            role: Some(ReviewerRole::Reviewer),
        },
    )?;
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Vote {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            value: VoteValue::Approve,
        },
    )?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetDependencies {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            dependencies: vec![Dependency {
                change: "c".into(),
                revision: "c-r1".into(),
            }],
        },
    )?;
    let mut ci = facts.ci.first().required()?.clone();
    ci.revision = "commit-d".into();
    ci.run_id = "run-d".into();
    ci.ordinal = 2;
    facts.ci.push(ci);
    assert!(!checklist(&state, "d", &facts)?.ready);
    facts.source.as_mut().required()?.commit = "commit-c".into();
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    prepare(&mut state, &mut facts, "candidate-parent")?;
    validate_candidate(&state, "c", "c-r1", "candidate-parent", "alice", &facts)?;
    facts.source.as_mut().required()?.current_target = "commit-c".into();
    facts.source.as_mut().required()?.target_contains_commit = true;
    record(&mut state, &mut facts, "candidate-parent", "base")?;
    let source = facts.source.as_mut().required()?;
    source.commit = "commit-d".into();
    source.target_contains_commit = false;
    source.target_is_ancestor = false;
    assert!(!checklist(&state, "d", &facts)?.ready);
    facts.source.as_mut().required()?.target_is_ancestor = true;
    assert!(!checklist(&state, "d", &facts)?.ready);
    facts
        .source
        .as_mut()
        .required()?
        .target_ancestors
        .insert("commit-c".into());
    assert!(checklist(&state, "d", &facts)?.ready);
    facts.source.as_mut().required()?.current_target = "unrelated-descendant".into();
    assert!(!checklist(&state, "d", &facts)?.ready);
    facts.source.as_mut().required()?.current_target = "commit-c".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::PrepareSubmit {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            candidate_id: "candidate-child".into(),
        },
    )?;
    validate_candidate(&state, "d", "d-r1", "candidate-child", "alice", &facts)?;
    let source = facts.source.as_mut().required()?;
    source.current_target = "later-descendant-of-child".into();
    source.target_contains_commit = true;
    source.target_is_ancestor = false;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::RecordSubmit {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            candidate_id: "candidate-child".into(),
            expected_target: "commit-c".into(),
            result_commit: "commit-d".into(),
        },
    )?;
    let child = state.changes.get("d").required()?;
    assert_eq!(child.state, ChangeStatus::Submitted);
    assert_eq!(child.current()?.id, "d-r1");
    assert_eq!(child.current()?.base, "base");
    assert_eq!(child.votes.first().required()?.revision, "d-r1");
    let submitted = child.submission.as_ref().required()?;
    assert_eq!(submitted.candidate.target, "commit-c");
    assert!(submitted.candidate.target_is_ancestor);
    assert_eq!(submitted.result_commit, "commit-d");
    Ok(())
}

#[test]
fn revert_and_cherry_pick_are_new_reviews_never_target_mutations() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    create(&mut state, &mut facts, "revert")?;
    let revert = MaintenanceOutcome {
        operation_id: "revert-op".into(),
        kind: MaintenanceKind::Revert,
        source_revision: "c-r1".into(),
        result_change: "revert".into(),
        result_revision: "revert-r1".into(),
        result_commit: "commit-revert".into(),
        actor: "alice".into(),
        created_ms: 0,
    };
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::RecordMaintenance {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                outcome: revert.clone()
            }
        )
        .is_err()
    );
    facts.source.as_mut().required()?.commit = "commit-c".into();
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    prepare(&mut state, &mut facts, "candidate-1").required()?;
    facts.source.as_mut().required()?.target_contains_commit = true;
    facts.source.as_mut().required()?.current_target = "commit-c".into();
    record(&mut state, &mut facts, "candidate-1", "base").required()?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::RecordMaintenance {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            outcome: revert,
        },
    )
    .required()?;
    assert_eq!(
        state.changes.get("revert").required()?.state,
        ChangeStatus::Open
    );
    let source = facts.source.as_mut().required()?;
    source.target_ref = "refs/heads/release".into();
    source.commit = "picked-commit".into();
    source.base = "base".into();
    source.current_target = "base".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Create {
            id: "picked".into(),
            project: "project".into(),
            repository: "source-repository".into(),
            target_ref: "refs/heads/release".into(),
            title: "Release pick".into(),
            description: String::new(),
            wip: false,
            revision: revision("picked-r1", 1, "picked-commit"),
        },
    )
    .required()?;
    let picked = MaintenanceOutcome {
        operation_id: "pick-op".into(),
        kind: MaintenanceKind::CherryPick,
        source_revision: "c-r1".into(),
        result_change: "picked".into(),
        result_revision: "picked-r1".into(),
        result_commit: "picked-commit".into(),
        actor: "alice".into(),
        created_ms: 0,
    };
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::RecordMaintenance {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            outcome: picked,
        },
    )
    .required()?;
    assert_eq!(
        state.changes.get("c").required()?.state,
        ChangeStatus::Submitted
    );
    assert_eq!(
        state.changes.get("picked").required()?.state,
        ChangeStatus::Open
    );
    assert!(state.changes.get("picked").required()?.candidate.is_none());
    Ok(())
}

#[test]
fn replayed_events_and_unadmitted_sources_leave_state_unchanged() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let before = state.clone();
    assert_eq!(
        apply(
            &mut state,
            "alice",
            Command::SetWip {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                wip: true
            },
            &facts
        )
        .err()
        .required()?
        .code,
        "replayed_identity"
    );
    assert_eq!(state, before);
    facts.source.as_mut().required()?.immutable = false;
    facts.source.as_mut().required()?.commit = "unadmitted".into();
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::Upload {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                revision: revision("c-r2", 2, "unadmitted")
            }
        )
        .is_err()
    );
    assert_eq!(state, before);
    Ok(())
}
