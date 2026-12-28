use base64::Engine as _;

#[test]
fn cold_publish_warm_restore_is_immutable_and_survives_store_reopen() {
    let root = super::private_root();
    let policy = super::profile(root.path());
    let mut store = super::super::CacheStore::open(policy.clone()).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    assert!(
        store
            .restore(&super::key(), super::now())
            .unwrap_or_else(|error| unreachable!("cold restore: {error}"))
            .entry
            .is_none()
    );
    let entry = super::envelope(b"actual compiler cache bytes");
    assert!(
        store
            .publish(&entry, super::now())
            .unwrap_or_else(|error| unreachable!("initial publication: {error}"))
    );
    assert!(
        !store
            .publish(&entry, super::now())
            .unwrap_or_else(|error| unreachable!("idempotent publication: {error}"))
    );
    assert_eq!(
        store
            .restore(&super::key(), super::now())
            .unwrap_or_else(|error| unreachable!("warm restore: {error}"))
            .entry
            .unwrap_or_else(|| unreachable!("published entry"))
            .entry,
        entry.entry
    );
    assert!(
        store
            .publish(
                &super::envelope(b"different bytes under same input key"),
                super::now()
            )
            .is_err()
    );
    drop(store);
    let mut second = super::super::CacheStore::open(policy).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    assert_eq!(
        second
            .restore(&super::key(), super::now())
            .unwrap_or_else(|error| unreachable!("reopened restore: {error}"))
            .entry
            .unwrap_or_else(|| unreachable!("retained entry"))
            .blake3,
        entry.blake3
    );
}

#[test]
fn content_key_scope_path_and_bounds_are_admitted_before_storage() {
    let root = super::private_root();
    let mut store =
        super::super::CacheStore::open(super::profile(root.path())).unwrap_or_else(|error| {
            unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
        });
    let good = super::envelope(b"verified");
    assert_eq!(
        good.verify(4096, 8)
            .unwrap_or_else(|error| unreachable!("verified content: {error}")),
        8
    );
    let mut bad = good.clone();
    bad.entry
        .files
        .first_mut()
        .unwrap_or_else(|| unreachable!("{}", "fixture includes a cache file"))
        .body_base64 = base64::engine::general_purpose::STANDARD.encode(b"tampered");
    assert!(store.publish(&bad, super::now()).is_err());
    bad = good.clone();
    bad.entry
        .files
        .first_mut()
        .unwrap_or_else(|| unreachable!("{}", "fixture includes a cache file"))
        .path = "../escape".into();
    assert!(store.publish(&bad, super::now()).is_err());
    bad = good.clone();
    bad.entry
        .files
        .first_mut()
        .unwrap_or_else(|| unreachable!("{}", "fixture includes a cache file"))
        .path = "target/cache/.env".into();
    assert!(store.publish(&bad, super::now()).is_err());
    bad = good.clone();
    bad.entry.key.project_id = "other-project".into();
    assert!(store.publish(&bad, super::now()).is_err());
    bad = good.clone();
    bad.entry.key.toolchain = "unreviewed".into();
    assert!(store.publish(&bad, super::now()).is_err());
    assert!(good.verify(7, 8).is_err());
    assert!(good.verify(4096, 0).is_err());
    assert!(
        store
            .restore(&super::key(), super::now())
            .unwrap_or_else(|error| unreachable!("cold restore: {error}"))
            .entry
            .is_none()
    );
}

#[test]
fn corrupted_retained_content_and_symlinks_never_restore() {
    let root = super::private_root();
    let mut store =
        super::super::CacheStore::open(super::profile(root.path())).unwrap_or_else(|error| {
            unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
        });
    let entry = super::envelope(b"verified");
    store.publish(&entry, super::now()).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let path = store
        .directory
        .join(super::key().identity().unwrap_or_else(|error| {
            unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
        }));
    std::fs::write(&path, b"corrupt").unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let restored = store
        .restore(&super::key(), super::now())
        .unwrap_or_else(|error| unreachable!("measured corrupt restore: {error}"));
    assert!(restored.entry.is_none());
    assert_eq!(restored.outcome, super::super::RestoreOutcome::CorruptMiss);
    std::fs::remove_file(&path).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let outside = root.path().join("outside");
    std::fs::write(&outside, b"private").unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    std::os::unix::fs::symlink(&outside, &path).unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    let restored = store
        .restore(&super::key(), super::now())
        .unwrap_or_else(|error| unreachable!("measured symlink restore: {error}"));
    assert!(restored.entry.is_none());
    assert_eq!(restored.outcome, super::super::RestoreOutcome::CorruptMiss);
    assert_eq!(
        std::fs::read(outside).unwrap_or_else(|error| unreachable!("outside file: {error}")),
        b"private"
    );
}

#[test]
fn input_producer_toolchain_platform_and_output_declarations_change_identity() {
    let original = super::key();
    let original_id = original.identity().unwrap_or_else(|error| {
        unreachable!("{}: {:?}", "cache fixture operation succeeds", error)
    });
    for variant in 0..6 {
        let mut changed = original.clone();
        match variant {
            0 => changed.producer.push_str("-new"),
            1 => changed.toolchain.push_str("-new"),
            2 => changed.platform.push_str("-new"),
            3 => {
                changed.inputs.insert(
                    "Cargo.lock".into(),
                    blake3::hash(b"other").to_hex().to_string(),
                );
            }
            4 => changed.project_id.push_str("-new"),
            _ => changed.paths.push("other-cache".into()),
        }
        assert_ne!(
            changed
                .identity()
                .unwrap_or_else(|error| unreachable!("changed key: {error}")),
            original_id
        );
    }
}

// r[verify kiln.hosted.microvm.cache_integrity]
#[test]
fn hostile_returns_cannot_replace_existing_entry() {
    let root = super::private_root();
    let mut store = super::super::CacheStore::open(super::profile(root.path()))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let original = super::envelope(b"immutable");
    assert!(
        store
            .publish(&original, super::now())
            .unwrap_or_else(|e| unreachable!("{e}"))
    );
    let path = store.directory.join(
        super::key()
            .identity()
            .unwrap_or_else(|e| unreachable!("{e}")),
    );
    let before = std::fs::read(&path).unwrap_or_else(|e| unreachable!("{e}"));
    let mut mismatch = original.clone();
    mismatch.blake3 = crate::reports::Blake3Hex::parse("0".repeat(64))
        .unwrap_or_else(|error| unreachable!("{error}"));
    for hostile in [
        super::envelope(&vec![0; 4097]),
        mismatch,
        super::envelope(b"second send"),
    ] {
        assert!(store.publish(&hostile, super::now()).is_err());
        assert_eq!(
            std::fs::read(&path).unwrap_or_else(|e| unreachable!("{e}")),
            before
        );
    }
}
