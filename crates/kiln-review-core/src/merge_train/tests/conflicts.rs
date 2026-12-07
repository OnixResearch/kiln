use super::{enqueue_cmd, must_ok, must_some};
use crate::merge_train::*;
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec;

// -------------------------------------------------------------------------
// Conflict triage tests (positive + negative)
// -------------------------------------------------------------------------

#[test]
fn classify_conflicts_handles_clean_mechanical_mixed_and_invalid() {
    let allowlist = must_ok(MechanicalAllowlist::new(vec![
        AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo-lock".to_string(),
        },
        AllowlistRule {
            matcher: PathMatchRule::GlobSuffix("*.snap".to_string()),
            regenerator_id: "insta-snapshots".to_string(),
        },
        AllowlistRule {
            matcher: PathMatchRule::Prefix("generated".to_string()),
            regenerator_id: "codegen".to_string(),
        },
    ]));

    // Empty -> Clean
    assert_eq!(
        must_ok(classify_conflicts(&allowlist, &[])),
        ConflictTriage::Clean
    );

    // All allowlisted -> MechanicalRegenerable
    let mech = must_ok(classify_conflicts(
        &allowlist,
        &[
            ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(42),
            },
            ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(99),
            },
            ConflictLocation {
                path: "generated/schema.json".to_string(),
                line: None,
            },
            ConflictLocation {
                path: "tests/foo.snap".to_string(),
                line: Some(12),
            },
        ],
    ));
    let expected_regens: BTreeSet<String> = ["cargo-lock", "codegen", "insta-snapshots"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        mech,
        ConflictTriage::MechanicalRegenerable {
            regenerator_ids: expected_regens,
            paths: vec![
                "Cargo.lock".to_string(),
                "generated/schema.json".to_string(),
                "tests/foo.snap".to_string(),
            ],
        }
    );

    // Even ONE non-mechanical file (or prefix-boundary decoy "generated_notes.rs") -> LogicKickback!
    let mixed = vec![
        ConflictLocation {
            path: "Cargo.lock".to_string(),
            line: Some(10),
        },
        ConflictLocation {
            path: "generated_notes.rs".to_string(),
            line: Some(5),
        },
    ];
    assert_eq!(
        must_ok(classify_conflicts(&allowlist, &mixed)),
        ConflictTriage::LogicKickback { locations: mixed }
    );

    // Traversal path refused
    assert_eq!(
        classify_conflicts(
            &allowlist,
            &[ConflictLocation {
                path: "../Cargo.lock".to_string(),
                line: Some(1),
            }]
        ),
        Err(MergeTrainError::InvalidConflictPath {
            path: "../Cargo.lock".to_string()
        })
    );

    // Shell command smuggling in regenerator_id refused
    let shell_smuggle = MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
        regenerator_id: "cargo generate-lockfile && rm -rf /".to_string(),
    }]);
    assert!(matches!(
        shell_smuggle,
        Err(MergeTrainError::InvalidPolicy { .. })
    ));

    // Wildcard-all "*" refused
    let wildcard_all = MechanicalAllowlist::new(vec![AllowlistRule {
        matcher: PathMatchRule::GlobSuffix("*".to_string()),
        regenerator_id: "all".to_string(),
    }]);
    assert!(matches!(
        wildcard_all,
        Err(MergeTrainError::InvalidPolicy { .. })
    ));
}

#[test]
fn report_batch_conflicts_emits_regenerators_and_enforces_iteration_cap() {
    let policy = MergeTrainPolicy {
        max_conflict_iterations: 2,
        mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo-lock".to_string(),
        }])),
        ..Default::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(10, 1_000)));
    must_ok(state.apply(enqueue_cmd(11, 2_000)));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(3_000, true)));

    // Iteration 1 & 2 succeed with RunMechanicalRegenerators
    for _ in 0..2 {
        let out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: batch.batch_id.clone(),
            pr_number: 11,
            locations: vec![ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(12),
            }],
            observed_at_ms: 4_000,
        }));
        assert!(matches!(
            out.effects.as_slice(),
            [MergeTrainEffect::RunMechanicalRegenerators { .. }]
        ));
    }
    assert_eq!(state.metrics.mechanical_autofix_total, 2);

    // Iteration 3 exceeds cap -> ejects PR #11 and restores PR #10
    let cap_out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: batch.batch_id,
        pr_number: 11,
        locations: vec![ConflictLocation {
            path: "Cargo.lock".to_string(),
            line: Some(12),
        }],
        observed_at_ms: 5_000,
    }));
    assert!(cap_out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::EjectCulprit {
            pr_number: 11,
            reason: EjectionReason::ConflictIterationLimitExceeded,
            ..
        }
    )));
    assert!(!state.contains_pr(11));
    assert_eq!(state.queue_position(10), Some(1));
    assert_eq!(state.metrics.logic_kickback_total, 1);
}

#[test]
fn report_batch_conflicts_mixed_logic_conflict_kicks_back_and_unwinds() {
    let policy = MergeTrainPolicy {
        mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo-lock".to_string(),
        }])),
        ..Default::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(30, 1_000)));
    must_ok(state.apply(enqueue_cmd(31, 2_000)));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(3_000, true)));

    let out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: batch.batch_id.clone(),
        pr_number: 31,
        locations: vec![
            ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(15),
            },
            ConflictLocation {
                path: "src/lib.rs".to_string(),
                line: Some(88),
            },
        ],
        observed_at_ms: 4_000,
    }));
    assert!(out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::CancelBatchCi { batch_id, .. } if *batch_id == batch.batch_id
    )));
    assert!(out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::KickbackConflict { pr_number: 31, locations, .. }
            if locations.len() == 2
    )));
    assert!(out.effects.iter().any(|e| matches!(
        e,
        MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 31, .. }
    )));
    assert!(!state.contains_pr(31));
    assert_eq!(state.queue_position(30), Some(1));
    assert_eq!(state.metrics.logic_kickback_total, 1);
    assert_eq!(state.metrics.mechanical_autofix_total, 0);
}

#[test]
fn report_batch_conflicts_does_not_double_count_iterations_on_pass() {
    let policy = MergeTrainPolicy {
        mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo-lock".to_string(),
        }])),
        ..Default::default()
    };
    let mut state = must_ok(MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-0",
        policy,
    ));
    must_ok(state.apply(enqueue_cmd(50, 1_000)));
    let (batch, _) = must_some(must_ok(state.plan_next_batch(2_000, true)));

    must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
        batch_id: batch.batch_id.clone(),
        pr_number: 50,
        locations: vec![ConflictLocation {
            path: "Cargo.lock".to_string(),
            line: Some(5),
        }],
        observed_at_ms: 3_000,
    }));
    assert_eq!(state.metrics.conflict_iterations_total, 1);

    must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
        batch_id: batch.batch_id,
        tested_base_sha: "base-0".to_string(),
        landed_sha: "sha-50".to_string(),
        completed_at_ms: 4_000,
        conflict_iterations: 1,
    }));
    assert_eq!(state.metrics.conflict_iterations_total, 1);
    assert_eq!(state.metrics.mechanical_autofix_total, 1);
}
