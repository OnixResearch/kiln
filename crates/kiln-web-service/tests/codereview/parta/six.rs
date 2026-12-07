fn advance_main_externally(
    fixture: &crate::codereview::env::Fixture,
) -> crate::codereview::env::TestResult<git2::Oid> {
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    let base = git2::Oid::from_str(&fixture.base)?;
    let advanced = crate::codereview::env::commit(
        &repository,
        Some(base),
        "target advanced",
        &[("file.txt", "one\ntwo\n"), ("other.txt", "target\n")],
    )?;
    repository.reference(
        crate::codereview::env::MAIN,
        advanced,
        true,
        "external target advance",
    )?;
    Ok(advanced)
}

fn assert_stale_submit_and_old_rebase_rejected(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    ci: kiln_review_core::change_review::CiFact,
) -> crate::codereview::env::TestResult {
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "stale-submit",
                change,
                serde_json::json!({
                    "type": "submit",
                    "candidate_id": crate::codereview::rpc::field(change, "/candidate/id")?
                }),
            )?,
            crate::codereview::env::CAROL,
            &[ci],
        )?
        .status,
        409
    );
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "old-confirmation",
                change,
                serde_json::json!({"type": "rebase", "expected_target": fixture.base}),
            )?,
            crate::codereview::env::ALICE,
            &[],
        )?
        .status,
        409
    );
    Ok(())
}

fn assert_abandon_restore_and_pick(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    rebased: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let abandoned = crate::codereview::rpc::change_after(
        workspace,
        rebased,
        crate::codereview::rpc::Step {
            request: "abandon",
            action: serde_json::json!({"type": "abandon"}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&abandoned, "/state")?,
        "abandoned"
    );
    let restored = crate::codereview::rpc::change_after(
        workspace,
        &abandoned,
        crate::codereview::rpc::Step {
            request: "restore",
            action: serde_json::json!({"type": "restore"}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let picked_result = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::update(
            "pick",
            &restored,
            serde_json::json!({
                "type": "cherry_pick",
                "target_ref": crate::codereview::env::RELEASE,
                "expected_target": fixture.base,
                "title": "Backport"
            }),
        )?,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let picked_result = crate::codereview::rpc::detail(
        workspace,
        crate::codereview::rpc::field(&picked_result, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&picked_result, "/change/target_ref")?,
        crate::codereview::env::RELEASE
    );
    assert_eq!(
        crate::codereview::rpc::field(&picked_result, "/change/wip")?,
        true
    );
    assert_eq!(
        fixture.target(crate::codereview::env::RELEASE)?,
        fixture.base
    );
    Ok(())
}

#[test]
fn stale_target_requires_new_revision_and_author_actions_never_bypass_review()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    let ci = fixture.ci(&fixture.first, 1, true);
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "prepare",
            action: serde_json::json!({"type": "prepare_submit"}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&ci),
        },
    )?;
    let advanced = advance_main_externally(&fixture)?;
    assert_stale_submit_and_old_rebase_rejected(&fixture, &workspace, &change, ci)?;
    let rebased = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "rebase",
            action: serde_json::json!({"type": "rebase", "expected_target": advanced.to_string()}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&rebased, "/revisions/1/base")?,
        &serde_json::json!(advanced.to_string())
    );
    assert_eq!(
        crate::codereview::rpc::field(&rebased, "/candidate")?,
        &serde_json::Value::Null
    );
    assert_eq!(
        fixture.target(crate::codereview::env::MAIN)?,
        advanced.to_string()
    );
    assert_abandon_restore_and_pick(&fixture, &workspace, &rebased)
}
