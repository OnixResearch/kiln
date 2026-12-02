fn submit_req<'a>(
    request_id: &'a str,
    source_ref: &'a str,
    actor: &'a str,
) -> super::env::SubmitInput<'a> {
    super::env::SubmitInput {
        request_id,
        source_ref,
        expected_commit: None,
        actor,
    }
}

#[test]
fn symbolic_noncommit_and_rolled_back_sources_are_not_new_revisions() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    let alias = "refs/heads/review/alias";
    repository.reference_symbolic(alias, super::env::SOURCE, false, "fixture alias")?;
    super::env::rejected(
        super::env::submit(&workspace, submit_req("symbolic", alias, super::env::ALICE))?,
        400,
        "review_source_ref_symbolic",
    )?;
    let blob_ref = "refs/heads/review/blob";
    repository.reference(
        blob_ref,
        repository.blob(b"not a commit")?,
        false,
        "fixture blob",
    )?;
    super::env::rejected(
        super::env::submit(&workspace, submit_req("blob", blob_ref, super::env::ALICE))?,
        400,
        "review_source_ref_not_commit",
    )?;
    let first = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("first", super::env::SOURCE, super::env::ALICE),
    )?)?;
    fixture.move_source(super::env::SOURCE, fixture.second)?;
    super::env::accepted(super::env::submit(
        &workspace,
        submit_req("second", super::env::SOURCE, super::env::ALICE),
    )?)?;
    let before_rollback = super::env::change(&workspace, super::env::change_id(&first)?)?;
    fixture.move_source(super::env::SOURCE, fixture.first)?;
    super::env::rejected(
        super::env::submit(
            &workspace,
            submit_req("rollback", super::env::SOURCE, super::env::ALICE),
        )?,
        409,
        "review_source_commit_replayed",
    )?;
    assert_eq!(
        super::env::change(&workspace, super::env::change_id(&first)?)?,
        before_rollback
    );
    assert_eq!(fixture.target(super::env::MAIN)?, fixture.base);
    Ok(())
}

#[test]
fn configuration_cannot_admit_protected_or_duplicate_source_mappings() -> super::env::TestResult {
    for (source, is_duplicate) in [(super::env::MAIN, false), (super::env::SOURCE, true)] {
        let fixture = super::env::Fixture::new()?;
        let mut value = serde_json::to_value(&fixture.profile)?;
        let mapping = serde_json::json!({
            "source_ref": source,
            "target_ref": super::env::RELEASE,
            "principal": super::env::ALICE
        });
        *value
            .pointer_mut("/intake/mappings")
            .ok_or("missing mappings")? = if is_duplicate {
            serde_json::json!([mapping, mapping])
        } else {
            serde_json::json!([mapping])
        };
        let profile: kiln_web_service::code_review::Profile = serde_json::from_value(value)?;
        assert!(kiln_web_service::code_review::Workspace::new(Some(profile)).is_err());
    }
    Ok(())
}

fn assert_sources_before_claim(
    fixture: &super::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> super::env::TestResult {
    let before = super::env::read(workspace, "/api/code-review", super::env::ALICE)?;
    let sources = super::env::field(&before, "/contribution_sources")?
        .as_array()
        .ok_or("missing sources")?;
    let explicit = sources
        .iter()
        .find(|source| source.get("source_ref") == Some(&serde_json::json!(super::env::EXPLICIT)))
        .ok_or("missing explicit source")?;
    assert_eq!(
        explicit.get("target_ref"),
        Some(&serde_json::json!(super::env::RELEASE))
    );
    assert_eq!(
        explicit.get("commit"),
        Some(&serde_json::json!(fixture.first.to_string()))
    );
    assert!(
        sources
            .iter()
            .all(|source| source.get("source_ref") != Some(&serde_json::json!(super::env::MAIN)))
    );
    assert!(
        sources
            .iter()
            .all(|source| source.get("source_ref") != Some(&serde_json::json!(super::env::RELEASE)))
    );
    let bob = super::env::read(workspace, "/api/code-review", super::env::BOB)?;
    let bob_sources = super::env::field(&bob, "/contribution_sources")?
        .as_array()
        .ok_or("missing sources")?;
    assert!(
        bob_sources
            .iter()
            .any(|source| source.get("source_ref") == Some(&serde_json::json!(super::env::SOURCE)))
    );
    assert!(
        bob_sources.iter().all(
            |source| source.get("source_ref") != Some(&serde_json::json!(super::env::EXPLICIT))
        )
    );
    Ok(())
}

#[test]
fn branch_picker_exposes_current_commits_only_to_admitted_owners() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    assert_sources_before_claim(&fixture, &workspace)?;
    let created = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("claim", super::env::SOURCE, super::env::ALICE),
    )?)?;
    fixture.move_source(super::env::SOURCE, fixture.second)?;
    let alice = super::env::read(&workspace, "/api/code-review", super::env::ALICE)?;
    let source = super::env::field(&alice, "/contribution_sources")?
        .as_array()
        .ok_or("missing sources")?
        .iter()
        .find(|source| source.get("source_ref") == Some(&serde_json::json!(super::env::SOURCE)))
        .ok_or("missing claimed source")?;
    assert_eq!(
        source.get("commit"),
        Some(&serde_json::json!(fixture.second.to_string()))
    );
    assert_eq!(
        source.get("change_id"),
        Some(&serde_json::json!(super::env::change_id(&created)?))
    );
    let bob = super::env::read(&workspace, "/api/code-review", super::env::BOB)?;
    assert!(
        super::env::field(&bob, "/contribution_sources")?
            .as_array()
            .ok_or("missing sources")?
            .iter()
            .all(|source| source.get("source_ref") != Some(&serde_json::json!(super::env::SOURCE)))
    );
    Ok(())
}
