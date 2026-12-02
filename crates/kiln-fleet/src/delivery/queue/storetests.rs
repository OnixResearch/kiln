//! Unit tests for SQLite-backed merge train persistence.

fn sample_enqueue(
    pr_number: u64,
    target_branch: &str,
    head_sha: &str,
    author: &str,
    enqueued_at_ms: u64,
) -> kiln_review_core::merge_train::MergeTrainCommand {
    kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
        pr_number,
        repository: "OnixResearch/kiln".to_owned(),
        target_branch: target_branch.to_owned(),
        head_sha: head_sha.to_owned(),
        change_id: None,
        author: author.to_owned(),
        reviewed: true,
        last_green_ms: Some(enqueued_at_ms.saturating_sub(1_000)),
        enqueued_at_ms,
    }
}

#[test]
fn sqlite_store_persists_state_across_reopen_and_rolls_back_domain_errors() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = super::MergeTrainStore::open(&fleet_db)?;

    let initial = store.status()?;
    assert!(!initial.paused);
    assert_eq!(initial.target_branch, "dev");
    assert!(initial.queue.is_empty());

    let mut enqueue_42 = sample_enqueue(
        42,
        "dev",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "alice",
        10_000,
    );
    if let kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
        ref mut change_id, ..
    } = enqueue_42
    {
        *change_id = Some("kzvqplmx".to_owned());
    }
    let (after_enq, outcome) = store
        .apply(enqueue_42, 10_000)
        .map_err(|error| error.to_string())?;
    assert_eq!(outcome.queue_position, Some(1));
    assert_eq!(after_enq.queue.len(), 1);

    let main_err = store.apply(
        sample_enqueue(
            43,
            "main",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "bob",
            10_500,
        ),
        10_500,
    );
    assert!(matches!(
        main_err,
        Err(super::MergeTrainStoreError::Domain(
            kiln_review_core::merge_train::MergeTrainError::TargetBranchForbidden { .. }
        ))
    ));

    let (paused, _) = store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::Pause {
                actor: "zulip:britton".to_owned(),
                reason: "hotfix window".to_owned(),
                at_ms: 11_000,
            },
            11_000,
        )
        .map_err(|error| error.to_string())?;
    assert!(paused.paused);
    assert_eq!(paused.paused_by.as_deref(), Some("zulip:britton"));
    assert_eq!(paused.paused_reason.as_deref(), Some("hotfix window"));
    drop(store);

    let reopened = super::MergeTrainStore::open(&fleet_db)?;
    let status = reopened.status()?;
    assert!(status.paused);
    assert_eq!(status.paused_by.as_deref(), Some("zulip:britton"));
    assert_eq!(status.paused_reason.as_deref(), Some("hotfix window"));
    assert_eq!(status.queue.len(), 1);
    assert_eq!(
        status.queue.first().map(|entry| entry.entry.pr_number),
        Some(42)
    );
    assert_eq!(status.metrics.enqueued_total, 1);
    Ok(())
}

#[test]
fn apply_sequence_persists_touched_paths_and_rolls_back_atomically_on_invalid_paths()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = super::MergeTrainStore::open(&fleet_db)?;

    let (status, outcomes) = store
        .apply_sequence(
            vec![
                sample_enqueue(
                    51,
                    "dev",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "alice",
                    10_000,
                ),
                kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                    pr_number: 51,
                    touched_paths: vec![
                        "crates/z/src/lib.rs".to_owned(),
                        "crates/a/src/lib.rs".to_owned(),
                        "crates/a/src/lib.rs".to_owned(),
                    ],
                },
            ],
            10_000,
        )
        .map_err(|error| error.to_string())?;
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes.first().and_then(|outcome| outcome.queue_position),
        Some(1)
    );
    assert_eq!(
        status
            .queue
            .first()
            .map(|entry| entry.entry.touched_paths.as_slice()),
        Some(
            [
                "crates/a/src/lib.rs".to_owned(),
                "crates/z/src/lib.rs".to_owned(),
            ]
            .as_slice()
        )
    );
    assert_invalid_touched_paths_rollback(&store)?;
    Ok(())
}

fn assert_invalid_touched_paths_rollback(store: &super::MergeTrainStore) -> Result<(), String> {
    let bad_path_err = store.apply_sequence(
        vec![
            sample_enqueue(
                52,
                "dev",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "bob",
                10_500,
            ),
            kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                pr_number: 52,
                touched_paths: vec!["../etc/passwd".to_owned()],
            },
        ],
        10_500,
    );
    assert!(matches!(
        bad_path_err,
        Err(super::MergeTrainStoreError::Domain(
            kiln_review_core::merge_train::MergeTrainError::InvalidInput { ref field, .. }
        )) if field == "touched_paths"
    ));

    let too_many: Vec<String> = (0..513).map(|i| format!("crates/p{i}/lib.rs")).collect();
    let too_many_err = store.apply_sequence(
        vec![
            sample_enqueue(
                53,
                "dev",
                "cccccccccccccccccccccccccccccccccccccccc",
                "carol",
                10_600,
            ),
            kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                pr_number: 53,
                touched_paths: too_many,
            },
        ],
        10_600,
    );
    assert!(matches!(
        too_many_err,
        Err(super::MergeTrainStoreError::Domain(
            kiln_review_core::merge_train::MergeTrainError::InvalidInput { ref field, .. }
        )) if field == "touched_paths"
    ));

    let persisted = store.status()?;
    assert_eq!(persisted.queue.len(), 1);
    assert_eq!(
        persisted.queue.first().map(|entry| entry.entry.pr_number),
        Some(51)
    );
    assert_eq!(persisted.metrics.enqueued_total, 1);
    Ok(())
}

#[test]
fn status_at_and_status_with_updated_ms_track_live_preview_events_and_timestamp()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = super::MergeTrainStore::open(&fleet_db)?;

    let (initial, initial_updated_ms) = store.status_with_updated_ms(5_000)?;
    assert_eq!(initial_updated_ms, 0);
    assert!(initial.next_batch_preview.is_none());
    assert!(initial.recent_events.is_empty());
    assert!(initial.policy.max_batch_size > 0);

    let (after_enq, _) = store
        .apply(
            sample_enqueue(
                77,
                "dev",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "alice",
                10_000,
            ),
            10_000,
        )
        .map_err(|error| error.to_string())?;
    assert!(after_enq.next_batch_preview.is_some());
    assert_eq!(after_enq.recent_events.len(), 1);

    let (live, updated_ms) = store.status_with_updated_ms(12_000)?;
    assert_eq!(updated_ms, 10_000);
    let preview = live
        .next_batch_preview
        .as_ref()
        .ok_or_else(|| "expected next_batch_preview".to_owned())?;
    assert_eq!(preview.planned_prs, vec![77]);
    assert_eq!(store.status_at(12_000)?, live);
    Ok(())
}
