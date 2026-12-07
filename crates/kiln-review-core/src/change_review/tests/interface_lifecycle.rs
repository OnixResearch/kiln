use super::*;

#[test]
fn interface_change_requires_dependent_ci_and_owner_acknowledgement() -> ReviewResult<()> {
    let mut facts = self::facts();
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "src/lib.rs".into(),
            old_path: None,
        }],
    });
    facts.ci_required = Some(vec![
        CiRequirement {
            project: "api".into(),
            scope_identity: None,
        },
        CiRequirement {
            project: "web".into(),
            scope_identity: None,
        },
    ]);
    facts.ci.push(CiFact {
        project: "api".into(),
        repository: "source-repository".into(),
        revision: "commit-c".into(),
        run_id: "api-run".into(),
        ordinal: 2,
        success: true,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal: true,
        untrusted: None,

        checks: Vec::new(),
    });
    facts.ci.push(CiFact {
        project: "web".into(),
        repository: "source-repository".into(),
        revision: "commit-c".into(),
        run_id: "web-run".into(),
        ordinal: 3,
        success: true,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal: true,
        untrusted: None,

        checks: Vec::new(),
    });
    let policy = facts.policy.as_mut().required()?;
    policy.require_ci = false;
    policy.ownership.rules.push(OwnershipRule {
        id: "api".into(),
        paths: vec!["src/**".into()],
        owners: ["bob".into()].into_iter().collect(),
        teams: BTreeSet::new(),
        target_refs: BTreeSet::new(),
        project: Some("api".into()),
        interface: vec!["src/**".into()],
        required_evidence: Vec::new(),
        approval: BTreeMap::new(),
    });
    policy.ownership.rules.push(OwnershipRule {
        id: "web".into(),
        paths: vec!["web/**".into()],
        owners: ["carol".into()].into_iter().collect(),
        teams: BTreeSet::new(),
        target_refs: BTreeSet::new(),
        project: Some("web".into()),
        interface: Vec::new(),
        required_evidence: Vec::new(),
        approval: BTreeMap::new(),
    });
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    assert!(
        state
            .changes
            .get("c")
            .required()?
            .reviewers
            .contains_key("carol")
    );
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "interface_ci:api:web")?);
    assert!(!evidence_item(&checks, "interface:api:web")?);
    facts.ci.last_mut().required()?.clean = false;
    assert!(!evidence_item(
        &checklist(&state, "c", &facts)?,
        "interface_ci:api:web"
    )?);
    facts.ci.last_mut().required()?.clean = true;
    vote(&mut state, &mut facts, "carol", VoteValue::Approve)?;
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "interface_ci:api:web")?);
    assert!(evidence_item(&checks, "interface:api:web")?);
    state
        .changes
        .get_mut("c")
        .required()?
        .revisions
        .first_mut()
        .required()?
        .files = vec!["other.txt".into()];
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "other.txt".into(),
            old_path: None,
        }],
    });
    let checks = checklist(&state, "c", &facts)?;
    assert!(
        !checks
            .items
            .iter()
            .any(|item| item.key.starts_with("interface"))
    );
    state
        .changes
        .get_mut("c")
        .required()?
        .revisions
        .first_mut()
        .required()?
        .files = vec!["src/lib.rs".into()];
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "src/lib.rs".into(),
            old_path: None,
        }],
    });
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .dependents
        .insert("api".into(), ["web".into()].into_iter().collect());
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "interface_ci:api:web")?);
    assert!(evidence_item(&checks, "interface:api:web")?);
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .dependents
        .insert("api".into(), BTreeSet::new());
    let checks = checklist(&state, "c", &facts)?;
    assert!(
        !checks
            .items
            .iter()
            .any(|item| item.key.starts_with("interface"))
    );
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .dependents
        .clear();
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .dependents
        .insert("other".into(), ["web".into()].into_iter().collect());
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "interface_ci:api:web")?);
    assert!(evidence_item(&checks, "interface:api:web")?);
    Ok(())
}

#[test]
fn interface_policy_admission_requires_project_and_subset_patterns() -> ReviewResult<()> {
    let facts = owned_facts()?;
    let base = facts.policy.as_ref().required()?.clone();
    let reject = |policy: &Policy| -> ReviewResult<String> {
        validate_policy(policy)
            .err()
            .required()
            .map(|error| error.code)
    };
    let mut outside = base.clone();
    let rule = outside.ownership.rules.first_mut().required()?;
    rule.project = Some("api".into());
    rule.interface = vec!["other/**".into()];
    assert_eq!(reject(&outside)?, "invalid_policy");
    let mut missing_project = base.clone();
    let rule = missing_project.ownership.rules.first_mut().required()?;
    rule.interface = vec!["src/**".into()];
    assert_eq!(reject(&missing_project)?, "invalid_policy");
    let mut literal = base.clone();
    let rule = literal.ownership.rules.first_mut().required()?;
    rule.project = Some("api".into());
    rule.interface = vec!["src/lib.rs".into()];
    assert!(validate_policy(&literal).is_ok());
    let mut duplicate = base.clone();
    let rule = duplicate.ownership.rules.first_mut().required()?;
    rule.project = Some("api".into());
    rule.interface = vec!["src/**".into(), "src/**".into()];
    assert_eq!(reject(&duplicate)?, "invalid_policy");
    let mut self_dependent = base;
    self_dependent
        .ownership
        .dependents
        .insert("api".into(), ["api".into()].into_iter().collect());
    assert_eq!(reject(&self_dependent)?, "invalid_policy");
    Ok(())
}

#[test]
fn owner_lifecycle_wip_and_metadata_do_not_grant_submission() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    assert!(
        send(
            &mut state,
            &mut facts,
            "bob",
            Command::Abandon {
                change: "c".into(),
                expected_revision: "c-r1".into()
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Edit {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            title: "Renamed review".into(),
            description: "Detailed plan".into(),
        },
    )
    .required()?;
    assert_eq!(state.changes.get("c").required()?.title, "Renamed review");
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetWip {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            wip: true,
        },
    )
    .required()?;
    assert!(prepare(&mut state, &mut facts, "blocked-wip").is_err());
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetWip {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            wip: false,
        },
    )
    .required()?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Abandon {
            change: "c".into(),
            expected_revision: "c-r1".into(),
        },
    )
    .required()?;
    assert_eq!(
        state.changes.get("c").required()?.state,
        ChangeStatus::Abandoned
    );
    assert!(vote(&mut state, &mut facts, "bob", VoteValue::Approve).is_err());
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Restore {
            change: "c".into(),
            expected_revision: "c-r1".into(),
        },
    )
    .required()?;
    assert_eq!(state.changes.get("c").required()?.state, ChangeStatus::Open);
    assert!(checklist(&state, "c", &facts).required()?.ready);
    Ok(())
}

#[test]
fn exact_ci_requires_source_clean_full_latest_success_and_explicit_policy() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    assert!(checklist(&state, "c", &facts).required()?.ready);
    let mut failure = facts.ci.first_mut().required()?.clone();
    failure.run_id = "run-2".into();
    failure.ordinal = 2;
    failure.success = false;
    facts.ci.push(failure);
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    facts.ci.pop();
    for field in ["project", "repository", "revision", "partial", "dirty"] {
        let mut invalid = facts.clone();
        match field {
            "project" => invalid.ci.first_mut().required()?.project = "other".into(),
            "repository" => invalid.ci.first_mut().required()?.repository = "other".into(),
            "revision" => invalid.ci.first_mut().required()?.revision = "other".into(),
            "partial" => invalid.ci.first_mut().required()?.full_run = false,
            _ => invalid.ci.first_mut().required()?.clean = false,
        }
        assert!(
            !checklist(&state, "c", &invalid).required()?.ready,
            "{field}"
        );
    }
    facts.policy = None;
    assert!(prepare(&mut state, &mut facts, "missing-policy").is_err());
    Ok(())
}

#[test]
fn exact_candidate_and_target_are_required_and_provider_readback_can_advance() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    prepare(&mut state, &mut facts, "candidate-1").required()?;
    facts.source.as_mut().required()?.current_target = "moved-target".into();
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    assert!(prepare(&mut state, &mut facts, "candidate-stale").is_err());
    assert!(record(&mut state, &mut facts, "candidate-1", "moved-target").is_err());
    facts.source.as_mut().required()?.target_contains_commit = true;
    assert!(record(&mut state, &mut facts, "wrong-candidate", "base").is_err());
    record(&mut state, &mut facts, "candidate-1", "base").required()?;
    assert_eq!(
        state.changes.get("c").required()?.state,
        ChangeStatus::Submitted
    );
    assert!(record(&mut state, &mut facts, "candidate-1", "base").is_err());
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::Restore {
                change: "c".into(),
                expected_revision: "c-r1".into()
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn changed_votes_and_ci_invalidate_prepared_candidate_authority() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    prepare(&mut state, &mut facts, "candidate-1").required()?;
    vote(&mut state, &mut facts, "carol", VoteValue::Veto).required()?;
    assert!(state.changes.get("c").required()?.candidate.is_none());
    facts.source.as_mut().required()?.target_contains_commit = true;
    assert!(record(&mut state, &mut facts, "candidate-1", "base").is_err());
    vote(&mut state, &mut facts, "carol", VoteValue::Abstain).required()?;
    prepare(&mut state, &mut facts, "candidate-2").required()?;
    facts.ci.first_mut().required()?.run_id = "new-successful-run".into();
    facts.ci.first_mut().required()?.ordinal = 3;
    assert!(record(&mut state, &mut facts, "candidate-2", "base").is_err());
    Ok(())
}

#[test]
fn dependency_stacks_reject_cycles_and_stale_revision_bindings() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    create(&mut state, &mut facts, "d")?;
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetDependencies {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            dependencies: vec![Dependency {
                change: "d".into(),
                revision: "d-r1".into(),
            }],
        },
    )
    .required()?;
    assert_eq!(
        stack(&state, "c")?
            .into_iter()
            .map(|change| change.id.as_str())
            .collect::<Vec<_>>(),
        vec!["d", "c"]
    );
    assert_eq!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::SetDependencies {
                change: "d".into(),
                expected_revision: "d-r1".into(),
                dependencies: vec![Dependency {
                    change: "c".into(),
                    revision: "c-r1".into()
                }]
            }
        )
        .err()
        .required()?
        .code,
        "dependency_cycle"
    );
    facts.source.as_mut().required()?.commit = "commit-d-new".into();
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "d".into(),
            expected_revision: "d-r1".into(),
            revision: revision("d-r2", 2, "commit-d-new"),
        },
    )
    .required()?;
    assert!(stack(&state, "c").is_err());
    facts.source.as_mut().required()?.commit = "commit-c".into();
    vote(&mut state, &mut facts, "bob", VoteValue::Approve).required()?;
    assert!(
        !checklist(&state, "c", &facts)
            .required()?
            .items
            .iter()
            .find(|item| item.key == "dependencies")
            .required()?
            .satisfied
    );
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::SetDependencies {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                dependencies: vec![Dependency {
                    change: "d".into(),
                    revision: "d-r1".into()
                }]
            }
        )
        .is_err()
    );
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::SetDependencies {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            dependencies: vec![Dependency {
                change: "d".into(),
                revision: "d-r2".into(),
            }],
        },
    )
    .required()?;
    assert!(!checklist(&state, "c", &facts).required()?.ready);
    Ok(())
}
