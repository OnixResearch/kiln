//! Persistence and durable publication tests for [`super::super::ControlStore`].

#[test]
fn control_store_persists_atomically_and_reloads() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| format!("tempdir failed: {error}"))?;
    let db = dir.path().join("fleet.sqlite");
    let store = super::super::ControlStore::load(&db)?;

    store.mutate(|controls| {
        controls.set_dispatch_pause(true, Some("upgrade".into()), "britton-desktop", 100);
        controls.set_machine_drain(
            "aspen3",
            true,
            Some("gpu check".into()),
            "britton-desktop",
            105,
        );
        Ok(())
    })?;

    let controls_path = std::path::PathBuf::from(format!("{}.controls.json", db.display()));
    assert!(controls_path.is_file());

    let entries: Vec<String> = std::fs::read_dir(dir.path())
        .map_err(|error| format!("read_dir failed: {error}"))?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    assert_eq!(entries, vec!["fleet.sqlite.controls.json".to_owned()]);

    let reloaded = super::super::ControlStore::load(&db)?;
    let snap = reloaded.snapshot();
    assert!(snap.dispatch_pause.paused);
    assert_eq!(snap.dispatch_pause.reason.as_deref(), Some("upgrade"));
    assert!(snap.is_draining("aspen3"));
    Ok(())
}

#[test]
fn control_store_rejects_oversized_corrupt_and_wrong_schema() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| format!("tempdir failed: {error}"))?;
    let db = dir.path().join("fleet.sqlite");
    let store = super::super::ControlStore::load(&db)?;
    store.mutate(|controls| {
        controls.set_dispatch_pause(true, Some("upgrade".into()), "britton-desktop", 100);
        Ok(())
    })?;
    let snap = store.snapshot();
    let controls_path = std::path::PathBuf::from(format!("{}.controls.json", db.display()));
    let saved_bytes =
        std::fs::read(&controls_path).map_err(|error| format!("read controls failed: {error}"))?;

    let oversized_len = usize::try_from(super::super::MAX_CONTROLS_BYTES)
        .map_err(|_| "MAX_CONTROLS_BYTES exceeds usize".to_owned())?
        .saturating_add(16);
    let oversized_bytes = vec![b'x'; oversized_len];
    assert!(super::super::publish_controls_bytes(&controls_path, &oversized_bytes).is_err());

    let oversized_mutate = store.mutate(|controls| {
        for idx in 0..800 {
            controls.set_machine_drain(
                &format!("machine-{idx:04}"),
                true,
                Some("x".repeat(super::super::MAX_REASON_BYTES)),
                "britton-desktop",
                200,
            );
        }
        Ok(())
    });
    assert!(oversized_mutate.is_err());
    assert_eq!(store.snapshot(), snap);
    assert_eq!(std::fs::read(&controls_path).ok(), Some(saved_bytes));

    let bad_db = dir.path().join("bad.sqlite");
    let bad_path = std::path::PathBuf::from(format!("{}.controls.json", bad_db.display()));
    std::fs::write(&bad_path, b"{not-json").map_err(|error| format!("write failed: {error}"))?;
    assert!(super::super::ControlStore::load(&bad_db).is_err());

    let wrong_schema = serde_json::json!({
        "schema": "kiln.fleet-controls.v999",
        "dispatch_pause": super::super::DispatchPauseState::default(),
        "drained_machines": std::collections::BTreeMap::<String, super::super::DrainRecord>::new(),
    });
    std::fs::write(&bad_path, wrong_schema.to_string())
        .map_err(|error| format!("write failed: {error}"))?;
    assert!(super::super::ControlStore::load(&bad_db).is_err());

    std::fs::write(&bad_path, &oversized_bytes)
        .map_err(|error| format!("write failed: {error}"))?;
    assert!(super::super::ControlStore::load(&bad_db).is_err());
    Ok(())
}
