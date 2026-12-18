use super::{enqueue_cmd, must_ok, must_some, set_paths_cmd, test_state};
use crate::merge_train::validation::is_forbidden_main_branch;
use crate::merge_train::*;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

#[test]
fn state_and_status_roundtrip_serde_json_deterministically() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(7, 5_000)));
    must_ok(state.apply(enqueue_cmd(8, 6_000)));
    must_ok(state.apply(MergeTrainCommand::Pause {
        actor: "wolf".to_string(),
        reason: "deploy window".to_string(),
        at_ms: 7_000,
    }));

    let Ok(json) = serde_json::to_string(&state) else {
        unreachable!("state serializes to JSON");
    };
    let Ok(decoded): Result<MergeTrainState, _> = serde_json::from_str(&json) else {
        unreachable!("state deserializes from JSON");
    };
    assert_eq!(state, decoded);

    let status = state.status();
    assert!(status.paused);
    assert_eq!(status.queue.len(), 2);
    assert_eq!(status.queue.first().map(|q| q.position), Some(1));
    assert_eq!(status.queue.get(1).map(|q| q.position), Some(2));
    assert!(serde_json::to_string(&status).is_ok());
}

#[test]
fn compute_batch_id_is_deterministic_and_sensitive_to_inputs() {
    let entry1 = MergeTrainEntry {
        pr_number: 1,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "sha-a".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: 900,
        enqueued_at_ms: 1_000,
        touched_paths: Vec::new(),
        fifo_skips: 0,
        derivation: None,
    };
    let id1 = compute_batch_id(
        "OnixResearch/kiln",
        "dev",
        "base-1",
        core::slice::from_ref(&entry1),
        1,
    );
    let id2 = compute_batch_id(
        "OnixResearch/kiln",
        "dev",
        "base-1",
        core::slice::from_ref(&entry1),
        1,
    );
    let id_diff_base = compute_batch_id(
        "OnixResearch/kiln",
        "dev",
        "base-2",
        core::slice::from_ref(&entry1),
        1,
    );
    let id_diff_seq = compute_batch_id(
        "OnixResearch/kiln",
        "dev",
        "base-1",
        core::slice::from_ref(&entry1),
        2,
    );

    assert_eq!(id1, id2);
    assert_ne!(id1, id_diff_base);
    assert_ne!(id1, id_diff_seq);
    assert!(id1.as_str().starts_with("mtb-"));
}

#[test]
fn legacy_merge_train_state_json_deserializes_with_backward_compatible_defaults() {
    let legacy_json = r#"{
        "schema_version": 1,
        "repository": "OnixResearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "base-legacy-1",
        "policy": {
            "allowed_targets": ["dev"],
            "forbid_main_target": true,
            "max_train_entries": 128,
            "max_batch_size": 5,
            "batch_wait_ms": 1800000,
            "green_window_ms": 28800000,
            "max_conflict_iterations": 3,
            "mechanical_allowlist": { "rules": [] }
        },
        "paused": false,
        "paused_by": null,
        "paused_reason": null,
        "paused_at_ms": null,
        "last_resumed_by": null,
        "last_resumed_at_ms": null,
        "next_batch_seq": 4,
        "queued": [
            {
                "pr_number": 42,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "head-42",
                "change_id": "chg-42",
                "author": "alice",
                "reviewed": true,
                "last_green_ms": 9000,
                "enqueued_at_ms": 10000
            }
        ],
        "active_batch": null,
        "bisect": null,
        "metrics": {
            "enqueued_total": 10,
            "landed_total": 9,
            "auto_dequeued_sync_total": 0,
            "mechanical_autofix_total": 1,
            "logic_kickback_total": 0,
            "batch_ci_runs_total": 4,
            "bisect_ejected_total": 0,
            "interacting_pair_ejected_total": 0,
            "target_drift_invalidations_total": 0,
            "total_wait_ms": 50000,
            "conflict_iterations_total": 1
        }
    }"#;

    let decoded: MergeTrainState = match serde_json::from_str(legacy_json) {
        Ok(v) => v,
        Err(err) => unreachable!("legacy MergeTrainState JSON must deserialize: {err}"),
    };
    assert_eq!(decoded.policy.grouping_mode, BatchGroupingMode::StrictFifo);
    assert_eq!(decoded.policy.max_fifo_skips, DEFAULT_MAX_FIFO_SKIPS);
    assert_eq!(decoded.metrics.conflict_aware_reorders_total, 0);
    let entry = must_some(decoded.queued.first());
    assert_eq!(entry.pr_number, 42);
    assert!(entry.touched_paths.is_empty());
    assert_eq!(entry.fifo_skips, 0);
    assert!(decoded.recent_events.is_empty());
    assert!(decoded.policy.validate().is_ok());
}

#[test]
fn merge_train_event_json_round_trip_and_all_kinds_match_serde() {
    let all_kinds = [
        (MergeTrainEventKind::Enqueued, "enqueued"),
        (MergeTrainEventKind::AutoDequeued, "auto_dequeued"),
        (MergeTrainEventKind::Dequeued, "dequeued"),
        (MergeTrainEventKind::BatchPlanned, "batch_planned"),
        (
            MergeTrainEventKind::MechanicalRegenerated,
            "mechanical_regenerated",
        ),
        (
            MergeTrainEventKind::LogicConflictKickback,
            "logic_conflict_kickback",
        ),
        (MergeTrainEventKind::BatchLanded, "batch_landed"),
        (
            MergeTrainEventKind::BatchFailedBisecting,
            "batch_failed_bisecting",
        ),
        (MergeTrainEventKind::CulpritEjected, "culprit_ejected"),
        (MergeTrainEventKind::TargetMoved, "target_moved"),
        (MergeTrainEventKind::Paused, "paused"),
        (MergeTrainEventKind::Resumed, "resumed"),
    ];

    for (kind, expected_str) in all_kinds {
        assert_eq!(kind.as_str(), expected_str);
        assert_eq!(kind.to_string(), expected_str);
        let encoded = match serde_json::to_string(&kind) {
            Ok(v) => v,
            Err(err) => unreachable!("serialize kind failed: {err}"),
        };
        assert_eq!(encoded, format!("\"{expected_str}\""));
        let decoded: MergeTrainEventKind = match serde_json::from_str(&encoded) {
            Ok(v) => v,
            Err(err) => unreachable!("deserialize kind failed: {err}"),
        };
        assert_eq!(decoded, kind);
    }

    let batch_id = must_ok(BatchId::new("mtb-0123456789abcdef0123456789abcdef"));
    let event = MergeTrainEvent::new(
        MergeTrainEventKind::LogicConflictKickback,
        "OnixResearch/kiln",
        "dev",
        1_700_000_000_000,
    )
    .with_batch_id(batch_id.clone())
    .with_pr_numbers(vec![101, 102])
    .with_landed_sha("sha-landed-1")
    .with_base_sha("sha-base-0")
    .with_conflicts(vec![ConflictLocation {
        path: "crates/kiln-review-core/src/merge_train.rs".to_string(),
        line: Some(42),
    }])
    .with_actor("operator-alice")
    .with_details("non-mechanical conflict in merge_train.rs");

    assert_eq!(event.schema_version, MERGE_TRAIN_EVENT_SCHEMA_VERSION);
    assert_eq!(event.kind, MergeTrainEventKind::LogicConflictKickback);
    assert_eq!(event.batch_id, Some(batch_id));
    assert_eq!(event.pr_numbers, vec![101, 102]);
    assert_eq!(event.landed_sha.as_deref(), Some("sha-landed-1"));
    assert_eq!(event.base_sha.as_deref(), Some("sha-base-0"));
    assert_eq!(event.conflicts.len(), 1);
    assert_eq!(event.actor.as_deref(), Some("operator-alice"));
    assert_eq!(
        event.details.as_deref(),
        Some("non-mechanical conflict in merge_train.rs")
    );

    let json = match serde_json::to_string(&event) {
        Ok(v) => v,
        Err(err) => unreachable!("serialize MergeTrainEvent failed: {err}"),
    };
    let round_tripped: MergeTrainEvent = match serde_json::from_str(&json) {
        Ok(v) => v,
        Err(err) => unreachable!("deserialize MergeTrainEvent failed: {err}"),
    };
    assert_eq!(round_tripped, event);
}

#[test]
fn recent_events_records_all_lifecycle_transitions_and_caps_at_ring_limit() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
        regenerator_id: "cargo_lock".to_string(),
    }]));
    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        max_conflict_iterations: 1,
        mechanical_allowlist: allowlist,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "sha-0",
        policy,
    ));

    // 1. Enqueue + PrSynchronized (same SHA no-op, then changed SHA -> AutoDequeued).
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 1,
        new_head_sha: "head-sha-1".to_string(),
        observed_at_ms: 10_100,
    }));
    assert_eq!(state.recent_events.len(), 1);
    must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 1,
        new_head_sha: "head-sha-1-new".to_string(),
        observed_at_ms: 10_200,
    }));

    // 2. Enqueue + Dequeue + Pause + Resume.
    must_ok(state.apply(enqueue_cmd(2, 10_300)));
    must_ok(state.apply(MergeTrainCommand::Dequeue {
        pr_number: 2,
        actor: "ops".to_string(),
        reason: "manual drop".to_string(),
    }));
    must_ok(state.apply(MergeTrainCommand::Pause {
        actor: "ops".to_string(),
        reason: "maintenance".to_string(),
        at_ms: 10_400,
    }));
    must_ok(state.apply(MergeTrainCommand::Resume {
        actor: "ops".to_string(),
        at_ms: 10_500,
    }));

    // 3. TargetMoved (changed SHA -> TargetMoved, same SHA -> no-op).
    must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "sha-1".to_string(),
        observed_at_ms: 10_600,
    }));
    let len_after_move = state.recent_events.len();
    must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "sha-1".to_string(),
        observed_at_ms: 10_650,
    }));
    assert_eq!(state.recent_events.len(), len_after_move);

    // 4. FlushBatch -> BatchPlanned (with operator actor), MechanicalRegenerated,
    //    exceeding conflict iteration limit -> CulpritEjected.
    must_ok(state.apply(enqueue_cmd(3, 10_700)));
    let flush_out = must_ok(state.apply(MergeTrainCommand::FlushBatch {
        actor: "ops-flush".to_string(),
        at_ms: 10_800,
    }));
    let b1 = must_some(flush_out.planned_batch);
    assert_eq!(
        state.recent_events.last().and_then(|e| e.actor.as_deref()),
        Some("ops-flush")
    );
    must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: b1.batch_id.clone(),
        pr_number: 3,
        locations: vec![ConflictLocation {
            path: "Cargo.lock".to_string(),
            line: Some(10),
        }],
        observed_at_ms: 10_900,
    }));
    must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: b1.batch_id,
        pr_number: 3,
        locations: vec![ConflictLocation {
            path: "Cargo.lock".to_string(),
            line: Some(20),
        }],
        observed_at_ms: 11_000,
    }));

    // 5. LogicConflictKickback.
    must_ok(state.apply(enqueue_cmd(4, 11_100)));
    let (b2, _) = must_some(must_ok(state.plan_next_batch(11_200, true)));
    must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: b2.batch_id,
        pr_number: 4,
        locations: vec![ConflictLocation {
            path: "src/lib.rs".to_string(),
            line: Some(42),
        }],
        observed_at_ms: 11_300,
    }));

    // 6. BatchFailedBisecting -> bisect probe BatchPlanned -> BatchLanded + CulpritEjected.
    must_ok(state.apply(enqueue_cmd(5, 11_400)));
    must_ok(state.apply(enqueue_cmd(6, 11_500)));
    let (b3, _) = must_some(must_ok(state.plan_next_batch(11_600, false)));
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: b3.batch_id,
        tested_base_sha: "sha-1".to_string(),
        reason: Some("combined tests failed".to_string()),
        completed_at_ms: 11_700,
    }));
    let probe1 = must_some(state.active_batch.clone());
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: probe1.batch_id,
        tested_base_sha: "sha-1".to_string(),
        landed_sha: "sha-2".to_string(),
        completed_at_ms: 11_800,
        conflict_iterations: 0,
    }));
    let probe2 = must_some(state.active_batch.clone());
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: probe2.batch_id,
        tested_base_sha: "sha-1".to_string(),
        reason: Some("pr 6 broken".to_string()),
        completed_at_ms: 11_900,
    }));

    // Rejected command must NOT mutate recent_events.
    let events_before_err = state.recent_events.clone();
    assert!(
        state
            .apply(MergeTrainCommand::Dequeue {
                pr_number: 999,
                actor: "ops".to_string(),
                reason: "missing".to_string(),
            })
            .is_err()
    );
    assert_eq!(state.recent_events, events_before_err);

    let kinds: Vec<MergeTrainEventKind> = state.recent_events.iter().map(|e| e.kind).collect();
    for expected_kind in [
        MergeTrainEventKind::Enqueued,
        MergeTrainEventKind::AutoDequeued,
        MergeTrainEventKind::Dequeued,
        MergeTrainEventKind::Paused,
        MergeTrainEventKind::Resumed,
        MergeTrainEventKind::TargetMoved,
        MergeTrainEventKind::BatchPlanned,
        MergeTrainEventKind::MechanicalRegenerated,
        MergeTrainEventKind::LogicConflictKickback,
        MergeTrainEventKind::BatchFailedBisecting,
        MergeTrainEventKind::CulpritEjected,
        MergeTrainEventKind::BatchLanded,
    ] {
        assert!(
            kinds.contains(&expected_kind),
            "expected event kind {expected_kind:?} in {kinds:?}"
        );
    }

    // Verify strict ring-buffer cap at MAX_RECENT_MERGE_TRAIN_EVENTS (64), dropping oldest.
    let mut capped = test_state();
    let total = (MAX_RECENT_MERGE_TRAIN_EVENTS as u64) + 20;
    for seq in 1..=total {
        capped.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Enqueued,
                "OnixResearch/kiln",
                "dev",
                seq * 100,
            )
            .with_pr_numbers(vec![seq]),
        );
    }
    assert_eq!(capped.recent_events.len(), MAX_RECENT_MERGE_TRAIN_EVENTS);
    assert_eq!(
        capped
            .recent_events
            .first()
            .map(|e| e.pr_numbers.as_slice()),
        Some(&[21][..])
    );
    assert_eq!(
        capped.recent_events.last().map(|e| e.pr_numbers.as_slice()),
        Some(&[total][..])
    );
    assert_eq!(capped.status_at(99_999).recent_events, capped.recent_events);
}

#[test]
fn legacy_merge_train_status_json_deserializes_and_new_status_round_trips() {
    let legacy_status_json = r#"{
        "schema_version": 1,
        "repository": "OnixResearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "base-legacy-1",
        "paused": false,
        "paused_by": null,
        "paused_reason": null,
        "paused_at_ms": null,
        "active_batch": null,
        "bisect": null,
        "queue": [],
        "metrics": {
            "enqueued_total": 3,
            "landed_total": 2,
            "auto_dequeued_sync_total": 0,
            "mechanical_autofix_total": 0,
            "logic_kickback_total": 0,
            "batch_ci_runs_total": 1,
            "bisect_ejected_total": 0,
            "interacting_pair_ejected_total": 0,
            "target_drift_invalidations_total": 0,
            "total_wait_ms": 1000,
            "conflict_iterations_total": 0
        }
    }"#;

    let decoded: MergeTrainStatus = match serde_json::from_str(legacy_status_json) {
        Ok(v) => v,
        Err(err) => unreachable!("legacy MergeTrainStatus JSON must deserialize: {err}"),
    };
    assert_eq!(decoded.policy, MergeTrainPolicySummary::default());
    assert_eq!(decoded.next_batch_preview, None);
    assert!(decoded.recent_events.is_empty());

    // Round-trip a populated MergeTrainStatus with policy, next_batch_preview, and recent_events.
    let mut state = test_state();
    state.policy.grouping_mode = BatchGroupingMode::ConflictAware;
    must_ok(state.apply(enqueue_cmd(11, 10_000)));
    must_ok(state.apply(enqueue_cmd(12, 10_500)));
    must_ok(state.apply(set_paths_cmd(11, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(12, &["src/a.rs"])));

    let status = state.status_at(12_000);
    assert_eq!(
        status.policy.grouping_mode,
        BatchGroupingMode::ConflictAware
    );
    assert!(status.next_batch_preview.is_some());
    assert_eq!(status.recent_events.len(), 2);

    let encoded = match serde_json::to_string(&status) {
        Ok(v) => v,
        Err(err) => unreachable!("serialize MergeTrainStatus failed: {err}"),
    };
    let round_tripped: MergeTrainStatus = match serde_json::from_str(&encoded) {
        Ok(v) => v,
        Err(err) => unreachable!("deserialize MergeTrainStatus failed: {err}"),
    };
    assert_eq!(round_tripped, status);
}

const fn const_eq_ascii_ignore_case(mut a: &[u8], mut b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    while let ([ha, ra @ ..], [hb, rb @ ..]) = (a, b) {
        if !ha.eq_ignore_ascii_case(hb) {
            return false;
        }
        a = ra;
        b = rb;
    }
    true
}

// Compile-time invariants for merge train bounds and forbidden branch policy.
const _: () = {
    assert!(MERGE_TRAIN_STATE_VERSION >= 1);
    assert!(MERGE_TRAIN_EVENT_SCHEMA_VERSION >= 1);
    assert!(MAX_TRAIN_ENTRIES > 0);
    assert!(MAX_BATCH_SIZE > 0);
    assert!(MAX_BATCH_SIZE <= MAX_BATCH_SIZE_CEILING);
    assert!(MAX_BATCH_SIZE_CEILING <= MAX_TRAIN_ENTRIES);
    assert!(MAX_TOUCHED_PATHS_PER_ENTRY > 0);
    assert!(DEFAULT_MAX_FIFO_SKIPS <= MAX_FIFO_SKIPS_CEILING);
    assert!(DEFAULT_GREEN_WINDOW_MS > 0);
    assert!(DEFAULT_BATCH_WAIT_MS > 0);
    assert!(DEFAULT_MAX_CONFLICT_ITERATIONS > 0);
    assert!(FORBIDDEN_MAIN_BRANCHES.len() == 2);
    assert!(const_eq_ascii_ignore_case(
        FORBIDDEN_MAIN_BRANCHES[0].as_bytes(),
        b"main"
    ));
    assert!(const_eq_ascii_ignore_case(
        FORBIDDEN_MAIN_BRANCHES[1].as_bytes(),
        b"master"
    ));
    assert!(!const_eq_ascii_ignore_case(
        DEFAULT_TARGET_BRANCH.as_bytes(),
        FORBIDDEN_MAIN_BRANCHES[0].as_bytes()
    ));
    assert!(!const_eq_ascii_ignore_case(
        DEFAULT_TARGET_BRANCH.as_bytes(),
        FORBIDDEN_MAIN_BRANCHES[1].as_bytes()
    ));
};

#[test]
fn invariant_never_admits_main_or_master_across_all_transitions() {
    let forbidden_variants = [
        "main",
        "MAIN",
        "Main",
        "mAiN",
        "master",
        "MASTER",
        "Master",
        "mAsTeR",
        "refs/heads/main",
        "refs/heads/MAIN",
        "REFS/HEADS/main",
        "Refs/Heads/Main",
        "refs/heads/master",
        "refs/heads/MASTER",
        "REFS/HEADS/Master",
    ];

    let state = test_state();
    for variant in forbidden_variants {
        assert!(
            is_forbidden_main_branch(variant),
            "expected {variant:?} to be classified as forbidden"
        );

        // 1. Custom policy with forbid_main_target=true refuses variant in allowed_targets.
        let custom_policy = MergeTrainPolicy {
            allowed_targets: BTreeSet::from([variant.to_string()]),
            forbid_main_target: true,
            ..MergeTrainPolicy::default()
        };
        assert!(
            matches!(
                custom_policy.validate(),
                Err(MergeTrainError::TargetBranchForbidden { .. })
            ),
            "policy.validate must reject {variant:?}"
        );
        assert!(
            matches!(
                MergeTrainPolicy::default().check_target_branch(variant),
                Err(MergeTrainError::TargetBranchForbidden { .. })
            ),
            "default policy must reject {variant:?}"
        );

        // 2. Constructors refuse variant.
        assert!(
            matches!(
                MergeTrainState::new(variant, MergeTrainPolicy::default()),
                Err(MergeTrainError::TargetBranchForbidden { .. })
            ),
            "new must reject {variant:?}"
        );
        assert!(
            matches!(
                MergeTrainState::with_base(
                    "OnixResearch/kiln",
                    variant,
                    "sha-0",
                    MergeTrainPolicy::default(),
                ),
                Err(MergeTrainError::TargetBranchForbidden { .. })
            ),
            "with_base must reject {variant:?}"
        );

        // 3. Enqueue transition refuses variant and leaves state unchanged.
        let mut enqueue_state = state.clone();
        let err = enqueue_state.apply(MergeTrainCommand::Enqueue {
            pr_number: 77,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: variant.to_string(),
            head_sha: "head-77".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: true,
            last_green_ms: Some(9_000),
            enqueued_at_ms: 10_000,
        });
        assert!(
            matches!(err, Err(MergeTrainError::TargetBranchForbidden { .. })),
            "Enqueue must reject {variant:?}"
        );
        assert_eq!(enqueue_state, state);

        // 4. TargetMoved transition refuses variant and leaves state unchanged.
        let mut move_state = state.clone();
        let err = move_state.apply(MergeTrainCommand::TargetMoved {
            target_branch: variant.to_string(),
            new_base_sha: "sha-999".to_string(),
            observed_at_ms: 10_500,
        });
        assert!(
            matches!(err, Err(MergeTrainError::TargetBranchForbidden { .. })),
            "TargetMoved must reject {variant:?}"
        );
        assert_eq!(move_state, state);
    }

    // Non-forbidden branches must not be false-positived.
    for allowed in [
        "dev",
        "main-feature",
        "masterclass",
        "refs/heads/dev",
        "refs/heads/main-v2",
        "refs/tags/main",
    ] {
        assert!(
            !is_forbidden_main_branch(allowed),
            "{allowed:?} should not be flagged as forbidden main/master"
        );
    }
}

#[test]
fn invariant_queue_positions_strictly_contiguous_and_pause_preserves_queue() {
    let mut state = test_state();
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_rng = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let assert_contiguous_invariants = |st: &MergeTrainState| {
        let status = st.status();
        assert_eq!(status.queue.len(), st.queued.len());
        let mut seen_prs = BTreeSet::new();
        for (idx, view) in status.queue.iter().enumerate() {
            assert_eq!(view.position, idx + 1);
            assert_eq!(st.queue_position(view.entry.pr_number), Some(idx + 1));
            assert!(
                seen_prs.insert(view.entry.pr_number),
                "duplicate PR {} in queue",
                view.entry.pr_number
            );
        }
        assert_eq!(
            status.queue.iter().map(|v| v.position).collect::<Vec<_>>(),
            (1..=st.queued.len()).collect::<Vec<_>>()
        );
    };

    let mut next_pr: u64 = 1;
    let mut now_ms: u64 = 10_000;

    for step in 0..400_u64 {
        now_ms = now_ms.saturating_add(100);
        let op = next_rng() % 7;
        match op {
            // Enqueue
            0 | 1 => {
                let pr = next_pr;
                next_pr = next_pr.saturating_add(1);
                let res = state.apply(enqueue_cmd(pr, now_ms));
                assert!(
                    res.is_ok(),
                    "enqueue PR {pr} failed at step {step}: {res:?}"
                );
            }
            // Reorder
            2 => {
                if !state.queued.is_empty() {
                    let pick = usize::try_from(next_rng()).unwrap_or(0) % state.queued.len();
                    let new_pos =
                        (usize::try_from(next_rng()).unwrap_or(0) % state.queued.len()) + 1;
                    let pr = state.queued.get(pick).map(|e| e.pr_number).unwrap_or(0);
                    let before_set: BTreeSet<u64> =
                        state.queued.iter().map(|e| e.pr_number).collect();
                    let res = state.apply(MergeTrainCommand::Reorder {
                        pr_number: pr,
                        new_position: new_pos,
                        actor: "ops".to_string(),
                        at_ms: now_ms,
                    });
                    assert!(res.is_ok(), "reorder failed at step {step}: {res:?}");
                    let after_set: BTreeSet<u64> =
                        state.queued.iter().map(|e| e.pr_number).collect();
                    assert_eq!(before_set, after_set, "reorder must preserve exact PR set");
                    assert_eq!(state.queue_position(pr), Some(new_pos));
                }
            }
            // Dequeue
            3 => {
                if !state.queued.is_empty() {
                    let pick = usize::try_from(next_rng()).unwrap_or(0) % state.queued.len();
                    let pr = state.queued.get(pick).map(|e| e.pr_number).unwrap_or(0);
                    let before_len = state.queued.len();
                    let res = state.apply(MergeTrainCommand::Dequeue {
                        pr_number: pr,
                        actor: "ops".to_string(),
                        reason: "cleanup".to_string(),
                    });
                    assert!(res.is_ok(), "dequeue failed at step {step}: {res:?}");
                    assert_eq!(state.queued.len(), before_len - 1);
                    assert!(!state.contains_pr(pr));
                }
            }
            // Pause (must NEVER drop queued entries)
            4 => {
                let before_queue = state.queued.clone();
                let res = state.apply(MergeTrainCommand::Pause {
                    actor: "ops".to_string(),
                    reason: "freeze".to_string(),
                    at_ms: now_ms,
                });
                assert!(res.is_ok(), "pause failed at step {step}: {res:?}");
                assert!(state.paused);
                assert_eq!(state.queued, before_queue, "pause dropped queued entries");

                // Tick and FlushBatch while paused must never drop queued entries.
                let tick_res = state.apply(MergeTrainCommand::Tick {
                    now_ms: now_ms.saturating_add(DEFAULT_BATCH_WAIT_MS * 2),
                });
                assert_eq!(tick_res, Ok(CommandOutcome::default()));
                assert_eq!(
                    state.queued, before_queue,
                    "tick while paused altered queue"
                );

                let flush_res = state.apply(MergeTrainCommand::FlushBatch {
                    actor: "ops".to_string(),
                    at_ms: now_ms,
                });
                assert_eq!(flush_res, Err(MergeTrainError::TrainPaused));
                assert_eq!(
                    state.queued, before_queue,
                    "flush while paused altered queue"
                );
            }
            // Resume (must preserve exact queued entries and order)
            5 => {
                let before_queue = state.queued.clone();
                let res = state.apply(MergeTrainCommand::Resume {
                    actor: "ops".to_string(),
                    at_ms: now_ms,
                });
                assert!(res.is_ok(), "resume failed at step {step}: {res:?}");
                assert!(!state.paused);
                assert_eq!(state.queued, before_queue, "resume altered queued entries");
            }
            // Invalid reorder bounds must fail atomically without touching queue
            _ => {
                let before_state = state.clone();
                let bad_pos = if next_rng().is_multiple_of(2) {
                    0
                } else {
                    state.queued.len().saturating_add(1)
                };
                let err = state.apply(MergeTrainCommand::Reorder {
                    pr_number: state.queued.first().map(|e| e.pr_number).unwrap_or(1),
                    new_position: bad_pos,
                    actor: "ops".to_string(),
                    at_ms: now_ms,
                });
                assert!(err.is_err());
                assert_eq!(state, before_state);
            }
        }
        assert_contiguous_invariants(&state);
    }
}
