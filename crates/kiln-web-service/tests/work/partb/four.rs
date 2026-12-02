fn check_view_edit_guards(
    workspace: &kiln_web_service::work::Workspace,
    made: &super::super::kit::Board,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let mut fields = super::super::helpers::field(&made.private, "/fields")?.clone();
    super::super::helpers::set(
        &mut fields,
        "/view/board",
        serde_json::json!({"columns": ["backlog"]}),
    )?;
    let hidden = super::super::helpers::post(
        workspace,
        &super::super::helpers::change(
            "bob-edits-private",
            &made.private,
            serde_json::json!({"type": "edit", "fields": fields}),
        )?,
        bob,
        500,
    )?;
    assert_eq!(hidden.status, 404);

    let mut shared = super::super::helpers::field(&made.private, "/fields")?.clone();
    super::super::helpers::set(&mut shared, "/view/shared", serde_json::json!(true))?;
    super::super::helpers::set(
        &mut shared,
        "/view/board",
        serde_json::json!({"columns": ["backlog"]}),
    )?;
    let exposed = super::super::helpers::post(
        workspace,
        &super::super::helpers::change(
            "share-private",
            &made.private,
            serde_json::json!({"type": "edit", "fields": shared}),
        )?,
        alice,
        500,
    )?;
    assert_eq!(exposed.status, 400);

    let mut undefined = super::super::helpers::field(&made.view, "/fields")?.clone();
    super::super::helpers::set(
        &mut undefined,
        "/view/board",
        serde_json::json!({"columns": ["backlog", "nonexistent"]}),
    )?;
    let rejected = super::super::helpers::post(
        workspace,
        &super::super::helpers::change(
            "undefined-column",
            &made.view,
            serde_json::json!({"type": "edit", "fields": undefined}),
        )?,
        alice,
        500,
    )?;
    assert_eq!(rejected.status, 400);
    Ok(())
}

// r[verify kiln.work.kanban.move] r[verify kiln.work.kanban.projection]
#[test]
fn board_configuration_and_moves_keep_existing_write_authority() -> super::super::helpers::TestResult
{
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let made = super::super::kit::board_fixture(&workspace)?;
    let alice = super::super::helpers::ALICE;
    let command = super::super::helpers::set_status("move-denied", &made.review, "completed")?;
    let outsider = "local:outsider";
    assert_eq!(
        super::super::kit::board(&workspace, "", outsider).status,
        200
    );
    assert_eq!(
        super::super::helpers::field(
            &super::super::helpers::body(&super::super::kit::board(&workspace, "", outsider))?,
            "/can_write"
        )?,
        false
    );
    let denied = super::super::helpers::post(&workspace, &command, outsider, 500)?;
    assert_eq!(denied.status, 403);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&denied)?, "/code")?,
        "work_write_denied"
    );
    let worker = workspace.response(
        "POST",
        "/api/work/commands",
        &serde_json::to_vec(&command)?,
        kiln_web_service::engine::Role::Worker,
        alice,
        500,
    );
    assert_eq!(worker.status, 403);
    check_view_edit_guards(&workspace, &made)?;
    let unchanged = super::super::helpers::body(&super::super::helpers::get(
        &workspace,
        super::super::helpers::text(&made.view, "/id")?,
        alice,
    ))?;
    assert_eq!(
        super::super::helpers::field(&unchanged, "/head")?,
        super::super::helpers::field(&made.view, "/head")?
    );
    let issue = super::super::helpers::body(&super::super::helpers::get(
        &workspace,
        super::super::helpers::text(&made.review, "/id")?,
        alice,
    ))?;
    assert_eq!(
        super::super::helpers::field(&issue, "/fields/status")?,
        "review"
    );
    Ok(())
}
