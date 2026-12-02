fn post_with_role(
    workspace: &kiln_web_service::code_review::Workspace,
    body: &[u8],
    role: kiln_web_service::engine::Role,
) -> kiln_web_service::engine::ApiResponse {
    workspace.response(
        "POST",
        "/api/code-review/commands",
        body,
        kiln_web_service::code_review::RequestContext {
            role,
            principal: crate::codereview::env::ALICE,
            now_ms: 1000,
            ci: &[],
        },
    )
}

#[test]
fn admission_is_effect_free_and_scopes_are_independent_from_ci_operator()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    assert!(!fixture.profile.database.exists());
    assert_eq!(
        crate::codereview::rpc::get(&workspace, "/api/code-review", "local:stranger", &[]).status,
        403
    );
    let body = serde_json::to_vec(&crate::codereview::rpc::global(
        "create",
        serde_json::json!({
            "type": "create",
            "commit": fixture.first,
            "target_ref": crate::codereview::env::MAIN,
            "title": "Review",
            "description": "",
            "wip": false
        }),
    ))?;
    assert_eq!(
        post_with_role(&workspace, &body, kiln_web_service::engine::Role::Worker).status,
        403
    );
    let created = crate::codereview::rpc::accepted(post_with_role(
        &workspace,
        &body,
        kiln_web_service::engine::Role::Viewer,
    ))?;
    let created = crate::codereview::rpc::detail(
        &workspace,
        crate::codereview::rpc::field(&created, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&created, "/change/owner")?,
        crate::codereview::env::ALICE
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    let mut readonly = fixture.profile.clone();
    readonly
        .write_principals
        .retain(|p| p != crate::codereview::env::ALICE);
    let readonly = kiln_web_service::code_review::Workspace::new(Some(readonly))?;
    assert_eq!(
        post_with_role(&readonly, &body, kiln_web_service::engine::Role::Operator).status,
        403
    );
    Ok(())
}

fn assert_invalid_draft_rejected(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    rev: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let invalid = serde_json::json!({
        "revision": rev, "base_commit": fixture.base, "file": "file.txt",
        "side": "revision", "start_line": 99, "end_line": 99
    });
    let invalid_req = crate::codereview::rpc::update(
        "invalid-anchor",
        change,
        serde_json::json!({"type": "save_draft", "anchor": invalid, "thread": null, "body": "private", "blocking": true}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(workspace, &invalid_req, crate::codereview::env::BOB, &[])?
            .status,
        400
    );
    Ok(())
}

fn save_private_draft_and_view(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> crate::codereview::env::TestResult<(serde_json::Value, String)> {
    let change = crate::codereview::rpc::create(workspace, fixture, "create")?;
    let change = crate::codereview::rpc::change_after(
        workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "reviewer",
            action: serde_json::json!({
                "type": "set_reviewer",
                "principal": crate::codereview::env::BOB,
                "role": "reviewer"
            }),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let rev = crate::codereview::rpc::field(&change, "/revisions/0/id")?;
    assert_invalid_draft_rejected(fixture, workspace, &change, rev)?;
    let anchor = serde_json::json!({
        "revision": rev, "base_commit": fixture.base, "file": "file.txt",
        "side": "revision", "start_line": 2, "end_line": 2
    });
    let saved_req = crate::codereview::rpc::update(
        "draft",
        &change,
        serde_json::json!({"type": "save_draft", "anchor": anchor, "thread": null, "body": "private reviewer note", "blocking": true}),
    )?;
    let saved = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &saved_req,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    let saved = crate::codereview::rpc::detail(
        workspace,
        crate::codereview::rpc::field(&saved, "/change")?,
        crate::codereview::env::BOB,
        &[],
    )?;
    let change = crate::codereview::rpc::field(&saved, "/change")?.clone();
    let draft = crate::codereview::rpc::text(&saved, "/drafts/0/id")?;
    let view_req = crate::codereview::rpc::global(
        "view",
        serde_json::json!({"type": "save_view", "name": "My queue", "query": {"kind": "awaiting_review", "text": "", "status": "open"}}),
    );
    crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &view_req,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    Ok((change, draft))
}

fn assert_restarted_publish_and_replay(
    restarted: &kiln_web_service::code_review::Workspace,
    request: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let bob_root = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        restarted,
        "/api/code-review?view=awaiting_review",
        crate::codereview::env::BOB,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&bob_root, "/saved_views/0/name")?,
        "My queue"
    );
    let published_receipt = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        restarted,
        request,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    let published = crate::codereview::rpc::detail(
        restarted,
        crate::codereview::rpc::field(&published_receipt, "/change")?,
        crate::codereview::env::BOB,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&published, "/change/threads/0/comments/0/body")?,
        "private reviewer note"
    );
    assert_eq!(
        crate::codereview::rpc::field(&published, "/change/votes/0/value")?,
        "needs_revision"
    );
    assert_eq!(
        crate::codereview::rpc::field(&published, "/drafts")?,
        &serde_json::json!([])
    );
    let author_root = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        restarted,
        "/api/code-review",
        crate::codereview::env::ALICE,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&author_root, "/notifications/0/actor")?,
        crate::codereview::env::BOB
    );
    assert_publish_replay(restarted, request, &published_receipt, &published)
}

fn assert_publish_replay(
    restarted: &kiln_web_service::code_review::Workspace,
    request: &serde_json::Value,
    published_receipt: &serde_json::Value,
    published: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let replayed = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        restarted,
        request,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    assert_eq!(crate::codereview::rpc::field(&replayed, "/replayed")?, true);
    assert_eq!(
        crate::codereview::rpc::field(&replayed, "/change/version")?,
        crate::codereview::rpc::field(published_receipt, "/change/version")?
    );
    let replay_snapshot = crate::codereview::rpc::detail(
        restarted,
        crate::codereview::rpc::field(&replayed, "/change")?,
        crate::codereview::env::BOB,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&replay_snapshot, "/change/threads")?,
        crate::codereview::rpc::field(published, "/change/threads")?
    );
    assert_eq!(
        crate::codereview::rpc::post(restarted, request, crate::codereview::env::ALICE, &[])?
            .status,
        409
    );
    Ok(())
}

#[test]
fn drafts_saved_views_and_notifications_survive_restart_without_cross_principal_disclosure()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let (change, draft) = save_private_draft_and_view(&fixture, &workspace)?;
    let author_view =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&author_view, "/drafts")?,
        &serde_json::json!([])
    );
    let root = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        &workspace,
        "/api/code-review",
        crate::codereview::env::ALICE,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&root, "/saved_views")?,
        &serde_json::json!([])
    );
    let request = crate::codereview::rpc::update(
        "publish",
        &change,
        serde_json::json!({"type": "publish", "draft_ids": [draft], "vote": "needs_revision"}),
    )?;
    drop(workspace);
    let restarted = fixture.workspace()?;
    assert_restarted_publish_and_replay(&restarted, &request)
}
