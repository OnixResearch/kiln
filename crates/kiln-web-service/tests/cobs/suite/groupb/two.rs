const MAX_EXPECTED_RADICLE_TYPES: usize = 8;

fn build_bounded_case_tip(
    repository: &git2::Repository,
    kind: &str,
    root_id: git2::Oid,
    action: &serde_json::Value,
    case: &str,
) -> crate::helpers::TestResult<git2::Oid> {
    match case {
        "action-bytes" => {
            let oversized = serde_json::json!({"body": "x".repeat(262_144)});
            crate::helpers::record_operation(
                repository,
                &crate::helpers::RecordSpec {
                    type_name: kind,
                    message: "Oversized action",
                    actions: &[oversized],
                    parents: &[root_id],
                },
            )
        }
        "operation-count" => {
            let mut tip = root_id;
            // Root plus 128 descendants exceeds the admitted 128-operation history.
            for index in 0..128 {
                let message = format!("Update {index}");
                tip = crate::helpers::record_operation(
                    repository,
                    &crate::helpers::RecordSpec {
                        type_name: kind,
                        message: &message,
                        actions: std::slice::from_ref(action),
                        parents: &[tip],
                    },
                )?;
            }
            Ok(tip)
        }
        "ref-tips" => {
            for index in 0..128 {
                crate::helpers::create_reference(
                    repository,
                    &format!("refs/namespaces/peer-{index}/refs/cobs/{kind}/{root_id}"),
                    root_id,
                    false,
                    "fixture",
                )?;
            }
            Ok(root_id)
        }
        other => Err(format!("unexpected bounded case: {other}").into()),
    }
}

#[test]
fn native_action_operation_and_tip_bounds_fail_closed_without_mutation()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let kind = kiln_review_core::cob::INITIAL_CAIRN_TYPES
        .first()
        .copied()
        .ok_or("fixture type absent")?;
    for case in ["action-bytes", "operation-count", "ref-tips"] {
        let repository = git2::Repository::init_bare(root.path().join(case))?;
        let action = serde_json::json!({"type": "create"});
        let root_id = crate::helpers::record_operation(
            &repository,
            &crate::helpers::RecordSpec {
                type_name: kind,
                message: "Root",
                actions: std::slice::from_ref(&action),
                parents: &[],
            },
        )?;
        let tip = build_bounded_case_tip(&repository, kind, root_id, &action, case)?;
        crate::helpers::create_reference(
            &repository,
            &format!("refs/cobs/{kind}/{root_id}"),
            tip,
            false,
            "fixture",
        )?;
        let before = crate::helpers::repository_files(repository.path())?;
        let before_refs = crate::helpers::refs(&repository)?;
        let browser = crate::helpers::browser(vec![crate::helpers::policy(
            "onix",
            crate::helpers::NATIVE_ID,
            repository.path(),
        )])?;
        crate::helpers::rejects(
            &browser,
            &crate::helpers::detail_target(kind, root_id),
            503,
            "cob_store_unavailable",
        )?;
        let inventory = crate::helpers::get(&browser, "/api/cobs")?;
        if case == "ref-tips" {
            assert_eq!(*crate::helpers::member(&inventory, "complete")?, false);
            let source = crate::helpers::member(crate::helpers::member(&inventory, "sources")?, 0)?;
            assert_eq!(*crate::helpers::member(source, "status")?, "unavailable");
        } else {
            assert_eq!(*crate::helpers::member(&inventory, "complete")?, true);
            assert_eq!(*crate::helpers::member(&inventory, "total")?, 1);
        }
        assert_eq!(crate::helpers::refs(&repository)?, before_refs, "{case}");
        assert_eq!(
            crate::helpers::repository_files(repository.path())?,
            before,
            "{case}"
        );
    }
    Ok(())
}

fn seed_radicle_repository(
    repository: &git2::Repository,
) -> crate::helpers::TestResult<Vec<(&'static str, git2::Oid)>> {
    let mut expected = Vec::with_capacity(3);
    for type_name in ["xyz.radicle.issue", "xyz.radicle.patch", "xyz.radworks.job"] {
        if expected.len() >= MAX_EXPECTED_RADICLE_TYPES {
            return Err("radicle type limit exceeded".into());
        }
        let message = format!("{type_name} example\n");
        let id = crate::helpers::record_operation(
            repository,
            &crate::helpers::RecordSpec {
                type_name,
                message: &message,
                actions: &[serde_json::json!({"type": "create", "title": "example"})],
                parents: &[],
            },
        )?;
        crate::helpers::create_reference(
            repository,
            &format!("refs/cobs/{type_name}/{id}"),
            id,
            false,
            "fixture",
        )?;
        expected.push((type_name, id));
    }
    // A native type outside the observation registry is skipped, never rejected.
    let identity = crate::helpers::record_operation(
        repository,
        &crate::helpers::RecordSpec {
            type_name: "xyz.radicle.id",
            message: "repository identity\n",
            actions: &[serde_json::json!({"type": "init"})],
            parents: &[],
        },
    )?;
    crate::helpers::create_reference(
        repository,
        &format!("refs/cobs/xyz.radicle.id/{identity}"),
        identity,
        false,
        "fixture",
    )?;
    Ok(expected)
}

// r[verify kiln.dashboard.cobs.read.scenario.present]
#[test]
fn radicle_observation_types_render_with_author_and_ignore_unregistered_types()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init_bare(root.path().join("radicle-store.git"))?;
    let expected = seed_radicle_repository(&repository)?;
    let before_refs = crate::helpers::refs(&repository)?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "radicle",
        "rad:zNative",
        repository.path(),
    )])?;
    let inventory = crate::helpers::get(&browser, "/api/cobs")?;
    assert_eq!(*crate::helpers::member(&inventory, "complete")?, true);
    assert_eq!(*crate::helpers::member(&inventory, "total")?, 3);
    let rows = crate::helpers::member(&inventory, "objects")?
        .as_array()
        .ok_or("fixture objects array absent")?;
    for (type_name, id) in &expected {
        let id_str = id.to_string();
        let row = rows
            .iter()
            .find(|item| item.get("object_id").and_then(serde_json::Value::as_str) == Some(&id_str))
            .ok_or("fixture radicle row absent")?;
        assert_eq!(*crate::helpers::member(row, "type_name")?, *type_name);
        assert_eq!(
            *crate::helpers::member(row, "author")?,
            "COB fixture <cob@example.invalid>"
        );
        assert_eq!(
            *crate::helpers::member(row, "recorded_at_ms")?,
            crate::helpers::RECORDED_AT_MS
        );
        assert_eq!(*crate::helpers::member(row, "excerpt")?, "example");
    }
    assert!(!rows.iter().any(
        |row| row.get("type_name").and_then(serde_json::Value::as_str) == Some("xyz.radicle.id")
    ));
    let (_, patch_object) = expected
        .iter()
        .find(|(type_name, _)| *type_name == "xyz.radicle.patch")
        .ok_or("fixture patch object absent")?;
    let detail = crate::helpers::get(
        &browser,
        &format!(
            "/api/cobs/object?repository=radicle&type=xyz.radicle.patch&object={patch_object}"
        ),
    )?;
    assert_eq!(
        *crate::helpers::member(
            crate::helpers::member(&detail, "object")?,
            "operation_count"
        )?,
        1
    );
    crate::helpers::rejects(
        &browser,
        "/api/cobs?type=xyz.radicle.id",
        400,
        "cob_type_invalid",
    )?;
    let searched = crate::helpers::get(&browser, "/api/cobs?q=cob%40example.invalid")?;
    assert_eq!(*crate::helpers::member(&searched, "total")?, 3);
    assert_eq!(crate::helpers::refs(&repository)?, before_refs);
    Ok(())
}
