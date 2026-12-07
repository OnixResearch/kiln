fn check_rollup_page1(rollup: &serde_json::Value) -> super::super::kit::TestResult<String> {
    assert_eq!(
        rollup
            .pointer("/has_unknown")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        rollup.pointer("/overall_outcome"),
        Some(&serde_json::Value::Null)
    );
    for (path, expected) in [
        ("/counts/total", 4_u64),
        ("/counts/success", 1),
        ("/counts/failure", 1),
        ("/counts/unknown", 1),
        ("/counts/skipped", 1),
        ("/counts/patchgate_unavailable", 1),
        ("/counts/patchgate_missing", 2),
        ("/counts/patchgate_unrun", 1),
    ] {
        assert_eq!(
            rollup.pointer(path).and_then(serde_json::Value::as_u64),
            Some(expected)
        );
    }
    let targets = rollup
        .pointer("/targets")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing page1 targets")?;
    assert_eq!(targets.len(), 2);
    let first = targets.first().ok_or("missing target 0")?;
    let second = targets.get(1).ok_or("missing target 1")?;
    assert_eq!(
        first
            .pointer("/patchgate_receipt/state")
            .and_then(serde_json::Value::as_str),
        Some("unavailable")
    );
    assert_eq!(
        first
            .pointer("/patchgate_receipt/unavailable_reason")
            .and_then(serde_json::Value::as_str),
        Some("missing")
    );
    assert_eq!(
        second
            .pointer("/run_outcome")
            .and_then(serde_json::Value::as_str),
        Some("DomainFailure")
    );
    assert_eq!(
        second
            .pointer("/patchgate_receipt/state")
            .and_then(serde_json::Value::as_str),
        Some("missing")
    );
    Ok(super::super::setup::ptr_str(rollup, "/next_cursor")?.to_owned())
}

fn check_rollup_page2(
    engine: &mut kiln_web_service::engine::Engine,
    fanout_id: &str,
    next_cursor: &str,
) -> super::super::kit::TestResult {
    let page2 = super::super::setup::json_body(&super::super::setup::get(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup?limit=2&cursor={next_cursor}"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    let targets = page2
        .pointer("/targets")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing page2 targets")?;
    assert_eq!(targets.len(), 2);
    assert_eq!(
        page2.pointer("/next_cursor"),
        Some(&serde_json::Value::Null)
    );
    let third = targets.first().ok_or("missing target 2")?;
    let fourth = targets.get(1).ok_or("missing target 3")?;
    assert_eq!(
        third
            .pointer("/run_outcome")
            .and_then(serde_json::Value::as_str),
        Some("Unknown")
    );
    assert_eq!(
        third.pointer("/status").and_then(serde_json::Value::as_str),
        Some("unknown")
    );
    assert_eq!(
        fourth
            .pointer("/status")
            .and_then(serde_json::Value::as_str),
        Some("skipped")
    );
    assert_eq!(
        fourth.pointer("/run_outcome"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(
        fourth
            .pointer("/patchgate_receipt/state")
            .and_then(serde_json::Value::as_str),
        Some("unrun")
    );
    assert_eq!(
        fourth
            .pointer("/verification_receipt/state")
            .and_then(serde_json::Value::as_str),
        Some("unrun")
    );
    Ok(())
}

fn check_cursor_and_status_filter(
    engine: &mut kiln_web_service::engine::Engine,
    fanout_id: &str,
) -> super::super::kit::TestResult {
    let bad = super::super::setup::get(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup?cursor=not-valid-base64"),
        kiln_web_service::engine::Role::Viewer,
    )?;
    assert_eq!(bad.status, 400);
    let unk_only = super::super::setup::json_body(&super::super::setup::get(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup?status=unknown"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        unk_only
            .pointer("/total")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    Ok(())
}

fn run_mixed_fanout_phase(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::kit::BackendMap,
) -> super::super::kit::TestResult {
    super::one::reset_fanout_backends(backends);
    let fo = super::super::setup::post(
        engine,
        "/api/runbooks/audit-rollup/fanout",
        serde_json::json!({
            "request_id": "fo-mixed-1",
            "targets": ["proj-a", "proj-b", "proj-c", "proj-d"],
            "max_concurrency": 4, "budget_cap": 3
        }),
    )?;
    assert!([201, 202].contains(&fo.status));
    let fo_val = super::super::setup::json_body(&fo)?;
    let fanout_id = super::super::setup::ptr_str(&fo_val, "/fanout_id")?.to_owned();
    let children = fo_val
        .pointer("/fanout/children")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing fanout children")?;
    let run_a = children
        .first()
        .and_then(|c| c.get("run_id"))
        .and_then(serde_json::Value::as_str)
        .ok_or("missing run_a")?
        .to_owned();
    let run_b = children
        .get(1)
        .and_then(|c| c.get("run_id"))
        .and_then(serde_json::Value::as_str)
        .ok_or("missing run_b")?
        .to_owned();

    super::one::upload_fanout_child_reports(engine, &run_a, &run_b)?;
    {
        let mut map = backends.lock();
        let entry_a = map.get_mut("proj-a").ok_or("proj-a missing")?;
        entry_a.outcome = Some(kiln_ci_core::domain::Outcome::Success);
        entry_a.sequence = entry_a.sequence.saturating_add(1);
        let entry_b = map.get_mut("proj-b").ok_or("proj-b missing")?;
        entry_b.outcome = Some(kiln_ci_core::domain::Outcome::DomainFailure);
        entry_b.sequence = entry_b.sequence.saturating_add(1);
    }
    engine.poll()?;

    let rollup_page1 = super::super::setup::json_body(&super::super::setup::get(
        engine,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup?limit=2"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    let next_cursor = check_rollup_page1(&rollup_page1)?;
    check_rollup_page2(engine, &fanout_id, &next_cursor)?;
    check_cursor_and_status_filter(engine, &fanout_id)?;
    Ok(())
}

#[test]
fn rollup_aggregates_dispatches_and_fanouts_with_unknown_receipts_and_prs()
-> super::super::kit::TestResult {
    let dir = tempfile::tempdir()?;
    let (p1, sha1) =
        super::super::setup::project_profile(dir.path(), "proj-a", "onixresearch/a", 1)?;
    let (p2, _) = super::super::setup::project_profile(dir.path(), "proj-b", "onixresearch/b", 2)?;
    let (p3, _) = super::super::setup::project_profile(dir.path(), "proj-c", "onixresearch/c", 3)?;
    let (p4, _) = super::super::setup::project_profile(dir.path(), "proj-d", "onixresearch/d", 4)?;
    let profile = super::super::setup::make_service_profile(dir.path(), vec![p1, p2, p3, p4])?;
    let backends = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::BTreeMap::new()));
    let mut engine = super::super::setup::open_engine(profile, std::sync::Arc::clone(&backends))?;

    for (idx, pid) in ["proj-a", "proj-b", "proj-c", "proj-d"].iter().enumerate() {
        let resp = super::super::setup::post(
            &mut engine,
            "/api/projects",
            serde_json::json!({ "project_id": pid, "request_id": format!("enroll-{idx}") }),
        )?;
        assert_eq!(resp.status, 200);
    }
    let registry = super::super::setup::make_registry(
        &[
            ("onixresearch/a", "proj-a"),
            ("onixresearch/b", "proj-b"),
            ("onixresearch/c", "proj-c"),
            ("onixresearch/d", "proj-d"),
        ],
        Vec::new(),
    );
    engine.configure_runbooks(registry)?;

    super::two::run_standalone_dispatch_phase(&mut engine, &backends, &sha1)?;
    run_mixed_fanout_phase(&mut engine, &backends)?;
    Ok(())
}
