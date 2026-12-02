fn check_shared_columns(
    shared: &serde_json::Value,
    made: &super::super::kit::Board,
    view_id: &str,
) -> super::super::helpers::TestResult {
    let bob = super::super::helpers::BOB;
    assert_eq!(
        super::super::helpers::field(shared, "/schema")?,
        "kiln.work.board.v1"
    );
    assert_eq!(super::super::helpers::field(shared, "/principal")?, bob);
    assert_eq!(super::super::helpers::field(shared, "/view/id")?, view_id);
    assert_eq!(
        super::super::helpers::field(shared, "/view/head")?,
        super::super::helpers::field(&made.view, "/head")?
    );
    assert_eq!(
        super::super::helpers::field(shared, "/view/configured_columns")?,
        true
    );
    assert_eq!(
        super::super::kit::column_statuses(shared)?,
        ["triage", "backlog", "review", "completed"]
    );
    assert_eq!(
        super::super::helpers::field(super::super::kit::lane(shared, "triage")?, "/total")?,
        0
    );
    assert_eq!(
        super::super::helpers::field(super::super::kit::lane(shared, "completed")?, "/total")?,
        0
    );
    assert_eq!(
        super::super::helpers::field(super::super::kit::lane(shared, "review")?, "/teams/0")?,
        super::super::helpers::field(&made.alpha, "/id")?
    );
    assert_eq!(
        super::super::kit::card_ids(super::super::kit::lane(shared, "review")?)?,
        [super::super::helpers::text(&made.review, "/id")?]
    );
    Ok(())
}

fn check_list_eligibility(
    workspace: &kiln_web_service::work::Workspace,
    shared: &serde_json::Value,
    made: &super::super::kit::Board,
) -> super::super::helpers::TestResult {
    let bob = super::super::helpers::BOB;
    let listing = super::super::helpers::body(&workspace.response(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        bob,
        999,
    ))?;
    let alpha_id = super::super::helpers::field(&made.alpha, "/id")?;
    let objects = super::super::helpers::field(&listing, "/objects")?
        .as_array()
        .ok_or("objects missing")?;
    let mut expected = Vec::with_capacity(objects.len());
    for record in objects {
        if super::super::helpers::field(record, "/kind")? == "issue"
            && record.pointer("/fields/team") == Some(alpha_id)
        {
            expected.push(super::super::helpers::text(record, "/id")?.to_owned());
        }
    }
    expected.sort();
    let columns = super::super::helpers::field(shared, "/columns")?
        .as_array()
        .ok_or("columns missing")?;
    let mut shown = Vec::with_capacity(objects.len());
    for col in columns {
        let ids = super::super::kit::card_ids(col)?;
        if shown.len().saturating_add(ids.len()) > objects.len() {
            return Err("board card count exceeded listing size".into());
        }
        shown.extend(ids);
    }
    shown.sort();
    assert_eq!(shown, expected);
    assert_eq!(super::super::helpers::field(shared, "/matched_issues")?, 2);
    assert_eq!(super::super::helpers::field(shared, "/complete")?, true);
    assert_eq!(super::super::helpers::field(shared, "/filtered")?, true);
    assert_eq!(super::super::helpers::field(shared, "/object_limit")?, 1024);
    assert!(
        super::super::helpers::field(shared, "/non_claims/2")?
            .as_str()
            .is_some_and(|claim| claim.contains("no execution lease"))
    );
    Ok(())
}

fn check_narrowed_and_unsaved(
    workspace: &kiln_web_service::work::Workspace,
    view_id: &str,
) -> super::super::helpers::TestResult {
    let bob = super::super::helpers::BOB;
    let narrowed = super::super::helpers::body(&super::super::kit::board(
        workspace,
        &format!("view={view_id}&status=review&sort=updated"),
        bob,
    ))?;
    assert_eq!(
        super::super::helpers::field(&narrowed, "/matched_issues")?,
        1
    );
    assert_eq!(super::super::helpers::field(&narrowed, "/sort")?, "updated");
    let unsaved = super::super::helpers::body(&super::super::kit::board(workspace, "", bob))?;
    assert_eq!(
        super::super::helpers::field(&unsaved, "/view")?,
        &serde_json::Value::Null
    );
    assert_eq!(
        super::super::helpers::field(&unsaved, "/matched_issues")?,
        3
    );
    assert_eq!(super::super::helpers::field(&unsaved, "/list_only")?, 1);
    assert_eq!(
        super::super::kit::column_statuses(&unsaved)?,
        [
            "triage",
            "backlog",
            "started",
            "review",
            "deploying",
            "completed",
            "cancelled",
            "snoozed",
            "duplicate"
        ]
    );
    Ok(())
}

// r[verify kiln.work.kanban.config] r[verify kiln.work.kanban.columns] r[verify kiln.work.kanban.projection]
// r[verify kiln.work.kanban.boundary]
#[test]
fn kanban_view_survives_restart_is_shared_and_shows_the_list_eligible_issues()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let made = super::super::kit::board_fixture(&fixture.workspace()?)?;
    let view_id = super::super::helpers::text(&made.view, "/id")?;
    let workspace = fixture.workspace()?;
    let shared = super::super::helpers::body(&super::super::kit::board(
        &workspace,
        &format!("view={view_id}"),
        super::super::helpers::BOB,
    ))?;
    check_shared_columns(&shared, &made, view_id)?;
    check_list_eligibility(&workspace, &shared, &made)?;
    check_narrowed_and_unsaved(&workspace, view_id)?;
    Ok(())
}
