fn assert_unenrolled_refused(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let unenrolled = crate::kit::three::post(
        engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "req-unenrolled",
            "targets": ["onixresearch/kiln-c@refs/heads/main"],
            "max_concurrency": 1,
            "budget_cap": 2
        }),
        op,
    )?;
    assert_eq!(unenrolled.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&unenrolled)?.get("code"),
        Some(&serde_json::json!("project_not_enrolled"))
    );

    let glob_unenrolled = crate::kit::three::post(
        engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "req-glob-unenrolled",
            "target_globs": ["onixresearch/kiln-c*@refs/heads/main"],
            "max_concurrency": 1,
            "budget_cap": 2
        }),
        op,
    )?;
    assert_eq!(glob_unenrolled.status, 409);
    Ok(())
}

fn dispatch_enrolled_glob(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
    initial_sha_b: &str,
) -> crate::kit::one::TestResult<String> {
    let resp = crate::kit::three::post(
        engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "req-glob-ok",
            "target_globs": ["onixresearch/*@refs/heads/main"],
            "max_concurrency": 1,
            "budget_cap": 2
        }),
        op,
    )?;
    assert_eq!(resp.status, 202);
    let body = crate::kit::three::json_body(&resp)?;
    let fanout_id = body
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();
    let children = body
        .pointer("/fanout/children")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| String::from("missing children"))?;
    assert_eq!(children.len(), 2);
    assert_eq!(
        children.first().and_then(|c| c.get("project_id")),
        Some(&serde_json::json!("kiln-a"))
    );
    assert_eq!(
        children.get(1).and_then(|c| c.get("project_id")),
        Some(&serde_json::json!("kiln-b"))
    );
    assert_eq!(
        children.get(1).and_then(|c| c.get("status")),
        Some(&serde_json::json!("pending"))
    );
    assert_eq!(
        children
            .get(1)
            .and_then(|c| c.get("source_revision"))
            .and_then(serde_json::Value::as_str),
        Some(initial_sha_b)
    );
    Ok(fanout_id)
}

struct AdvanceCheck<'a> {
    path_b: &'a std::path::Path,
    initial_sha_b: &'a str,
    fanout_id: &'a str,
    op: &'a kiln_web_service::access::Principal,
}

fn assert_frozen_sha_after_advance(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &crate::kit::two::BackendMap,
    check: &AdvanceCheck<'_>,
) -> crate::kit::one::TestResult {
    let new_sha_b = crate::kit::two::advance_git_repo(check.path_b, "moved-head")?;
    assert_ne!(new_sha_b, check.initial_sha_b);

    for id in ["kiln-a", "kiln-b"] {
        if let Some(backend) = backends.get(id) {
            backend.lock().mode = crate::kit::one::PortMode::Success;
        }
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;

    let inspected = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runbooks/fanouts/{}", check.fanout_id),
        check.op,
    )?)?;
    assert_eq!(
        inspected.get("phase"),
        Some(&serde_json::json!("completed"))
    );
    let run_b = inspected
        .pointer("/children/1/run_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing run_id"))?;
    let run_view = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runs/{run_b}"),
        check.op,
    )?)?;
    assert_eq!(
        run_view
            .get("source_revision")
            .and_then(serde_json::Value::as_str),
        Some(check.initial_sha_b)
    );
    assert_eq!(
        run_view
            .get("fanout_run_id")
            .and_then(serde_json::Value::as_str),
        Some(check.fanout_id)
    );
    Ok(())
}

#[test]
fn glob_expansion_refuses_unenrolled_targets_and_freezes_exact_shas() -> crate::kit::one::TestResult
{
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "kiln-a",
            repo_slug: "onixresearch/kiln-a",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-b",
            repo_slug: "onixresearch/kiln-b",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-unenrolled",
            repo_slug: "onixresearch/kiln-c",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "other",
            repo_slug: "other/repo",
            scope_root: None,
        },
    ];
    let (_root, profile, repo_paths, revisions) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks(crate::kit::three::build_registry(&specs))
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["kiln-a", "kiln-b", "other"], &op)?;

    assert_unenrolled_refused(&mut engine, &op)?;
    let initial_sha_b = revisions
        .get("kiln-b")
        .ok_or_else(|| String::from("missing kiln-b rev"))?
        .clone();
    let fanout_id = dispatch_enrolled_glob(&mut engine, &op, &initial_sha_b)?;
    let path_b = repo_paths
        .get("kiln-b")
        .ok_or_else(|| String::from("missing kiln-b path"))?;
    let check = AdvanceCheck {
        path_b,
        initial_sha_b: &initial_sha_b,
        fanout_id: &fanout_id,
        op: &op,
    };
    assert_frozen_sha_after_advance(&mut engine, &backends, &check)
}
