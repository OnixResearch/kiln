fn four_project_specs() -> [crate::kit::two::ProjectSpec<'static>; 4] {
    [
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
        crate::kit::two::ProjectSpec {
            id: "p2",
            repo_slug: "onixresearch/p2",
            scope_root: None,
        },
        crate::kit::two::ProjectSpec {
            id: "p3",
            repo_slug: "onixresearch/p3",
            scope_root: None,
        },
    ]
}

fn assert_first_poll_isolation(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &crate::kit::two::BackendMap,
    fanout_id: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    if let Some(b) = backends.get("p0") {
        b.lock().mode = crate::kit::one::PortMode::DomainFailure;
    }
    if let Some(b) = backends.get("p1") {
        b.lock().mode = crate::kit::one::PortMode::Unknown;
    }
    if let Some(b) = backends.get("p2") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;

    let after_first = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}"),
        op,
    )?)?;
    assert_eq!(
        after_first.get("phase"),
        Some(&serde_json::json!("completed"))
    );
    assert_eq!(
        after_first.get("stop_reason"),
        Some(&serde_json::json!("fanout_budget_exhausted"))
    );
    assert_eq!(
        after_first.get("counts"),
        Some(&serde_json::json!({
            "total": 4,
            "pending": 0,
            "active": 0,
            "success": 1,
            "failure": 1,
            "unknown": 1,
            "skipped": 1
        }))
    );
    assert_eq!(
        after_first.pointer("/children/3/reason"),
        Some(&serde_json::json!("fanout_budget_exhausted"))
    );
    assert_eq!(backends.get("p0").map(|b| b.lock().dispatches), Some(1));
    assert_eq!(backends.get("p1").map(|b| b.lock().dispatches), Some(1));
    assert_eq!(backends.get("p3").map(|b| b.lock().dispatches), Some(0));
    Ok(())
}

#[test]
fn concurrency_budget_cap_and_partial_failure_unknown_isolation() -> crate::kit::one::TestResult {
    let specs = four_project_specs();
    let (_root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks(crate::kit::three::build_registry(&specs))
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["p0", "p1", "p2", "p3"], &op)?;

    let resp = crate::kit::three::post(
        &mut engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "req-conc-budget",
            "target_globs": ["onixresearch/*@refs/heads/main"],
            "max_concurrency": 2,
            "budget_cap": 3
        }),
        &op,
    )?;
    assert_eq!(resp.status, 202);
    let body = crate::kit::three::json_body(&resp)?;
    let fanout_id = body
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();
    assert_eq!(
        body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        body.pointer("/fanout/counts/pending"),
        Some(&serde_json::json!(2))
    );

    assert_first_poll_isolation(&mut engine, &backends, &fanout_id, &op)?;

    if let Some(b) = backends.get("p1") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    engine
        .poll()
        .map_err(|err| format!("reconcile poll: {err}"))?;
    let after_reconcile = crate::kit::three::json_body(&crate::kit::three::get(
        &mut engine,
        &format!("/api/runbooks/fanouts/{fanout_id}"),
        &op,
    )?)?;
    assert_eq!(
        after_reconcile.pointer("/counts/success"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_reconcile.pointer("/counts/unknown"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(backends.get("p1").map(|b| b.lock().dispatches), Some(1));
    Ok(())
}
