const OVERSIZED_ENTRY_BYTES: usize = 262_145;

fn check_comment_authorship(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult<serde_json::Value> {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let root = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "author-root",
            "issue",
            serde_json::json!({"title": "Authorship"}),
        ),
        alice,
        100,
    )?)?;
    let comment_cmd = super::super::helpers::change(
        "author-comment",
        &root,
        serde_json::json!({"type": "comment", "body": "Original", "mentions": []}),
    )?;
    let comment = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &comment_cmd,
        alice,
        200,
    )?)?;
    let change_comment = super::super::helpers::change(
        "foreign-edit",
        &comment,
        serde_json::json!({
            "type": "edit_comment", "comment": "message:author-comment",
            "body": "Forged author", "mentions": []
        }),
    )?;
    assert_eq!(
        super::super::helpers::post(workspace, &change_comment, bob, 300)?.status,
        400
    );
    let valid_edit = super::super::helpers::change(
        "author-edit",
        &comment,
        serde_json::json!({
            "type": "edit_comment", "comment": "message:author-comment",
            "body": "Revised", "mentions": []
        }),
    )?;
    let edited = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &valid_edit,
        alice,
        300,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&edited, "/comments/0/body")?,
        "Revised"
    );
    assert_eq!(
        super::super::helpers::field(&edited, "/comments/0/edited_at_ms")?,
        300
    );
    Ok(edited)
}

fn corrupt_with_oversized_blob(
    fixture: &super::super::helpers::Fixture,
    edited: &serde_json::Value,
    oversized: &[u8],
) -> super::super::helpers::TestResult {
    let repository = fixture.repository()?;
    let target = git2::Oid::from_str(super::super::helpers::text(edited, "/head")?)?;
    let current = repository.find_commit(target)?;
    let mut builder = repository.treebuilder(Some(&current.tree()?))?;
    builder.insert("0", repository.blob(oversized)?, 0o100644)?;
    let tree = repository.find_tree(builder.write()?)?;
    let sig_time = git2::Time::new(super::super::helpers::COMMIT_TIMESTAMP_SECS, 0);
    let signature = git2::Signature::new("Bound fixture", "bound@example.invalid", &sig_time)?;
    let corrupt = repository.commit(
        None,
        &signature,
        &signature,
        "oversized entry",
        &tree,
        &[&current],
    )?;
    let mut refs =
        repository.references_glob("refs/namespaces/*/refs/cobs/xyz.onixresearch.work.issue/*")?;
    refs.next()
        .ok_or("native ref missing")??
        .set_target(corrupt, "bounded corruption")?;
    Ok(())
}

#[test]
fn native_bounds_and_message_authorship_reject_without_changing_accepted_state()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let edited = check_comment_authorship(&workspace)?;
    let oversized = vec![b' '; OVERSIZED_ENTRY_BYTES];
    let op = kiln_web_service::engine::Role::Operator;
    assert_eq!(
        workspace
            .response("POST", "/api/work/commands", &oversized, op, alice, 400)
            .status,
        400
    );
    let malformed = br#"{"request_id":"unknown","object_id":null,"expected_head":null,"action":{"type":"create","kind":"issue","fields":{"title":"Rejected","authority":"operator"}}}"#;
    assert_eq!(
        workspace
            .response("POST", "/api/work/commands", malformed, op, alice, 400)
            .status,
        400
    );
    let observed = super::super::helpers::get(
        &workspace,
        super::super::helpers::text(&edited, "/id")?,
        alice,
    );
    assert_eq!(super::super::helpers::body(&observed)?, edited);
    corrupt_with_oversized_blob(&fixture, &edited, &oversized)?;
    assert_eq!(
        workspace
            .response(
                "GET",
                "/api/work",
                &[],
                kiln_web_service::engine::Role::Viewer,
                alice,
                500
            )
            .status,
        503
    );
    Ok(())
}
