fn mutate_malformed_entries(
    case: &str,
    kind: &str,
    mut stored: Vec<(String, Vec<u8>)>,
) -> crate::helpers::TestResult<Vec<(String, Vec<u8>)>> {
    let second_kind = kiln_review_core::cob::INITIAL_CAIRN_TYPES
        .get(1)
        .copied()
        .ok_or("second cairn type absent")?;
    match case {
        "wrong-type" => {
            let manifest = stored.first_mut().ok_or("fixture manifest absent")?;
            manifest.1 = serde_json::to_vec(&serde_json::json!({
                "typeName": second_kind,
                "version": 1
            }))?;
        }
        "wrong-version" => {
            let manifest = stored.first_mut().ok_or("fixture manifest absent")?;
            manifest.1 = serde_json::to_vec(&serde_json::json!({
                "typeName": kind,
                "version": 2
            }))?;
        }
        "bad-json" => {
            let action = stored.get_mut(1).ok_or("fixture action absent")?;
            action.1 = b"{broken".to_vec();
        }
        "action-gap" => {
            let action = stored.get_mut(1).ok_or("fixture action absent")?;
            action.0 = "1".into();
        }
        // Retain valid action 0: ignoring an overflowing numeric name must not succeed.
        "action-overflow" => stored.push(("256".into(), b"{\"type\":\"comment\"}".to_vec())),
        _ => {}
    }
    Ok(stored)
}

fn seed_malformed_store(
    root: &std::path::Path,
    kind: &str,
    case: &str,
) -> crate::helpers::TestResult<(git2::Repository, git2::Oid)> {
    let repository = git2::Repository::init_bare(root.join(case))?;
    let actions = [serde_json::json!({"type":"create","title":"Fixture"})];
    let root_id = crate::helpers::record_operation(
        &repository,
        &crate::helpers::RecordSpec {
            type_name: kind,
            message: "Root",
            actions: &actions,
            parents: &[],
        },
    )?;
    let stored = mutate_malformed_entries(case, kind, crate::helpers::entries(kind, &actions)?)?;
    let borrowed: Vec<(&str, Vec<u8>)> = stored
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.clone()))
        .collect();
    let parents = if case == "unrelated-tip" {
        vec![]
    } else {
        vec![root_id]
    };
    let tip = if case == "noncommit-tip" {
        repository.blob(b"not a commit")?
    } else {
        crate::helpers::operation(&repository, &borrowed, "Update", &parents)?
    };
    let ref_id = if case == "invalid-ref-id" {
        "not-an-object".to_owned()
    } else {
        root_id.to_string()
    };
    crate::helpers::create_reference(
        &repository,
        &format!("refs/cobs/{kind}/{ref_id}"),
        tip,
        false,
        "fixture",
    )?;
    Ok((repository, root_id))
}

fn verify_malformed_case(
    root: &std::path::Path,
    kind: &str,
    case: &str,
) -> crate::helpers::TestResult {
    let (repository, root_id) = seed_malformed_store(root, kind, case)?;
    let before = crate::helpers::repository_files(repository.path())?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "onix",
        crate::helpers::NATIVE_ID,
        repository.path(),
    )])?;
    let inventory = crate::helpers::get(&browser, "/api/cobs")?;
    if matches!(
        case,
        "bad-json" | "action-gap" | "action-overflow" | "unrelated-tip"
    ) {
        assert_eq!(
            *crate::helpers::member(&inventory, "complete")?,
            true,
            "{case}"
        );
        assert_eq!(*crate::helpers::member(&inventory, "total")?, 1, "{case}");
    } else {
        assert_eq!(
            *crate::helpers::member(&inventory, "complete")?,
            false,
            "{case}"
        );
        let source = crate::helpers::member(crate::helpers::member(&inventory, "sources")?, 0)?;
        assert_eq!(
            *crate::helpers::member(source, "status")?,
            "unavailable",
            "{case}"
        );
        assert_eq!(
            *crate::helpers::member(source, "objects")?,
            serde_json::Value::Null,
            "{case}"
        );
    }
    crate::helpers::rejects(
        &browser,
        &crate::helpers::detail_target(kind, root_id),
        503,
        "cob_store_unavailable",
    )?;
    let root_str = root.to_str().ok_or("root path not utf-8")?;
    assert!(!serde_json::to_string(&inventory)?.contains(root_str));
    assert_eq!(
        crate::helpers::repository_files(repository.path())?,
        before,
        "{case}"
    );
    Ok(())
}

#[test]
fn malformed_native_stores_are_explicit_not_false_empty_or_substituted_objects()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let kind = kiln_review_core::cob::INITIAL_CAIRN_TYPES
        .first()
        .copied()
        .ok_or("fixture type absent")?;
    for case in [
        "wrong-type",
        "wrong-version",
        "noncommit-tip",
        "invalid-ref-id",
        "bad-json",
        "action-gap",
        "action-overflow",
        "unrelated-tip",
    ] {
        verify_malformed_case(root.path(), kind, case)?;
    }
    Ok(())
}
