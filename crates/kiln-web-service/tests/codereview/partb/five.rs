fn assert_profile_schemas_closed(
    fixture: &crate::codereview::env::Fixture,
) -> crate::codereview::env::TestResult {
    let directory = fixture
        .profile
        .database
        .parent()
        .ok_or("profile directory")?;
    let profile_path = directory.join("profile.json");
    std::fs::write(&profile_path, serde_json::to_vec(&fixture.profile)?)?;
    kiln_web_service::code_review::Profile::load(&profile_path)?;
    assert!(!fixture.profile.database.exists());
    for (pointer, key) in [
        ("/policy", "allow_author_approval"),
        ("/provider", "allow_force"),
    ] {
        let mut malformed = serde_json::to_value(&fixture.profile)?;
        malformed
            .pointer_mut(pointer)
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("section object")?
            .insert(key.into(), serde_json::json!(true));
        std::fs::write(&profile_path, serde_json::to_vec(&malformed)?)?;
        assert!(kiln_web_service::code_review::Profile::load(&profile_path).is_err());
    }
    Ok(())
}

fn assert_nested_command_schemas_rejected(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    anchor: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let mut bad_anchor = anchor.clone();
    bad_anchor
        .as_object_mut()
        .ok_or("anchor object")?
        .insert("ci_success".into(), serde_json::json!(true));
    let bad_thread = crate::codereview::rpc::update(
        "nested-anchor",
        change,
        serde_json::json!({"type": "start_thread", "anchor": bad_anchor, "body": "Must not accept authority options", "blocking": true}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(workspace, &bad_thread, crate::codereview::env::BOB, &[])?
            .status,
        400
    );
    let bad_dep = crate::codereview::rpc::update(
        "nested-dependency",
        change,
        serde_json::json!({
            "type": "set_dependencies",
            "dependencies": [{
                "change": crate::codereview::rpc::field(change, "/id")?,
                "revision": crate::codereview::rpc::field(change, "/revisions/0/id")?,
                "ignore_cycle": true
            }]
        }),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(workspace, &bad_dep, crate::codereview::env::ALICE, &[])?
            .status,
        400
    );
    let bad_query = crate::codereview::rpc::global(
        "nested-query",
        serde_json::json!({"type": "save_view", "name": "Leaky query", "query": {"kind": "all", "text": "", "status": null, "include_private": true}}),
    );
    assert_eq!(
        crate::codereview::rpc::post(workspace, &bad_query, crate::codereview::env::BOB, &[])?
            .status,
        400
    );
    Ok(())
}

#[test]
fn nested_policy_provider_anchor_dependency_and_query_schemas_are_closed()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    assert_profile_schemas_closed(&fixture)?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let anchor = serde_json::json!({
        "revision": crate::codereview::rpc::field(&change, "/revisions/0/id")?,
        "base_commit": fixture.base,
        "file": "file.txt",
        "side": "revision",
        "start_line": 2,
        "end_line": 2
    });
    assert_nested_command_schemas_rejected(&workspace, &change, &anchor)?;
    let valid = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "valid-anchor",
            action: serde_json::json!({"type": "start_thread", "anchor": anchor, "body": "Exactly anchored feedback", "blocking": true}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&valid, "/threads/0/anchor/base_commit")?,
        &serde_json::json!(fixture.base)
    );
    let denied = crate::codereview::rpc::post(
        &workspace,
        &crate::codereview::rpc::update(
            "owner-only",
            &valid,
            serde_json::json!({"type": "abandon"}),
        )?,
        crate::codereview::env::BOB,
        &[],
    )?;
    assert_eq!(denied.status, 409);
    assert_eq!(
        crate::codereview::rpc::field(&crate::codereview::rpc::value(&denied)?, "/code")?,
        "forbidden"
    );
    Ok(())
}
