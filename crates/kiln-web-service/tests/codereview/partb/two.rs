#[test]
fn reviewed_file_preferences_are_private_and_new_revision_invalidates_them()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let marked = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "mark",
            action: serde_json::json!({"type": "mark_reviewed", "file": "file.txt", "reviewed": true}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    // r[verify kiln.review.hunks] File-level "mark all" writes private hunk markers.
    assert_eq!(
        crate::codereview::rpc::field(&marked, "/reviewed_hunks/0/actor")?,
        crate::codereview::env::BOB
    );
    assert_eq!(
        crate::codereview::rpc::field(&marked, "/reviewed")?,
        &serde_json::json!([])
    );
    let author =
        crate::codereview::rpc::detail(&workspace, &marked, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&author, "/change/reviewed_hunks")?,
        &serde_json::json!([])
    );
    let reviewer =
        crate::codereview::rpc::detail(&workspace, &marked, crate::codereview::env::BOB, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&reviewer, "/change/reviewed_hunks/0/file")?,
        "file.txt"
    );
    let uploaded = crate::codereview::rpc::change_after(
        &workspace,
        &marked,
        crate::codereview::rpc::Step {
            request: "upload",
            action: serde_json::json!({"type": "upload", "commit": fixture.second}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let reviewer =
        crate::codereview::rpc::detail(&workspace, &uploaded, crate::codereview::env::BOB, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&reviewer, "/change/reviewed_hunks")?,
        &serde_json::json!([])
    );
    Ok(())
}

#[test]
fn detail_ci_runs_are_exact_source_sorted_bounded_and_not_browser_assertions()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let mut facts: Vec<_> = (1..=30)
        .map(|ordinal| fixture.ci(&fixture.first, ordinal, ordinal % 2 == 0))
        .collect();
    let mut partial = fixture.ci(&fixture.first, 31, false);
    partial.full_run = false;
    facts.push(partial);
    let mut dirty = fixture.ci(&fixture.first, 32, false);
    dirty.clean = false;
    facts.push(dirty);
    let mut foreign = fixture.ci(&fixture.first, 33, true);
    foreign.repository = "foreign".into();
    facts.push(foreign);
    facts.push(fixture.ci(&fixture.second, 34, true));
    facts.reverse();
    let snapshot =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::BOB, &facts)?;
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/ci_runs_total")?,
        &serde_json::json!(32)
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/ci_runs_truncated")?,
        true
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/ci_runs/0/ordinal")?,
        &serde_json::json!(32)
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/ci_runs/0/clean")?,
        false
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/ci_runs/1/full_run")?,
        false
    );
    let runs = crate::codereview::rpc::field(&snapshot, "/ci_runs")?
        .as_array()
        .ok_or("CI runs array")?;
    assert_eq!(runs.len(), 25);
    assert!(runs.iter().all(|run| {
        run.get("repository").and_then(serde_json::Value::as_str)
            == Some(fixture.profile.provider.repository_id.as_str())
    }));
    assert!(runs.iter().all(|run| {
        run.get("revision").and_then(serde_json::Value::as_str) == Some(fixture.first.as_str())
    }));
    let request = crate::codereview::rpc::update(
        "browser-ci",
        &change,
        serde_json::json!({"type": "prepare_submit", "ci_runs": [fixture.ci(&fixture.first, 99, true)]}),
    )?;
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &request, crate::codereview::env::CAROL, &[])?
            .status,
        400
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    Ok(())
}

fn fetch_root(
    workspace: &kiln_web_service::code_review::Workspace,
    actor: &str,
) -> crate::codereview::env::TestResult<serde_json::Value> {
    crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        workspace,
        "/api/code-review",
        actor,
        &[],
    ))
}

fn post_ok(
    workspace: &kiln_web_service::code_review::Workspace,
    request: &serde_json::Value,
    actor: &str,
) -> crate::codereview::env::TestResult<serde_json::Value> {
    crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        request,
        actor,
        &[],
    )?)
}

#[test]
fn idempotency_and_private_query_namespaces_are_per_authenticated_principal()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let request = crate::codereview::rpc::global(
        "same-key",
        serde_json::json!({
            "type": "save_view",
            "name": "Private owned view",
            "query": {"kind": "all", "text": "review", "status": null}
        }),
    );
    post_ok(&workspace, &request, crate::codereview::env::ALICE)?;
    post_ok(&workspace, &request, crate::codereview::env::BOB)?;
    let alice = fetch_root(&workspace, crate::codereview::env::ALICE)?;
    let bob = fetch_root(&workspace, crate::codereview::env::BOB)?;
    assert_ne!(
        crate::codereview::rpc::field(&alice, "/saved_views/0/id")?,
        crate::codereview::rpc::field(&bob, "/saved_views/0/id")?
    );
    let replayed = post_ok(&workspace, &request, crate::codereview::env::BOB)?;
    assert_eq!(crate::codereview::rpc::field(&replayed, "/replayed")?, true);
    let deleted = crate::codereview::rpc::global(
        "delete-own-view",
        serde_json::json!({
            "type": "delete_view",
            "id": crate::codereview::rpc::field(&alice, "/saved_views/0/id")?
        }),
    );
    assert_eq!(
        crate::codereview::rpc::post(&workspace, &deleted, crate::codereview::env::BOB, &[])?
            .status,
        409
    );
    post_ok(&workspace, &deleted, crate::codereview::env::ALICE)?;
    let alice = fetch_root(&workspace, crate::codereview::env::ALICE)?;
    assert_eq!(
        crate::codereview::rpc::field(&alice, "/saved_views")?,
        &serde_json::json!([])
    );
    let bob = fetch_root(&workspace, crate::codereview::env::BOB)?;
    assert_eq!(
        crate::codereview::rpc::field(&bob, "/saved_views/0/name")?,
        "Private owned view"
    );
    Ok(())
}
