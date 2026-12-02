const MAX_PUBLIC_IDS: usize = 32;
const MAX_OPERATIONS: usize = 16;

fn assert_inventory_metadata(inventory: &serde_json::Value) -> crate::helpers::TestResult {
    assert_eq!(*crate::helpers::member(inventory, "configured")?, true);
    assert_eq!(*crate::helpers::member(inventory, "complete")?, true);
    assert_eq!(*crate::helpers::member(inventory, "total")?, 6);
    assert_eq!(
        *crate::helpers::member(inventory, "next_cursor")?,
        serde_json::Value::Null
    );
    assert_eq!(
        *crate::helpers::member(inventory, "repositories")?,
        serde_json::json!([{"id":"onix","label":"Onix onix","repository_id":crate::helpers::NATIVE_ID}])
    );
    assert_eq!(
        *crate::helpers::member(inventory, "sources")?,
        serde_json::json!([{"id":"onix","label":"Onix onix","repository_id":crate::helpers::NATIVE_ID,"status":"available","objects":6}])
    );
    let mut type_rows = Vec::with_capacity(16);
    for row in crate::helpers::member(inventory, "types")?
        .as_array()
        .ok_or("fixture types array absent")?
    {
        if type_rows.len() >= MAX_PUBLIC_IDS {
            return Err("type row limit exceeded".into());
        }
        let id = crate::helpers::member(row, "id")?
            .as_str()
            .ok_or("fixture type id absent")?;
        let label = crate::helpers::member(row, "label")?
            .as_str()
            .ok_or("fixture type label absent")?;
        type_rows.push((id, label));
    }
    assert_eq!(
        type_rows,
        [
            ("xyz.onixresearch.cairn-change", "Cairn changes"),
            ("xyz.onixresearch.rfd", "RFDs"),
            ("xyz.onixresearch.adr", "ADRs"),
            (
                "xyz.onixresearch.verification-obligation",
                "Verification obligations"
            ),
            ("xyz.onixresearch.release-decision", "Release decisions"),
            ("xyz.onixresearch.policy-exception", "Policy exceptions"),
            ("xyz.radicle.issue", "Radicle issues"),
            ("xyz.radicle.patch", "Radicle patches"),
            ("xyz.radworks.job", "Radicle CI jobs"),
        ]
    );
    Ok(())
}

fn assert_detail_operations(
    detail: &serde_json::Value,
    object: &crate::store::ObjectFixture,
) -> crate::helpers::TestResult {
    let mut actual = std::collections::BTreeMap::new();
    for operation in crate::helpers::member(detail, "operations")?
        .as_array()
        .ok_or("fixture operations array absent")?
    {
        if actual.len() >= MAX_OPERATIONS {
            return Err("operation map limit exceeded".into());
        }
        let op_id = crate::helpers::member(operation, "id")?
            .as_str()
            .ok_or("fixture operation id absent")?
            .to_owned();
        let _previous = actual.insert(op_id, operation.clone());
    }
    assert_eq!(actual, object.expected_operations);
    let mut retained: u64 = 0;
    for operation in actual.values() {
        for action in crate::helpers::member(operation, "actions")?
            .as_array()
            .ok_or("fixture actions array absent")?
        {
            let action_bytes = crate::helpers::member(action, "bytes")?
                .as_u64()
                .ok_or("fixture action bytes absent")?;
            retained = retained.saturating_add(action_bytes);
        }
    }
    assert_eq!(
        *crate::helpers::member(detail, "retained_action_bytes")?,
        retained
    );
    Ok(())
}

fn assert_object_detail(
    fixture: &crate::store::Fixture,
    browser: &kiln_web_service::cobs::Browser,
    inventory: &serde_json::Value,
    row: &serde_json::Value,
    object: &crate::store::ObjectFixture,
) -> crate::helpers::TestResult {
    let target = crate::helpers::detail_target(object.type_name, object.root);
    let response = browser.response(
        "GET",
        &target,
        &[],
        kiln_web_service::engine::Role::Operator,
    );
    let parsed = crate::helpers::value(&response)?;
    assert_eq!(response.status, 200, "{parsed}");
    fixture.assert_private(&response)?;
    assert_eq!(
        *crate::helpers::member(&parsed, "non_claims")?,
        *crate::helpers::member(inventory, "non_claims")?
    );
    let detail = crate::helpers::member(&parsed, "object")?;
    assert_eq!(*crate::helpers::member(detail, "identity")?, *row);
    assert_eq!(*crate::helpers::member(detail, "operation_count")?, 3);
    assert_eq!(
        *crate::helpers::member(detail, "observation")?,
        "raw_local_history"
    );
    assert_eq!(
        *crate::helpers::member(detail, "signatures_verified")?,
        false
    );
    assert_eq!(
        *crate::helpers::member(detail, "reduced_state")?,
        serde_json::Value::Null
    );
    assert_detail_operations(detail, object)
}

// r[verify kiln.dashboard.cobs.read.scenario.present]
// r[verify kiln.dashboard.cobs.authority.scenario.reader]
// r[verify kiln.dashboard.cobs.operated]
#[test]
fn six_types_preserve_exact_multitip_history_actions_and_leave_git_unchanged()
-> crate::helpers::TestResult {
    let fixture = crate::store::Fixture::new()?;
    let before_files = crate::helpers::repository_files(fixture.repository.path())?;
    let before_refs = crate::helpers::refs(&fixture.repository)?;
    let browser = fixture.browser()?;
    let inventory = crate::helpers::get(&browser, "/api/cobs")?;
    assert_inventory_metadata(&inventory)?;
    let rows = crate::helpers::member(&inventory, "objects")?
        .as_array()
        .ok_or("fixture objects array absent")?;
    let mut public_ids = std::collections::BTreeSet::new();
    for object in &fixture.objects {
        if public_ids.len() >= MAX_PUBLIC_IDS {
            return Err("public id limit exceeded".into());
        }
        let root_str = object.root.to_string();
        let row = rows
            .iter()
            .find(|item| {
                item.get("object_id").and_then(serde_json::Value::as_str) == Some(&root_str)
            })
            .ok_or("fixture object row absent")?;
        assert_eq!(*crate::helpers::member(row, "repository")?, "onix");
        assert_eq!(
            *crate::helpers::member(row, "repository_id")?,
            crate::helpers::NATIVE_ID
        );
        assert_eq!(*crate::helpers::member(row, "type_name")?, object.type_name);
        assert_eq!(
            *crate::helpers::member(row, "ref_tips")?,
            object.expected_tips
        );
        let row_id = crate::helpers::member(row, "id")?
            .as_str()
            .ok_or("fixture public id absent")?;
        assert!(public_ids.insert(row_id));
        assert_object_detail(&fixture, &browser, &inventory, row, object)?;
    }
    fixture.assert_private(&browser.response(
        "GET",
        "/api/cobs",
        &[],
        kiln_web_service::engine::Role::Viewer,
    ))?;
    assert_eq!(crate::helpers::refs(&fixture.repository)?, before_refs);
    assert_eq!(
        crate::helpers::repository_files(fixture.repository.path())?,
        before_files
    );
    Ok(())
}
