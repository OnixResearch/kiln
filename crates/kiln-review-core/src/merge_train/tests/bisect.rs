use super::{enqueue_cmd, must_ok, must_some, test_state};
use crate::merge_train::*;
use alloc::string::ToString;
use alloc::vec;

// -------------------------------------------------------------------------
// Batching & Binary-Split Culprit Bisection tests
// -------------------------------------------------------------------------

#[test]
fn batch_plans_on_wait_window_and_lands_cleanly() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 20_000)));

    // Before batch_wait_ms and below max_batch_size -> nothing planned
    assert_eq!(
        must_ok(state.plan_next_batch(10_000 + DEFAULT_BATCH_WAIT_MS - 1, false)),
        None
    );

    // At batch_wait_ms -> plans partial batch [1, 2]
    let (batch, effects) = must_some(must_ok(
        state.plan_next_batch(10_000 + DEFAULT_BATCH_WAIT_MS, false),
    ));
    assert_eq!(batch.pr_numbers(), vec![1, 2]);
    assert_eq!(effects.len(), 1);
    assert_eq!(state.metrics.batch_ci_runs_total, 1);

    // Pass advances dev and records wait metrics
    let pass_time = 10_000 + DEFAULT_BATCH_WAIT_MS + 5_000;
    let pass_effects = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "landed-sha-001".to_string(),
        completed_at_ms: pass_time,
        conflict_iterations: 1,
    }));
    assert_eq!(
        pass_effects,
        vec![MergeTrainEffect::FastForwardAndMarkMerged {
            target_branch: "dev".to_string(),
            expected_base_sha: "base-sha-000".to_string(),
            landed_sha: "landed-sha-001".to_string(),
            pr_numbers: vec![1, 2],
        }]
    );
    assert_eq!(state.target_base_sha.as_deref(), Some("landed-sha-001"));
    assert_eq!(state.metrics.landed_total, 2);
    assert_eq!(state.metrics.conflict_iterations_total, 1);
    assert_eq!(
        state.metrics.total_wait_ms,
        (pass_time - 10_000) + (pass_time - 20_000)
    );
}

#[test]
fn bisect_single_entry_batch_ejects_culprit_directly() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(42, 10_000)));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(15_000, true)));

    let effects = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: Some("unit test failure".to_string()),
        completed_at_ms: 20_000,
    }));
    assert_eq!(
        effects,
        vec![
            MergeTrainEffect::EjectCulprit {
                pr_number: 42,
                reason: EjectionReason::SingleCulprit,
                details: "unit test failure".to_string(),
            },
            MergeTrainEffect::RemoveMergeTrainLabel {
                pr_number: 42,
                reason: "unit test failure".to_string(),
            },
        ]
    );
    assert!(!state.contains_pr(42));
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert_eq!(state.metrics.interacting_pair_ejected_total, 0);
}

#[test]
fn bisect_four_prs_isolates_single_culprit_in_right_half_and_lands_clean_prs() {
    let mut state = test_state();
    for pr in 1..=4 {
        must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
    }
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3, 4]);

    // Full batch [1, 2, 3, 4] fails (PR #3 is broken) -> probes left [1, 2]
    let eff1 = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: None,
        completed_at_ms: 11_000,
    }));
    assert_eq!(eff1.len(), 1);
    let probe_left = must_some(state.active_batch.clone());
    assert!(probe_left.is_bisect_probe);
    assert_eq!(probe_left.pr_numbers(), vec![1, 2]);

    // Left [1, 2] passes -> lands [1, 2] onto sha-12, starts probe right [3, 4] on sha-12
    let eff2 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: probe_left.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "sha-12".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));
    assert!(matches!(
        eff2.first(),
        Some(MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, .. })
            if *pr_numbers == vec![1, 2]
    ));
    let probe_right = must_some(state.active_batch.clone());
    assert_eq!(probe_right.base_sha, "sha-12");
    assert_eq!(probe_right.pr_numbers(), vec![3, 4]);

    // Right [3, 4] fails -> enters pair probe, starts [3] on sha-12
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: probe_right.batch_id,
        tested_base_sha: "sha-12".to_string(),
        reason: None,
        completed_at_ms: 13_000,
    }));
    let probe_3 = must_some(state.active_batch.clone());
    assert_eq!(probe_3.pr_numbers(), vec![3]);

    // [3] fails individually -> ejects #3, re-queues #4 cleanly!
    let eff4 = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: probe_3.batch_id,
        tested_base_sha: "sha-12".to_string(),
        reason: Some("pr 3 broken".to_string()),
        completed_at_ms: 14_000,
    }));
    assert!(eff4.iter().any(|e| matches!(
        e,
        MergeTrainEffect::EjectCulprit {
            pr_number: 3,
            reason: EjectionReason::SingleCulprit,
            ..
        }
    )));
    assert!(state.bisect.is_none());
    assert!(state.active_batch.is_none());
    assert_eq!(state.queue_position(4), Some(1));
    assert_eq!(state.metrics.landed_total, 2);
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert_eq!(state.metrics.interacting_pair_ejected_total, 0);

    // PR #4 now plans and lands cleanly on sha-12
    let (batch_4, _) = must_some(must_ok(state.plan_next_batch(15_000, true)));
    assert_eq!(batch_4.base_sha, "sha-12");
    assert_eq!(batch_4.pr_numbers(), vec![4]);
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: batch_4.batch_id,
        tested_base_sha: "sha-12".to_string(),
        landed_sha: "sha-124".to_string(),
        completed_at_ms: 16_000,
        conflict_iterations: 0,
    }));
    assert_eq!(state.metrics.landed_total, 3);
    assert_eq!(state.target_base_sha.as_deref(), Some("sha-124"));
}

#[test]
fn bisect_detects_interacting_pair_and_lands_earlier_pr_cleanly() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(10, 1_000)));
    must_ok(state.apply(enqueue_cmd(11, 2_000)));
    must_ok(state.apply(enqueue_cmd(12, 3_000)));

    // Force a 2-PR batch [10, 11] while #12 waits in queue
    state.policy.max_batch_size = 2;
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, false)));
    assert_eq!(batch.pr_numbers(), vec![10, 11]);

    // [10, 11] fails together -> probes [10] individually on base-sha-000
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: None,
        completed_at_ms: 11_000,
    }));
    let probe_10 = must_some(state.active_batch.clone());
    assert_eq!(probe_10.pr_numbers(), vec![10]);

    // [10] passes individually -> holds sha-10 and probes [11] on same base-sha-000
    let eff_p10 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: probe_10.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "sha-10".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));
    assert!(matches!(
        eff_p10.as_slice(),
        [MergeTrainEffect::RunBatchCi { batch }] if batch.pr_numbers() == vec![11]
    ));
    let probe_11 = must_some(state.active_batch.clone());
    assert_eq!(probe_11.base_sha, "base-sha-000");

    // [11] ALSO passes individually -> interacting pair {10, 11}!
    // Ejects later PR #11 and lands earlier PR #10 cleanly.
    let eff_p11 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: probe_11.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "sha-11".to_string(),
        completed_at_ms: 13_000,
        conflict_iterations: 0,
    }));
    assert!(eff_p11.iter().any(|e| matches!(
        e,
        MergeTrainEffect::EjectCulprit {
            pr_number: 11,
            reason: EjectionReason::InteractingPair { partner_pr: 10 },
            ..
        }
    )));
    assert!(eff_p11.iter().any(|e| matches!(
        e,
        MergeTrainEffect::FastForwardAndMarkMerged {
            expected_base_sha,
            landed_sha,
            pr_numbers,
            ..
        } if expected_base_sha == "base-sha-000"
            && landed_sha == "sha-10"
            && *pr_numbers == vec![10]
    )));
    assert_eq!(state.target_base_sha.as_deref(), Some("sha-10"));
    assert_eq!(state.metrics.landed_total, 1);
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert_eq!(state.metrics.interacting_pair_ejected_total, 1);
    assert!(!state.contains_pr(10));
    assert!(!state.contains_pr(11));
    assert_eq!(state.queue_position(12), Some(1));
}

#[test]
fn bisect_pair_second_fails_ejects_second_as_single_culprit_and_lands_first() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(20, 1_000)));
    must_ok(state.apply(enqueue_cmd(21, 2_000)));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));

    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: None,
        completed_at_ms: 11_000,
    }));
    let probe_20 = must_some(state.active_batch.clone());
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: probe_20.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "sha-20".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));
    let probe_21 = must_some(state.active_batch.clone());
    let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: probe_21.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: Some("21 fails solo".to_string()),
        completed_at_ms: 13_000,
    }));

    assert!(eff.iter().any(|e| matches!(
        e,
        MergeTrainEffect::EjectCulprit {
            pr_number: 21,
            reason: EjectionReason::SingleCulprit,
            ..
        }
    )));
    assert!(eff.iter().any(|e| matches!(
        e,
        MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, landed_sha, .. }
            if *pr_numbers == vec![20] && landed_sha == "sha-20"
    )));
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert_eq!(state.metrics.interacting_pair_ejected_total, 0);
    assert_eq!(state.metrics.landed_total, 1);
}

#[test]
fn bisect_five_prs_finds_interacting_pair_at_tail() {
    let mut state = test_state();
    for pr in 1..=5 {
        must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
    }
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3, 4, 5]);

    // Fail [1, 2, 3, 4, 5] -> probe left [1, 2]
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: None,
        completed_at_ms: 11_000,
    }));
    let p12 = must_some(state.active_batch.clone());
    assert_eq!(p12.pr_numbers(), vec![1, 2]);

    // Pass [1, 2] -> lands [1, 2], probes right [3, 4, 5] on sha-12
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: p12.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        landed_sha: "sha-12".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));
    let p345 = must_some(state.active_batch.clone());
    assert_eq!(p345.pr_numbers(), vec![3, 4, 5]);
    assert_eq!(p345.base_sha, "sha-12");

    // Fail [3, 4, 5] -> probes left [3] on sha-12
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: p345.batch_id,
        tested_base_sha: "sha-12".to_string(),
        reason: None,
        completed_at_ms: 13_000,
    }));
    let p3 = must_some(state.active_batch.clone());
    assert_eq!(p3.pr_numbers(), vec![3]);

    // Pass [3] -> lands [3], probes right [4, 5] on sha-123
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: p3.batch_id,
        tested_base_sha: "sha-12".to_string(),
        landed_sha: "sha-123".to_string(),
        completed_at_ms: 14_000,
        conflict_iterations: 0,
    }));
    let p45 = must_some(state.active_batch.clone());
    assert_eq!(p45.pr_numbers(), vec![4, 5]);

    // Fail [4, 5] -> PairProbeFirst [4] on sha-123
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: p45.batch_id,
        tested_base_sha: "sha-123".to_string(),
        reason: None,
        completed_at_ms: 15_000,
    }));
    let p4 = must_some(state.active_batch.clone());
    assert_eq!(p4.pr_numbers(), vec![4]);

    // Pass [4] -> PairProbeSecond [5] on sha-123
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: p4.batch_id,
        tested_base_sha: "sha-123".to_string(),
        landed_sha: "sha-1234".to_string(),
        completed_at_ms: 16_000,
        conflict_iterations: 0,
    }));
    let p5 = must_some(state.active_batch.clone());
    assert_eq!(p5.pr_numbers(), vec![5]);

    // Pass [5] -> ejects #5 as interacting pair with #4, lands #4
    let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: p5.batch_id,
        tested_base_sha: "sha-123".to_string(),
        landed_sha: "sha-1235".to_string(),
        completed_at_ms: 17_000,
        conflict_iterations: 0,
    }));
    assert!(eff.iter().any(|e| matches!(
        e,
        MergeTrainEffect::EjectCulprit {
            pr_number: 5,
            reason: EjectionReason::InteractingPair { partner_pr: 4 },
            ..
        }
    )));
    assert_eq!(state.target_base_sha.as_deref(), Some("sha-1234"));
    assert_eq!(state.metrics.landed_total, 4);
    assert_eq!(state.metrics.bisect_ejected_total, 1);
    assert_eq!(state.metrics.interacting_pair_ejected_total, 1);
    assert!(state.bisect.is_none());
    assert!(state.active_batch.is_none());
    assert!(state.queued.is_empty());
}

#[test]
fn pause_during_bisection_defers_next_probe_until_resumed() {
    let mut state = test_state();
    for pr in 1..=4 {
        must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
    }
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));

    // Operator pauses while batch is in flight
    must_ok(state.apply(MergeTrainCommand::Pause {
        actor: "wolf".to_string(),
        reason: "runner maintenance".to_string(),
        at_ms: 10_500,
    }));

    // Batch fails while paused: enters bisect state without starting a new CI run
    let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-sha-000".to_string(),
        reason: None,
        completed_at_ms: 11_000,
    }));
    assert!(eff.is_empty());
    assert!(state.active_batch.is_none());
    assert!(state.bisect.is_some());
    assert_eq!(must_ok(state.plan_next_batch(12_000, false)), None);

    // Resume + plan_next_batch launches the pending left probe [1, 2]
    must_ok(state.apply(MergeTrainCommand::Resume {
        actor: "wolf".to_string(),
        at_ms: 13_000,
    }));
    let (probe, _) = must_some(must_ok(state.plan_next_batch(13_100, false)));
    assert!(probe.is_bisect_probe);
    assert_eq!(probe.pr_numbers(), vec![1, 2]);
}
