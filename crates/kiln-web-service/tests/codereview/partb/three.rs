fn create_suggestion_thread(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
) -> crate::codereview::env::TestResult<(serde_json::Value, String)> {
    let revision = crate::codereview::rpc::field(change, "/revisions/0")?;
    let anchor = serde_json::json!({
        "revision": crate::codereview::rpc::field(revision, "/id")?,
        "base_commit": crate::codereview::rpc::field(revision, "/base")?,
        "file": "file.txt",
        "side": "revision",
        "start_line": 2,
        "end_line": 2
    });
    let change = crate::codereview::rpc::change_after(
        workspace,
        change,
        crate::codereview::rpc::Step {
            request: "suggest-thread",
            action: serde_json::json!({
                "type": "start_thread",
                "anchor": anchor,
                "body": "```suggestion\nreplacement\n```",
                "blocking": false
            }),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    let thread = crate::codereview::rpc::text(&change, "/threads/0/id")?;
    Ok((change, thread))
}

fn assert_applied_suggestion_commit(
    fixture: &crate::codereview::env::Fixture,
    updated: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let result = crate::codereview::rpc::text(updated, "/change/revisions/1/commit")?;
    assert_ne!(result, fixture.first);
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    let commit = repository.find_commit(git2::Oid::from_str(&result)?)?;
    assert_eq!(commit.parent_id(0)?.to_string(), fixture.first);
    let blob = commit
        .tree()?
        .get_path(std::path::Path::new("file.txt"))?
        .id();
    assert_eq!(repository.find_blob(blob)?.content(), b"one\nreplacement\n");
    assert!(
        crate::codereview::rpc::field(updated, "/checklist/items")?
            .as_array()
            .ok_or("items")?
            .iter()
            .any(|item| {
                item.get("key") == Some(&serde_json::json!("approvals"))
                    && item.get("satisfied") == Some(&serde_json::json!(false))
            })
    );
    Ok(())
}

// r[verify kiln.review.parity.ergonomics]
#[test]
fn published_suggestion_creates_exact_revision_invalidates_approval_and_replays()
-> crate::codereview::env::TestResult {
    let mut fixture = crate::codereview::env::Fixture::new()?;
    fixture
        .profile
        .provider
        .capabilities
        .push(kiln_provider_api::change_review::ReviewCapability::ApplySuggestions);
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    let (change, thread) = create_suggestion_thread(&workspace, &change)?;
    let request = crate::codereview::rpc::update(
        "apply-suggestion",
        &change,
        serde_json::json!({"type": "apply_suggestions", "thread_ids": [thread]}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &request, crate::codereview::env::BOB, &[])?
            .status,
        403
    );
    let receipt = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &request,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let updated = crate::codereview::rpc::detail(
        &workspace,
        crate::codereview::rpc::field(&receipt, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert_applied_suggestion_commit(&fixture, &updated)?;
    let replay = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &request,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    assert_eq!(
        crate::codereview::rpc::field(&replay, "/change")?,
        crate::codereview::rpc::field(&receipt, "/change")?
    );
    let current = crate::codereview::rpc::field(&updated, "/change")?;
    let old_req = crate::codereview::rpc::update(
        "old-suggestion",
        current,
        serde_json::json!({"type": "apply_suggestions", "thread_ids": [thread]}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &old_req, crate::codereview::env::ALICE, &[])?
            .status,
        409
    );
    Ok(())
}

fn assert_owner_item_unsatisfied(detail: &serde_json::Value) -> crate::codereview::env::TestResult {
    assert!(
        crate::codereview::rpc::field(detail, "/checklist/items")?
            .as_array()
            .ok_or("items")?
            .iter()
            .any(|item| {
                item.get("key") == Some(&serde_json::json!("owner:files"))
                    && item.get("satisfied") == Some(&serde_json::json!(false))
            })
    );
    Ok(())
}

// r[verify kiln.review.parity.ownership]
#[test]
fn path_owner_auto_request_is_enforced_by_real_service_source_observations()
-> crate::codereview::env::TestResult {
    let mut fixture = crate::codereview::env::Fixture::new()?;
    fixture.profile.policy.ownership = serde_json::from_value(serde_json::json!({
        "teams": {"maintainers": [crate::codereview::env::BOB]},
        "rules": [{
            "id": "files",
            "paths": ["*.txt"],
            "owners": [],
            "teams": ["maintainers"],
            "target_refs": [crate::codereview::env::MAIN]
        }]
    }))?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "owned-create")?;
    assert_eq!(
        crate::codereview::rpc::field(&change, "/reviewers")?.get(crate::codereview::env::BOB),
        Some(&serde_json::json!("reviewer"))
    );
    let ci = [fixture.ci(&fixture.first, 1, true)];
    let before =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &ci)?;
    assert_owner_item_unsatisfied(&before)?;
    let approved = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "owner-vote",
            action: serde_json::json!({"type": "vote", "value": "approve"}),
            actor: crate::codereview::env::BOB,
            ci: &ci,
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(
            &crate::codereview::rpc::detail(
                &workspace,
                &approved,
                crate::codereview::env::ALICE,
                &ci,
            )?,
            "/checklist/ready",
        )?,
        true
    );
    let changed = crate::codereview::rpc::change_after(
        &workspace,
        &approved,
        crate::codereview::rpc::Step {
            request: "owner-new-revision",
            action: serde_json::json!({"type": "upload", "commit": fixture.second}),
            actor: crate::codereview::env::ALICE,
            ci: &ci,
        },
    )?;
    let after = crate::codereview::rpc::detail(
        &workspace,
        &changed,
        crate::codereview::env::ALICE,
        &[fixture.ci(&fixture.second, 2, true)],
    )?;
    assert_owner_item_unsatisfied(&after)
}
