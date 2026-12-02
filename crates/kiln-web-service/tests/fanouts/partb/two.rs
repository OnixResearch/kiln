fn assert_target_bound_error(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    expected_code: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let resp = crate::kit::three::post(engine, path, body, op)?;
    assert_eq!(resp.status, 400);
    assert_eq!(
        crate::kit::three::json_body(&resp)?.get("code"),
        Some(&serde_json::json!(expected_code))
    );
    Ok(())
}

#[test]
fn combined_targets_and_globs_over_bound_returns_400_not_503() -> crate::kit::one::TestResult {
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "p0",
            repo_slug: "onixresearch/p0",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "p1",
            repo_slug: "onixresearch/p1",
            scope_root: None,
        },
    ];
    let (_root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, _backends) = crate::kit::two::open_engine_with_backends(profile)?;
    let mut reg = crate::kit::three::build_registry(&specs);
    if let Some(ro_rb) = reg.runbooks.get_mut(0)
        && let Some(fo) = ro_rb.fanout.as_mut()
    {
        fo.max_targets = 32;
    }
    if let Some(mut_rb) = reg.runbooks.get_mut(1)
        && let Some(fo) = mut_rb.fanout.as_mut()
    {
        fo.max_targets = 64;
    }
    engine
        .configure_runbooks(reg)
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["p0", "p1"], &op)?;

    assert_target_bound_error(
        &mut engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "bound-35",
            "targets": vec!["p0"; 25],
            "target_globs": vec!["onixresearch/*"; 10]
        }),
        "fanout_targets_bound",
        &op,
    )?;
    assert_target_bound_error(
        &mut engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "bound-65",
            "targets": vec!["p0"; 55],
            "target_globs": vec!["onixresearch/*"; 10]
        }),
        "fanout_targets_bound",
        &op,
    )?;
    assert_target_bound_error(
        &mut engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "bound-globs",
            "targets": [],
            "target_globs": vec!["onixresearch/*"; 17]
        }),
        "fanout_glob_invalid",
        &op,
    )
}
