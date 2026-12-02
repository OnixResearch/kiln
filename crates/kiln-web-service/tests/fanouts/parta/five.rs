fn dispatch_before_restart(
    profile: kiln_web_service::profile::ServiceProfile,
    specs: &[crate::kit::two::ProjectSpec<'_>],
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult<String> {
    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks(crate::kit::three::build_registry(specs))
        .map_err(|err| format!("configure runbooks: {err}"))?;
    crate::kit::three::enroll(&mut engine, &["p0", "p1"], op)?;
    if let Some(b) = backends.get("p0") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    let resp = crate::kit::three::post(
        &mut engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({
            "request_id": "persist-1",
            "targets": ["p0", "p1"],
            "max_concurrency": 1,
            "budget_cap": 2
        }),
        op,
    )?;
    assert_eq!(resp.status, 202);
    crate::kit::three::json_body(&resp)?
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| String::from("missing fanout_id"))
}

#[test]
fn durable_state_persists_and_reloads_fanouts_across_restart() -> crate::kit::one::TestResult {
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
    let op = crate::kit::three::operator("op:granted");
    let fanout_id = dispatch_before_restart(profile.clone(), &specs, &op)?;

    let (mut reopened, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    reopened
        .configure_runbooks(crate::kit::three::build_registry(&specs))
        .map_err(|err| format!("configure reopened: {err}"))?;
    let list = crate::kit::three::json_body(&crate::kit::three::get(
        &mut reopened,
        "/api/runbooks/fanouts?order=desc&limit=10",
        &op,
    )?)?;
    assert_eq!(list.get("total"), Some(&serde_json::json!(1)));
    assert_eq!(
        list.pointer("/fanouts/0/id"),
        Some(&serde_json::json!(fanout_id))
    );

    if let Some(b) = backends.get("p1") {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    reopened
        .poll()
        .map_err(|err| format!("poll reopened: {err}"))?;
    let done = crate::kit::three::json_body(&crate::kit::three::get(
        &mut reopened,
        &format!("/api/runbooks/fanouts/{fanout_id}"),
        &op,
    )?)?;
    assert_eq!(done.get("phase"), Some(&serde_json::json!("completed")));
    assert_eq!(done.pointer("/counts/success"), Some(&serde_json::json!(2)));
    Ok(())
}
