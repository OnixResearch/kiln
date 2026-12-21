use super::{enqueue_cmd, must_ok, must_some, test_state};
use crate::merge_train::*;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// -------------------------------------------------------------------------
// Policy & admission tests (positive + negative)
// -------------------------------------------------------------------------

#[test]
fn default_policy_allows_dev_and_forbids_main_and_master() {
    let policy = MergeTrainPolicy::default();
    assert!(policy.validate().is_ok());
    assert!(policy.check_target_branch("dev").is_ok());
    assert_eq!(
        policy.check_target_branch("main"),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "main".to_string()
        })
    );
    assert_eq!(
        policy.check_target_branch("master"),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "master".to_string()
        })
    );
    assert_eq!(
        policy.check_target_branch("MAIN"),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "MAIN".to_string()
        })
    );
    assert_eq!(
        policy.check_target_branch("release"),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "release".to_string()
        })
    );
}

#[test]
fn policy_validation_rejects_main_even_if_in_allowed_targets() {
    let mut policy = MergeTrainPolicy::default();
    policy.allowed_targets.insert("main".to_string());
    assert_eq!(
        policy.validate(),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "main".to_string()
        })
    );
}

#[test]
fn policy_validation_rejects_out_of_bounds_limits() {
    let p1 = MergeTrainPolicy {
        max_batch_size: 0,
        ..Default::default()
    };
    assert!(matches!(
        p1.validate(),
        Err(MergeTrainError::InvalidPolicy { .. })
    ));

    let p2 = MergeTrainPolicy {
        max_batch_size: MAX_BATCH_SIZE_CEILING + 1,
        ..Default::default()
    };
    assert!(matches!(
        p2.validate(),
        Err(MergeTrainError::InvalidPolicy { .. })
    ));

    let p3 = MergeTrainPolicy {
        max_train_entries: MAX_TRAIN_ENTRIES + 1,
        ..Default::default()
    };
    assert!(matches!(
        p3.validate(),
        Err(MergeTrainError::InvalidPolicy { .. })
    ));

    let p4 = MergeTrainPolicy {
        green_window_ms: 0,
        ..Default::default()
    };
    assert!(matches!(
        p4.validate(),
        Err(MergeTrainError::InvalidPolicy { .. })
    ));

    let mut p5 = MergeTrainPolicy::default();
    p5.allowed_targets.clear();
    assert!(matches!(
        p5.validate(),
        Err(MergeTrainError::InvalidPolicy { .. })
    ));
}

#[test]
fn enqueue_admits_fifo_and_emits_position_comment() {
    let mut state = test_state();
    let out1 = must_ok(state.apply(enqueue_cmd(101, 10_000)));
    assert_eq!(out1.queue_position, Some(1));
    assert_eq!(
        out1.effects,
        vec![MergeTrainEffect::CommentPosition {
            pr_number: 101,
            position: 1,
            queue_len: 1,
        }]
    );

    let out2 = must_ok(state.apply(enqueue_cmd(102, 11_000)));
    assert_eq!(out2.queue_position, Some(2));
    assert_eq!(
        out2.effects,
        vec![MergeTrainEffect::CommentPosition {
            pr_number: 102,
            position: 2,
            queue_len: 2,
        }]
    );
    assert_eq!(state.metrics.enqueued_total, 2);
    assert_eq!(state.queue_position(101), Some(1));
    assert_eq!(state.queue_position(102), Some(2));
}

#[test]
fn enqueue_refuses_main_unreviewed_missing_stale_duplicate_and_full() {
    let mut state = test_state();

    // Main target refused
    let err = state.apply(MergeTrainCommand::Enqueue {
        pr_number: 1,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "main".to_string(),
        head_sha: "sha1".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: Some(9_000),
        enqueued_at_ms: 10_000,
    });
    assert_eq!(
        err,
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "main".to_string()
        })
    );

    // Unreviewed refused
    let err = state.apply(MergeTrainCommand::Enqueue {
        pr_number: 2,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "sha2".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: false,
        last_green_ms: Some(9_000),
        enqueued_at_ms: 10_000,
    });
    assert_eq!(err, Err(MergeTrainError::NotReviewed { pr_number: 2 }));

    // Missing green CI refused
    let err = state.apply(MergeTrainCommand::Enqueue {
        pr_number: 3,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "sha3".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: None,
        enqueued_at_ms: 10_000,
    });
    assert_eq!(err, Err(MergeTrainError::MissingGreenCi { pr_number: 3 }));

    // Stale green CI (> 8h) refused
    let err = state.apply(MergeTrainCommand::Enqueue {
        pr_number: 4,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "sha4".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: Some(1_000),
        enqueued_at_ms: 1_000 + DEFAULT_GREEN_WINDOW_MS + 1,
    });
    assert_eq!(
        err,
        Err(MergeTrainError::StaleGreenCi {
            pr_number: 4,
            age_ms: DEFAULT_GREEN_WINDOW_MS + 1,
            green_window_ms: DEFAULT_GREEN_WINDOW_MS,
        })
    );

    // Exact boundary (== 8h) admitted
    assert!(
        state
            .apply(MergeTrainCommand::Enqueue {
                pr_number: 5,
                repository: "OnixResearch/kiln".to_string(),
                target_branch: "dev".to_string(),
                head_sha: "sha5".to_string(),
                change_id: None,
                author: "alice".to_string(),
                reviewed: true,
                last_green_ms: Some(1_000),
                enqueued_at_ms: 1_000 + DEFAULT_GREEN_WINDOW_MS,
            })
            .is_ok()
    );

    // Duplicate PR refused
    assert_eq!(
        state.apply(enqueue_cmd(5, 50_000)),
        Err(MergeTrainError::DuplicateEntry { pr_number: 5 })
    );

    // Queue full refused
    let small_policy = MergeTrainPolicy {
        max_train_entries: 2,
        max_batch_size: 2,
        ..Default::default()
    };
    let mut small = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-0",
        small_policy,
    ));
    must_ok(small.apply(enqueue_cmd(10, 10_000)));
    must_ok(small.apply(enqueue_cmd(11, 10_000)));
    assert_eq!(
        small.apply(enqueue_cmd(12, 10_000)),
        Err(MergeTrainError::QueueFull { max_entries: 2 })
    );
}

// -------------------------------------------------------------------------
// PrSynchronized, Dequeue, Pause, Resume, Reorder, TargetMoved
// -------------------------------------------------------------------------

#[test]
fn pr_synchronized_auto_dequeues_on_sha_change_and_ignores_same_sha() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(20, 10_000)));

    // Same SHA is an idempotent no-op
    let noop = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 20,
        new_head_sha: "head-sha-20".to_string(),
        observed_at_ms: 11_000,
    }));
    assert!(noop.effects.is_empty());
    assert!(state.contains_pr(20));
    assert_eq!(state.metrics.auto_dequeued_sync_total, 0);

    // Changed SHA auto-dequeues and removes label
    let out = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 20,
        new_head_sha: "head-sha-20-v2".to_string(),
        observed_at_ms: 12_000,
    }));
    assert!(!state.contains_pr(20));
    assert_eq!(state.metrics.auto_dequeued_sync_total, 1);
    assert!(matches!(
        out.effects.as_slice(),
        [MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 20, .. }]
    ));

    // Synchronize for unknown PR is a no-op
    let unknown = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 999,
        new_head_sha: "whatever".to_string(),
        observed_at_ms: 13_000,
    }));
    assert!(unknown.effects.is_empty());
}

#[test]
fn operator_controls_require_actor_and_validate_bounds() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_000)));
    must_ok(state.apply(enqueue_cmd(3, 10_000)));

    // Empty actor refused everywhere
    assert_eq!(
        state.apply(MergeTrainCommand::Pause {
            actor: "   ".to_string(),
            reason: "maint".to_string(),
            at_ms: 15_000,
        }),
        Err(MergeTrainError::EmptyActor)
    );
    assert_eq!(
        state.apply(MergeTrainCommand::Resume {
            actor: String::new(),
            at_ms: 15_000,
        }),
        Err(MergeTrainError::EmptyActor)
    );
    assert_eq!(
        state.apply(MergeTrainCommand::Reorder {
            pr_number: 3,
            new_position: 1,
            actor: String::new(),
            at_ms: 15_000,
        }),
        Err(MergeTrainError::EmptyActor)
    );
    assert_eq!(
        state.apply(MergeTrainCommand::Dequeue {
            pr_number: 3,
            actor: String::new(),
            reason: "drop".to_string(),
        }),
        Err(MergeTrainError::EmptyActor)
    );

    // Oversized reason refused
    let long_reason = "x".repeat(MAX_REASON_BYTES + 1);
    assert_eq!(
        state.apply(MergeTrainCommand::Pause {
            actor: "wolf".to_string(),
            reason: long_reason,
            at_ms: 15_000,
        }),
        Err(MergeTrainError::ReasonTooLong {
            len: MAX_REASON_BYTES + 1,
            max: MAX_REASON_BYTES,
        })
    );

    // Pause records attribution and blocks planning
    must_ok(state.apply(MergeTrainCommand::Pause {
        actor: "wolf".to_string(),
        reason: "investigating flaky runner".to_string(),
        at_ms: 15_000,
    }));
    assert!(state.paused);
    assert_eq!(state.paused_by.as_deref(), Some("wolf"));
    assert_eq!(
        state.paused_reason.as_deref(),
        Some("investigating flaky runner")
    );
    assert_eq!(
        must_ok(state.plan_next_batch(15_000 + DEFAULT_BATCH_WAIT_MS, true)),
        None
    );

    // Reorder bounds checks
    assert_eq!(
        state.apply(MergeTrainCommand::Reorder {
            pr_number: 3,
            new_position: 0,
            actor: "wolf".to_string(),
            at_ms: 16_000,
        }),
        Err(MergeTrainError::PositionOutOfRange {
            requested: 0,
            len: 3,
        })
    );
    assert_eq!(
        state.apply(MergeTrainCommand::Reorder {
            pr_number: 3,
            new_position: 4,
            actor: "wolf".to_string(),
            at_ms: 16_000,
        }),
        Err(MergeTrainError::PositionOutOfRange {
            requested: 4,
            len: 3,
        })
    );

    // Valid reorder moves PR #3 to front -> [3, 1, 2]
    let reordered = must_ok(state.apply(MergeTrainCommand::Reorder {
        pr_number: 3,
        new_position: 1,
        actor: "wolf".to_string(),
        at_ms: 16_000,
    }));
    assert_eq!(reordered.queue_position, Some(1));
    let order: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
    assert_eq!(order, vec![3, 1, 2]);

    // Resume clears pause metadata
    must_ok(state.apply(MergeTrainCommand::Resume {
        actor: "britton".to_string(),
        at_ms: 17_000,
    }));
    assert!(!state.paused);
    assert_eq!(state.paused_by, None);
    assert_eq!(state.paused_reason, None);
    assert_eq!(state.last_resumed_by.as_deref(), Some("britton"));

    // Dequeue removes PR #1 and emits label removal
    let dq = must_ok(state.apply(MergeTrainCommand::Dequeue {
        pr_number: 1,
        actor: "britton".to_string(),
        reason: "needs rebase".to_string(),
    }));
    assert!(matches!(
        dq.effects.as_slice(),
        [MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 1, .. }]
    ));
    let order: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
    assert_eq!(order, vec![3, 2]);
}

#[test]
fn target_moved_invalidates_inflight_batch_and_replans_without_losing_entries() {
    let mut state = test_state();
    for pr in 1..=6 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr)));
    }

    // Batch of 5 launches on base-sha-000; PR #6 stays queued
    let (batch1, _) = must_some(must_ok(state.plan_next_batch(20_000, false)));
    assert_eq!(batch1.pr_numbers(), vec![1, 2, 3, 4, 5]);
    assert_eq!(batch1.base_sha, "base-sha-000");
    assert_eq!(state.queued.len(), 1);

    // Urgent direct push moves dev to base-sha-999
    let moved = must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "base-sha-999".to_string(),
        observed_at_ms: 25_000,
    }));
    assert_eq!(state.metrics.target_drift_invalidations_total, 1);
    assert_eq!(state.target_base_sha.as_deref(), Some("base-sha-999"));

    // Old batch cancelled, new batch planned on base-sha-999 with exact same FIFO [1..=5]
    let batch2 = must_some(moved.planned_batch);
    assert_ne!(batch2.batch_id, batch1.batch_id);
    assert_eq!(batch2.base_sha, "base-sha-999");
    assert_eq!(batch2.pr_numbers(), vec![1, 2, 3, 4, 5]);
    assert_eq!(state.queued.len(), 1);
    assert_eq!(state.queued.first().map(|e| e.pr_number), Some(6));
    assert!(matches!(
        moved.effects.as_slice(),
        [
            MergeTrainEffect::CancelBatchCi { batch_id, .. },
            MergeTrainEffect::RunBatchCi { .. }
        ] if *batch_id == batch1.batch_id
    ));

    // Stale CI result for old batch1 is refused with BatchNotFound
    assert_eq!(
        state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch1.batch_id.clone(),
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "stale-landed".to_string(),
            completed_at_ms: 30_000,
            conflict_iterations: 0,
        }),
        Err(MergeTrainError::BatchNotFound {
            batch_id: batch1.batch_id,
        })
    );
    // Stale base SHA on active batch2 is refused with StaleBatchBase
    assert_eq!(
        state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch2.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "stale-landed".to_string(),
            completed_at_ms: 30_000,
            conflict_iterations: 0,
        }),
        Err(MergeTrainError::StaleBatchBase {
            expected_base_sha: "base-sha-999".to_string(),
            observed_base_sha: "base-sha-000".to_string(),
        })
    );

    // Idempotent TargetMoved with identical SHA is a no-op
    let idem = must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "base-sha-999".to_string(),
        observed_at_ms: 31_000,
    }));
    assert!(idem.effects.is_empty());
    assert_eq!(state.metrics.target_drift_invalidations_total, 1);

    // TargetMoved for forbidden branch refused
    assert_eq!(
        state.apply(MergeTrainCommand::TargetMoved {
            target_branch: "main".to_string(),
            new_base_sha: "base-sha-main".to_string(),
            observed_at_ms: 32_000,
        }),
        Err(MergeTrainError::TargetBranchForbidden {
            target_branch: "main".to_string(),
        })
    );
}

#[test]
fn failed_command_never_mutates_state() {
    let mut state = test_state();
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    let snapshot = state.clone();

    assert!(state.apply(enqueue_cmd(1, 11_000)).is_err());
    assert_eq!(state, snapshot);

    assert!(
        state
            .apply(MergeTrainCommand::Reorder {
                pr_number: 1,
                new_position: 99,
                actor: "wolf".to_string(),
                at_ms: 12_000,
            })
            .is_err()
    );
    assert_eq!(state, snapshot);
}

#[test]
fn policy_validation_enforces_max_fifo_skips_ceiling() {
    let valid_zero = MergeTrainPolicy {
        max_fifo_skips: 0,
        ..MergeTrainPolicy::default()
    };
    assert!(valid_zero.validate().is_ok());

    let valid_ceiling = MergeTrainPolicy {
        max_fifo_skips: MAX_FIFO_SKIPS_CEILING,
        ..MergeTrainPolicy::default()
    };
    assert!(valid_ceiling.validate().is_ok());

    let over_ceiling = MergeTrainPolicy {
        max_fifo_skips: MAX_FIFO_SKIPS_CEILING + 1,
        ..MergeTrainPolicy::default()
    };
    assert!(matches!(
        over_ceiling.validate(),
        Err(MergeTrainError::InvalidPolicy { ref field, .. }) if field == "max_fifo_skips"
    ));
}

#[test]
fn pr_synchronized_while_inflight_cancels_batch_and_preserves_siblings() {
    let mut state = test_state();
    for pr in 1..=3 {
        must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
    }
    let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);

    let out = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 2,
        new_head_sha: "head-sha-2-updated".to_string(),
        observed_at_ms: 11_000,
    }));
    assert!(out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::CancelBatchCi { batch_id, .. } if *batch_id == batch.batch_id
    )));
    assert!(out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 2, .. }
    )));
    assert!(state.active_batch.is_none());
    let remaining: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
    assert_eq!(remaining, vec![1, 3]);
    assert_eq!(state.metrics.auto_dequeued_sync_total, 1);
}

// -------------------------------------------------------------------------
// Phase 1 + Phase 2: policy summary, next-batch preview, recent_events
// -------------------------------------------------------------------------

#[test]
fn policy_summary_and_status_expose_rich_policy_metadata() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![
        AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo_lock".to_string(),
        },
        AllowlistRule {
            matcher: PathMatchRule::GlobSuffix("*.snap".to_string()),
            regenerator_id: "insta_snap".to_string(),
        },
    ]));
    let policy = MergeTrainPolicy {
        grouping_mode: BatchGroupingMode::ConflictAware,
        max_batch_size: 4,
        batch_wait_ms: 90_000,
        green_window_ms: 600_000,
        max_conflict_iterations: 2,
        max_fifo_skips: 5,
        mechanical_allowlist: allowlist.clone(),
        ..MergeTrainPolicy::default()
    };
    let summary = policy.summary();
    assert_eq!(summary.grouping_mode, BatchGroupingMode::ConflictAware);
    assert_eq!(summary.max_batch_size, 4);
    assert_eq!(summary.batch_wait_ms, 90_000);
    assert_eq!(summary.green_window_ms, 600_000);
    assert_eq!(summary.max_conflict_iterations, 2);
    assert_eq!(summary.max_fifo_skips, 5);
    assert_eq!(summary.allowlist_rules_count, 2);
    assert_eq!(summary.allowlist_rules, allowlist.rules);

    let state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-sum-0",
        policy,
    ));
    let status = state.status_at(10_000);
    assert_eq!(status.policy, summary);
    assert_eq!(status.next_batch_preview, None);
    assert!(status.recent_events.is_empty());
}

#[test]
fn merge_train_apply_enforces_vein_gate_fail_closed_on_enqueue() {
    use crate::merge_train::{
        DriftConfidence, DriftRelation, OctetSeamDriftReport, ProofCertGateConfig,
        ProofCertVerificationBindings, SemanticDriftObservation, VeinMergeTrainGateInput,
    };

    let policy =
        MergeTrainPolicy::default().with_vein_gate(ProofCertGateConfig::default_enforced());
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-vein-0",
        policy,
    ));

    // 1. Bare Enqueue without Vein proof inputs MUST be rejected fail-closed when enforce_on_enqueue=true!
    let bare_err = state.apply(enqueue_cmd(70, 10_000));
    assert!(matches!(
        bare_err,
        Err(MergeTrainError::VeinGateRejected { pr_number: 70, .. })
    ));
    assert!(!state.contains_pr(70));

    // 2. EnqueueWithVeinGate carrying StrictlyWeaker drift MUST be rejected fail-closed!
    let weakened_err = state.apply(MergeTrainCommand::EnqueueWithVeinGate {
        pr_number: 71,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "head-sha-71".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: Some(9_000),
        enqueued_at_ms: 10_000,
        vein_gate_input: VeinMergeTrainGateInput {
            pr_number: 71,
            head_sha: "head-sha-71".to_string(),
            changed_files: vec!["crates/kiln-types/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "origin/main".to_string(),
                command_passed: false,
                strictly_weaker_count: 1,
                findings: vec![SemanticDriftObservation {
                    function_name: "is_hex64".to_string(),
                    file_path: "crates/kiln-types/src/lib.rs".to_string(),
                    relation: DriftRelation::StrictlyWeaker,
                    confidence: DriftConfidence::Low,
                    full_input_witness: None,
                    counterexample: None,
                }],
            }),
            proof_receipts: vec![],
        },
        vein_gate_bindings: ProofCertVerificationBindings::default(),
    });
    assert!(matches!(
        weakened_err,
        Err(MergeTrainError::VeinGateRejected { pr_number: 71, .. })
    ));
    assert!(!state.contains_pr(71));

    // 3. EnqueueWithVeinGate carrying clean passing drift report IS admitted!
    let admitted = state.apply(MergeTrainCommand::EnqueueWithVeinGate {
        pr_number: 72,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: "head-sha-72".to_string(),
        change_id: None,
        author: "alice".to_string(),
        reviewed: true,
        last_green_ms: Some(9_000),
        enqueued_at_ms: 10_000,
        vein_gate_input: VeinMergeTrainGateInput {
            pr_number: 72,
            head_sha: "head-sha-72".to_string(),
            changed_files: vec!["crates/kiln-types/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "origin/main".to_string(),
                command_passed: true,
                strictly_weaker_count: 0,
                findings: vec![],
            }),
            proof_receipts: vec![],
        },
        vein_gate_bindings: ProofCertVerificationBindings::default(),
    });
    assert!(
        admitted.is_ok(),
        "clean Vein-gated PR should enqueue: {admitted:?}"
    );
    // 4. Even when `fail_on_weaker_drift == false` (cert-only gate), bare Enqueue MUST still
    //    be rejected fail-closed when `enforce_on_enqueue == true`!
    let cert_only_policy = MergeTrainPolicy::default().with_vein_gate(ProofCertGateConfig {
        enabled: true,
        enforce_on_enqueue: true,
        fail_on_weaker_drift: false,
        require_kamacite_receipt_for_lean_certs: true,
        ..ProofCertGateConfig::default_enforced()
    });
    let mut cert_only_state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-vein-cert-only",
        cert_only_policy,
    ));
    let cert_only_bare_err = cert_only_state.apply(enqueue_cmd(73, 10_000));
    assert!(matches!(
        cert_only_bare_err,
        Err(MergeTrainError::VeinGateRejected { pr_number: 73, .. })
    ));
    assert!(!cert_only_state.contains_pr(73));
}
