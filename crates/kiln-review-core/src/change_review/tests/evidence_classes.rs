use super::*;

pub(super) fn evidence_item(checks: &Checklist, key: &str) -> ReviewResult<bool> {
    checks
        .items
        .iter()
        .find(|item| item.key == key)
        .map(|item| item.satisfied)
        .ok_or_else(|| ReviewError {
            code: "missing_fixture".into(),
            message: format!("checklist item {key}"),
        })
}

#[test]
fn ownership_evidence_requires_exact_current_project_ci() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .rules
        .first_mut()
        .required()?
        .required_evidence
        .push(OwnershipEvidence {
            kind: OwnershipEvidenceKind::ProjectCi,
            project: "project".into(),
        });
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "evidence:core:project_ci:project")?);
    // r[verify kiln.review.evidence.project_ci.scenario.approval]
    assert!(!evidence_item(&checks, "owner:core")?);
    assert!(!checks.ready);
    // r[verify kiln.review.evidence.project_ci.scenario.stale]
    facts.ci.first_mut().required()?.revision = "older-commit".into();
    assert!(!evidence_item(
        &checklist(&state, "c", &facts)?,
        "evidence:core:project_ci:project"
    )?);
    facts.ci.first_mut().required()?.revision = "commit-c".into();
    facts.ci.first_mut().required()?.clean = false;
    assert!(!evidence_item(
        &checklist(&state, "c", &facts)?,
        "evidence:core:project_ci:project"
    )?);
    facts.ci.first_mut().required()?.clean = true;
    facts.ci.first_mut().required()?.full_run = false;
    assert!(!evidence_item(
        &checklist(&state, "c", &facts)?,
        "evidence:core:project_ci:project"
    )?);
    Ok(())
}

#[test]
fn ownership_evidence_binds_another_project_scope() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    facts
        .policy
        .as_mut()
        .required()?
        .ownership
        .rules
        .first_mut()
        .required()?
        .required_evidence
        .push(OwnershipEvidence {
            kind: OwnershipEvidenceKind::ProjectCi,
            project: "api".into(),
        });
    facts.ci_required = Some(vec![CiRequirement {
        project: "api".into(),
        scope_identity: Some("api-scope".into()),
    }]);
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
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    let key = "evidence:core:project_ci:api";
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, key)?);
    // r[verify kiln.review.evidence.project_ci.scenario.observed]
    facts.ci.last_mut().required()?.scope_identity = Some("api-scope".into());
    assert!(evidence_item(&checklist(&state, "c", &facts)?, key)?);
    facts.ci.last_mut().required()?.scope_identity = Some("other-scope".into());
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, key)?);
    Ok(())
}

#[test]
fn ownership_evidence_policy_admission_is_bounded_and_unique() -> ReviewResult<()> {
    let facts = owned_facts()?;
    let base = facts.policy.as_ref().required()?.clone();
    let reject = |policy: &Policy| -> ReviewResult<String> {
        validate_policy(policy)
            .err()
            .required()
            .map(|error| error.code)
    };
    let mut empty = base.clone();
    empty
        .ownership
        .rules
        .first_mut()
        .required()?
        .required_evidence
        .push(OwnershipEvidence {
            kind: OwnershipEvidenceKind::ProjectCi,
            project: " ".into(),
        });
    assert_eq!(reject(&empty)?, "invalid_policy");
    // r[verify kiln.review.evidence.policy.scenario.bounds]
    let mut duplicate = base.clone();
    for _ in 0..2 {
        duplicate
            .ownership
            .rules
            .first_mut()
            .required()?
            .required_evidence
            .push(OwnershipEvidence {
                kind: OwnershipEvidenceKind::ProjectCi,
                project: "api".into(),
            });
    }
    assert_eq!(reject(&duplicate)?, "invalid_policy");
    let mut over_bound = base;
    over_bound
        .ownership
        .rules
        .first_mut()
        .required()?
        .required_evidence = (0..=MAX_OWNERSHIP_EVIDENCE)
        .map(|index| OwnershipEvidence {
            kind: OwnershipEvidenceKind::ProjectCi,
            project: format!("project-{index}"),
        })
        .collect();
    assert_eq!(reject(&over_bound)?, "invalid_policy");
    Ok(())
}

#[test]
fn evidence_only_class_skips_owner_approval_but_law_class_does_not() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    let policy = facts.policy.as_mut().required()?;
    policy.ownership.classes.push(ChangeClass {
        id: "docs".into(),
        paths: vec!["docs/**".into()],
    });
    let rule = policy.ownership.rules.first_mut().required()?;
    rule.paths = vec!["**".into()];
    rule.required_evidence.push(OwnershipEvidence {
        kind: OwnershipEvidenceKind::ProjectCi,
        project: "project".into(),
    });
    rule.approval
        .insert("docs".into(), OwnershipApprovalMode::EvidenceOnly);
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    state
        .changes
        .get_mut("c")
        .required()?
        .revisions
        .first_mut()
        .required()?
        .files = vec!["docs/guide.md".into()];
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "docs/guide.md".into(),
            old_path: None,
        }],
    });
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "evidence:core:project_ci:project")?);
    assert!(evidence_item(&checks, "owner:core")?);
    assert!(
        checks
            .items
            .iter()
            .any(|item| item.key == "owner:core" && item.detail.contains("docs"))
    );
    // A rename whose old path is outside the class falls back to logic.
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "docs/guide.md".into(),
            old_path: Some("src/old.rs".into()),
        }],
    });
    let checks = checklist(&state, "c", &facts)?;
    assert!(!evidence_item(&checks, "owner:core")?);
    // The same rule still requires an owner approval when the change is
    // outside the declared class.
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
    let checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "evidence:core:project_ci:project")?);
    assert!(!evidence_item(&checks, "owner:core")?);
    assert!(
        checks
            .items
            .iter()
            .any(|item| item.key == "owner:core" && item.detail.contains("logic"))
    );
    Ok(())
}

#[test]
fn change_class_policy_admission_is_closed_bounded_and_explicit() -> ReviewResult<()> {
    let facts = owned_facts()?;
    let base = facts.policy.as_ref().required()?.clone();
    let reject = |policy: &Policy| -> ReviewResult<String> {
        validate_policy(policy)
            .err()
            .required()
            .map(|error| error.code)
    };
    let mut unknown = base.clone();
    unknown
        .ownership
        .rules
        .first_mut()
        .required()?
        .approval
        .insert("unknown".into(), OwnershipApprovalMode::OwnerApproval);
    assert_eq!(reject(&unknown)?, "invalid_policy");
    let mut missing_evidence = base.clone();
    missing_evidence.ownership.classes.push(ChangeClass {
        id: "docs".into(),
        paths: vec!["docs/**".into()],
    });
    missing_evidence
        .ownership
        .rules
        .first_mut()
        .required()?
        .approval
        .insert("docs".into(), OwnershipApprovalMode::EvidenceOnly);
    assert_eq!(reject(&missing_evidence)?, "invalid_policy");
    let mut reserved = base.clone();
    reserved.ownership.classes.push(ChangeClass {
        id: "logic".into(),
        paths: vec!["docs/**".into()],
    });
    assert_eq!(reject(&reserved)?, "invalid_policy");
    let mut duplicate = base.clone();
    for _ in 0..2 {
        duplicate.ownership.classes.push(ChangeClass {
            id: "docs".into(),
            paths: vec!["docs/**".into()],
        });
    }
    assert_eq!(reject(&duplicate)?, "invalid_policy");
    let mut over_bound = base.clone();
    over_bound.ownership.classes = (0..=MAX_CHANGE_CLASSES)
        .map(|index| ChangeClass {
            id: format!("class-{index}"),
            paths: vec![format!("class-{index}/**")],
        })
        .collect();
    assert_eq!(reject(&over_bound)?, "invalid_policy");
    let mut valid = base;
    valid.ownership.classes.push(ChangeClass {
        id: "docs".into(),
        paths: vec!["docs/**".into()],
    });
    let rule = valid.ownership.rules.first_mut().required()?;
    rule.required_evidence.push(OwnershipEvidence {
        kind: OwnershipEvidenceKind::ProjectCi,
        project: "project".into(),
    });
    rule.approval
        .insert("docs".into(), OwnershipApprovalMode::EvidenceOnly);
    assert!(validate_policy(&valid).is_ok());
    Ok(())
}

#[test]
fn advisory_agent_votes_do_not_approve_until_policy_binds_them() -> ReviewResult<()> {
    let mut facts = owned_facts()?;
    facts.agents.insert("bob".into());
    let mut state = ReviewState::default();
    create(&mut state, &mut facts, "c")?;
    vote(&mut state, &mut facts, "bob", VoteValue::NeedsRevision)?;
    let mut checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "vetoes")?);
    assert!(checks.advisory.iter().any(|item| item.key == "agent_veto"));
    let anchor = facts.anchors.first().required()?.clone();
    send(
        &mut state,
        &mut facts,
        "bob",
        Command::StartThread {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            id: "agent-thread".into(),
            comment_id: "agent-thread-comment".into(),
            anchor,
            body: "Agent objection".into(),
            blocking: true,
        },
    )?;
    checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "threads")?);
    assert!(
        checks
            .advisory
            .iter()
            .any(|item| item.key == "agent_thread")
    );
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    checks = checklist(&state, "c", &facts)?;
    assert!(!evidence_item(&checks, "approvals")?);
    assert!(!evidence_item(&checks, "owner:core")?);
    facts.policy.as_mut().required()?.agent_votes = AgentVotes::Binding;
    checks = checklist(&state, "c", &facts)?;
    assert!(evidence_item(&checks, "approvals")?);
    assert!(evidence_item(&checks, "owner:core")?);
    assert!(!evidence_item(&checks, "threads")?);
    assert!(checks.advisory.is_empty());
    Ok(())
}

#[test]
fn typed_check_requirements_reject_unknown_or_duplicate_kinds() -> ReviewResult<()> {
    let (_, mut facts) = setup()?;
    let policy = facts.policy.as_mut().required()?;
    policy.required_checks = vec![CheckRequirement {
        kind: "property".into(),
        name: None,
    }];
    assert!(validate_policy(policy).is_ok());
    policy.required_checks.first_mut().required()?.kind = "unknown".into();
    assert_eq!(
        validate_policy(policy).err().required()?.code,
        "invalid_policy"
    );
    policy.required_checks = vec![
        CheckRequirement {
            kind: "test".into(),
            name: Some("unit".into()),
        },
        CheckRequirement {
            kind: "test".into(),
            name: Some("unit".into()),
        },
    ];
    assert_eq!(
        validate_policy(policy).err().required()?.code,
        "invalid_policy"
    );
    Ok(())
}

#[test]
fn required_typed_checks_bind_exact_commit_and_kind() -> ReviewResult<()> {
    let (state, mut facts) = setup()?;
    facts.policy.as_mut().required()?.required_checks = vec![CheckRequirement {
        kind: "property".into(),
        name: Some("property-suite".into()),
    }];
    facts.ci.first_mut().required()?.checks = vec![CiCheck {
        name: "property-suite".into(),
        kind: "property".into(),
        outcome: "pass".into(),
        artifact_digest: None,
    }];
    assert!(evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    facts
        .ci
        .first_mut()
        .required()?
        .checks
        .first_mut()
        .required()?
        .kind = "test".into();
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    let ci = facts.ci.first_mut().required()?;
    ci.checks.first_mut().required()?.kind = "property".into();
    ci.revision = "other-commit".into();
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    integration_facts(&mut facts)?;
    facts.ci.first_mut().required()?.revision = "merged-candidate".into();
    assert!(evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    facts.integration.as_mut().required()?.candidate_commit = "new-integration-candidate".into();
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    Ok(())
}
