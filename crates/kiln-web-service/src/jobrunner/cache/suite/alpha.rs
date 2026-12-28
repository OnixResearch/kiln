fn metrics() -> crate::worker::cache::net::RestoreMetrics {
    crate::worker::cache::net::RestoreMetrics {
        transferred_bytes: 13,
        duration_ms: 1,
    }
}

fn assert_non_hit_outcomes(
    root: &std::path::Path,
    key: &crate::cache::CacheKey,
    envelope: &crate::cache::CacheEnvelope,
) -> super::helpers::TestResult {
    let cfg = super::helpers::profile_cfg();
    for outcome in [
        crate::cache::RestoreOutcome::Miss,
        crate::cache::RestoreOutcome::CorruptMiss,
        crate::cache::RestoreOutcome::DisabledInventoryBound,
    ] {
        let observation = crate::worker::cache::net::admit_restore(
            crate::cache::CacheRestore {
                entry: None,
                outcome,
            },
            root,
            key,
            &cfg,
            metrics(),
        )?;
        assert_eq!(observation.outcome, outcome.as_str());
        assert_eq!(
            observation.permits_publication(),
            outcome == crate::cache::RestoreOutcome::Miss
        );
        assert!(!root.join("cache-output").exists());
        assert!(
            crate::worker::cache::net::admit_restore(
                crate::cache::CacheRestore {
                    entry: Some(envelope.clone()),
                    outcome,
                },
                root,
                key,
                &cfg,
                metrics(),
            )
            .is_err()
        );
    }
    Ok(())
}

fn assert_conflicting_hits_rejected(
    root: &std::path::Path,
    key: &crate::cache::CacheKey,
    envelope: &crate::cache::CacheEnvelope,
) {
    let cfg = super::helpers::profile_cfg();
    assert!(
        crate::worker::cache::net::admit_restore(
            crate::cache::CacheRestore {
                entry: None,
                outcome: crate::cache::RestoreOutcome::Hit,
            },
            root,
            key,
            &cfg,
            metrics(),
        )
        .is_err()
    );
    let mut wrong_key = envelope.clone();
    wrong_key.entry.key.node_id = "another-job".into();
    assert!(
        crate::worker::cache::net::admit_restore(
            crate::cache::CacheRestore {
                entry: Some(wrong_key),
                outcome: crate::cache::RestoreOutcome::Hit,
            },
            root,
            key,
            &cfg,
            metrics(),
        )
        .is_err()
    );
    let mut corrupt = envelope.clone();
    corrupt.blake3 = crate::reports::Blake3Hex::parse("0".repeat(64))
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(
        crate::worker::cache::net::admit_restore(
            crate::cache::CacheRestore {
                entry: Some(corrupt),
                outcome: crate::cache::RestoreOutcome::Hit,
            },
            root,
            key,
            &cfg,
            metrics(),
        )
        .is_err()
    );
}

#[test]
fn degraded_restore_disables_publication_without_admitting_conflicting_or_unverified_entries()
-> super::helpers::TestResult {
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("input"), b"input")?;
    let envelope = crate::cache::CacheEnvelope::new(super::helpers::sample_entry(vec![
        super::helpers::sample_file("cache-output/object", b"verified"),
    ]))?;
    let key = envelope.entry.key.clone();
    assert_non_hit_outcomes(root.path(), &key, &envelope)?;
    assert_conflicting_hits_rejected(root.path(), &key, &envelope);
    assert!(!root.path().join("cache-output").exists());
    let observation = crate::worker::cache::net::admit_restore(
        crate::cache::CacheRestore {
            entry: Some(envelope.clone()),
            outcome: crate::cache::RestoreOutcome::Hit,
        },
        root.path(),
        &key,
        &super::helpers::profile_cfg(),
        metrics(),
    )?;
    assert!(observation.permits_publication());
    assert_eq!(observation.entry_blake3, Some(envelope.blake3));
    assert_eq!(
        std::fs::read(root.path().join("cache-output/object"))?,
        b"verified"
    );
    Ok(())
}

#[test]
fn fresh_output_inspection_rejects_symlink_ancestors_even_when_leaf_is_absent()
-> super::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let mut policy = super::helpers::profile_cfg();
    policy.paths = vec!["parent/output".into()];
    assert!(crate::worker::cache::require_absent_outputs(root.path(), &policy).is_ok());
    std::os::unix::fs::symlink(outside.path(), root.path().join("parent"))?;
    assert!(crate::worker::cache::require_absent_outputs(root.path(), &policy).is_err());
    assert!(!outside.path().join("output").exists());
    Ok(())
}

#[test]
fn local_transfers_bind_current_source_and_verify_before_writes() -> super::helpers::TestResult {
    let producer = tempfile::tempdir()?;
    let consumer = tempfile::tempdir()?;
    for root in [producer.path(), consumer.path()] {
        std::fs::write(root.join("input"), b"source")?;
    }
    std::fs::create_dir(producer.path().join("cache-output"))?;
    std::fs::write(producer.path().join("cache-output/product"), b"product")?;
    let cfg = super::helpers::profile_cfg();
    let key = crate::worker::cache::local_key("project", "job", &cfg, producer.path())?;
    let envelope = crate::worker::cache::collect_local(producer.path(), &key, &cfg)?;
    std::fs::write(consumer.path().join("input"), b"changed")?;
    assert!(crate::worker::cache::restore_local(consumer.path(), &envelope, &cfg).is_err());
    assert!(!consumer.path().join("cache-output").exists());
    std::fs::write(consumer.path().join("input"), b"source")?;
    let mut corrupt = envelope.clone();
    corrupt.blake3 = crate::reports::Blake3Hex::parse("0".repeat(64))
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(crate::worker::cache::restore_local(consumer.path(), &corrupt, &cfg).is_err());
    assert!(!consumer.path().join("cache-output").exists());
    crate::worker::cache::restore_local(consumer.path(), &envelope, &cfg)?;
    assert_eq!(
        std::fs::read(consumer.path().join("cache-output/product"))?,
        b"product"
    );
    Ok(())
}
