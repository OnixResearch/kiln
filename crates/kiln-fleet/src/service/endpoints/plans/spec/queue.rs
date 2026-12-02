//! Unit tests for work payload ranking, exhaustion, and deferral projection.

fn seed_work_payload_fixture(
    service: &crate::gateway::core::Service,
) -> Result<(kiln_impl_core::WorkLedger, kiln_impl_core::AttemptLedger), String> {
    let fleet_ready = super::test_work("fleet-ready", 30, true, 2, '1')?;
    let exhausted_work = super::test_work("greet-by-name", 20, true, 2, '2')?;
    let lattice_work = super::test_work("lattice-task", 10, false, 2, '3')?;
    let mut blocked_work = super::test_work("blocked-task", 5, true, 2, '4')?;
    blocked_work.dependencies = vec![super::test_content('c')?];

    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let (mut work_ledger, mut attempts) = super::empty_ledgers(service)?;
    for item in [&fleet_ready, &exhausted_work, &lattice_work, &blocked_work] {
        work_ledger
            .admit(item, None, &enrollment)
            .map_err(|err| err.message)?;
    }

    for n in 0..2 {
        let claimed = attempts
            .claim(&exhausted_work, 1_000 + n * 100, 50)
            .map_err(|err| err.message)?;
        attempts
            .block(&claimed.identity, claimed.fence, 1_010 + n * 100, "failed")
            .map_err(|err| err.message)?;
    }

    let fleet_ready_id = fleet_ready.identity().map_err(|err| err.message)?;
    service.record_tick_summary(crate::controls::TickSummary {
        ticked_at_ms: 2_000,
        free_slots: 0,
        planned_count: 0,
        performed_count: 0,
        deferred_count: 1,
        deferred: vec![crate::controls::DeferredItem {
            work: Some(fleet_ready_id.as_str().to_owned()),
            reason: "all available machines are draining".to_owned(),
        }],
        deferral_counts: std::collections::BTreeMap::from([(
            "all available machines are draining".to_owned(),
            1,
        )]),
    });
    Ok((work_ledger, attempts))
}

fn assert_ranked_work_entries(ranked: &[serde_json::Value]) -> Result<(), String> {
    assert_eq!(ranked.len(), 3);

    let first = ranked
        .first()
        .ok_or_else(|| "missing ranked[0]".to_owned())?;
    assert_eq!(first.get("title"), Some(&serde_json::json!("fleet-ready")));
    assert_eq!(first.get("exhausted"), Some(&serde_json::json!(false)));
    assert_eq!(first.get("attempt_count"), Some(&serde_json::json!(0)));
    assert_eq!(
        first.get("dispatch_target"),
        Some(&serde_json::json!("fleet"))
    );
    assert_eq!(
        first.get("deferral_reason"),
        Some(&serde_json::json!("all available machines are draining"))
    );

    let second = ranked
        .get(1)
        .ok_or_else(|| "missing ranked[1]".to_owned())?;
    assert_eq!(
        second.get("title"),
        Some(&serde_json::json!("greet-by-name"))
    );
    assert_eq!(second.get("exhausted"), Some(&serde_json::json!(true)));
    assert_eq!(second.get("attempt_count"), Some(&serde_json::json!(2)));
    assert_eq!(second.get("budget_attempts"), Some(&serde_json::json!(2)));
    assert_eq!(
        second.get("dispatch_target"),
        Some(&serde_json::json!("fleet"))
    );
    assert_eq!(
        second.get("deferral_reason"),
        Some(&serde_json::json!("attempt budget exhausted"))
    );

    let third = ranked
        .get(2)
        .ok_or_else(|| "missing ranked[2]".to_owned())?;
    assert_eq!(third.get("title"), Some(&serde_json::json!("lattice-task")));
    assert_eq!(third.get("exhausted"), Some(&serde_json::json!(false)));
    assert_eq!(third.get("attempt_count"), Some(&serde_json::json!(0)));
    assert_eq!(
        third.get("dispatch_target"),
        Some(&serde_json::json!("lattice"))
    );
    assert_eq!(
        third.get("deferral_reason"),
        Some(&serde_json::json!(
            "work does not permit interactive_agent; left for Lattice"
        ))
    );
    Ok(())
}

#[test]
fn build_work_payload_reports_exhausted_lattice_deferrals_and_totals() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let service = super::test_service(dir.path())?;
    let (work_ledger, attempts) = seed_work_payload_fixture(&service)?;

    let payload = service.build_work_payload(&work_ledger, &attempts, 1, 2_000);
    assert_eq!(payload.get("ready_unclaimed"), Some(&serde_json::json!(1)));
    assert_eq!(payload.get("total_ranked"), Some(&serde_json::json!(3)));
    assert_eq!(payload.get("total_blocked"), Some(&serde_json::json!(1)));
    assert_eq!(payload.get("truncated"), Some(&serde_json::json!(false)));

    let ranked = payload
        .get("ranked")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "ranked array missing".to_owned())?;
    assert_ranked_work_entries(ranked)
}

#[test]
fn active_claim_at_budget_cap_is_not_reported_exhausted() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let service = super::test_service(dir.path())?;
    let active_work = super::test_work("active-work", 10, true, 1, '5')?;

    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let (mut work_ledger, mut attempts) = super::empty_ledgers(&service)?;
    work_ledger
        .admit(&active_work, None, &enrollment)
        .map_err(|err| err.message)?;
    let _claimed = attempts
        .claim(&active_work, 1_000, 60_000)
        .map_err(|err| err.message)?;

    let payload = service.build_work_payload(&work_ledger, &attempts, 0, 2_000);
    let first = payload
        .pointer("/ranked/0")
        .ok_or_else(|| "missing ranked/0".to_owned())?;
    assert_eq!(first.get("attempt_count"), Some(&serde_json::json!(1)));
    assert_eq!(first.get("exhausted"), Some(&serde_json::json!(false)));
    assert_eq!(first.get("deferral_reason"), Some(&serde_json::json!(null)));
    Ok(())
}
