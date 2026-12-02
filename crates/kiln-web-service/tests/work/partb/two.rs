fn check_invalid_queries_and_roles(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    for query in [
        "view=nope",
        "team=x",
        "sort=random",
        "q=a&q=b",
        "q=%0A",
        "q",
    ] {
        let response = super::super::kit::board(workspace, query, alice);
        assert_eq!(response.status, 400, "{query}");
        assert_eq!(
            super::super::helpers::field(&super::super::helpers::body(&response)?, "/code")?,
            "work_query_invalid"
        );
    }
    let posted = workspace.response(
        "POST",
        "/api/work/board",
        b"{}",
        kiln_web_service::engine::Role::Operator,
        alice,
        999,
    );
    assert_eq!(posted.status, 405);
    let worker = workspace.response(
        "GET",
        "/api/work/board",
        &[],
        kiln_web_service::engine::Role::Worker,
        alice,
        999,
    );
    assert_eq!(worker.status, 403);
    let unconfigured = kiln_web_service::work::Workspace::new(None)?;
    assert_eq!(
        super::super::kit::board(&unconfigured, "", alice).status,
        404
    );
    Ok(())
}

// r[verify kiln.work.kanban.projection] r[verify kiln.work.kanban.config.scenario.migration]
#[test]
fn private_views_stay_private_and_old_views_use_default_columns()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let made = super::super::kit::board_fixture(&workspace)?;
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let private_id = super::super::helpers::text(&made.private, "/id")?;
    assert_eq!(made.private.pointer("/fields/view/board"), None);
    let missing = super::super::kit::board(&workspace, &format!("view={private_id}"), bob);
    assert_eq!(missing.status, 404);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&missing)?, "/code")?,
        "work_object_missing"
    );
    let absent = super::super::kit::board(
        &workspace,
        "view=0123456789abcdef0123456789abcdef01234567",
        bob,
    );
    assert_eq!(
        absent.body, missing.body,
        "missing and private are indistinguishable"
    );
    let mine = super::super::helpers::body(&super::super::kit::board(
        &workspace,
        &format!("view={private_id}"),
        alice,
    ))?;
    assert_eq!(
        super::super::helpers::field(&mine, "/view/configured_columns")?,
        false
    );
    assert_eq!(super::super::kit::column_statuses(&mine)?.len(), 9);
    assert_eq!(super::super::helpers::field(&mine, "/matched_issues")?, 3);
    assert_eq!(super::super::helpers::field(&mine, "/list_only")?, 5);
    let not_view = super::super::kit::board(
        &workspace,
        &format!("view={}", super::super::helpers::text(&made.review, "/id")?),
        alice,
    );
    assert_eq!(not_view.status, 404);
    check_invalid_queries_and_roles(&workspace)?;
    Ok(())
}
