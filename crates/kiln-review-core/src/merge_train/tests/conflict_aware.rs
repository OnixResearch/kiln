use super::{enqueue_cmd, must_ok, must_some, set_paths_cmd, test_state};
use crate::merge_train::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// -------------------------------------------------------------------------
// Conflict-aware pre-grouping, anti-starvation, and domain events
// -------------------------------------------------------------------------

#[test]
fn strict_fifo_keeps_arrival_order_even_when_touched_paths_overlap() {
    let policy = MergeTrainPolicy {
        max_batch_size: 3,
        grouping_mode: BatchGroupingMode::StrictFifo,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-fifo-0",
        policy,
    ));
    for pr in 1..=4 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/b.rs"])));
    must_ok(state.apply(set_paths_cmd(4, &["src/c.rs"])));

    let (batch, _effects) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 0);
    assert_eq!(state.queued.len(), 1);
    assert_eq!(state.queued.first().map(|e| e.pr_number), Some(4));
    assert_eq!(state.queued.first().map(|e| e.fifo_skips), Some(0));
}

#[test]
fn conflict_aware_groups_disjoint_prs_and_tracks_skips_and_reorders() {
    let policy = MergeTrainPolicy {
        max_batch_size: 3,
        grouping_mode: BatchGroupingMode::ConflictAware,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-ca-0",
        policy,
    ));
    for pr in 1..=4 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/b.rs"])));
    must_ok(state.apply(set_paths_cmd(4, &["src/c.rs"])));

    let (batch, _effects) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 3, 4]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
    assert_eq!(state.queued.len(), 1);
    let skipped = must_some(state.queued.first());
    assert_eq!(skipped.pr_number, 2);
    assert_eq!(skipped.fifo_skips, 1);

    // Land batch 1 and verify PR 2 is now head-of-line anchor in batch 2.
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-ca-0".to_string(),
        landed_sha: "base-ca-1".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));
    let (batch2, _) = must_some(must_ok(state.plan_next_batch(12_500, true)));
    assert_eq!(batch2.pr_numbers(), vec![2]);
    assert!(state.queued.is_empty());
}

#[test]
fn conflict_aware_ignores_allowlisted_mechanical_paths() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
        regenerator_id: "cargo_lock".to_string(),
    }]));
    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        grouping_mode: BatchGroupingMode::ConflictAware,
        mechanical_allowlist: allowlist,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-mech-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 0);
    assert!(state.queued.is_empty());

    // Contrast: without Cargo.lock allowlisted, PR 2 conflicts on Cargo.lock and is skipped.
    let strict_policy = MergeTrainPolicy {
        max_batch_size: 2,
        grouping_mode: BatchGroupingMode::ConflictAware,
        ..MergeTrainPolicy::default()
    };
    let mut state_no_allow = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-mech-1",
        strict_policy,
    ));
    must_ok(state_no_allow.apply(enqueue_cmd(1, 10_000)));
    must_ok(state_no_allow.apply(enqueue_cmd(2, 10_010)));
    must_ok(state_no_allow.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
    must_ok(state_no_allow.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));

    let (batch_no_allow, _) = must_some(must_ok(state_no_allow.plan_next_batch(11_000, false)));
    assert_eq!(batch_no_allow.pr_numbers(), vec![1]);
    assert_eq!(state_no_allow.queued.len(), 1);
    assert_eq!(state_no_allow.queued.first().map(|e| e.pr_number), Some(2));
}

#[test]
fn conflict_aware_anti_starvation_barrier_prevents_indefinite_skipping() {
    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_fifo_skips: 2,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-starve-0",
        policy,
    ));
    // Four conflicting PRs on a.rs followed by three disjoint PRs.
    for pr in 1..=7 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(4, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(5, &["src/b.rs"])));
    must_ok(state.apply(set_paths_cmd(6, &["src/c.rs"])));
    must_ok(state.apply(set_paths_cmd(7, &["src/d.rs"])));

    // Batch 1: [1, 5]; PRs 2, 3, 4 each reach fifo_skips == 1.
    let (b1, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(b1.pr_numbers(), vec![1, 5]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 1);
    assert_eq!(
        state
            .queued
            .iter()
            .map(|e| (e.pr_number, e.fifo_skips))
            .collect::<Vec<_>>(),
        vec![(2, 1), (3, 1), (4, 1), (6, 0), (7, 0)]
    );
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: b1.batch_id,
        tested_base_sha: "base-starve-0".to_string(),
        landed_sha: "base-starve-1".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));

    // Batch 2: [2, 6]; PRs 3 and 4 reach fifo_skips == 2 == max_fifo_skips.
    let (b2, _) = must_some(must_ok(state.plan_next_batch(12_100, false)));
    assert_eq!(b2.pr_numbers(), vec![2, 6]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
    assert_eq!(
        state
            .queued
            .iter()
            .map(|e| (e.pr_number, e.fifo_skips))
            .collect::<Vec<_>>(),
        vec![(3, 2), (4, 2), (7, 0)]
    );
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: b2.batch_id,
        tested_base_sha: "base-starve-1".to_string(),
        landed_sha: "base-starve-2".to_string(),
        completed_at_ms: 13_000,
        conflict_iterations: 0,
    }));

    // Batch 3: PR 3 is head-of-line anchor; PR 4 overlaps AND has fifo_skips == max_fifo_skips,
    // so PR 4 acts as an anti-starvation barrier blocking PR 7 from jumping past it!
    let (b3, _) = must_some(must_ok(state.plan_next_batch(13_100, false)));
    assert_eq!(b3.pr_numbers(), vec![3]);
    assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
    assert_eq!(
        state
            .queued
            .iter()
            .map(|e| (e.pr_number, e.fifo_skips))
            .collect::<Vec<_>>(),
        vec![(4, 2), (7, 0)]
    );
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: b3.batch_id,
        tested_base_sha: "base-starve-2".to_string(),
        landed_sha: "base-starve-3".to_string(),
        completed_at_ms: 14_000,
        conflict_iterations: 0,
    }));

    // Batch 4: PR 4 lands on the very next batch (and pairs with disjoint PR 7).
    let (b4, _) = must_some(must_ok(state.plan_next_batch(14_100, false)));
    assert_eq!(b4.pr_numbers(), vec![4, 7]);
    assert!(state.queued.is_empty());

    // Also verify max_fifo_skips == 0 forbids any PR from jumping past a skipped entry.
    let zero_skip_policy = MergeTrainPolicy {
        max_batch_size: 3,
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_fifo_skips: 0,
        ..MergeTrainPolicy::default()
    };
    let mut zero_state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-zero-0",
        zero_skip_policy,
    ));
    for pr in 1..=3 {
        must_ok(zero_state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(zero_state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(zero_state.apply(set_paths_cmd(2, &["src/a.rs"])));
    must_ok(zero_state.apply(set_paths_cmd(3, &["src/b.rs"])));
    let (bz, _) = must_some(must_ok(zero_state.plan_next_batch(11_000, false)));
    assert_eq!(bz.pr_numbers(), vec![1]);
    assert_eq!(zero_state.metrics.conflict_aware_reorders_total, 0);
    assert_eq!(
        zero_state
            .queued
            .iter()
            .map(|e| (e.pr_number, e.fifo_skips))
            .collect::<Vec<_>>(),
        vec![(2, 0), (3, 0)]
    );
}

#[test]
fn conflict_aware_unknown_touched_paths_degrades_to_fifo_or_defers_conservatively() {
    // 1. All entries lack touched_paths -> smooth FIFO degradation.
    let policy = MergeTrainPolicy {
        max_batch_size: 3,
        grouping_mode: BatchGroupingMode::ConflictAware,
        ..MergeTrainPolicy::default()
    };
    let mut fifo_fallback = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-unk-0",
        policy.clone(),
    ));
    for pr in 1..=3 {
        must_ok(fifo_fallback.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    let (batch_all_unknown, _) = must_some(must_ok(fifo_fallback.plan_next_batch(11_000, false)));
    assert_eq!(batch_all_unknown.pr_numbers(), vec![1, 2, 3]);
    assert_eq!(fifo_fallback.metrics.conflict_aware_reorders_total, 0);

    // 2. Batch has known paths; candidate with empty touched_paths is NOT assumed disjoint.
    let mut mixed = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-unk-1",
        policy,
    ));
    for pr in 1..=3 {
        must_ok(mixed.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(mixed.apply(set_paths_cmd(1, &["src/a.rs"])));
    // PR 2 has empty touched_paths (unknown diff).
    must_ok(mixed.apply(set_paths_cmd(3, &["src/b.rs"])));

    let (batch_mixed, _) = must_some(must_ok(mixed.plan_next_batch(11_000, false)));
    assert_eq!(batch_mixed.pr_numbers(), vec![1, 3]);
    assert_eq!(mixed.metrics.conflict_aware_reorders_total, 1);
    assert_eq!(mixed.queued.len(), 1);
    assert_eq!(mixed.queued.first().map(|e| e.pr_number), Some(2));
    assert_eq!(mixed.queued.first().map(|e| e.fifo_skips), Some(1));

    // 3. Unknown-diff candidate at anti-starvation barrier blocks later PRs from jumping it.
    let barrier_policy = MergeTrainPolicy {
        max_batch_size: 3,
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_fifo_skips: 1,
        ..MergeTrainPolicy::default()
    };
    let mut barrier_state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-unk-2",
        barrier_policy,
    ));
    for pr in 1..=3 {
        must_ok(barrier_state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(barrier_state.apply(set_paths_cmd(1, &["src/a.rs"])));
    if let Some(entry2) = barrier_state.queued.get_mut(1) {
        entry2.fifo_skips = 1;
    }
    must_ok(barrier_state.apply(set_paths_cmd(3, &["src/b.rs"])));
    let (batch_barrier, _) = must_some(must_ok(barrier_state.plan_next_batch(11_000, false)));
    assert_eq!(batch_barrier.pr_numbers(), vec![1]);
    assert_eq!(
        barrier_state
            .queued
            .iter()
            .map(|e| e.pr_number)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
}

#[test]
fn set_touched_paths_deduplicates_sorts_and_rejects_invalid_inputs() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(10, 10_000)));

    // Deduplicates and sorts canonically.
    must_ok(state.apply(set_paths_cmd(
        10,
        &["src/z.rs", "src/a.rs", "src/z.rs", "Cargo.lock"],
    )));
    assert_eq!(
        state.queued.first().map(|e| e.touched_paths.as_slice()),
        Some(
            &[
                "Cargo.lock".to_string(),
                "src/a.rs".to_string(),
                "src/z.rs".to_string(),
            ][..]
        )
    );

    let before = state.clone();

    // Unknown PR rejected with EntryNotFound.
    assert_eq!(
        state.apply(set_paths_cmd(999, &["src/a.rs"])),
        Err(MergeTrainError::EntryNotFound { pr_number: 999 })
    );

    // Invalid path inputs rejected and state remains atomic.
    for bad_path in [
        "../etc/passwd",
        "src/../etc/passwd",
        "/etc/passwd",
        "src/\0evil.rs",
        "src/\nnewline.rs",
        "src\\windows.rs",
        "",
        ".",
        "src//double.rs",
    ] {
        let err = state.apply(set_paths_cmd(10, &[bad_path]));
        assert!(
            matches!(err, Err(MergeTrainError::InvalidInput { ref field, .. }) if field == "touched_paths"),
            "expected InvalidInput for bad path {bad_path:?}, got {err:?}"
        );
        assert_eq!(state, before, "state mutated after rejecting {bad_path:?}");
    }

    // Exceeding MAX_TOUCHED_PATHS_PER_ENTRY rejected with InvalidInput.
    let too_many: Vec<String> = (0..=MAX_TOUCHED_PATHS_PER_ENTRY)
        .map(|i| format!("src/file_{i}.rs"))
        .collect();
    let err = state.apply(MergeTrainCommand::SetTouchedPaths {
        pr_number: 10,
        touched_paths: too_many,
    });
    assert!(matches!(
        err,
        Err(MergeTrainError::InvalidInput { ref field, .. }) if field == "touched_paths"
    ));
    assert_eq!(state, before);

    // In-flight PR is no longer queued -> EntryNotFound.
    let (_batch, _) = must_some(must_ok(state.plan_next_batch(11_000, true)));
    assert_eq!(
        state.apply(set_paths_cmd(10, &["src/a.rs"])),
        Err(MergeTrainError::EntryNotFound { pr_number: 10 })
    );
}

#[test]
fn preview_next_batch_matches_plan_next_batch_for_strict_fifo_and_wait_windows() {
    let policy = MergeTrainPolicy {
        grouping_mode: BatchGroupingMode::StrictFifo,
        max_batch_size: 3,
        batch_wait_ms: 60_000,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-prev-fifo",
        policy,
    ));

    // Empty queue -> None.
    assert_eq!(state.preview_next_batch(10_000), None);

    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 15_000)));
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));

    // Partial batch before wait window expires.
    let p_early = must_some(state.preview_next_batch(25_000));
    assert_eq!(p_early.planned_prs, vec![1, 2]);
    assert!(p_early.skipped_prs.is_empty());
    assert_eq!(p_early.barrier_pr, None);
    assert!(!p_early.flush_ready);
    assert_eq!(p_early.wait_remaining_ms, 45_000);

    // status() at now_ms == 0 never underflows and falls back cleanly to batch_wait_ms.
    let status_zero = state.status();
    let p_zero = must_some(status_zero.next_batch_preview);
    assert_eq!(p_zero.planned_prs, vec![1, 2]);
    assert!(!p_zero.flush_ready);
    assert_eq!(p_zero.wait_remaining_ms, 60_000);

    // Once batch_wait_ms has elapsed, flush_ready is true and wait_remaining_ms == 0.
    let p_ready = must_some(state.preview_next_batch(70_000));
    assert!(p_ready.flush_ready);
    assert_eq!(p_ready.wait_remaining_ms, 0);

    // Adding a 3rd PR reaches max_batch_size -> immediately flush_ready even at t=20_000.
    must_ok(state.apply(enqueue_cmd(3, 18_000)));
    must_ok(state.apply(enqueue_cmd(4, 19_000)));
    let p_full = must_some(state.preview_next_batch(20_000));
    assert_eq!(p_full.planned_prs, vec![1, 2, 3]);
    assert!(p_full.flush_ready);
    assert_eq!(p_full.wait_remaining_ms, 0);

    // Preview remains available while paused (helps operators inspect queued batch).
    must_ok(state.apply(MergeTrainCommand::Pause {
        actor: "ops".to_string(),
        reason: "check".to_string(),
        at_ms: 20_500,
    }));
    assert_eq!(
        state
            .preview_next_batch(20_500)
            .map(|preview| preview.planned_prs),
        Some(vec![1, 2, 3])
    );
    must_ok(state.apply(MergeTrainCommand::Resume {
        actor: "ops".to_string(),
        at_ms: 20_600,
    }));

    // Actual plan_next_batch selects identical PRs.
    let (batch, _) = must_some(must_ok(state.plan_next_batch(21_000, false)));
    assert_eq!(batch.pr_numbers(), p_full.planned_prs);

    // Even while active_batch is in flight, preview shows remaining queued PRs.
    let p_while_active = must_some(state.preview_next_batch(21_000));
    assert_eq!(p_while_active.planned_prs, vec![4]);
}

#[test]
fn preview_next_batch_matches_conflict_aware_with_overlaps_allowlist_unknown_and_barrier() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
        regenerator_id: "cargo_lock".to_string(),
    }]));
    let policy = MergeTrainPolicy {
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_batch_size: 3,
        batch_wait_ms: 60_000,
        max_fifo_skips: 2,
        mechanical_allowlist: allowlist,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-prev-ca-0",
        policy,
    ));

    for pr in 1..=6 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 100)));
    }
    // PR 1: head anchor on src/a.rs + allowlisted Cargo.lock.
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
    // PR 2: disjoint non-mechanical src/b.rs + allowlisted Cargo.lock -> selected!
    must_ok(state.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));
    // PR 3: overlaps BOTH PR 1 (src/a.rs) and PR 2 (src/b.rs), plus Cargo.lock (ignored).
    must_ok(state.apply(set_paths_cmd(3, &["src/b.rs", "src/a.rs", "Cargo.lock"])));
    // PR 4: unknown touched_paths (empty) -> skipped with empty overlapping_paths/prs.
    // PR 5: disjoint src/c.rs -> selected (fills batch to max_batch_size == 3).
    must_ok(state.apply(set_paths_cmd(5, &["src/c.rs"])));
    // PR 6: disjoint src/d.rs -> not scanned because batch is already full.
    must_ok(state.apply(set_paths_cmd(6, &["src/d.rs"])));

    let preview = must_some(state.preview_next_batch(15_000));
    assert_eq!(preview.planned_prs, vec![1, 2, 5]);
    assert_eq!(preview.barrier_pr, None);
    assert!(preview.flush_ready);
    assert_eq!(preview.wait_remaining_ms, 0);
    assert_eq!(
        preview.skipped_prs,
        vec![
            SkippedPrPreview {
                pr_number: 3,
                overlapping_paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
                overlapping_prs: vec![1, 2],
                fifo_skips: 0,
                is_barrier: false,
            },
            SkippedPrPreview {
                pr_number: 4,
                overlapping_paths: Vec::new(),
                overlapping_prs: Vec::new(),
                fifo_skips: 0,
                is_barrier: false,
            },
        ]
    );

    // Verify plan_next_batch selects the exact same PRs!
    let mut plan_clone = state.clone();
    let (batch, _) = must_some(must_ok(plan_clone.plan_next_batch(15_000, false)));
    assert_eq!(batch.pr_numbers(), preview.planned_prs);

    // Now test anti-starvation barrier: set PR 3's fifo_skips == max_fifo_skips (2).
    if let Some(entry3) = state.queued.get_mut(2) {
        entry3.fifo_skips = 2;
    }
    let barrier_preview = must_some(state.preview_next_batch(15_000));
    assert_eq!(barrier_preview.planned_prs, vec![1, 2]);
    assert_eq!(barrier_preview.barrier_pr, Some(3));
    assert_eq!(
        barrier_preview.skipped_prs,
        vec![SkippedPrPreview {
            pr_number: 3,
            overlapping_paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
            overlapping_prs: vec![1, 2],
            fifo_skips: 2,
            is_barrier: true,
        }]
    );

    let (barrier_batch, _) = must_some(must_ok(state.plan_next_batch(15_000, false)));
    assert_eq!(barrier_batch.pr_numbers(), barrier_preview.planned_prs);
}

#[test]
fn idle_fast_flush_launches_small_green_batch_without_waiting_full_batch_window() {
    let policy = MergeTrainPolicy::autonomous_fast_flush();
    assert_eq!(policy.grouping_mode, BatchGroupingMode::ConflictAware);
    assert_eq!(policy.batch_wait_ms, DEFAULT_BATCH_WAIT_MS);
    assert_eq!(policy.idle_fast_flush_ms, Some(DEFAULT_IDLE_FAST_FLUSH_MS));
    assert!(policy.validate().is_ok());

    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-fast-flush-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(101, 10_000)));
    must_ok(state.apply(set_paths_cmd(101, &["crates/a/src/lib.rs"])));

    // Before idle_fast_flush_ms: not ready yet, wait_remaining_ms counts down from 15s (not 30m).
    let early = must_some(state.preview_next_batch(10_000 + DEFAULT_IDLE_FAST_FLUSH_MS - 1));
    assert!(!early.flush_ready);
    assert_eq!(early.wait_remaining_ms, 1);
    assert_eq!(
        must_ok(state.plan_next_batch(10_000 + DEFAULT_IDLE_FAST_FLUSH_MS - 1, false)),
        None
    );

    // At idle_fast_flush_ms: train is empty & green -> fast-flushes immediately.
    let ready = must_some(state.preview_next_batch(10_000 + DEFAULT_IDLE_FAST_FLUSH_MS));
    assert!(ready.flush_ready);
    assert_eq!(ready.wait_remaining_ms, 0);
    assert_eq!(ready.planned_prs, vec![101]);

    let (batch, _effects) = must_some(must_ok(
        state.plan_next_batch(10_000 + DEFAULT_IDLE_FAST_FLUSH_MS, false),
    ));
    assert_eq!(batch.pr_numbers(), vec![101]);

    // While batch 101 is active, a newly queued PR 102 does NOT see idle fast-flush.
    let enq_102_at = 10_000 + DEFAULT_IDLE_FAST_FLUSH_MS + 1_000;
    must_ok(state.apply(enqueue_cmd(102, enq_102_at)));
    let busy_preview = must_some(state.preview_next_batch(enq_102_at + DEFAULT_IDLE_FAST_FLUSH_MS));
    assert!(!busy_preview.flush_ready);
    assert_eq!(
        busy_preview.wait_remaining_ms,
        DEFAULT_BATCH_WAIT_MS.saturating_sub(DEFAULT_IDLE_FAST_FLUSH_MS)
    );
}

#[test]
fn idle_fast_flush_fails_closed_on_invalid_bounds_or_stale_green_ci() {
    let too_large = MergeTrainPolicy {
        batch_wait_ms: 60_000,
        idle_fast_flush_ms: Some(60_001),
        ..MergeTrainPolicy::default()
    };
    assert!(matches!(
        too_large.validate(),
        Err(MergeTrainError::InvalidPolicy { ref field, .. }) if field == "idle_fast_flush_ms"
    ));

    let over_ceiling = MergeTrainPolicy {
        batch_wait_ms: MAX_IDLE_FAST_FLUSH_MS + 10_000,
        idle_fast_flush_ms: Some(MAX_IDLE_FAST_FLUSH_MS + 1),
        ..MergeTrainPolicy::default()
    };
    assert!(matches!(
        over_ceiling.validate(),
        Err(MergeTrainError::InvalidPolicy { ref field, .. }) if field == "idle_fast_flush_ms"
    ));

    // When a queued PR's green CI has gone stale beyond green_window_ms, fast-flush must NOT fire.
    let policy = MergeTrainPolicy {
        grouping_mode: BatchGroupingMode::ConflictAware,
        batch_wait_ms: 60_000,
        idle_fast_flush_ms: Some(5_000),
        green_window_ms: 10_000,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-stale-green",
        policy,
    ));
    // Enqueued at t=10_000 with last_green_ms=1_000 (9s old at enqueue, valid <= 10s).
    must_ok(state.apply(MergeTrainCommand::Enqueue {
        pr_number: 201,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "head-sha-201".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: Some(1_000),
        enqueued_at_ms: 10_000,
    }));

    // At t=16_000: elapsed since enqueue is 6s (>= 5s fast-flush),
    // BUT green CI is now 15s old (> 10s green_window_ms) -> must NOT fast-flush!
    let stale_preview = must_some(state.preview_next_batch(16_000));
    assert!(!stale_preview.flush_ready);
    assert_eq!(stale_preview.wait_remaining_ms, 54_000);
    assert_eq!(must_ok(state.plan_next_batch(16_000, false)), None);
}
