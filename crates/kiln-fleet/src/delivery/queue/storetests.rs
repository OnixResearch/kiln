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

#[test]
fn store_initializes_conflict_aware_fast_flush_and_validates_policy_updates() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = super::MergeTrainStore::open(&fleet_db)?;

    let initial = store.status()?;
    assert_eq!(
        initial.policy.grouping_mode,
        kiln_review_core::merge_train::BatchGroupingMode::ConflictAware
    );
    assert_eq!(
        initial.policy.batch_wait_ms,
        kiln_review_core::merge_train::DEFAULT_BATCH_WAIT_MS
    );
    assert_eq!(
        initial.policy.idle_fast_flush_ms,
        Some(kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)
    );

    // Negative: invalid idle_fast_flush_ms > batch_wait_ms fails closed without mutating state.
    let invalid_policy = kiln_review_core::merge_train::MergeTrainPolicy {
        batch_wait_ms: 30_000,
        idle_fast_flush_ms: Some(30_001),
        ..kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush()
    };
    let err = store.update_policy(invalid_policy, 20_000);
    assert!(matches!(
        err,
        Err(super::MergeTrainStoreError::Domain(
            kiln_review_core::merge_train::MergeTrainError::InvalidPolicy { ref field, .. }
        )) if field == "idle_fast_flush_ms"
    ));
    assert_eq!(
        store.status()?.policy.idle_fast_flush_ms,
        Some(kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)
    );

    // Positive: valid explicit update persists across reopen.
    let custom_policy = kiln_review_core::merge_train::MergeTrainPolicy {
        idle_fast_flush_ms: Some(5_000),
        ..kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush()
    };
    let updated = store
        .update_policy(custom_policy, 25_000)
        .map_err(|error| error.to_string())?;
    assert_eq!(updated.policy.idle_fast_flush_ms, Some(5_000));
    drop(store);

    let reopened = super::MergeTrainStore::open(&fleet_db)?;
    assert_eq!(reopened.status()?.policy.idle_fast_flush_ms, Some(5_000));
    Ok(())
}

#[test]
fn failure_trace_builders_emit_bounded_sanitized_kiln_failure_trace_v1() {
    let oversized_paths: Vec<String> = (0..(super::MAX_CONFLICTED_PATHS_PER_EVENT + 10))
        .map(|idx| format!("crates/mod-{idx}/src/lib.rs\n"))
        .collect();
    let record = super::build_merge_train_kickback_failure_trace(
        &super::MergeTrainKickbackTraceInput {
            repository: "OnixResearch/kiln",
            host: "britton-desktop\r\n",
            candidate_id: "pr-42",
            target_branch: "dev",
            reason: super::FailureTraceKickbackReason::LogicConflict,
            conflicted_paths: &oversized_paths,
            at_ms: 1_700_000_001_000,
        },
    );
    assert_eq!(
        record.get("schema").and_then(serde_json::Value::as_str),
        Some(super::FAILURE_TRACE_SCHEMA_V1)
    );
    assert_eq!(
        record.get("hosts"),
        Some(&serde_json::json!(["britton-desktop"]))
    );
    assert_eq!(
        record
            .pointer("/events/0/kind/type")
            .and_then(serde_json::Value::as_str),
        Some("merge_train_kickback")
    );
    assert_eq!(
        record
            .pointer("/events/0/kind/reason")
            .and_then(serde_json::Value::as_str),
        Some("logic_conflict")
    );
    assert_eq!(
        record
            .pointer("/events/0/kind/conflicted_paths")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(super::MAX_CONFLICTED_PATHS_PER_EVENT)
    );

    // Invalid repository falls back safely to "unknown/unknown" and zero lease expiry clamps to >= 1.
    let attempt_trace = super::build_attempt_failure_trace(&super::AttemptFailureTraceInput {
        repository: "not-a-valid-repo",
        host: "",
        attempt_id: "att-1",
        work_id: "work-1",
        holder: "kiln@host/att-1",
        lease_expired_by_ms: 0,
        at_ms: 500,
    });
    assert_eq!(
        attempt_trace
            .get("repository")
            .and_then(serde_json::Value::as_str),
        Some("unknown/unknown")
    );
    assert_eq!(
        attempt_trace
            .pointer("/events/0/kind/lease_expired_by_ms")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
}
