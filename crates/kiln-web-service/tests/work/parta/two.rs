fn check_private_hiding(
    workspace: &kiln_web_service::work::Workspace,
    private: &serde_json::Value,
    private_view: &serde_json::Value,
) -> super::super::helpers::TestResult<String> {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let id = super::super::helpers::text(private, "/id")?.to_owned();
    assert_eq!(
        super::super::helpers::get(workspace, &id, alice).status,
        200
    );
    let hidden = super::super::helpers::get(workspace, &id, bob);
    let missing =
        super::super::helpers::get(workspace, "0000000000000000000000000000000000000000", bob);
    assert_eq!(hidden.status, 404);
    assert_eq!(hidden.body, missing.body);
    let view_id = super::super::helpers::text(private_view, "/id")?;
    assert_eq!(
        super::super::helpers::get(workspace, view_id, bob).status,
        404
    );
    let listing = workspace.response(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        bob,
        200,
    );
    assert_eq!(listing.status, 200);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&listing)?, "/objects")?,
        &serde_json::json!([])
    );
    assert!(!String::from_utf8_lossy(&listing.body).contains("private needle"));
    let edit = super::super::helpers::change(
        "intrusion",
        private,
        serde_json::json!({"type": "comment", "body": "Intrude", "mentions": []}),
    )?;
    assert_eq!(
        super::super::helpers::post(workspace, &edit, bob, 200)?.status,
        404
    );
    Ok(id)
}

fn check_role_denials(
    workspace: &kiln_web_service::work::Workspace,
    id: &str,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let request = serde_json::to_vec(&super::super::helpers::create(
        "role-denied",
        "issue",
        serde_json::json!({"title": "Denied"}),
    ))?;
    for role in [
        kiln_web_service::engine::Role::Viewer,
        kiln_web_service::engine::Role::Operator,
    ] {
        let resp = workspace.response(
            "POST",
            "/api/work/commands",
            &request,
            role,
            "local:outsider",
            200,
        );
        assert_eq!(resp.status, 403);
    }
    let worker = kiln_web_service::engine::Role::Worker;
    assert_eq!(
        workspace
            .response("GET", "/api/work", &[], worker, alice, 200)
            .status,
        403
    );
    assert_eq!(
        workspace
            .response(
                "GET",
                &format!("/api/work/objects/{id}"),
                &[],
                worker,
                alice,
                200
            )
            .status,
        403
    );
    Ok(())
}

fn check_viewer_collaborator(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let public = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "viewer-collaboration",
            "issue",
            serde_json::json!({"title": "Independent work permission"}),
        ),
        alice,
        210,
    )?)?;
    let comment_cmd = super::super::helpers::change(
        "viewer-comment",
        &public,
        serde_json::json!({"type": "comment", "body": "Work-only collaborator", "mentions": []}),
    )?;
    let collaborated = super::super::helpers::accepted(workspace.response(
        "POST",
        "/api/work/commands",
        &serde_json::to_vec(&comment_cmd)?,
        kiln_web_service::engine::Role::Viewer,
        bob,
        220,
    ))?;
    assert_eq!(
        super::super::helpers::field(&collaborated, "/comments/0/author")?,
        bob
    );
    let viewer = kiln_web_service::engine::Role::Viewer;
    let bob_view = workspace.response("GET", "/api/work", &[], viewer, bob, 230);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&bob_view)?, "/can_write")?,
        true
    );
    let out_view = workspace.response("GET", "/api/work", &[], viewer, "local:outsider", 230);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&out_view)?, "/can_write")?,
        false
    );
    Ok(())
}

#[test]
fn private_objects_hide_existence_and_work_authority_is_independently_admitted()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let private = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "private-personal",
            "personal",
            serde_json::json!({
                "title": "Only Alice",
                "personal": {"watched": [], "read": {}, "favorites": [], "reminders": {}}
            }),
        ),
        alice,
        100,
    )?)?;
    let private_view = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "private-view",
            "view",
            serde_json::json!({
                "title": "Secret filter",
                "view": {
                    "filters": {"q": "private needle"},
                    "sort": "updated",
                    "group_by": "status",
                    "layout": "list",
                    "shared": false
                }
            }),
        ),
        alice,
        110,
    )?)?;
    let id = check_private_hiding(&workspace, &private, &private_view)?;
    check_role_denials(&workspace, &id)?;
    check_viewer_collaborator(&workspace)?;
    Ok(())
}
