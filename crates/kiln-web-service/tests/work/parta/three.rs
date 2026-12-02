fn fields_for_kind(kind: &str) -> super::super::helpers::TestResult<serde_json::Value> {
    let mut fields = serde_json::json!({"title": format!("Native {kind}")});
    if kind == "view" {
        fields
            .as_object_mut()
            .ok_or("fixture object absent")?
            .insert(
                "view".into(),
                serde_json::json!({
                    "filters": {},
                    "sort": "updated",
                    "group_by": "none",
                    "layout": "board",
                    "shared": true
                }),
            );
    }
    if kind == "personal" {
        fields
            .as_object_mut()
            .ok_or("fixture object absent")?
            .insert(
                "personal".into(),
                serde_json::json!({"watched": [], "read": {}, "favorites": [], "reminders": {}}),
            );
    }
    if kind == "request" {
        let obj = fields.as_object_mut().ok_or("fixture object absent")?;
        obj.insert("customer".into(), serde_json::json!("Customer"));
        obj.insert(
            "source_url".into(),
            serde_json::json!("https://example.invalid/request/1"),
        );
    }
    Ok(fields)
}

fn check_editing_preserves_discussion(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let issue = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create("editable", "issue", serde_json::json!({"title": "Before"})),
        alice,
        200,
    )?)?;
    let comment_cmd = super::super::helpers::change(
        "discussion",
        &issue,
        serde_json::json!({"type": "comment", "body": "Retain me", "mentions": []}),
    )?;
    let discussion = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &comment_cmd,
        alice,
        250,
    )?)?;
    let mut fields = super::super::helpers::field(&discussion, "/fields")?.clone();
    let obj = fields.as_object_mut().ok_or("fixture object absent")?;
    obj.insert("title".into(), serde_json::json!("After"));
    obj.insert("status".into(), serde_json::json!("started"));
    let edit_cmd = super::super::helpers::change(
        "edit",
        &discussion,
        serde_json::json!({"type": "edit", "fields": fields}),
    )?;
    let edited = super::super::helpers::accepted(super::super::helpers::post(
        workspace, &edit_cmd, alice, 300,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&edited, "/fields/title")?,
        "After"
    );
    assert_eq!(
        super::super::helpers::field(&edited, "/comments")?,
        super::super::helpers::field(&discussion, "/comments")?
    );
    let bad_relation = super::super::helpers::create(
        "bad-relation",
        "issue",
        serde_json::json!({
            "title": "Broken project",
            "project": "0000000000000000000000000000000000000000"
        }),
    );
    assert_eq!(
        super::super::helpers::post(workspace, &bad_relation, alice, 400)?.status,
        400
    );
    Ok(())
}

#[test]
fn all_work_kinds_use_distinct_native_types_and_editing_preserves_discussion()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    for kind in [
        "issue",
        "project",
        "milestone",
        "cycle",
        "initiative",
        "team",
        "request",
        "view",
        "personal",
    ] {
        let fields = fields_for_kind(kind)?;
        let record = super::super::helpers::accepted(super::super::helpers::post(
            &workspace,
            &super::super::helpers::create(&format!("create-{kind}"), kind, fields),
            alice,
            100,
        )?)?;
        assert_eq!(super::super::helpers::field(&record, "/kind")?, kind);
        let repository = fixture.repository()?;
        let refs = repository
            .references_glob(&format!(
                "refs/namespaces/*/refs/cobs/xyz.onixresearch.work.{kind}/*"
            ))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert_eq!(refs.len(), 1);
    }
    check_editing_preserves_discussion(&workspace)?;
    Ok(())
}
