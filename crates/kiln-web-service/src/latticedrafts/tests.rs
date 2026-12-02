#[test]
fn an_edit_requires_an_explicit_draft_precondition_and_confined_member()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = serde_json::json!({
        "action": "save",
        "workflow": "fixture",
        "expected_head": "a".repeat(64),
        "draft_id": "new-draft",
        "member": "workflow.ncl",
        "content": "{ enabled = true }"
    });
    assert!(serde_json::from_value::<super::wire::Request>(input.clone()).is_err());
    if let Some(obj) = input.as_object_mut() {
        obj.insert("expected_draft".to_owned(), serde_json::Value::Null);
    }
    let request: super::wire::Request = serde_json::from_value(input.clone())?;
    let bytes = request.encode().ok_or("native edit request")?;
    let wire: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        wire.get("bytes"),
        Some(&serde_json::json!(b"{ enabled = true }"))
    );
    assert!(
        wire.get("expected_draft")
            .is_some_and(serde_json::Value::is_null)
    );
    if let Some(obj) = input.as_object_mut() {
        obj.insert(
            "member".to_owned(),
            serde_json::json!("modules/../workflow.ncl"),
        );
    }
    let confined: super::wire::Request = serde_json::from_value(input)?;
    assert!(confined.encode().is_none());
    Ok(())
}

#[test]
fn a_draft_receipt_for_another_catalog_head_is_not_a_commit() {
    let request = super::wire::Request::Save {
        workflow: "fixture".into(),
        expected_head: "a".repeat(64),
        draft_id: "new-draft".into(),
        member: "workflow.ncl".into(),
        expected_draft: super::wire::ExpectedDraft(None),
        content: "replacement".into(),
    };
    let mut receipt = serde_json::json!({
        "schema": super::wire::SCHEMA,
        "status": "saved",
        "workflow": "fixture",
        "head": "b".repeat(64),
        "draft_id": "new-draft",
        "member": "workflow.ncl",
        "source_revision": "c".repeat(64),
        "draft_revision": "d".repeat(64),
        "receipt": {"compiler": "native"}
    });
    assert!(request.admit_response(receipt.clone()).is_none());
    if let Some(obj) = receipt.as_object_mut() {
        obj.insert("head".to_owned(), serde_json::json!("a".repeat(64)));
    }
    assert!(request.admit_response(receipt).is_some());
}
