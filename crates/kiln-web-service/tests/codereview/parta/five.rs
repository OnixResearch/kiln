fn add_and_resolve_blocking_thread(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    ci: &kiln_review_core::change_review::CiFact,
) -> crate::codereview::env::TestResult<serde_json::Value> {
    let change = crate::codereview::rpc::change_after(
        workspace,
        change,
        crate::codereview::rpc::Step {
            request: "thread",
            action: serde_json::json!({
                "type": "start_thread",
                "anchor": {
                    "revision": crate::codereview::rpc::field(change, "/revisions/0/id")?,
                    "base_commit": fixture.base,
                    "file": "file.txt",
                    "side": "revision",
                    "start_line": 2,
                    "end_line": 2
                },
                "body": "Must fix",
                "blocking": true
            }),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "blocked",
                &change,
                serde_json::json!({"type": "prepare_submit"}),
            )?,
            crate::codereview::env::CAROL,
            std::slice::from_ref(ci),
        )?
        .status,
        409
    );
    let thread = crate::codereview::rpc::text(&change, "/threads/0/id")?;
    crate::codereview::rpc::change_after(
        workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "resolve",
            action: serde_json::json!({"type": "resolve", "thread": thread, "resolved": true}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )
}

#[test]
fn blocking_threads_self_votes_and_missing_provider_capabilities_block_effects()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    assert_eq!(
        crate::codereview::rpc::post(
            &workspace,
            &crate::codereview::rpc::update(
                "self-vote",
                &change,
                serde_json::json!({"type": "vote", "value": "approve"}),
            )?,
            crate::codereview::env::ALICE,
            &[],
        )?
        .status,
        409
    );
    let ci = fixture.ci(&fixture.first, 1, true);
    let change = add_and_resolve_blocking_thread(&fixture, &workspace, &change, &ci)?;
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
    let mut disabled = fixture.profile.clone();
    disabled
        .provider
        .capabilities
        .retain(|cap| *cap != kiln_provider_api::change_review::ReviewCapability::Submit);
    let disabled = kiln_web_service::code_review::Workspace::new(Some(disabled))?;
    let request = crate::codereview::rpc::update(
        "denied-submit",
        &change,
        serde_json::json!({
            "type": "submit",
            "candidate_id": crate::codereview::rpc::field(&change, "/candidate/id")?
        }),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(
            &disabled,
            &request,
            crate::codereview::env::CAROL,
            std::slice::from_ref(&ci),
        )?
        .status,
        403
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    Ok(())
}
