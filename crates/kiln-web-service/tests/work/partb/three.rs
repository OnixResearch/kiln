fn check_move_retry(
    workspace: &kiln_web_service::work::Workspace,
    card: &serde_json::Value,
    command: &serde_json::Value,
    moved: &serde_json::Value,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let moved_id = super::super::helpers::text(moved, "/id")?;
    let retried = super::super::helpers::post(workspace, command, alice, 600)?;
    assert_eq!(retried.status, 200);
    let retried = super::super::helpers::body(&retried)?;
    assert_eq!(super::super::helpers::field(&retried, "/replayed")?, true);
    assert_eq!(
        super::super::helpers::field(&retried, "/object/head")?,
        super::super::helpers::field(moved, "/head")?
    );
    let current =
        super::super::helpers::body(&super::super::helpers::get(workspace, moved_id, alice))?;
    assert_eq!(
        super::super::helpers::field(&current, "/head")?,
        super::super::helpers::field(moved, "/head")?
    );
    let changed = super::super::helpers::post(
        workspace,
        &super::super::helpers::set_status("move-one", card, "backlog")?,
        alice,
        600,
    )?;
    assert_eq!(changed.status, 409);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&changed)?, "/code")?,
        "work_request_conflict"
    );
    Ok(())
}

fn check_move_views_and_rejections(
    workspace: &kiln_web_service::work::Workspace,
    made: &super::super::kit::Board,
    moved: &serde_json::Value,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let view_id = super::super::helpers::text(&made.view, "/id")?;
    let private_id = super::super::helpers::text(&made.private, "/id")?;
    let moved_id = super::super::helpers::text(moved, "/id")?;

    let shared = super::super::helpers::body(&super::super::kit::board(
        workspace,
        &format!("view={view_id}"),
        bob,
    ))?;
    assert_eq!(
        super::super::kit::card_ids(super::super::kit::lane(&shared, "completed")?)?,
        [moved_id]
    );
    assert_eq!(
        super::super::helpers::field(super::super::kit::lane(&shared, "review")?, "/total")?,
        0
    );
    assert_eq!(
        super::super::helpers::field(&shared, "/view/head")?,
        super::super::helpers::field(&made.view, "/head")?
    );
    let private = super::super::helpers::body(&super::super::kit::board(
        workspace,
        &format!("view={private_id}"),
        alice,
    ))?;
    assert_eq!(
        super::super::helpers::field(&private, "/view/head")?,
        super::super::helpers::field(&made.private, "/head")?
    );
    assert!(
        super::super::kit::card_ids(super::super::kit::lane(&private, "completed")?)?
            .contains(&moved_id.to_owned())
    );
    let wrong_team = super::super::helpers::post(
        workspace,
        &super::super::helpers::set_status("move-wrong-team", moved, "deploying")?,
        alice,
        700,
    )?;
    assert_eq!(wrong_team.status, 400);
    let request = super::super::helpers::post(
        workspace,
        &super::super::helpers::set_status("move-request", &made.request, "backlog")?,
        alice,
        700,
    )?;
    assert_eq!(request.status, 400);
    let unchanged =
        super::super::helpers::body(&super::super::helpers::get(workspace, moved_id, alice))?;
    assert_eq!(
        super::super::helpers::field(&unchanged, "/head")?,
        super::super::helpers::field(moved, "/head")?
    );
    Ok(())
}

// r[verify kiln.work.kanban.move] r[verify kiln.work.kanban.move.scenario.retry]
#[test]
fn moving_a_card_writes_one_issue_status_operation_seen_by_every_view()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let made = super::super::kit::board_fixture(&workspace)?;
    let alice = super::super::helpers::ALICE;
    let view_id = super::super::helpers::text(&made.view, "/id")?;
    let before = super::super::helpers::body(&super::super::kit::board(
        &workspace,
        &format!("view={view_id}"),
        alice,
    ))?;
    let card =
        super::super::helpers::field(super::super::kit::lane(&before, "review")?, "/cards/0")?
            .clone();
    let command = super::super::helpers::set_status("move-one", &card, "completed")?;
    let moved = super::super::helpers::accepted(super::super::helpers::post(
        &workspace, &command, alice, 500,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&moved, "/fields/status")?,
        "completed"
    );
    assert_eq!(
        super::super::helpers::field(&moved, "/fields/title")?,
        "Review docs"
    );
    assert_eq!(
        super::super::helpers::field(&moved, "/fields/team")?,
        super::super::helpers::field(&made.alpha, "/id")?
    );
    let repository = fixture.repository()?;
    let head = repository.find_commit(git2::Oid::from_str(super::super::helpers::text(
        &moved, "/head",
    )?)?)?;
    assert_eq!(head.parent_count(), 1);
    assert_eq!(
        head.parent_id(0)?.to_string(),
        super::super::helpers::text(&card, "/head")?
    );
    check_move_retry(&workspace, &card, &command, &moved)?;
    check_move_views_and_rejections(&workspace, &made, &moved)?;
    Ok(())
}
