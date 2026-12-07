fn seed_exhausted_and_lattice_work(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let profile = crate::support::harness::content('b')?;
    let mut exhausted = crate::support::harness::work(&"a".repeat(40), &profile, &["src"])?;
    exhausted.title = "greet-by-name".to_owned();
    exhausted.priority = 30;
    exhausted.budget.attempts = 2;

    let mut lattice = crate::support::harness::work(&"a".repeat(40), &profile, &["docs"])?;
    lattice.title = "docs-lattice".to_owned();
    lattice.priority = 20;
    lattice.permitted_effects.clear();
    lattice.aliases = vec![kiln_impl_core::SourceRef {
        kind: kiln_impl_core::WorkSourceKind::CairnTask,
        source: kiln_types::ExternalRef::new("cairn", "task", "docs/task-1")
            .map_err(|error| error.message)?,
        native_id: "docs/task-1".into(),
        version: crate::support::harness::content('3')?,
    }];

    let mut blocked = crate::support::harness::work(&"a".repeat(40), &profile, &["tests"])?;
    blocked.title = "blocked-dep".to_owned();
    blocked.priority = 10;
    blocked.dependencies = vec![crate::support::harness::content('c')?];
    blocked.aliases = vec![kiln_impl_core::SourceRef {
        kind: kiln_impl_core::WorkSourceKind::CairnTask,
        source: kiln_types::ExternalRef::new("cairn", "task", "tests/task-2")
            .map_err(|error| error.message)?,
        native_id: "tests/task-2".into(),
        version: crate::support::harness::content('4')?,
    }];

    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&exhausted, None)?;
    store.admit(&lattice, None)?;
    store.admit(&blocked, None)?;
    for n in 0..2 {
        let claimed = store
            .claim_next(1_000 + n * 100, 50)?
            .ok_or("exhausted work not claimed")?;
        store.block(&claimed.identity, claimed.fence, 1_010 + n * 100, "failed")?;
    }
    Ok(())
}

#[test]
fn work_and_snapshot_endpoints_expose_exhausted_lattice_and_totals()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    seed_exhausted_and_lattice_work(&fixture)?;

    // Default /v1/snapshot omits inline work rows while preserving exact counts.
    let slim_resp = fixture.call(crate::support::harness::PEER, "GET", "/v1/snapshot", None);
    assert_eq!(slim_resp.status, 200, "{}", slim_resp.body);
    let slim_work = slim_resp
        .body
        .get("work")
        .ok_or("missing work in slim snapshot")?;
    assert_eq!(slim_work.get("slim"), Some(&serde_json::json!(true)));
    assert_eq!(slim_work.get("total_ranked"), Some(&serde_json::json!(2)));
    assert_eq!(slim_work.get("total_blocked"), Some(&serde_json::json!(1)));
    assert_eq!(slim_work.get("work_total"), Some(&serde_json::json!(3)));
    assert_eq!(slim_work.get("ready_unclaimed"), Some(&serde_json::json!(1)));
    assert!(slim_work.get("ranked").is_none());
    assert!(slim_work.get("blocked").is_none());

    for path in ["/v1/work", "/v1/snapshot?slim=false"] {
        let work_obj = if path.starts_with("/v1/snapshot") {
            let resp = fixture.call(crate::support::harness::PEER, "GET", path, None);
            assert_eq!(resp.status, 200, "{path}: {}", resp.body);
            resp.body.get("work").cloned().ok_or("missing work in snapshot")?
        } else {
            let resp = fixture.call(crate::support::harness::PEER, "GET", path, None);
            assert_eq!(resp.status, 200, "{path}: {}", resp.body);
            resp.body
        };
        assert_eq!(work_obj.get("total_ranked"), Some(&serde_json::json!(2)));
        assert_eq!(work_obj.get("total_blocked"), Some(&serde_json::json!(1)));
        assert_eq!(work_obj.get("ready_unclaimed"), Some(&serde_json::json!(1)));
        assert_eq!(work_obj.get("truncated"), Some(&serde_json::json!(false)));
        assert_eq!(
            work_obj.pointer("/ranked/0/title"),
            Some(&serde_json::json!("greet-by-name"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/0/exhausted"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            work_obj.pointer("/ranked/0/attempt_count"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            work_obj.pointer("/ranked/0/dispatch_target"),
            Some(&serde_json::json!("fleet"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/0/deferral_reason"),
            Some(&serde_json::json!("attempt budget exhausted"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/title"),
            Some(&serde_json::json!("docs-lattice"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/exhausted"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/dispatch_target"),
            Some(&serde_json::json!("lattice"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/deferral_reason"),
            Some(&serde_json::json!(
                "work does not permit interactive_agent; left for Lattice"
            ))
        );
    }
    Ok(())
}
