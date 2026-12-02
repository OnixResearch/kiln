use std::os::unix::fs::PermissionsExt as _;

fn retained_mtime_secs(store: &super::super::CacheStore, key: &super::super::CacheKey) -> u64 {
    let path = store.directory.join(
        key.identity()
            .unwrap_or_else(|error| unreachable!("key identity: {error}")),
    );
    std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .and_then(|time| {
            time.duration_since(std::time::UNIX_EPOCH)
                .map_err(std::io::Error::other)
        })
        .unwrap_or_else(|error| unreachable!("retained mtime: {error}"))
        .as_secs()
}

#[test]
fn count_and_age_retention_only_remove_verified_entries() {
    let root = super::private_root();
    let canonical = root.path().join("canonical-journal");
    std::fs::write(&canonical, b"never prune").unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let mut policy = super::profile(root.path());
    policy.maximum_entries = 1;
    let mut store = super::super::CacheStore::open(policy).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let first = super::envelope(b"first");
    store.publish(&first, super::now()).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let mut second = super::envelope(b"second");
    second.entry.key.inputs.insert(
        "Cargo.lock".into(),
        blake3::hash(b"new lock").to_hex().to_string(),
    );
    second = super::super::CacheEnvelope::new(second.entry).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    store
        .publish(&second, super::now())
        .unwrap_or_else(|error| {
            unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
        });
    assert!(
        store
            .restore(&first.entry.key, super::now())
            .unwrap_or_else(|error| unreachable!("evicted lookup: {error}"))
            .entry
            .is_none()
    );
    assert!(
        store
            .restore(&second.entry.key, super::now())
            .unwrap_or_else(|error| unreachable!("retained lookup: {error}"))
            .entry
            .is_some()
    );
    let second_modified = retained_mtime_secs(&store, &second.entry.key);
    let expired_clock =
        crate::host::Clock::fixed(second_modified.saturating_add(61).saturating_mul(1_000), 0);
    assert!(
        store
            .restore(&second.entry.key, expired_clock.wall_ms() / 1_000)
            .unwrap_or_else(|error| unreachable!("expired lookup: {error}"))
            .entry
            .is_none()
    );
    assert_eq!(
        std::fs::read(canonical).unwrap_or_else(|error| unreachable!("canonical journal: {error}")),
        b"never prune"
    );
}

#[test]
fn unknown_retained_data_and_nonprivate_directory_are_preserved_and_rejected() {
    let root = super::private_root();
    let policy = super::profile(root.path());
    let mut store = super::super::CacheStore::open(policy.clone()).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let historical = store.directory.join("unknown-historical-data");
    std::fs::write(&historical, b"keep").unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    assert!(
        store
            .publish(&super::envelope(b"new"), super::now())
            .is_err()
    );
    assert_eq!(
        std::fs::read(historical).unwrap_or_else(|error| unreachable!("historical file: {error}")),
        b"keep"
    );
    drop(store);
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap_or_else(
        |error| unreachable!("{}: {:?}", "cache fixture operation succeeds", error),
    );
    assert!(policy.preflight().is_err());
}

#[test]
fn staging_rejects_symlinks_and_nonprivate_directories_without_touching_targets() {
    let root = super::private_root();
    let outside = super::private_root();
    let policy = super::profile(root.path());
    let store = super::super::CacheStore::open(policy.clone())
        .unwrap_or_else(|error| unreachable!("{error}"));
    drop(store);
    let staging = root.path().join("kiln-cache-v1/staging");
    std::fs::remove_dir(&staging).unwrap_or_else(|error| unreachable!("{error}"));
    let retained = outside.path().join("retained");
    std::fs::write(&retained, b"not an orphan").unwrap_or_else(|error| unreachable!("{error}"));
    std::os::unix::fs::symlink(outside.path(), &staging)
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(super::super::CacheStore::open(policy.clone()).is_err());
    assert_eq!(
        std::fs::read(&retained).unwrap_or_else(|error| unreachable!("{error}")),
        b"not an orphan"
    );
    std::fs::remove_file(&staging).unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::create_dir(&staging).unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(super::super::CacheStore::open(policy).is_err());
}

#[test]
fn publication_authority_excludes_only_degraded_restore_outcomes() {
    for (outcome, is_allowed) in [
        ("miss", true),
        ("hit", true),
        ("corrupt_miss", false),
        ("disabled_inventory_bound", false),
    ] {
        let observation = super::super::CacheObservation {
            key: "a".repeat(64),
            outcome: outcome.into(),
            transferred_bytes: 0,
            duration_ms: 1,
            entry_blake3: None,
            source_tier: "local".into(),
        };
        assert_eq!(observation.permits_publication(), is_allowed);
    }
}
