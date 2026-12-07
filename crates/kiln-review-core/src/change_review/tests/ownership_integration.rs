use super::*;

#[test]
fn ownership_approvals_expand_teams_and_vetoes_still_win() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    let change = state.changes.get("c").required()?;
    assert_eq!(
        change.reviewers,
        [("bob".into(), ReviewerRole::Reviewer)]
            .into_iter()
            .collect()
    );
    assert_eq!(change.attention, ["bob".into()].into_iter().collect());
    assert_eq!(
        state.inbox.get("bob").required()?.first().required()?.kind,
        "review_requested"
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetReviewer {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            principal: "carol".into(),
            role: Some(ReviewerRole::Reviewer),
        },
    )?;
    vote(&mut state, &mut facts, "carol", VoteValue::Approve)?;
    let checks = checklist(&state, "c", &facts)?;
    assert!(!checks.ready);
    assert!(
        !checks
            .items
            .iter()
            .find(|item| item.key == "owner:core")
            .required()?
            .satisfied
    );
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    assert!(checklist(&state, "c", &facts)?.ready);
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .teams
        .insert("maintainers".into(), ["carol".into()].into_iter().collect());
    vote(&mut state, &mut facts, "carol", VoteValue::Abstain)?;
    assert!(!checklist(&state, "c", &facts)?.ready);
    vote(&mut state, &mut facts, "carol", VoteValue::Approve)?;
    assert!(checklist(&state, "c", &facts)?.ready);
    vote(&mut state, &mut facts, "bob", VoteValue::Veto)?;
    assert!(!checklist(&state, "c", &facts)?.ready);
    assert_eq!(
        prepare(&mut state, &mut facts, "blocked")
            .err()
            .required()?
            .code,
        "submit_blocked"
    );
    Ok(())
}

#[test]
fn ownership_is_path_and_branch_specific_and_checks_rename_origin() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .rules
        .first_mut()
        .required()?
        .paths = vec!["private/**".into()];
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    assert!(state.changes.get("c").required()?.reviewers.is_empty());
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetReviewer {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            principal: "carol".into(),
            role: Some(ReviewerRole::Reviewer),
        },
    )?;
    vote(&mut state, &mut facts, "carol", VoteValue::Approve)?;
    assert!(checklist(&state, "c", &facts)?.ready);
    facts
        .source
        .as_mut()
        .required()?
        .changed_files
        .as_mut()
        .required()?
        .files
        .first_mut()
        .required()?
        .old_path = Some("private/secret.rs".into());
    assert!(!checklist(&state, "c", &facts)?.ready);
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .rules
        .first_mut()
        .required()?
        .target_refs = ["refs/heads/release".into()].into_iter().collect();
    facts.source.as_mut().required()?.changed_files = None;
    assert!(checklist(&state, "c", &facts)?.ready);
    Ok(())
}

#[test]
fn ownership_upload_requests_new_owners_and_invalidates_old_approval() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    assert!(checklist(&state, "c", &facts)?.ready);
    facts.policy.as_mut().required()?.ownership.teams.insert(
        "maintainers".into(),
        ["bob".into(), "carol".into()].into_iter().collect(),
    );
    facts.source.as_mut().required()?.commit = "commit-new".into();
    facts.ci.first_mut().required()?.revision = "commit-new".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: revision("c-r2", 2, "commit-new"),
        },
    )?;
    let change = state.changes.get("c").required()?;
    assert_eq!(
        change.attention,
        ["bob".into(), "carol".into()].into_iter().collect()
    );
    assert_eq!(change.reviewers.get("carol"), Some(&ReviewerRole::Reviewer));
    assert!(!checklist(&state, "c", &facts)?.ready);
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::Vote {
            change: "c".into(),
            expected_revision: "c-r2".into(),
            value: VoteValue::Approve,
        },
    )?;
    assert!(checklist(&state, "c", &facts)?.ready);
    Ok(())
}

#[test]
fn ownership_never_requests_or_counts_authors_and_ineligible_owners() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let policy = facts.policy.as_mut().required()?;
    policy.eligible_reviewers.insert("alice".into());
    policy
        .ownership
        .teams
        .insert("maintainers".into(), ["alice".into()].into_iter().collect());
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    assert!(state.changes.get("c").required()?.reviewers.is_empty());
    assert!(!checklist(&state, "c", &facts)?.ready);
    assert_eq!(
        vote(&mut state, &mut facts, "alice", VoteValue::Approve)
            .err()
            .required()?
            .code,
        "ineligible_vote"
    );
    facts
        .policy
        .as_mut()
        .required()?
        .eligible_reviewers
        .remove("alice");
    assert_eq!(
        validate_policy(facts.policy.as_ref().required()?)
            .err()
            .required()?
            .code,
        "invalid_policy"
    );
    Ok(())
}

#[test]
fn ownership_requires_complete_exact_changed_file_facts_atomically() -> ReviewResult<()> {
    let baseline = owned_facts()?;
    for variant in 0..5 {
        let mut facts = baseline.clone();
        let source = facts.source.as_mut().required()?;
        match variant {
            0 => source.changed_files = None,
            1 => source.changed_files.as_mut().required()?.complete = false,
            2 => source.changed_files.as_mut().required()?.files.clear(),
            3 => {
                source
                    .changed_files
                    .as_mut()
                    .required()?
                    .files
                    .first_mut()
                    .required()?
                    .old_path = Some("../private".into())
            }
            _ => {
                let file = source
                    .changed_files
                    .as_ref()
                    .required()?
                    .files
                    .first()
                    .required()?
                    .clone();
                source.changed_files.as_mut().required()?.files.push(file);
            }
        }
        let mut state = ReviewState::default();
        assert!(create(&mut state, &mut facts, "c").is_err());
        assert_eq!(state, ReviewState::default());
        let mut good = baseline.clone();
        create(&mut state, &mut good, "c")?;
        vote(&mut state, &mut good, "bob", VoteValue::Approve)?;
        assert!(!checklist(&state, "c", &facts)?.ready);
    }
    Ok(())
}

#[test]
fn ownership_rejects_inconsistent_policy_without_io() -> ReviewResult<()> {
    let facts = owned_facts()?;
    let baseline = facts.policy.required()?;
    for variant in 0..8 {
        let mut policy = baseline.clone();
        match variant {
            0 => policy.ownership.rules.first_mut().required()?.paths = vec!["../src/**".into()],
            1 => policy.ownership.rules.first_mut().required()?.paths = vec!["src/a**b".into()],
            2 => {
                policy
                    .ownership
                    .rules
                    .first_mut()
                    .required()?
                    .teams
                    .insert("missing".into());
            }
            3 => {
                policy
                    .ownership
                    .teams
                    .get_mut("maintainers")
                    .required()?
                    .insert("mallory".into());
            }
            4 => policy
                .ownership
                .teams
                .get_mut("maintainers")
                .required()?
                .clear(),
            5 => {
                let rule = policy.ownership.rules.first().required()?.clone();
                policy.ownership.rules.push(rule);
            }
            6 => policy.ownership.rules.first_mut().required()?.paths.clear(),
            _ => {
                policy.ownership.rules.first_mut().required()?.target_refs =
                    ["refs/heads/*".into()].into_iter().collect()
            }
        }
        assert_eq!(
            validate_policy(&policy).err().required()?.code,
            "invalid_policy"
        );
    }
    Ok(())
}

pub(super) fn integration_facts(facts: &mut Facts) -> ReviewResult<()> {
    facts.source.as_mut().required()?.current_target = "advanced-target".into();
    facts.source.as_mut().required()?.target_is_ancestor = false;
    facts.integration = Some(IntegrationFact {
        source_commit: "commit-c".into(),
        target_commit: "advanced-target".into(),
        candidate_commit: "merged-candidate".into(),
        target_is_ancestor: true,
        source_is_ancestor: true,
    });
    Ok(())
}

#[test]
fn integration_requires_exact_candidate_ci_and_preserves_original_owner_approval()
-> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    integration_facts(&mut facts)?;
    assert!(
        !checklist(&state, "c", &facts)?.ready,
        "source CI is not candidate CI"
    );
    facts.ci.first_mut().required()?.revision = "merged-candidate".into();
    facts.ci.first_mut().required()?.run_id = "integration-run".into();
    assert!(checklist(&state, "c", &facts)?.ready);
    prepare(&mut state, &mut facts, "integrated")?;
    let candidate = state
        .changes
        .get("c")
        .required()?
        .candidate
        .as_ref()
        .required()?;
    assert_eq!(candidate.revision, "c-r1");
    assert_eq!(candidate.commit, "merged-candidate");
    assert_eq!(candidate.target, "advanced-target");
    assert_eq!(candidate.ci_run.as_deref(), Some("integration-run"));
    validate_candidate(&state, "c", "c-r1", "integrated", "alice", &facts)?;
    let before = state.clone();
    facts.source.as_mut().required()?.current_target = "wrong-readback".into();
    facts.source.as_mut().required()?.target_contains_commit = true;
    let command = Command::RecordSubmit {
        change: "c".into(),
        expected_revision: "c-r1".into(),
        candidate_id: "integrated".into(),
        expected_target: "advanced-target".into(),
        result_commit: "merged-candidate".into(),
    };
    assert!(send(&mut state, &mut facts, "alice", command.clone()).is_err());
    assert_eq!(state, before);
    facts.source.as_mut().required()?.current_target = "merged-candidate".into();
    facts.agents.insert("alice".into());
    facts.agent_identities.insert(
        "alice".into(),
        AgentIdentity {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        },
    );
    send(&mut state, &mut facts, "alice", command)?;
    let change = state.changes.get("c").required()?;
    assert_eq!(change.state, ChangeStatus::Submitted);
    assert_eq!(change.current()?.commit, "commit-c");
    let submission = change.submission.as_ref().required()?;
    assert_eq!(submission.result_commit, "merged-candidate");
    assert_eq!(
        submission
            .agent
            .as_ref()
            .map(|agent| agent.harness.as_str()),
        Some("omp")
    );
    Ok(())
}

#[test]
fn integration_fails_closed_on_stale_source_target_ancestry_or_ci() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    integration_facts(&mut facts)?;
    facts.ci.first_mut().required()?.revision = "merged-candidate".into();
    prepare(&mut state, &mut facts, "integrated")?;
    let baseline = facts.clone();
    for variant in 0..8 {
        let mut changed = baseline.clone();
        match variant {
            0 => changed.integration.as_mut().required()?.source_is_ancestor = false,
            1 => changed.integration.as_mut().required()?.target_is_ancestor = false,
            2 => changed.integration.as_mut().required()?.source_commit = "different-source".into(),
            3 => changed.integration.as_mut().required()?.target_commit = "different-target".into(),
            4 => {
                changed.integration.as_mut().required()?.candidate_commit =
                    "different-candidate".into()
            }
            5 => changed.source.as_mut().required()?.current_target = "moved-target".into(),
            6 => changed.integration = None,
            _ => changed.ci.push(CiFact {
                ordinal: 2,
                success: false,
                checks: Vec::new(),
                ..changed.ci.first().required()?.clone()
            }),
        }
        assert!(!checklist(&state, "c", &changed)?.ready);
        assert_eq!(
            validate_candidate(&state, "c", "c-r1", "integrated", "alice", &changed)
                .err()
                .required()?
                .code,
            "stale_candidate"
        );
    }
    facts.integration.as_mut().required()?.candidate_commit = "second-valid-candidate".into();
    facts.ci.first_mut().required()?.revision = "second-valid-candidate".into();
    assert!(checklist(&state, "c", &facts)?.ready);
    assert!(validate_candidate(&state, "c", "c-r1", "integrated", "alice", &facts).is_err());
    Ok(())
}

// r[verify kiln.monorepo.gating]
#[test]
fn monorepo_ci_requires_every_affected_project_at_its_current_scope() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    let primary = facts.ci.first().required()?.clone();
    let requirement = |project: &str, scope: Option<&str>| CiRequirement {
        project: project.into(),
        scope_identity: scope.map(Into::into),
    };
    // Only the change's own unscoped project affected: today's behaviour.
    facts.ci_required = Some(vec![requirement("project", None)]);
    assert!(checklist(&state, "c", &facts)?.ready);
    // Every project skipped: nothing blocks.
    facts.ci_required = Some(Vec::new());
    facts.ci.clear();
    assert!(checklist(&state, "c", &facts)?.ready);
    // A second affected scoped project needs its own run at its scope.
    facts.ci.push(primary.clone());
    facts.ci_required = Some(vec![
        requirement("project", None),
        requirement("api", Some("scope-2")),
    ]);
    let checks = checklist(&state, "c", &facts)?;
    assert!(!checks.ready);
    assert_eq!(checks.ci_run.as_deref(), Some("run-1"));
    // Another project's run never satisfies the requirement.
    facts.ci.push(CiFact {
        project: "web".into(),
        run_id: "run-web".into(),
        ordinal: 2,
        scope_identity: Some("scope-2".into()),
        checks: Vec::new(),
        ..primary.clone()
    });
    assert!(!checklist(&state, "c", &facts)?.ready);
    // An older scope of the right project never satisfies it either.
    facts.ci.push(CiFact {
        project: "api".into(),
        run_id: "run-api-old".into(),
        ordinal: 3,
        scope_identity: Some("scope-1".into()),
        checks: Vec::new(),
        ..primary.clone()
    });
    assert!(!checklist(&state, "c", &facts)?.ready);
    // A pending run at the current scope does not pass yet.
    facts.ci.push(CiFact {
        project: "api".into(),
        run_id: "run-api".into(),
        ordinal: 4,
        scope_identity: Some("scope-2".into()),
        success: false,
        terminal: false,
        checks: Vec::new(),
        ..primary.clone()
    });
    assert!(!checklist(&state, "c", &facts)?.ready);
    facts.ci.push(CiFact {
        project: "api".into(),
        run_id: "run-api-2".into(),
        ordinal: 5,
        scope_identity: Some("scope-2".into()),
        checks: Vec::new(),
        ..primary
    });
    let checks = checklist(&state, "c", &facts)?;
    assert!(checks.ready);
    assert_eq!(checks.ci_run.as_deref(), Some("run-1"));
    Ok(())
}
