fn assert_root_actions_preserved(
    browser: &kiln_web_service::cobs::Browser,
    kind: &str,
    initial: git2::Oid,
) -> crate::helpers::TestResult {
    let detail = crate::helpers::get(browser, &crate::helpers::detail_target(kind, initial))?;
    let object = crate::helpers::member(&detail, "object")?;
    let operations = crate::helpers::member(object, "operations")?
        .as_array()
        .ok_or("fixture operations absent")?;
    let initial_id = initial.to_string();
    let root_operation = operations
        .iter()
        .find(|op| op.get("id").and_then(serde_json::Value::as_str) == Some(initial_id.as_str()))
        .ok_or("fixture root operation absent")?;
    let actions = crate::helpers::member(root_operation, "actions")?;
    assert_eq!(
        *crate::helpers::member(
            crate::helpers::member(crate::helpers::member(actions, 0)?, "value")?,
            "body"
        )?,
        "Recorded description\nwith another line"
    );
    assert_eq!(
        *crate::helpers::member(
            crate::helpers::member(crate::helpers::member(actions, 1)?, "value")?,
            "title"
        )?,
        "Second-action title"
    );
    assert_eq!(
        *crate::helpers::member(object, "reduced_state")?,
        serde_json::Value::Null
    );
    Ok(())
}

// r[verify kiln.dashboard.cobs.presentation]
#[test]
fn root_action_titles_are_searchable_without_reducing_later_edits() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init_bare(root.path().join("titles.git"))?;
    let kind = "xyz.radicle.issue";
    let initial = crate::helpers::record_operation(
        &repository,
        &crate::helpers::RecordSpec {
            type_name: kind,
            message: "Create issue\n",
            actions: &[
                serde_json::json!({"type":"comment","body":"Recorded description\nwith another line"}),
                serde_json::json!({"type":"edit","title":"Second-action title"}),
            ],
            parents: &[],
        },
    )?;
    let update = crate::helpers::record_operation(
        &repository,
        &crate::helpers::RecordSpec {
            type_name: kind,
            message: "Edit issue\n",
            actions: &[serde_json::json!({"type":"edit","title":"Later title, not reduced"})],
            parents: &[initial],
        },
    )?;
    crate::helpers::create_reference(
        &repository,
        &format!("refs/cobs/{kind}/{initial}"),
        update,
        false,
        "fixture",
    )?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "onix",
        crate::helpers::NATIVE_ID,
        repository.path(),
    )])?;
    let inventory = crate::helpers::get(&browser, "/api/cobs?q=second-action")?;
    assert_eq!(*crate::helpers::member(&inventory, "total")?, 1);
    let row = crate::helpers::member(crate::helpers::member(&inventory, "objects")?, 0)?;
    assert_eq!(
        *crate::helpers::member(row, "title")?,
        "Second-action title"
    );
    assert_eq!(
        *crate::helpers::member(row, "excerpt")?,
        "Recorded description with another line"
    );
    assert_eq!(
        *crate::helpers::member(
            &crate::helpers::get(&browser, "/api/cobs?q=Later%20title")?,
            "total"
        )?,
        0
    );
    assert_root_actions_preserved(&browser, kind, initial)
}

// r[verify kiln.dashboard.cobs.presentation]
#[test]
fn nested_root_titles_and_metadata_fallback_remain_bounded() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init_bare(root.path().join("metadata.git"))?;
    let kind = "xyz.onixresearch.rfd";
    let cases = [
        (
            serde_json::json!({"type":"init","state":{"artifacts":{"title":"Nested document title"}}}),
            "Nested document title",
        ),
        (
            serde_json::json!({"type":"init","state":{"document_id":"rfd-recorded-identity"}}),
            "rfd-recorded-identity",
        ),
        (serde_json::json!({"title": 42}), "Root summary"),
        (serde_json::json!(null), "Root summary"),
        (serde_json::json!({"title": "   "}), "Root summary"),
        (
            serde_json::json!({"title": "must not be read", "body": "x".repeat(8193)}),
            "Root summary",
        ),
    ];
    for (action, expected) in cases {
        let initial = crate::helpers::record_operation(
            &repository,
            &crate::helpers::RecordSpec {
                type_name: kind,
                message: "Root summary\n",
                actions: &[action],
                parents: &[],
            },
        )?;
        crate::helpers::create_reference(
            &repository,
            &format!("refs/cobs/{kind}/{initial}"),
            initial,
            false,
            "fixture",
        )?;
        let browser = crate::helpers::browser(vec![crate::helpers::policy(
            "onix",
            crate::helpers::NATIVE_ID,
            repository.path(),
        )])?;
        let detail = crate::helpers::get(&browser, &crate::helpers::detail_target(kind, initial))?;
        let identity =
            crate::helpers::member(crate::helpers::member(&detail, "object")?, "identity")?;
        assert_eq!(*crate::helpers::member(identity, "title")?, expected);
    }
    Ok(())
}

// r[verify kiln.radicle.job.console]
#[test]
fn kiln_published_job_history_is_visible() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init_bare(root.path().join("kiln-jobs.git"))?;
    let kind = "xyz.radworks.job";
    let fixture: Vec<serde_json::Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/radicle/job-actions.json"
    )))?;
    let object = crate::helpers::record_operation(
        &repository,
        &crate::helpers::RecordSpec {
            type_name: kind,
            message: "Kiln job\n",
            actions: &fixture,
            parents: &[],
        },
    )?;
    crate::helpers::create_reference(
        &repository,
        &format!("refs/cobs/{kind}/{object}"),
        object,
        false,
        "fixture",
    )?;
    let before = crate::helpers::refs(&repository)?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "onix",
        "rad:zNative",
        repository.path(),
    )])?;
    let inventory = crate::helpers::get(&browser, "/api/cobs?type=xyz.radworks.job")?;
    assert_eq!(*crate::helpers::member(&inventory, "total")?, 1);
    let row = crate::helpers::member(crate::helpers::member(&inventory, "objects")?, 0)?;
    assert_eq!(*crate::helpers::member(row, "type_name")?, kind);
    assert_eq!(
        *crate::helpers::member(row, "object_id")?,
        object.to_string()
    );
    let detail = crate::helpers::get(&browser, &crate::helpers::detail_target(kind, object))?;
    let obj = crate::helpers::member(&detail, "object")?;
    let operations = crate::helpers::member(obj, "operations")?
        .as_array()
        .ok_or("fixture operations absent")?;
    assert_eq!(operations.len(), 1);
    let operation = operations.first().ok_or("fixture operation absent")?;
    let actions = crate::helpers::member(operation, "actions")?
        .as_array()
        .ok_or("fixture actions absent")?;
    const MAX_JOB_ACTIONS: usize = 64;
    let mut values = Vec::with_capacity(actions.len());
    for action in actions {
        if values.len() >= MAX_JOB_ACTIONS {
            return Err("job action limit exceeded".into());
        }
        values.push(crate::helpers::member(action, "value")?);
    }
    assert_eq!(values, fixture.iter().collect::<Vec<_>>());
    assert_eq!(*crate::helpers::member(obj, "signatures_verified")?, false);
    assert_eq!(
        *crate::helpers::member(obj, "reduced_state")?,
        serde_json::Value::Null
    );
    assert_eq!(crate::helpers::refs(&repository)?, before);
    Ok(())
}
