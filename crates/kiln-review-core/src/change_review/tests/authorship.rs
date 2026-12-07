use super::*;

fn agent(harness: &str, model: Option<&str>) -> Authorship {
    Authorship::Agent {
        harness: harness.into(),
        model: model.map(Into::into),
    }
}

fn upload_declared(
    state: &mut ReviewState,
    facts: &mut Facts,
    number: u32,
    authorship: Authorship,
) -> ReviewResult<()> {
    let commit = format!("commit-c{number}");
    facts.source.as_mut().required()?.commit = commit.clone();
    let mut next = revision(&format!("c-r{number}"), number, &commit);
    next.authorship = authorship;
    send(
        state,
        facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: format!("c-r{}", number - 1),
            revision: next,
        },
    )
}

// r[verify kiln.review.authorship]
// r[verify kiln.review.authorship.scenario.declared]
#[test]
fn declared_authorship_is_stored_per_patch_set_and_folded_from_declarations_only()
-> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let class = |state: &ReviewState| -> ReviewResult<AuthorshipClass> {
        Ok(authorship_class(state.changes.get("c").required()?))
    };
    assert_eq!(class(&state)?, AuthorshipClass::Undeclared);
    upload_declared(&mut state, &mut facts, 2, agent("omp", Some("claude")))?;
    assert_eq!(
        state.changes.get("c").required()?.current()?.authorship,
        agent("omp", Some("claude"))
    );
    assert_eq!(class(&state)?, AuthorshipClass::Agent);
    upload_declared(&mut state, &mut facts, 3, agent("other", None))?;
    upload_declared(&mut state, &mut facts, 4, Authorship::Undeclared)?;
    assert_eq!(
        class(&state)?,
        AuthorshipClass::Agent,
        "undeclared is silent"
    );
    upload_declared(&mut state, &mut facts, 5, Authorship::Human)?;
    assert_eq!(class(&state)?, AuthorshipClass::Mixed);
    let mut human = state.changes.get("c").required()?.clone();
    for revision in &mut human.revisions {
        revision.authorship = Authorship::Human;
    }
    assert_eq!(authorship_class(&human), AuthorshipClass::Human);
    human.revisions.first_mut().required()?.authorship = Authorship::Mixed;
    assert_eq!(authorship_class(&human), AuthorshipClass::Mixed);
    Ok(())
}

// r[verify kiln.review.authorship.scenario.invalid]
#[test]
fn invalid_declared_authorship_is_rejected_without_mutation() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    let oversized = "h".repeat(MAX_AUTHORSHIP_TEXT_BYTES + 1);
    let bounded = "h".repeat(MAX_AUTHORSHIP_TEXT_BYTES);
    for invalid in [
        agent("", None),
        agent(" omp", None),
        agent("omp\n", None),
        agent(&oversized, None),
        agent("omp", Some("")),
        agent("omp", Some("model\u{7}")),
        agent("omp", Some(&oversized)),
    ] {
        assert_eq!(
            validate_authorship(&invalid).err().map(|error| error.code),
            Some("invalid_authorship".into())
        );
        let before = state.clone();
        let error = upload_declared(&mut state, &mut facts, 2, invalid);
        assert_eq!(
            error.err().map(|error| error.code),
            Some("invalid_authorship".into())
        );
        assert_eq!(state, before);
    }
    validate_authorship(&agent(&bounded, Some(&bounded)))?;
    upload_declared(&mut state, &mut facts, 2, agent(&bounded, Some(&bounded)))?;
    Ok(())
}

#[test]
fn agent_submission_rejects_human_authorship_and_records_attestation() -> ReviewResult<()> {
    let create = |revision: Revision| Command::Create {
        id: "c".into(),
        project: "project".into(),
        repository: "source-repository".into(),
        target_ref: "refs/heads/main".into(),
        title: "Review".into(),
        description: "Agent change".into(),
        wip: false,
        revision,
    };
    let mut facts = self::facts();
    facts.agents.insert("alice".into());
    facts.agent_identities.insert(
        "alice".into(),
        AgentIdentity {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        },
    );
    let mut state = ReviewState::default();
    let mut human = revision("c-r1", 1, "commit-c");
    human.authorship = Authorship::Human;
    // r[verify kiln.review.agent.attestation.scenario.human]
    assert_eq!(
        send(&mut state, &mut facts, "alice", create(human))
            .err()
            .map(|error| error.code),
        Some("agent_authorship_mismatch".into())
    );
    assert!(state.changes.is_empty());
    let undeclared = revision("c-r1", 1, "commit-c");
    send(&mut state, &mut facts, "alice", create(undeclared))?;
    let attested = state
        .changes
        .get("c")
        .required()?
        .revisions
        .first()
        .required()?
        .submitted_by
        .as_ref()
        .required()?;
    // r[verify kiln.review.agent.attestation.scenario.agent]
    assert_eq!(attested.principal, "alice");
    assert_eq!(
        attested.agent.as_ref().map(|agent| agent.harness.as_str()),
        Some("omp")
    );
    // A human principal keeps today's un-attested behavior.
    let mut facts = self::facts();
    let mut state = ReviewState::default();
    let mut human = revision("c-r1", 1, "commit-c");
    human.authorship = Authorship::Human;
    send(&mut state, &mut facts, "alice", create(human))?;
    assert!(
        state
            .changes
            .get("c")
            .required()?
            .revisions
            .first()
            .required()?
            .submitted_by
            .is_none()
    );
    Ok(())
}

#[test]
fn owning_rule_is_first_applicable_rule_in_policy_order() -> ReviewResult<()> {
    let mut ownership = OwnershipPolicy::default();
    for (id, path, target) in [
        ("release-only", "src/**", Some("refs/heads/release")),
        ("core", "src/**", None),
        ("rust", "**/*.rs", None),
    ] {
        ownership.rules.push(OwnershipRule {
            id: id.into(),
            paths: vec![path.into()],
            owners: BTreeSet::new(),
            teams: BTreeSet::new(),
            target_refs: target.into_iter().map(Into::into).collect(),
            required_evidence: Vec::new(),
            approval: BTreeMap::new(),
            project: None,
            interface: Vec::new(),
        });
    }
    assert_eq!(
        owning_rule(&ownership, "refs/heads/main", "src/lib.rs"),
        Some("core")
    );
    assert_eq!(
        owning_rule(&ownership, "refs/heads/release", "src/lib.rs"),
        Some("release-only")
    );
    assert_eq!(
        owning_rule(&ownership, "refs/heads/main", "tests/a.rs"),
        Some("rust")
    );
    assert_eq!(
        owning_rule(&ownership, "refs/heads/main", "README.md"),
        None
    );
    Ok(())
}
