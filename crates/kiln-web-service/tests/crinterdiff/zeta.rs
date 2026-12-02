const CHANGE_X: &str = "wnloytsvxwxwxtpqyuwxutmotlmslszv";
const CHANGE_Y: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";

struct StackSetup {
    id: String,
    r1: String,
    r2: String,
    y1: git2::Oid,
    y2: git2::Oid,
}

fn build_rebased_stack(
    fixture: &super::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> super::env::TestResult<StackSetup> {
    let repo = &fixture.repository;
    let base = fixture.base1;
    let x1 = super::env::change_commit(
        repo,
        base,
        &[
            ("file.txt", &super::env::lines(&[])),
            ("other.txt", "target\n"),
            ("lib.rs", super::env::LIB_BASE),
            ("x.txt", "x\n"),
        ],
        CHANGE_X,
    )?;
    let y1 = super::env::change_commit(
        repo,
        x1,
        &[
            ("file.txt", &super::env::lines(&[])),
            ("other.txt", "target\n"),
            ("lib.rs", super::env::LIB_BASE),
            ("x.txt", "x\n"),
            ("y.txt", "y\n"),
        ],
        CHANGE_Y,
    )?;
    let created = super::rpc::ok(super::rpc::post(
        workspace,
        &serde_json::json!({
            "request_id": "create",
            "change_id": null,
            "expected_version": null,
            "action": {
                "type": "create",
                "commit": y1.to_string(),
                "target_ref": super::env::MAIN,
                "title": "Stack",
                "description": "",
                "wip": false
            }
        }),
        super::env::ALICE,
    )?)?;
    let id = super::rpc::str_at(&created, "/change/id")?;
    let y2 = rebase_stack_commits(fixture)?;
    super::rpc::ok(super::rpc::act(
        workspace,
        &id,
        "upload",
        super::env::ALICE,
        serde_json::json!({"type": "upload", "commit": y2.to_string()}),
    )?)?;
    let revisions = super::rpc::at(
        &super::rpc::detail(workspace, &id, super::env::ALICE)?,
        "/change/revisions",
    );
    let r1 = super::rpc::str_at(&revisions, "/0/id")?;
    let r2 = super::rpc::str_at(&revisions, "/1/id")?;
    Ok(StackSetup { id, r1, r2, y1, y2 })
}

fn rebase_stack_commits(fixture: &super::env::Fixture) -> super::env::TestResult<git2::Oid> {
    let repo = &fixture.repository;
    let base2 = super::env::commit(
        repo,
        Some(fixture.base1),
        &[
            ("file.txt", &super::env::lines(&[])),
            ("other.txt", "moved\n"),
            ("lib.rs", super::env::LIB_BASE),
        ],
    )?;
    fixture.move_main(base2)?;
    let x2 = super::env::change_commit(
        repo,
        base2,
        &[
            ("file.txt", &super::env::lines(&[])),
            ("other.txt", "moved\n"),
            ("lib.rs", super::env::LIB_BASE),
            ("x.txt", "x\n"),
        ],
        CHANGE_X,
    )?;
    super::env::change_commit(
        repo,
        x2,
        &[
            ("file.txt", &super::env::lines(&[])),
            ("other.txt", "moved\n"),
            ("lib.rs", super::env::LIB_BASE),
            ("x.txt", "x\n"),
            ("y.txt", "y edited\n"),
        ],
        CHANGE_Y,
    )
}

fn assert_unchanged_and_missing_change_ids(
    workspace: &kiln_web_service::code_review::Workspace,
    stack: &StackSetup,
    narrowed: &serde_json::Value,
) -> super::env::TestResult {
    let unchanged = super::rpc::ok(super::rpc::diff(
        workspace,
        &stack.id,
        super::env::BOB,
        &format!(
            "revision={}&interdiff={}&change={CHANGE_X}",
            stack.r2, stack.r1
        ),
    ))?;
    assert_eq!(
        super::rpc::at(&unchanged, "/interdiff/status"),
        serde_json::json!("exact")
    );
    assert!(super::rpc::changed(&unchanged).is_empty());
    let ids: Vec<_> = narrowed
        .pointer("/revision_commits/commits")
        .and_then(serde_json::Value::as_array)
        .ok_or("commits")?
        .iter()
        .map(|c| super::rpc::at(c, "/change_id"))
        .collect();
    assert_eq!(
        ids,
        vec![serde_json::json!(CHANGE_X), serde_json::json!(CHANGE_Y)]
    );
    let missing = super::rpc::ok(super::rpc::diff(
        workspace,
        &stack.id,
        super::env::BOB,
        &format!(
            "revision={}&interdiff={}&change=mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm",
            stack.r2, stack.r1
        ),
    ))?;
    assert_eq!(
        (
            &super::rpc::at(&missing, "/interdiff/reason"),
            &super::rpc::at(&missing, "/interdiff/fallback")
        ),
        (
            &serde_json::json!("change_missing"),
            &serde_json::json!("exact_commit_comparison")
        )
    );
    Ok(())
}

// r[verify kiln.review.interdiff.scenario.narrowed]
#[test]
fn narrowed_interdiff_shows_only_that_changes_delta() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let stack = build_rebased_stack(&fixture, &workspace)?;
    let narrowed = super::rpc::ok(super::rpc::diff(
        &workspace,
        &stack.id,
        super::env::BOB,
        &format!(
            "revision={}&interdiff={}&change={CHANGE_Y}",
            stack.r2, stack.r1
        ),
    ))?;
    assert_eq!(
        super::rpc::at(&narrowed, "/interdiff/status"),
        serde_json::json!("exact")
    );
    assert_eq!(
        super::rpc::at(&narrowed, "/interdiff/change"),
        serde_json::json!(CHANGE_Y)
    );
    assert_eq!(
        (
            &super::rpc::at(&narrowed, "/old_commit"),
            &super::rpc::at(&narrowed, "/new_commit")
        ),
        (
            &serde_json::json!(stack.y1.to_string()),
            &serde_json::json!(stack.y2.to_string())
        )
    );
    assert_eq!(
        super::rpc::changed(&narrowed),
        vec!["y.txt:deletion:y", "y.txt:addition:y edited"]
    );
    assert_unchanged_and_missing_change_ids(&workspace, &stack, &narrowed)
}
