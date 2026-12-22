#[test]
fn compatible_peers_share_keys_but_changed_input_bytes_do_not() -> super::helpers::TestResult {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    std::fs::write(first.path().join("input"), b"same input")?;
    std::fs::write(second.path().join("input"), b"same input")?;
    let mut producer: crate::jobrunner::exec::cfg::WorkerProfile =
        serde_json::from_slice(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/web-worker/profile.json"
        )))?;
    producer.work_root = first.path().join("jobs");
    let mut consumer = producer.clone();
    consumer.work_root = second.path().join("jobs");
    consumer.repository_path = second.path().join("repository");
    consumer.token_file = second.path().join("worker.token");
    let cfg = super::helpers::profile_cfg();
    let producer_key =
        crate::worker::cache::local_key(&producer.project_id, "build", &cfg, first.path())?;
    let consumer_key =
        crate::worker::cache::local_key(&consumer.project_id, "build", &cfg, second.path())?;
    assert_eq!(producer_key, consumer_key);
    std::fs::write(second.path().join("input"), b"changed input")?;
    assert_ne!(
        producer_key,
        crate::worker::cache::local_key(&consumer.project_id, "build", &cfg, second.path())?,
    );
    Ok(())
}

#[test]
fn two_independent_checkouts_exchange_verified_data_without_source_or_credential_copy()
-> super::helpers::TestResult {
    let producer = tempfile::tempdir()?;
    let consumer = tempfile::tempdir()?;
    std::fs::create_dir(producer.path().join("cache-output"))?;
    std::fs::write(
        producer.path().join("cache-output/object"),
        b"compiler object",
    )?;
    std::fs::write(producer.path().join("input"), b"not an output")?;
    let cfg = super::helpers::profile_cfg();
    let mut state = crate::worker::cache::scan::CollectState::with_capacity(cfg.maximum_files);
    crate::worker::cache::scan::collect(
        producer.path(),
        std::path::Path::new("cache-output"),
        &cfg,
        &mut state,
    )?;
    let entry = super::helpers::sample_entry(state.into_files());
    assert_eq!(entry.verify(1024, 8)?, 15);
    crate::worker::cache::apply::restore_entry(consumer.path(), &entry)?;
    assert_eq!(
        std::fs::read(consumer.path().join("cache-output/object"))?,
        b"compiler object"
    );
    assert!(!consumer.path().join("input").exists());
    crate::worker::cache::apply::restore_entry(consumer.path(), &entry)?;
    Ok(())
}

#[test]
fn unsafe_publish_paths_links_and_total_size_are_rejected() -> super::helpers::TestResult {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("cache-output"))?;
    let outside = tempfile::NamedTempFile::new()?;
    std::os::unix::fs::symlink(outside.path(), root.path().join("cache-output/link"))?;
    let cfg = super::helpers::profile_cfg();
    let mut state = crate::worker::cache::scan::CollectState::with_capacity(cfg.maximum_files);
    assert!(
        crate::worker::cache::scan::collect(
            root.path(),
            std::path::Path::new("cache-output"),
            &cfg,
            &mut state,
        )
        .is_err()
    );
    std::fs::remove_file(root.path().join("cache-output/link"))?;
    std::fs::write(root.path().join("cache-output/.env"), b"credentials")?;
    assert!(
        crate::worker::cache::scan::collect(
            root.path(),
            std::path::Path::new("cache-output/.env"),
            &cfg,
            &mut state,
        )
        .is_err()
    );
    std::fs::write(root.path().join("cache-output/large"), vec![0u8; 1025])?;
    assert!(
        crate::worker::cache::scan::collect(
            root.path(),
            std::path::Path::new("cache-output/large"),
            &cfg,
            &mut state,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn preflight_rejects_later_symlink_or_conflict_before_any_restore_write()
-> super::helpers::TestResult {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("cache-output"))?;
    let outside = tempfile::tempdir()?;
    std::os::unix::fs::symlink(outside.path(), root.path().join("cache-output/bad-parent"))?;
    let entry = super::helpers::sample_entry(vec![
        super::helpers::sample_file("cache-output/first", b"valid"),
        super::helpers::sample_file("cache-output/bad-parent/second", b"valid"),
    ]);
    entry.verify(1024, 8)?;
    assert!(crate::worker::cache::apply::restore_entry(root.path(), &entry).is_err());
    assert!(!root.path().join("cache-output/first").exists());
    assert!(!outside.path().join("second").exists());
    Ok(())
}
