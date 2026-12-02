fn submit_req<'a>(
    request_id: &'a str,
    source_ref: &'a str,
    expected_commit: Option<String>,
    actor: &'a str,
) -> super::env::SubmitInput<'a> {
    super::env::SubmitInput {
        request_id,
        source_ref,
        expected_commit,
        actor,
    }
}

#[test]
fn branch_submission_updates_stable_review_and_suppresses_durable_replays() -> super::env::TestResult
{
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    // No immutable commit, change identity, or expected version is entered.
    let created = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("create", super::env::SOURCE, None, super::env::ALICE),
    )?)?;
    let id = super::env::change_id(&created)?.to_owned();
    let first = super::env::change(&workspace, &id)?;
    assert_eq!(super::env::field(&first, "/owner")?, super::env::ALICE);
    assert_eq!(
        super::env::field(&first, "/revisions/0/commit")?,
        fixture.first.to_string().as_str()
    );
    assert_eq!(super::env::field(&first, "/target_ref")?, super::env::MAIN);
    fixture.move_source(super::env::SOURCE, fixture.second)?;
    let uploaded = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("upload", super::env::SOURCE, None, super::env::ALICE),
    )?)?;
    assert_eq!(super::env::change_id(&uploaded)?, id);
    let second = super::env::change(&workspace, &id)?;
    assert_eq!(
        super::env::field(&second, "/revisions/0/commit")?,
        fixture.first.to_string().as_str()
    );
    assert_eq!(
        super::env::field(&second, "/revisions/1/commit")?,
        fixture.second.to_string().as_str()
    );
    assert_eq!(super::env::field(&second, "/revisions/1/number")?, 2);
    // An exact repeated delivery remains bound to its original journal result,
    // even after the source moved. A new delivery of the same tip is a no-op.
    let original = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("create", super::env::SOURCE, None, super::env::ALICE),
    )?)?;
    assert_eq!(
        super::env::field(&original, "/change")?,
        super::env::field(&created, "/change")?
    );
    assert_eq!(super::env::field(&original, "/replayed")?, true);
    drop(workspace);
    let restarted = fixture.workspace()?;
    let replay = super::env::accepted(super::env::submit(
        &restarted,
        submit_req("duplicate-tip", super::env::SOURCE, None, super::env::ALICE),
    )?)?;
    assert_eq!(super::env::change_id(&replay)?, id);
    assert_eq!(super::env::field(&replay, "/replayed")?, true);
    assert_eq!(super::env::change(&restarted, &id)?, second);
    assert_eq!(fixture.target(super::env::MAIN)?, fixture.base);
    assert_eq!(fixture.target(super::env::RELEASE)?, fixture.base);
    Ok(())
}

fn assert_closed_refs_rejected(
    workspace: &kiln_web_service::code_review::Workspace,
) -> super::env::TestResult {
    let cases = [
        (0, super::env::MAIN, 403, "review_source_ref_protected"),
        (1, super::env::RELEASE, 403, "review_source_ref_protected"),
        (
            2,
            "https://example.invalid/repo.git",
            400,
            "review_source_ref_invalid",
        ),
        (
            3,
            "refs/heads/review/topic~1",
            400,
            "review_source_ref_invalid",
        ),
        (
            4,
            "refs/heads/unconfigured",
            403,
            "review_source_ref_not_admitted",
        ),
        (
            5,
            "refs/tags/review/topic",
            400,
            "review_source_ref_invalid",
        ),
        (
            6,
            "refs/heads/review/missing",
            404,
            "review_source_ref_missing",
        ),
    ];
    for (index, reference, status, code) in cases {
        let req_id = format!("ref-{index}");
        super::env::rejected(
            super::env::submit(
                workspace,
                submit_req(&req_id, reference, None, super::env::ALICE),
            )?,
            status,
            code,
        )?;
    }
    Ok(())
}

#[test]
fn source_ownership_staleness_and_closed_ref_admission_fail_without_upload()
-> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let created = super::env::accepted(super::env::submit(
        &workspace,
        submit_req("create", super::env::SOURCE, None, super::env::ALICE),
    )?)?;
    let id = super::env::change_id(&created)?;
    let original = super::env::change(&workspace, id)?;
    fixture.move_source(super::env::SOURCE, fixture.second)?;
    super::env::rejected(
        super::env::submit(
            &workspace,
            submit_req("takeover", super::env::SOURCE, None, super::env::BOB),
        )?,
        403,
        "review_source_owner_denied",
    )?;
    super::env::rejected(
        super::env::submit(
            &workspace,
            submit_req(
                "stale",
                super::env::SOURCE,
                Some(fixture.first.to_string()),
                super::env::ALICE,
            ),
        )?,
        409,
        "review_source_commit_moved",
    )?;
    super::env::rejected(
        super::env::submit(
            &workspace,
            submit_req(
                "bad-hash",
                super::env::SOURCE,
                Some("HEAD".into()),
                super::env::ALICE,
            ),
        )?,
        400,
        "review_source_commit_invalid",
    )?;
    assert_closed_refs_rejected(&workspace)?;
    assert_eq!(super::env::change(&workspace, id)?, original);
    assert_eq!(fixture.target(super::env::MAIN)?, fixture.base);
    Ok(())
}

#[test]
fn explicit_mapping_binds_owner_target_and_expected_current_commit() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    super::env::rejected(
        super::env::submit(
            &workspace,
            submit_req("wrong-owner", super::env::EXPLICIT, None, super::env::BOB),
        )?,
        403,
        "review_source_owner_denied",
    )?;
    let response = super::env::accepted(super::env::submit(
        &workspace,
        submit_req(
            "explicit",
            super::env::EXPLICIT,
            Some(fixture.first.to_string()),
            super::env::ALICE,
        ),
    )?)?;
    let observed = super::env::change(&workspace, super::env::change_id(&response)?)?;
    assert_eq!(
        super::env::field(&observed, "/target_ref")?,
        super::env::RELEASE
    );
    assert_eq!(
        super::env::field(&observed, "/revisions/0/commit")?,
        fixture.first.to_string().as_str()
    );
    assert_eq!(fixture.target(super::env::RELEASE)?, fixture.base);
    Ok(())
}
