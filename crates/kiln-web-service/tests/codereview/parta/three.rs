fn assert_atomic_draft_publish(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    changed: &serde_json::Value,
    old_revision: &str,
    draft: &str,
) -> crate::codereview::env::TestResult {
    let partial = crate::codereview::rpc::update(
        "atomic-fail",
        changed,
        serde_json::json!({"type": "publish", "draft_ids": [draft, "missing-draft"], "vote": null}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(workspace, &partial, crate::codereview::env::BOB, &[])?.status,
        409
    );
    let unchanged =
        crate::codereview::rpc::detail(workspace, changed, crate::codereview::env::BOB, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&unchanged, "/change/threads")?,
        &serde_json::json!([])
    );
    assert_eq!(
        crate::codereview::rpc::field(&unchanged, "/drafts/0/id")?,
        &serde_json::json!(draft)
    );
    let published = crate::codereview::rpc::change_after(
        workspace,
        changed,
        crate::codereview::rpc::Step {
            request: "publish",
            action: serde_json::json!({"type": "publish", "draft_ids": [draft], "vote": null}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&published, "/threads/0/anchor/revision")?,
        &serde_json::json!(old_revision)
    );
    assert_eq!(
        crate::codereview::rpc::field(&published, "/threads/0/anchor/base_commit")?,
        &serde_json::json!(fixture.base)
    );
    Ok(())
}

fn save_historical_draft(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    old_revision: &str,
) -> crate::codereview::env::TestResult<(serde_json::Value, String)> {
    let saved = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::update(
            "draft",
            change,
            serde_json::json!({
                "type": "save_draft",
                "anchor": {"revision": old_revision, "base_commit": fixture.base, "file": "file.txt", "side": "revision", "start_line": 2, "end_line": 2},
                "thread": null,
                "body": "Historical feedback",
                "blocking": true
            }),
        )?,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    let saved = crate::codereview::rpc::detail(
        workspace,
        crate::codereview::rpc::field(&saved, "/change")?,
        crate::codereview::env::BOB,
        &[],
    )?;
    let draft = crate::codereview::rpc::text(&saved, "/drafts/0/id")?;
    let change = crate::codereview::rpc::field(&saved, "/change")?.clone();
    Ok((change, draft))
}

#[test]
fn historical_exact_diff_drafts_publish_atomically_and_stale_versions_conflict()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let old_revision = crate::codereview::rpc::text(&change, "/revisions/0/id")?;
    let (change, draft) = save_historical_draft(&fixture, &workspace, &change, &old_revision)?;
    let changed = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "upload",
            action: serde_json::json!({"type": "upload", "commit": fixture.second}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::post(
            &workspace,
            &crate::codereview::rpc::update(
                "stale-edit",
                &change,
                serde_json::json!({"type": "edit", "title": "Lost update", "description": ""}),
            )?,
            crate::codereview::env::ALICE,
            &[],
        )?
        .status,
        409
    );
    let exact = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        &workspace,
        &format!(
            "/api/code-review/changes/{}/diff?revision={}&base={}",
            crate::codereview::rpc::text(&changed, "/id")?,
            crate::codereview::rpc::text(&changed, "/revisions/1/id")?,
            old_revision
        ),
        crate::codereview::env::BOB,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&exact, "/old_commit")?,
        &serde_json::json!(fixture.first)
    );
    assert_eq!(
        crate::codereview::rpc::field(&exact, "/new_commit")?,
        &serde_json::json!(fixture.second)
    );
    assert_atomic_draft_publish(&fixture, &workspace, &changed, &old_revision, &draft)
}

#[test]
fn replay_payload_principal_and_safe_file_policy_fail_closed() -> crate::codereview::env::TestResult
{
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let request = crate::codereview::rpc::update(
        "metadata",
        &change,
        serde_json::json!({"type": "edit", "title": "Updated", "description": ""}),
    )?;
    crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &request,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let conflicting = crate::codereview::rpc::update(
        "metadata",
        &change,
        serde_json::json!({"type": "edit", "title": "Different payload", "description": ""}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &conflicting, crate::codereview::env::ALICE, &[])?
            .status,
        409
    );
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &request, crate::codereview::env::BOB, &[])?
            .status,
        409
    );
    assert_eq!(
        crate::codereview::rpc::get(
            &workspace,
            "/api/code-review?q=%GG",
            crate::codereview::env::ALICE,
            &[],
        )
        .status,
        400
    );
    let mut body = request.clone();
    body.as_object_mut()
        .ok_or("request object")?
        .insert("ci_success".into(), serde_json::json!(true));
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &body, crate::codereview::env::ALICE, &[])?.status,
        400
    );
    let mut unsafe_profile = fixture.profile.clone();
    unsafe_profile.database = fixture.profile.database.with_file_name("symlink.sqlite");
    std::os::unix::fs::symlink(&fixture.profile.database, &unsafe_profile.database)?;
    assert!(kiln_web_service::code_review::Workspace::new(Some(unsafe_profile)).is_err());
    Ok(())
}

#[test]
fn revert_registers_new_wip_review_without_reverting_submitted_target()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    let ci = fixture.ci(&fixture.first, 1, true);
    let prepared = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "prepare",
            action: serde_json::json!({"type": "prepare_submit"}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&ci),
        },
    )?;
    let submitted = crate::codereview::rpc::change_after(
        &workspace,
        &prepared,
        crate::codereview::rpc::Step {
            request: "submit",
            action: serde_json::json!({"type": "submit", "candidate_id": crate::codereview::rpc::field(&prepared, "/candidate/id")?}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&ci),
        },
    )?;
    let result = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &crate::codereview::rpc::update(
            "revert",
            &submitted,
            serde_json::json!({"type": "revert", "expected_target": fixture.first, "title": "Revert review"}),
        )?,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let result = crate::codereview::rpc::detail(
        &workspace,
        crate::codereview::rpc::field(&result, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&result, "/change/state")?,
        "open"
    );
    assert_eq!(crate::codereview::rpc::field(&result, "/change/wip")?, true);
    assert_ne!(
        crate::codereview::rpc::field(&result, "/change/id")?,
        crate::codereview::rpc::field(&submitted, "/id")?
    );
    assert_eq!(
        crate::codereview::rpc::field(&result, "/change/revisions/0/base")?,
        &serde_json::json!(fixture.first)
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.first);
    let original =
        crate::codereview::rpc::detail(&workspace, &submitted, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&original, "/change/maintenance/0/kind")?,
        "revert"
    );
    Ok(())
}
