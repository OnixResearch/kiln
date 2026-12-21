use super::{enqueue_cmd, must_ok, must_some, set_paths_cmd};
use crate::merge_train::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

fn digest(ch: char) -> String {
    let mut s = String::from("blake3:");
    for _ in 0..64 {
        s.push(ch);
    }
    s
}

fn commutative_state(base_sha: &str, max_batch_size: usize) -> MergeTrainState {
    let policy = MergeTrainPolicy {
        max_batch_size,
        grouping_mode: BatchGroupingMode::CommutativeParallel,
        ..MergeTrainPolicy::default()
    };
    must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        base_sha,
        policy,
    ))
}

fn sample_derivation(tag: char, op_kind: &str, early_cutoff_hit: bool) -> TransformDerivationRef {
    TransformDerivationRef {
        derivation_blake3: digest(tag),
        parent_tree_blake3: digest('0'),
        output_tree_blake3: digest('a'),
        op_kind: op_kind.to_string(),
        early_cutoff_hit,
    }
}

fn commutative_proof(
    pr_a: u64,
    pr_b: u64,
    base_sha: &str,
    disjoint_paths: bool,
) -> CommutativityProof {
    CommutativityProof {
        pr_a,
        pr_b,
        base_sha: base_sha.to_string(),
        base_tree_blake3: digest('0'),
        ab_tree_blake3: digest('c'),
        ba_tree_blake3: digest('c'),
        proof_blake3: digest('f'),
        disjoint_paths,
    }
}

fn diverging_proof(pr_a: u64, pr_b: u64, base_sha: &str) -> CommutativityProof {
    CommutativityProof {
        pr_a,
        pr_b,
        base_sha: base_sha.to_string(),
        base_tree_blake3: digest('0'),
        ab_tree_blake3: digest('a'),
        ba_tree_blake3: digest('b'),
        proof_blake3: digest('e'),
        disjoint_paths: false,
    }
}

#[test]
fn commutative_parallel_batches_same_file_overlapping_prs_with_valid_proof() {
    let mut state = commutative_state("base-comm-0", 3);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(enqueue_cmd(3, 10_020)));
    must_ok(state.apply(set_paths_cmd(1, &["src/lib.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/lib.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/other.rs"])));

    // Record proof with reversed PR order (2, 1) to verify canonical pair matching.
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 1, "base-comm-0", false),
    }));

    let verdict = evaluate_batch_commutativity(
        &state.queued,
        &state.commutativity_proofs,
        "base-comm-0",
        &state.policy.mechanical_allowlist,
    );
    assert_eq!(
        verdict,
        BatchCommutativityVerdict::CommutativeParallelBatch {
            verified_pairs: 1,
            disjoint_pairs: 2,
            early_cutoff_count: 0,
        }
    );

    let (batch, _effects) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);
    assert!(batch.commutative_batch_verified);
    assert_eq!(state.metrics.commutative_batches_planned_total, 1);
    assert_eq!(state.metrics.early_cutoff_reuses_total, 0);
    assert!(state.queued.is_empty());
}

#[test]
fn commutative_parallel_falls_back_when_proof_missing_or_diverging() {
    // Case 1: Missing proof for overlapping PRs -> serialized fallback.
    let mut missing_state = commutative_state("base-miss-0", 3);
    must_ok(missing_state.apply(enqueue_cmd(1, 10_000)));
    must_ok(missing_state.apply(enqueue_cmd(2, 10_010)));
    must_ok(missing_state.apply(set_paths_cmd(1, &["src/shared.rs"])));
    must_ok(missing_state.apply(set_paths_cmd(2, &["src/shared.rs"])));

    let missing_verdict = evaluate_batch_commutativity(
        &missing_state.queued,
        &missing_state.commutativity_proofs,
        "base-miss-0",
        &missing_state.policy.mechanical_allowlist,
    );
    assert_eq!(
        missing_verdict,
        BatchCommutativityVerdict::SerializedFallback {
            missing_pairs: vec![(1, 2)],
        }
    );

    let (batch, _) = must_some(must_ok(missing_state.plan_next_batch(11_000, true)));
    assert_eq!(batch.pr_numbers(), vec![1]);
    assert!(!batch.commutative_batch_verified);
    assert_eq!(missing_state.metrics.commutative_batches_planned_total, 0);
    assert_eq!(missing_state.queued.len(), 1);
    assert_eq!(missing_state.queued.first().map(|e| e.pr_number), Some(2));

    // Case 2: Diverging proof (ab != ba) -> conflict detected and PR 2 is skipped.
    let mut div_state = commutative_state("base-div-0", 3);
    must_ok(div_state.apply(enqueue_cmd(1, 10_000)));
    must_ok(div_state.apply(enqueue_cmd(2, 10_010)));
    must_ok(div_state.apply(enqueue_cmd(3, 10_020)));
    must_ok(div_state.apply(set_paths_cmd(1, &["src/shared.rs"])));
    must_ok(div_state.apply(set_paths_cmd(2, &["src/shared.rs"])));
    must_ok(div_state.apply(set_paths_cmd(3, &["src/disjoint.rs"])));
    must_ok(
        div_state.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: diverging_proof(1, 2, "base-div-0"),
        }),
    );

    let div_verdict = evaluate_batch_commutativity(
        &div_state.queued,
        &div_state.commutativity_proofs,
        "base-div-0",
        &div_state.policy.mechanical_allowlist,
    );
    assert_eq!(
        div_verdict,
        BatchCommutativityVerdict::ConflictDetected {
            diverging_pairs: vec![(1, 2)],
        }
    );

    let (div_batch, _) = must_some(must_ok(div_state.plan_next_batch(11_000, false)));
    assert_eq!(div_batch.pr_numbers(), vec![1, 3]);
    assert!(div_batch.commutative_batch_verified);
    assert_eq!(div_state.metrics.commutative_batches_planned_total, 1);
    assert_eq!(div_state.queued.len(), 1);
    let skipped = must_some(div_state.queued.first());
    assert_eq!(skipped.pr_number, 2);
    assert_eq!(skipped.fifo_skips, 1);
}

#[test]
fn commutative_parallel_treats_unknown_touched_paths_without_proof_as_incompatible() {
    let mut state = commutative_state("base-unknown-0", 2);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));

    let verdict = evaluate_batch_commutativity(
        &state.queued,
        &state.commutativity_proofs,
        "base-unknown-0",
        &state.policy.mechanical_allowlist,
    );
    assert_eq!(
        verdict,
        BatchCommutativityVerdict::SerializedFallback {
            missing_pairs: vec![(1, 2)],
        }
    );

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1]);
    assert!(!batch.commutative_batch_verified);
}

#[test]
fn commutative_parallel_respects_mechanical_allowlist_for_disjoint_pairs() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
        regenerator_id: "cargo_lock".to_string(),
    }]));
    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        grouping_mode: BatchGroupingMode::CommutativeParallel,
        mechanical_allowlist: allowlist,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-mech-comm-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2]);
    assert!(batch.commutative_batch_verified);
}

#[test]
fn record_commutativity_proof_rejects_wrong_base_sha_and_invalid_inputs_fail_closed() {
    let mut state = commutative_state("base-real-1", 3);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));

    // Wrong base_sha -> StaleBatchBase, state untouched.
    let wrong_base = state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-stale-0", false),
    });
    assert!(matches!(
        wrong_base,
        Err(MergeTrainError::StaleBatchBase {
            expected_base_sha,
            observed_base_sha,
        }) if expected_base_sha == "base-real-1" && observed_base_sha == "base-stale-0"
    ));
    assert!(state.commutativity_proofs.is_empty());

    // Self-pair rejected.
    let self_pair = state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 1, "base-real-1", false),
    });
    assert!(matches!(
        self_pair,
        Err(MergeTrainError::InvalidInput { .. })
    ));

    // Zero PR rejected.
    let zero_pr = state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(0, 2, "base-real-1", false),
    });
    assert!(matches!(zero_pr, Err(MergeTrainError::InvalidInput { .. })));

    // Uppercase hex BLAKE3 digest rejected.
    let mut bad_digest = commutative_proof(1, 2, "base-real-1", false);
    bad_digest.ab_tree_blake3 = format!("blake3:{}", "A".repeat(64));
    assert!(matches!(
        state.apply(MergeTrainCommand::RecordCommutativityProof { proof: bad_digest }),
        Err(MergeTrainError::InvalidInput { .. })
    ));

    // Missing PR in queue rejected.
    let missing_pr = state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 99, "base-real-1", false),
    });
    assert!(matches!(
        missing_pr,
        Err(MergeTrainError::EntryNotFound { pr_number: 99 })
    ));

    // Train with no known target_base_sha rejects proof fail-closed.
    let mut no_base = must_ok(MergeTrainState::new("dev", MergeTrainPolicy::default()));
    must_ok(no_base.apply(enqueue_cmd(1, 10_000)));
    must_ok(no_base.apply(enqueue_cmd(2, 10_010)));
    assert!(matches!(
        no_base.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: commutative_proof(1, 2, "base-any", false),
        }),
        Err(MergeTrainError::InvalidInput { .. })
    ));

    // Replacing existing canonical pair (2, 1) overwrites (1, 2) without duplicating.
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: diverging_proof(1, 2, "base-real-1"),
    }));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert!(!must_some(state.commutativity_proofs.first()).is_commutative());

    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 1, "base-real-1", false),
    }));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert!(must_some(state.commutativity_proofs.first()).is_commutative());
}

#[test]
fn proofs_are_invalidated_on_target_moved_pr_sync_dequeue_attach_and_land() {
    // 1. TargetMoved clears all proofs when base_sha changes (and keeps them on no-op move).
    let mut state = commutative_state("base-inv-0", 3);
    for pr in 1..=3 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-inv-0", false),
    }));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 3, "base-inv-0", false),
    }));
    assert_eq!(state.commutativity_proofs.len(), 2);

    // No-op TargetMoved (same base SHA) retains proofs.
    must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "base-inv-0".to_string(),
        observed_at_ms: 11_000,
    }));
    assert_eq!(state.commutativity_proofs.len(), 2);

    // Real TargetMoved clears all proofs.
    must_ok(state.apply(MergeTrainCommand::TargetMoved {
        target_branch: "dev".to_string(),
        new_base_sha: "base-inv-1".to_string(),
        observed_at_ms: 12_000,
    }));
    assert!(state.commutativity_proofs.is_empty());

    // 2. PrSynchronized removes only proofs referencing the synchronized PR.
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-inv-1", false),
    }));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 3, "base-inv-1", false),
    }));
    must_ok(state.apply(MergeTrainCommand::PrSynchronized {
        pr_number: 1,
        new_head_sha: "head-sha-1-updated".to_string(),
        observed_at_ms: 13_000,
    }));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(state.commutativity_proofs.first()).canonical_pair(),
        (2, 3)
    );

    // 3. AttachDerivationRef removes proofs referencing the updated PR.
    must_ok(state.apply(enqueue_cmd(4, 13_500)));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(3, 4, "base-inv-1", false),
    }));
    assert_eq!(state.commutativity_proofs.len(), 2);
    must_ok(state.apply(MergeTrainCommand::AttachDerivationRef {
        pr_number: 2,
        derivation: sample_derivation('1', "rename_symbol", true),
    }));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(state.commutativity_proofs.first()).canonical_pair(),
        (3, 4)
    );

    // 4. Dequeue removes proofs referencing the dequeued PR.
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 4, "base-inv-1", false),
    }));
    assert_eq!(state.commutativity_proofs.len(), 2);
    must_ok(state.apply(MergeTrainCommand::Dequeue {
        pr_number: 3,
        actor: "operator".to_string(),
        reason: "withdrawn".to_string(),
    }));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(state.commutativity_proofs.first()).canonical_pair(),
        (2, 4)
    );

    // 5. Batch landing clears all proofs because target_base_sha advances.
    must_ok(state.apply(enqueue_cmd(5, 14_000)));
    must_ok(state.apply(set_paths_cmd(2, &["src/x.rs"])));
    must_ok(state.apply(set_paths_cmd(4, &["src/x.rs"])));
    must_ok(state.apply(set_paths_cmd(5, &["src/y.rs"])));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(4, 5, "base-inv-1", false),
    }));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(15_000, true)));
    assert!(!state.commutativity_proofs.is_empty());
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-inv-1".to_string(),
        landed_sha: "base-inv-2".to_string(),
        completed_at_ms: 16_000,
        conflict_iterations: 0,
    }));
    assert!(state.commutativity_proofs.is_empty());
    assert_eq!(state.target_base_sha.as_deref(), Some("base-inv-2"));
}

#[test]
fn commutative_parallel_preserves_anti_starvation_barrier() {
    let policy = MergeTrainPolicy {
        max_batch_size: 2,
        max_fifo_skips: 2,
        grouping_mode: BatchGroupingMode::CommutativeParallel,
        ..MergeTrainPolicy::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-starve-0",
        policy,
    ));

    // Enqueue 1 (shared), 2 (shared - will be skipped), 3 (disjoint), 4 (disjoint), 5 (disjoint).
    for pr in 1..=5 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/hot.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/hot.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/c.rs"])));
    must_ok(state.apply(set_paths_cmd(4, &["src/d.rs"])));
    must_ok(state.apply(set_paths_cmd(5, &["src/e.rs"])));

    // Skip 1: PR 1 + PR 3 planned; PR 2 skipped (fifo_skips -> 1).
    let (b1, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(b1.pr_numbers(), vec![1, 3]);
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: b1.batch_id,
        tested_base_sha: "base-starve-0".to_string(),
        landed_sha: "base-starve-1".to_string(),
        completed_at_ms: 12_000,
        conflict_iterations: 0,
    }));

    // Put PR 6 ahead of PR 2 that also overlaps PR 2 so PR 2 gets skipped a second time.
    must_ok(state.apply(enqueue_cmd(6, 12_500)));
    must_ok(state.apply(set_paths_cmd(6, &["src/hot.rs"])));
    must_ok(state.apply(MergeTrainCommand::Reorder {
        pr_number: 6,
        new_position: 1,
        actor: "operator".to_string(),
        at_ms: 12_600,
    }));
    // Queue is now [6 (hot), 2 (hot, skips=1), 4 (d), 5 (e)].
    let (b2, _) = must_some(must_ok(state.plan_next_batch(13_000, false)));
    assert_eq!(b2.pr_numbers(), vec![6, 4]);
    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: b2.batch_id,
        tested_base_sha: "base-starve-1".to_string(),
        landed_sha: "base-starve-2".to_string(),
        completed_at_ms: 14_000,
        conflict_iterations: 0,
    }));

    // PR 2 now has fifo_skips == 2 (== max_fifo_skips). Put PR 7 (hot) at head:
    // PR 2 must act as a barrier so PR 5 (disjoint) CANNOT jump ahead of PR 2!
    must_ok(state.apply(enqueue_cmd(7, 14_500)));
    must_ok(state.apply(set_paths_cmd(7, &["src/hot.rs"])));
    must_ok(state.apply(MergeTrainCommand::Reorder {
        pr_number: 7,
        new_position: 1,
        actor: "operator".to_string(),
        at_ms: 14_600,
    }));
    // Queue is now [7 (hot), 2 (hot, skips=2), 5 (e)].
    let preview = must_some(state.preview_next_batch(15_000));
    assert_eq!(preview.planned_prs, vec![7]);
    assert_eq!(preview.barrier_pr, Some(2));
    assert_eq!(preview.skipped_prs.len(), 1);
    assert!(must_some(preview.skipped_prs.first()).is_barrier);

    let (b3, _) = must_some(must_ok(state.plan_next_batch(15_000, false)));
    assert_eq!(b3.pr_numbers(), vec![7]);
    assert!(!b3.commutative_batch_verified);
}

#[test]
fn early_cutoff_derivation_ref_metrics_counted_for_verified_commutative_batch() {
    let mut state = commutative_state("base-cutoff-0", 3);
    for pr in 1..=3 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/core.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/core.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/aux.rs"])));

    // Attach derivations BEFORE recording proofs (AttachDerivationRef invalidates existing proofs).
    must_ok(state.apply(MergeTrainCommand::AttachDerivationRef {
        pr_number: 1,
        derivation: sample_derivation('1', "rename_symbol", true),
    }));
    must_ok(state.apply(MergeTrainCommand::AttachDerivationRef {
        pr_number: 2,
        derivation: sample_derivation('2', "octet_auto_fix", false),
    }));
    must_ok(state.apply(MergeTrainCommand::AttachDerivationRef {
        pr_number: 3,
        derivation: sample_derivation('3', "vein_extract", true),
    }));

    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-cutoff-0", false),
    }));

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);
    assert!(batch.commutative_batch_verified);
    assert_eq!(state.metrics.commutative_batches_planned_total, 1);
    assert_eq!(state.metrics.early_cutoff_reuses_total, 2);

    // Triggering bisection failure must NOT mark bisect probes as commutative_batch_verified
    // or double-count commutative batch / early-cutoff metrics.
    must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-cutoff-0".to_string(),
        reason: Some("flaky test".to_string()),
        completed_at_ms: 12_000,
    }));
    let probe = must_some(state.active_batch.as_ref());
    assert!(probe.is_bisect_probe);
    assert!(!probe.commutative_batch_verified);
    assert_eq!(state.metrics.commutative_batches_planned_total, 1);
    assert_eq!(state.metrics.early_cutoff_reuses_total, 2);
}

#[test]
fn attach_derivation_ref_rejects_invalid_digest_op_kind_and_missing_pr() {
    let mut state = commutative_state("base-drv-0", 2);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));

    let mut bad_op = sample_derivation('1', "has space", false);
    assert!(matches!(
        state.apply(MergeTrainCommand::AttachDerivationRef {
            pr_number: 1,
            derivation: bad_op.clone(),
        }),
        Err(MergeTrainError::InvalidInput { .. })
    ));

    bad_op.op_kind = "raw_patch".to_string();
    bad_op.derivation_blake3 = "sha256:deadbeef".to_string();
    assert!(matches!(
        state.apply(MergeTrainCommand::AttachDerivationRef {
            pr_number: 1,
            derivation: bad_op,
        }),
        Err(MergeTrainError::InvalidInput { .. })
    ));

    assert!(matches!(
        state.apply(MergeTrainCommand::AttachDerivationRef {
            pr_number: 404,
            derivation: sample_derivation('1', "raw_patch", false),
        }),
        Err(MergeTrainError::EntryNotFound { pr_number: 404 })
    ));
}

#[test]
fn legacy_merge_train_state_with_active_batch_deserializes_backward_compatibly() {
    let legacy_json = r#"{
        "schema_version": 1,
        "repository": "OnixResearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "base-legacy-comm-1",
        "policy": {
            "allowed_targets": ["dev"],
            "forbid_main_target": true,
            "max_train_entries": 128,
            "max_batch_size": 5,
            "batch_wait_ms": 1800000,
            "green_window_ms": 28800000,
            "max_conflict_iterations": 3,
            "mechanical_allowlist": { "rules": [] },
            "grouping_mode": "conflict_aware"
        },
        "paused": false,
        "paused_by": null,
        "paused_reason": null,
        "paused_at_ms": null,
        "last_resumed_by": null,
        "last_resumed_at_ms": null,
        "next_batch_seq": 2,
        "queued": [
            {
                "pr_number": 10,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "head-10",
                "change_id": null,
                "author": "alice",
                "reviewed": true,
                "last_green_ms": 9000,
                "enqueued_at_ms": 10000
            }
        ],
        "active_batch": {
            "batch_id": "mtb-legacy-0001",
            "repository": "OnixResearch/kiln",
            "target_branch": "dev",
            "base_sha": "base-legacy-comm-1",
            "entries": [
                {
                    "pr_number": 9,
                    "repository": "OnixResearch/kiln",
                    "target_branch": "dev",
                    "head_sha": "head-9",
                    "change_id": null,
                    "author": "bob",
                    "reviewed": true,
                    "last_green_ms": 8000,
                    "enqueued_at_ms": 9000
                }
            ],
            "planned_at_ms": 9500,
            "is_bisect_probe": false,
            "conflict_iterations": 0
        },
        "bisect": null,
        "metrics": {
            "enqueued_total": 2,
            "landed_total": 0,
            "auto_dequeued_sync_total": 0,
            "mechanical_autofix_total": 0,
            "logic_kickback_total": 0,
            "batch_ci_runs_total": 1,
            "bisect_ejected_total": 0,
            "interacting_pair_ejected_total": 0,
            "target_drift_invalidations_total": 0,
            "total_wait_ms": 0,
            "conflict_iterations_total": 0,
            "conflict_aware_reorders_total": 0
        }
    }"#;

    let decoded: MergeTrainState = match serde_json::from_str(legacy_json) {
        Ok(state) => state,
        Err(err) => unreachable!("legacy JSON must deserialize cleanly: {err}"),
    };
    assert!(decoded.commutativity_proofs.is_empty());
    assert_eq!(decoded.metrics.commutative_batches_planned_total, 0);
    assert_eq!(decoded.metrics.early_cutoff_reuses_total, 0);
    assert_eq!(
        decoded.queued.first().and_then(|e| e.derivation.as_ref()),
        None
    );
    assert!(!must_some(decoded.active_batch.as_ref()).commutative_batch_verified);

    // Roundtrip a populated CommutativeParallel state cleanly.
    let mut state = commutative_state("base-rt-0", 3);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(MergeTrainCommand::AttachDerivationRef {
        pr_number: 1,
        derivation: sample_derivation('7', "nickel_schema_migrate", true),
    }));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-rt-0", false),
    }));
    let encoded = match serde_json::to_string(&state) {
        Ok(json) => json,
        Err(err) => unreachable!("state must serialize: {err}"),
    };
    assert!(encoded.contains("\"commutative_parallel\""));
    let roundtripped: MergeTrainState = match serde_json::from_str(&encoded) {
        Ok(s) => s,
        Err(err) => unreachable!("state must deserialize: {err}"),
    };
    assert_eq!(state, roundtripped);
}

#[test]
fn proof_capacity_cap_is_enforced_while_allowing_in_place_replacement() {
    let mut state = commutative_state("base-cap-0", 4);
    // 33 PRs give 33*32/2 = 528 unordered pairs (> MAX_COMMUTATIVITY_PROOFS = 512).
    for pr in 1..=33 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr)));
    }
    let mut pairs: Vec<(u64, u64)> = Vec::new();
    for a in 1..=33u64 {
        for b in (a + 1)..=33u64 {
            pairs.push((a, b));
        }
    }
    for &(a, b) in pairs.iter().take(MAX_COMMUTATIVITY_PROOFS) {
        must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: commutative_proof(a, b, "base-cap-0", false),
        }));
    }
    assert_eq!(state.commutativity_proofs.len(), MAX_COMMUTATIVITY_PROOFS);

    // Replacing an existing pair succeeds even at capacity.
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: diverging_proof(2, 1, "base-cap-0"),
    }));
    assert_eq!(state.commutativity_proofs.len(), MAX_COMMUTATIVITY_PROOFS);

    // Adding a brand-new 513th pair fails closed.
    let extra = must_some(pairs.get(MAX_COMMUTATIVITY_PROOFS));
    assert!(matches!(
        state.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: commutative_proof(extra.0, extra.1, "base-cap-0", false),
        }),
        Err(MergeTrainError::InvalidInput { .. })
    ));
}

#[test]
fn diverging_proof_on_strictly_disjoint_paths_detects_conflict_and_skips_pr() {
    let mut state = commutative_state("base-disj-div-0", 3);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(enqueue_cmd(3, 10_020)));
    // All three touch strictly disjoint paths.
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/b.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/c.rs"])));

    // Record a diverging proof for (1, 2) despite disjoint paths (e.g. semantic/macro interaction).
    let mut div = diverging_proof(1, 2, "base-disj-div-0");
    div.disjoint_paths = true;
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof { proof: div }));

    let verdict = evaluate_batch_commutativity(
        &state.queued,
        &state.commutativity_proofs,
        "base-disj-div-0",
        &state.policy.mechanical_allowlist,
    );
    assert_eq!(
        verdict,
        BatchCommutativityVerdict::ConflictDetected {
            diverging_pairs: vec![(1, 2)],
        }
    );

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 3]);
    assert!(batch.commutative_batch_verified);
    assert_eq!(state.queued.len(), 1);
    assert_eq!(state.queued.first().map(|e| e.pr_number), Some(2));
    assert_eq!(state.queued.first().map(|e| e.fifo_skips), Some(1));
}

#[test]
fn three_pr_pairwise_compatibility_checks_every_selected_member() {
    // [A=1, B=2, C=3]:
    // - (1, 2) compatible via disjoint paths (src/a.rs vs src/bc.rs)
    // - (1, 3) compatible via disjoint paths (src/a.rs vs src/bc.rs)
    // - (2, 3) incompatible: both touch src/bc.rs with no commutativity proof
    // Must select [1, 2] and skip 3!
    let mut state = commutative_state("base-3pr-0", 3);
    for pr in 1..=3 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/bc.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/bc.rs"])));

    let preview = must_some(state.preview_next_batch(11_000));
    assert_eq!(preview.planned_prs, vec![1, 2]);
    assert_eq!(preview.skipped_prs.len(), 1);
    let skipped = must_some(preview.skipped_prs.first());
    assert_eq!(skipped.pr_number, 3);
    assert_eq!(skipped.overlapping_prs, vec![2]);
    assert_eq!(skipped.overlapping_paths, vec!["src/bc.rs".to_string()]);

    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2]);
    assert!(batch.commutative_batch_verified);
    assert_eq!(state.queued.len(), 1);
    assert_eq!(state.queued.first().map(|e| e.pr_number), Some(3));
}

#[test]
fn proofs_are_invalidated_on_set_touched_paths_conflict_kickback_and_bisect_ejection() {
    // 1. SetTouchedPaths invalidates proofs referencing that PR, preserving unrelated proofs.
    let mut state = commutative_state("base-inv2-0", 3);
    for pr in 1..=3 {
        must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
    }
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-inv2-0", false),
    }));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(2, 3, "base-inv2-0", false),
    }));
    assert_eq!(state.commutativity_proofs.len(), 2);

    must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(state.commutativity_proofs.first()).canonical_pair(),
        (2, 3)
    );

    // 2. Logic conflict kickback via ReportBatchConflicts invalidates proofs referencing kicked PR.
    must_ok(state.apply(set_paths_cmd(2, &["src/b.rs"])));
    must_ok(state.apply(set_paths_cmd(3, &["src/c.rs"])));
    must_ok(state.apply(enqueue_cmd(4, 10_040)));
    must_ok(state.apply(set_paths_cmd(4, &["src/d.rs"])));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(1, 2, "base-inv2-0", true),
    }));
    must_ok(state.apply(MergeTrainCommand::RecordCommutativityProof {
        proof: commutative_proof(3, 4, "base-inv2-0", true),
    }));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
    assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);
    assert_eq!(state.commutativity_proofs.len(), 2);

    must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: batch.batch_id,
        pr_number: 2,
        locations: vec![ConflictLocation {
            path: "src/b.rs".to_string(),
            line: Some(12),
        }],
        observed_at_ms: 11_500,
    }));
    // Proof (1, 2) must be removed; unrelated proof (3, 4) survives on same base SHA.
    assert_eq!(state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(state.commutativity_proofs.first()).canonical_pair(),
        (3, 4)
    );

    // 3. Bisect single-culprit ejection (without landing) invalidates proofs referencing culprit.
    let mut bisect_state = commutative_state("base-bisect-inv-0", 2);
    must_ok(bisect_state.apply(enqueue_cmd(10, 10_000)));
    must_ok(bisect_state.apply(enqueue_cmd(11, 10_010)));
    must_ok(bisect_state.apply(enqueue_cmd(12, 10_020)));
    must_ok(bisect_state.apply(set_paths_cmd(10, &["src/x.rs"])));
    must_ok(bisect_state.apply(set_paths_cmd(11, &["src/y.rs"])));
    must_ok(bisect_state.apply(set_paths_cmd(12, &["src/z.rs"])));
    must_ok(
        bisect_state.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: commutative_proof(10, 11, "base-bisect-inv-0", true),
        }),
    );
    must_ok(
        bisect_state.apply(MergeTrainCommand::RecordCommutativityProof {
            proof: commutative_proof(11, 12, "base-bisect-inv-0", true),
        }),
    );
    let (b_pair, _) = must_some(must_ok(bisect_state.plan_next_batch(11_000, false)));
    assert_eq!(b_pair.pr_numbers(), vec![10, 11]);

    // Pair batch fails -> PairProbeFirst launches [10].
    must_ok(bisect_state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: b_pair.batch_id,
        tested_base_sha: "base-bisect-inv-0".to_string(),
        reason: Some("pair failed".to_string()),
        completed_at_ms: 12_000,
    }));
    let probe_first_id = must_some(bisect_state.active_batch.as_ref())
        .batch_id
        .clone();

    // [10] fails individually -> PR 10 ejected as single culprit without advancing base SHA.
    must_ok(bisect_state.record_batch_ci_result(BatchCiResult::Failed {
        batch_id: probe_first_id,
        tested_base_sha: "base-bisect-inv-0".to_string(),
        reason: Some("pr 10 broken".to_string()),
        completed_at_ms: 13_000,
    }));
    // Proof (10, 11) must be removed; proof (11, 12) survives on unchanged base SHA.
    assert_eq!(bisect_state.commutativity_proofs.len(), 1);
    assert_eq!(
        must_some(bisect_state.commutativity_proofs.first()).canonical_pair(),
        (11, 12)
    );
}

#[test]
fn malformed_proof_and_empty_base_sha_fail_closed_in_evaluator_and_preview() {
    // 1. Malformed deserialized proof with empty digests must NEVER certify commutativity.
    let mut state = commutative_state("base-mal-0", 2);
    must_ok(state.apply(enqueue_cmd(1, 10_000)));
    must_ok(state.apply(enqueue_cmd(2, 10_010)));
    must_ok(state.apply(set_paths_cmd(1, &["src/shared.rs"])));
    must_ok(state.apply(set_paths_cmd(2, &["src/shared.rs"])));

    let malformed = CommutativityProof {
        pr_a: 1,
        pr_b: 2,
        base_sha: "base-mal-0".to_string(),
        base_tree_blake3: String::new(),
        ab_tree_blake3: String::new(),
        ba_tree_blake3: String::new(),
        proof_blake3: String::new(),
        disjoint_paths: false,
    };
    assert!(!malformed.is_commutative());
    state.commutativity_proofs.push(malformed);

    let mal_verdict = evaluate_batch_commutativity(
        &state.queued,
        &state.commutativity_proofs,
        "base-mal-0",
        &state.policy.mechanical_allowlist,
    );
    assert_eq!(
        mal_verdict,
        BatchCommutativityVerdict::ConflictDetected {
            diverging_pairs: vec![(1, 2)],
        }
    );
    let mal_preview = must_some(state.preview_next_batch(11_000));
    assert_eq!(mal_preview.planned_prs, vec![1]);
    assert_eq!(mal_preview.skipped_prs.len(), 1);

    // 2. Empty or whitespace expected_base_sha fails closed even for disjoint paths.
    let mut no_base = must_ok(MergeTrainState::new(
        "dev",
        MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::CommutativeParallel,
            ..MergeTrainPolicy::default()
        },
    ));
    must_ok(no_base.apply(enqueue_cmd(1, 10_000)));
    must_ok(no_base.apply(enqueue_cmd(2, 10_010)));
    must_ok(no_base.apply(set_paths_cmd(1, &["src/a.rs"])));
    must_ok(no_base.apply(set_paths_cmd(2, &["src/b.rs"])));

    let empty_verdict = evaluate_batch_commutativity(
        &no_base.queued,
        &no_base.commutativity_proofs,
        "",
        &no_base.policy.mechanical_allowlist,
    );
    assert_eq!(
        empty_verdict,
        BatchCommutativityVerdict::SerializedFallback {
            missing_pairs: vec![(1, 2)],
        }
    );
    let ws_verdict = evaluate_batch_commutativity(
        &no_base.queued,
        &no_base.commutativity_proofs,
        "   ",
        &no_base.policy.mechanical_allowlist,
    );
    assert_eq!(
        ws_verdict,
        BatchCommutativityVerdict::SerializedFallback {
            missing_pairs: vec![(1, 2)],
        }
    );

    // preview_next_batch also fails closed to head anchor only when target_base_sha is None.
    let preview_no_base = must_some(no_base.preview_next_batch(11_000));
    assert_eq!(preview_no_base.planned_prs, vec![1]);
    assert_eq!(preview_no_base.skipped_prs.len(), 1);
    assert_eq!(must_some(preview_no_base.skipped_prs.first()).pr_number, 2);

    // Same when target_base_sha is whitespace-only.
    no_base.target_base_sha = Some("   ".to_string());
    let preview_ws_base = must_some(no_base.preview_next_batch(11_000));
    assert_eq!(preview_ws_base.planned_prs, vec![1]);
}
