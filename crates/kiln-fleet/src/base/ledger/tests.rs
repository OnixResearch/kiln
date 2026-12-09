#[test]
// r[verify kiln.fleet.api]
fn store_errors_map_to_consistent_statuses() {
    for (error, status) in [
        ("fleet_claim_unknown: no such fleet claim", 404),
        ("fleet_claim_stale: stale fence", 409),
        ("fleet_decision_operator: only an operator", 403),
        ("fleet_scope_path: bad path", 400),
        ("implementation_fence_stale: attempt does not own", 409),
        ("implementation_dispatch_bounds: x", 400),
        ("database is locked", 500),
        ("Weird: text", 500),
    ] {
        assert_eq!(super::classify(error).status(), status, "{error}");
    }
}

#[test]
// r[verify kiln.storage.wal_writer]
// r[verify kiln.storage.read_only_snapshot]
// r[verify kiln.storage.read_only_snapshot.refusal]
fn wal_store_opens_wal_mode_pools_connections_and_snapshot_reads_cleanly() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let db = dir.path().join("fleet-wal.sqlite");
    let enrollment_path = dir.path().join("enrollment.json");
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let encoded = serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?;
    std::fs::write(&enrollment_path, encoded).map_err(|error| error.to_string())?;

    let default_store = super::Store::load(&db, &enrollment_path, None, None)?;
    assert!(!default_store.wal_mode());
    assert!(default_store.open_read_only_snapshot().is_err());
    assert!(!db.exists());

    let wal_store = default_store.with_wal(true);
    assert!(wal_store.wal_mode());
    assert_eq!(wal_store.pooled_count(), 0);

    let empty_roles = std::collections::BTreeSet::new();
    {
        let mut writer = wal_store.open_pooled(&empty_roles)?;
        let _paused = writer.implementer_mut()?.fleet_pause_machine(
            "aspen3",
            "wal pool verification".to_owned(),
            60_000,
            None,
            "operator",
            true,
            1_000,
        )?;
        let refused =
            kiln_implementer::Implementer::open_read_only(&db, wal_store.enrollment.clone());
        assert!(
            refused
                .as_ref()
                .err()
                .is_some_and(|message| message.contains("WAL")),
            "expected WAL refusal, got {refused:?}"
        );
        let mut snapshot = wal_store.open_read_only_snapshot()?;
        let state = snapshot.fleet_state()?;
        assert!(matches!(
            state.machine_pauses.get("aspen3"),
            Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
        ));
        assert!(snapshot.fleet_head_rv()? >= 1);
        let _work = snapshot.work()?;
        let _attempts = snapshot.attempts()?;
    }

    assert_eq!(wal_store.pooled_count(), 1);
    {
        let mut reused = wal_store.open_pooled(&empty_roles)?;
        assert_eq!(wal_store.pooled_count(), 0);
        let state = reused.implementer_mut()?.fleet_state()?;
        assert!(matches!(
            state.machine_pauses.get("aspen3"),
            Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
        ));
    }
    assert_eq!(wal_store.pooled_count(), 1);

    let rollback_store = wal_store.with_wal(false);
    assert!(!rollback_store.wal_mode());
    assert_eq!(rollback_store.pooled_count(), 0);
    Ok(())
}

#[test]
fn read_only_store_pool_reuses_connections_reads_wal_and_refuses_writes() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let db = dir.path().join("fleet-ro-pool.sqlite");
    let enrollment_path = dir.path().join("enrollment.json");
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let encoded = serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?;
    std::fs::write(&enrollment_path, encoded).map_err(|error| error.to_string())?;

    let wal_store = super::Store::load(&db, &enrollment_path, None, None)?.with_wal(true);
    assert!(wal_store.checkout_read_only().is_err());
    assert!(!db.exists());

    {
        let mut writer = wal_store.open_pooled(&std::collections::BTreeSet::new())?;
        let _paused = writer.implementer_mut()?.fleet_pause_machine(
            "aspen3",
            "ro pool test".to_owned(),
            60_000,
            None,
            "operator",
            true,
            1_000,
        )?;
    }

    assert_eq!(wal_store.read_pool().pooled_count(), 0);
    {
        let pooled = wal_store.checkout_read_only()?;
        let write_attempt = pooled
            .connection()?
            .execute("CREATE TABLE should_fail (id INTEGER)", []);
        assert!(
            write_attempt.is_err(),
            "read-only connection must refuse writes"
        );
    }
    assert_eq!(wal_store.read_pool().pooled_count(), 1);
    assert!(
        wal_store
            .fleet_head_rv_read_only()
            .is_some_and(|rv| rv >= 1)
    );
    assert_eq!(wal_store.list_api_tokens_read_only(), Some(Vec::new()));
    assert_eq!(wal_store.read_pool().pooled_count(), 1);
    Ok(())
}
