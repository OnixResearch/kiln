//! Wave 1 conformance tests for `derive-world-kiln-replay-train`.
//!
//! Covers:
//! 1. Multi-agent concurrent-rename replay onto moving trunk, including clean
//!    disjoint-rename replay, early-cutoff step & CI reuse, and fail-closed
//!    rejection of divergent renames, convergent destination collisions, cyclic
//!    swap collisions, stale `pijul_residual` edits, and replay equivocation.
//! 2. Failing floating-tip guardrail evaluation (`rustfmt`, `basalt-policy`,
//!    `octet-check`), proving `dequeue_on_failure = true` automatically removes
//!    failing candidates while preserving healthy queued candidates, and
//!    `dequeue_on_failure = false` blocks fail-closed without silent landing.

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::monorepo::blake3_framed_identity;
use kiln_ci_core::replay_train::{
    DerivationStep, DerivationStepMode, FloatingTipExecution, FloatingTipOutcome, FloatingTipSpec,
    PathRename, ReplayCiDecision, ReplayStepAction, ReplayTrainCandidate, ReplayTrainError,
    ReplayTrainState, VerifiedCiReceipt, decide_ci_early_cutoff, evaluate_floating_tip_replay,
    plan_moving_trunk_replay,
};
use kiln_types::CandidateId;

fn digest(label: &str) -> String {
    blake3_framed_identity("kiln.conformance.wave1", &[("label", label.as_bytes())])
        .as_str()
        .to_owned()
}

fn candidate_id(name: &str) -> Result<CandidateId, String> {
    CandidateId::new(name).map_err(|err| format!("invalid candidate id `{name}`: {err:?}"))
}

fn make_step(
    parent: &str,
    mode: DerivationStepMode,
    recipe: &str,
    tool: &str,
    tree: &str,
) -> Result<DerivationStep, String> {
    let expected = match mode {
        DerivationStepMode::FodInference => Some(tree.to_owned()),
        DerivationStepMode::HermeticRecipe | DerivationStepMode::PijulResidual => None,
    };
    DerivationStep::new(
        vec![parent.to_owned()],
        tree.to_owned(),
        mode,
        recipe.to_owned(),
        tool.to_owned(),
        expected,
    )
    .map_err(|err| err.to_string())
}

// r[verify derive.train.replay_merge]
// r[verify derive.train.early_cutoff_ci]
#[test]
fn multi_agent_concurrent_rename_replay_and_fail_closed_conflicts() -> Result<(), String> {
    let base_t0 = digest("trunk-t0");
    let agent_a_trunk_t1 = digest("trunk-t1-agent-a-rename");
    let recipe_codemod = digest("recipe-ast-codemod");
    let tool_codemod = digest("tool-ast-codemod-v1");
    let recipe_postfmt = digest("recipe-post-rustfmt");
    let tool_postfmt = digest("tool-rustfmt-2024");
    let gate_suite = digest("gate-suite-wave1");

    let orig_b_step0_tree = digest("agent-b-step0-converged");
    let orig_b_step1_tree = digest("agent-b-step1-final");

    let mut train = ReplayTrainState::new("refs/heads/main", &base_t0, Vec::new())
        .map_err(|err| err.to_string())?;

    // Pre-seed verified CI attestation for the converged final tree to verify early-cutoff CI reuse.
    let verified_ci = VerifiedCiReceipt::issue(&orig_b_step1_tree, &gate_suite, true)
        .map_err(|err| err.to_string())?;
    let expected_ci_digest = verified_ci.receipt_digest.clone();
    train
        .record_verified_ci(verified_ci)
        .map_err(|err| err.to_string())?;

    // Agent A lands first on moving trunk, renaming `crates/core/auth.rs` -> `crates/core/session_auth.rs`.
    train
        .advance_trunk(
            &agent_a_trunk_t1,
            vec![
                PathRename::new("crates/core/auth.rs", "crates/core/session_auth.rs")
                    .map_err(|err| err.to_string())?,
            ],
        )
        .map_err(|err| err.to_string())?;
    assert_eq!(train.generation, 1);

    // Agent B submits a 2-step hermetic derivation chain renaming a disjoint CLI file.
    // When step 0 replays onto moved trunk and converges to `orig_b_step0_tree`,
    // step 1 hits derivation early-cutoff (`ReuseUnchangedStep`) and the final tree
    // hits CI early-cutoff (`ReuseEarlyCutoff`).
    let b_step0 = make_step(
        &base_t0,
        DerivationStepMode::HermeticRecipe,
        &recipe_codemod,
        &tool_codemod,
        &orig_b_step0_tree,
    )?;
    let b_step1 = make_step(
        &orig_b_step0_tree,
        DerivationStepMode::HermeticRecipe,
        &recipe_postfmt,
        &tool_postfmt,
        &orig_b_step1_tree,
    )?;
    let b_id = candidate_id("agent-b-disjoint-rename")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: b_id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![b_step0, b_step1.clone()],
            pre_verified_tree_id: Some(orig_b_step1_tree.clone()),
            renames: vec![
                PathRename::new("crates/cli/old_cmd.rs", "crates/cli/new_cmd.rs")
                    .map_err(|err| err.to_string())?,
            ],
            residual_paths: BTreeSet::new(),
        })
        .map_err(|err| err.to_string())?;

    let b_rebased_step0_drv = DerivationStep::compute_drv_id(
        std::slice::from_ref(&agent_a_trunk_t1),
        &recipe_codemod,
        &tool_codemod,
        DerivationStepMode::HermeticRecipe,
    )
    .map_err(|err| err.to_string())?;

    let mut observed_b = BTreeMap::new();
    observed_b.insert(b_rebased_step0_drv, orig_b_step0_tree);
    let plan_b =
        plan_moving_trunk_replay(&train, &b_id, &observed_b).map_err(|err| err.to_string())?;
    assert_eq!(plan_b.replayed_count, 1);
    assert_eq!(plan_b.reused_count, 1);
    assert_eq!(
        plan_b.realized_tree_id.as_deref(),
        Some(orig_b_step1_tree.as_str())
    );
    let second_step = plan_b
        .steps
        .get(1)
        .ok_or_else(|| "expected step 1 in replay plan".to_owned())?;
    assert_eq!(
        second_step.action,
        ReplayStepAction::ReuseUnchangedStep {
            drv_id: b_step1.drv_id.clone(),
            reused_tree_id: orig_b_step1_tree.clone(),
        }
    );
    assert_eq!(
        plan_b.ci_decision,
        Some(ReplayCiDecision::ReuseEarlyCutoff {
            tree_id: orig_b_step1_tree,
            receipt_digest: expected_ci_digest,
        })
    );

    // Negative equivocation check: if an observer claims a different output tree for an
    // unchanged derivation `b_step1.drv_id`, replay fails closed with `ReplayEquivocation`.
    let mut equivocating_obs = observed_b;
    let bogus_tree = digest("equivocating-output-tree");
    equivocating_obs.insert(b_step1.drv_id.clone(), bogus_tree.clone());
    assert_eq!(
        plan_moving_trunk_replay(&train, &b_id, &equivocating_obs),
        Err(ReplayTrainError::ReplayEquivocation {
            drv_id: b_step1.drv_id,
            expected_tree_id: b_step1.tree_id,
            observed_tree_id: bogus_tree,
        })
    );

    // Agent C: divergent rename of the same source path (`auth.rs` -> `identity.rs`) -> fail closed!
    let c_id = candidate_id("agent-c-divergent-rename")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: c_id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![make_step(
                &base_t0,
                DerivationStepMode::HermeticRecipe,
                &recipe_codemod,
                &tool_codemod,
                &digest("agent-c-tree"),
            )?],
            pre_verified_tree_id: None,
            renames: vec![
                PathRename::new("crates/core/auth.rs", "crates/core/identity.rs")
                    .map_err(|err| err.to_string())?,
            ],
            residual_paths: BTreeSet::new(),
        })
        .map_err(|err| err.to_string())?;
    assert!(matches!(
        plan_moving_trunk_replay(&train, &c_id, &BTreeMap::new()),
        Err(ReplayTrainError::ConcurrentRenameConflict {
            candidate_id,
            path,
            trunk_target,
            candidate_target,
            ..
        }) if candidate_id == c_id
            && path == "crates/core/auth.rs"
            && trunk_target == "crates/core/session_auth.rs"
            && candidate_target == "crates/core/identity.rs"
    ));

    // Agent D: convergent destination collision (`legacy.rs` -> `session_auth.rs`) -> fail closed!
    let d_id = candidate_id("agent-d-destination-collision")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: d_id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![make_step(
                &base_t0,
                DerivationStepMode::HermeticRecipe,
                &recipe_codemod,
                &tool_codemod,
                &digest("agent-d-tree"),
            )?],
            pre_verified_tree_id: None,
            renames: vec![
                PathRename::new("crates/core/legacy.rs", "crates/core/session_auth.rs")
                    .map_err(|err| err.to_string())?,
            ],
            residual_paths: BTreeSet::new(),
        })
        .map_err(|err| err.to_string())?;
    assert!(matches!(
        plan_moving_trunk_replay(&train, &d_id, &BTreeMap::new()),
        Err(ReplayTrainError::ConcurrentRenameConflict {
            candidate_id,
            path,
            ..
        }) if candidate_id == d_id && path == "crates/core/session_auth.rs"
    ));

    // Agent E: cyclic swap collision (`session_auth.rs` -> `auth.rs`) -> fail closed!
    let e_id = candidate_id("agent-e-cyclic-swap")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: e_id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![make_step(
                &base_t0,
                DerivationStepMode::HermeticRecipe,
                &recipe_codemod,
                &tool_codemod,
                &digest("agent-e-tree"),
            )?],
            pre_verified_tree_id: None,
            renames: vec![
                PathRename::new("crates/core/session_auth.rs", "crates/core/auth.rs")
                    .map_err(|err| err.to_string())?,
            ],
            residual_paths: BTreeSet::new(),
        })
        .map_err(|err| err.to_string())?;
    assert!(matches!(
        plan_moving_trunk_replay(&train, &e_id, &BTreeMap::new()),
        Err(ReplayTrainError::ConcurrentRenameConflict {
            candidate_id,
            path,
            ..
        }) if candidate_id == e_id && path == "crates/core/auth.rs"
    ));

    // Agent F: `PijulResidual` hand edit targeting stale pre-rename path `auth.rs` -> fail closed!
    let f_id = candidate_id("agent-f-stale-residual")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: f_id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![make_step(
                &base_t0,
                DerivationStepMode::PijulResidual,
                &digest("pijul-residual-patch"),
                &digest("pijul-tool-v1"),
                &digest("agent-f-tree"),
            )?],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::from(["crates/core/auth.rs".to_owned()]),
        })
        .map_err(|err| err.to_string())?;
    assert!(matches!(
        plan_moving_trunk_replay(&train, &f_id, &BTreeMap::new()),
        Err(ReplayTrainError::ConcurrentRenameConflict {
            candidate_id,
            path,
            ..
        }) if candidate_id == f_id && path == "crates/core/auth.rs"
    ));

    Ok(())
}

// r[verify derive.train.floating_tips]
// r[verify derive.train.early_cutoff_ci]
#[test]
fn failing_floating_tip_dequeues_candidate_and_preserves_healthy_peers() -> Result<(), String> {
    let base_t0 = digest("ft-trunk-t0");
    let cand_tree = digest("ft-cand-realized");
    let after_fmt_tree = digest("ft-after-rustfmt");
    let after_basalt_tree = digest("ft-after-basalt");
    let after_octet_tree = digest("ft-after-octet");
    let gate_suite = digest("ft-gate-suite");

    let fmt_recipe = digest("tip-rustfmt-recipe");
    let fmt_tool = digest("tip-rustfmt-tool");
    let basalt_recipe = digest("tip-basalt-policy-recipe");
    let basalt_tool = digest("tip-basalt-tool");
    let octet_recipe = digest("tip-octet-check-recipe");
    let octet_tool = digest("tip-octet-tool");

    let tip_fmt = FloatingTipSpec::new("refs/heads/main", &fmt_recipe, &fmt_tool, true)
        .map_err(|err| err.to_string())?
        .with_tip_name("rustfmt")
        .map_err(|err| err.to_string())?;
    let tip_basalt = FloatingTipSpec::new("refs/heads/main", &basalt_recipe, &basalt_tool, true)
        .map_err(|err| err.to_string())?
        .with_tip_name("basalt-policy-export")
        .map_err(|err| err.to_string())?;
    let tip_octet = FloatingTipSpec::new("refs/heads/main", &octet_recipe, &octet_tool, true)
        .map_err(|err| err.to_string())?
        .with_tip_name("octet-check")
        .map_err(|err| err.to_string())?;

    let mut train = ReplayTrainState::new(
        "refs/heads/main",
        &base_t0,
        vec![tip_fmt.clone(), tip_basalt.clone(), tip_octet.clone()],
    )
    .map_err(|err| err.to_string())?;

    let passing_ci = VerifiedCiReceipt::issue(&after_octet_tree, &gate_suite, true)
        .map_err(|err| err.to_string())?;
    let expected_ci_digest = passing_ci.receipt_digest.clone();
    train
        .record_verified_ci(passing_ci)
        .map_err(|err| err.to_string())?;

    let step = make_step(
        &base_t0,
        DerivationStepMode::HermeticRecipe,
        &digest("cand-recipe"),
        &digest("cand-tool"),
        &cand_tree,
    )?;

    let bad_id = candidate_id("cand-basalt-policy-breach")?;
    let good_id = candidate_id("cand-clean-guardrails")?;

    for id in [&bad_id, &good_id] {
        train
            .enqueue(ReplayTrainCandidate {
                candidate_id: id.clone(),
                branch_ref: "refs/heads/main".to_owned(),
                base_tree_id: base_t0.clone(),
                derivations: vec![step.clone()],
                pre_verified_tree_id: None,
                renames: Vec::new(),
                residual_paths: BTreeSet::new(),
            })
            .map_err(|err| err.to_string())?;
    }
    assert_eq!(train.queue.len(), 2);

    let fmt_drv = tip_fmt
        .compute_drv_id(&cand_tree)
        .map_err(|err| err.to_string())?;
    let basalt_drv = tip_basalt
        .compute_drv_id(&after_fmt_tree)
        .map_err(|err| err.to_string())?;
    let octet_drv = tip_octet
        .compute_drv_id(&after_basalt_tree)
        .map_err(|err| err.to_string())?;

    // 1. Failing `basalt-policy-export` floating tip automatically dequeues `bad_id`.
    let mut failing_execs = BTreeMap::new();
    failing_execs.insert(
        fmt_drv.clone(),
        FloatingTipExecution::Succeeded {
            drv_id: fmt_drv.clone(),
            output_tree_id: after_fmt_tree.clone(),
        },
    );
    failing_execs.insert(
        basalt_drv.clone(),
        FloatingTipExecution::Failed {
            drv_id: basalt_drv.clone(),
            exit_code: 42,
            diagnostic: "basalt policy export denied undeclared ambient capability".to_owned(),
        },
    );

    let generation_before = train.generation;
    let fail_outcome =
        evaluate_floating_tip_replay(&mut train, &bad_id, &cand_tree, &failing_execs)
            .map_err(|err| err.to_string())?;
    assert_eq!(
        fail_outcome,
        FloatingTipOutcome::DequeuedOnFailure {
            candidate_id: bad_id.clone(),
            failed_drv_id: basalt_drv.clone(),
            tip_recipe_digest: basalt_recipe,
            exit_code: 42,
            diagnostic: "basalt policy export denied undeclared ambient capability".to_owned(),
        }
    );
    assert_eq!(train.generation, generation_before.saturating_add(1));
    assert_eq!(train.queue.len(), 1);
    assert!(
        train.queue.iter().all(|c| c.candidate_id != bad_id),
        "dequeued failing candidate must not remain in train queue"
    );
    assert_eq!(train.queue.first().map(|c| &c.candidate_id), Some(&good_id));

    // Re-evaluating the already-dequeued candidate MUST fail closed with `UnknownCandidate`.
    assert_eq!(
        evaluate_floating_tip_replay(&mut train, &bad_id, &cand_tree, &failing_execs),
        Err(ReplayTrainError::UnknownCandidate {
            candidate_id: bad_id,
        })
    );

    // 2. Healthy peer passes all three floating tips and reuses verified CI via early cutoff.
    let mut passing_execs = BTreeMap::new();
    passing_execs.insert(
        fmt_drv.clone(),
        FloatingTipExecution::Succeeded {
            drv_id: fmt_drv.clone(),
            output_tree_id: after_fmt_tree,
        },
    );
    passing_execs.insert(
        basalt_drv.clone(),
        FloatingTipExecution::Succeeded {
            drv_id: basalt_drv.clone(),
            output_tree_id: after_basalt_tree,
        },
    );
    passing_execs.insert(
        octet_drv.clone(),
        FloatingTipExecution::Succeeded {
            drv_id: octet_drv.clone(),
            output_tree_id: after_octet_tree.clone(),
        },
    );

    let pass_outcome =
        evaluate_floating_tip_replay(&mut train, &good_id, &cand_tree, &passing_execs)
            .map_err(|err| err.to_string())?;
    assert_eq!(
        pass_outcome,
        FloatingTipOutcome::Passed {
            candidate_id: good_id,
            final_tree_id: after_octet_tree.clone(),
            applied_tip_drvs: vec![fmt_drv, basalt_drv, octet_drv],
            ci_decision: ReplayCiDecision::ReuseEarlyCutoff {
                tree_id: after_octet_tree,
                receipt_digest: expected_ci_digest,
            },
        }
    );

    Ok(())
}

// r[verify derive.train.floating_tips]
// r[verify derive.train.early_cutoff_ci]
#[test]
fn non_dequeuing_floating_tip_blocks_fail_closed_and_failed_ci_never_hits_cutoff()
-> Result<(), String> {
    let base_t0 = digest("block-trunk-t0");
    let cand_tree = digest("block-cand-tree");
    let octet_recipe = digest("block-octet-recipe");
    let octet_tool = digest("block-octet-tool");

    let tip_block = FloatingTipSpec::new("refs/heads/main", &octet_recipe, &octet_tool, false)
        .map_err(|err| err.to_string())?
        .with_tip_name("octet-blocking-audit")
        .map_err(|err| err.to_string())?;

    let mut train = ReplayTrainState::new("refs/heads/main", &base_t0, vec![tip_block.clone()])
        .map_err(|err| err.to_string())?;

    // A valid FAILED CI receipt must NEVER authorize `ReuseEarlyCutoff`.
    let failed_ci = VerifiedCiReceipt::issue(&cand_tree, &digest("gate-suite"), false)
        .map_err(|err| err.to_string())?;
    train
        .record_verified_ci(failed_ci)
        .map_err(|err| err.to_string())?;
    assert_eq!(
        decide_ci_early_cutoff(&train.ci_cache, &cand_tree),
        ReplayCiDecision::RunCi {
            tree_id: cand_tree.clone(),
        }
    );

    let id = candidate_id("cand-hold-on-failure")?;
    train
        .enqueue(ReplayTrainCandidate {
            candidate_id: id.clone(),
            branch_ref: "refs/heads/main".to_owned(),
            base_tree_id: base_t0.clone(),
            derivations: vec![make_step(
                &base_t0,
                DerivationStepMode::HermeticRecipe,
                &digest("r"),
                &digest("t"),
                &cand_tree,
            )?],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        })
        .map_err(|err| err.to_string())?;

    let expected_drv = tip_block
        .compute_drv_id(&cand_tree)
        .map_err(|err| err.to_string())?;

    // Missing execution fails closed.
    assert_eq!(
        evaluate_floating_tip_replay(&mut train, &id, &cand_tree, &BTreeMap::new()),
        Err(ReplayTrainError::MissingFloatingTipExecution {
            drv_id: expected_drv.clone(),
        })
    );

    // Mismatched `drv_id` inside execution payload fails closed.
    let mut wrong_drv_execs = BTreeMap::new();
    let bogus_drv = digest("bogus-drv-id");
    wrong_drv_execs.insert(
        expected_drv.clone(),
        FloatingTipExecution::Failed {
            drv_id: bogus_drv.clone(),
            exit_code: 1,
            diagnostic: "forged drv".to_owned(),
        },
    );
    assert_eq!(
        evaluate_floating_tip_replay(&mut train, &id, &cand_tree, &wrong_drv_execs),
        Err(ReplayTrainError::DrvIdMismatch {
            expected: expected_drv.clone(),
            actual: bogus_drv,
        })
    );

    // Genuine failure with `dequeue_on_failure = false` blocks fail-closed without dequeuing.
    let mut blocked_execs = BTreeMap::new();
    blocked_execs.insert(
        expected_drv.clone(),
        FloatingTipExecution::Failed {
            drv_id: expected_drv.clone(),
            exit_code: 3,
            diagnostic: "octet verified_purity violation".to_owned(),
        },
    );
    let outcome = evaluate_floating_tip_replay(&mut train, &id, &cand_tree, &blocked_execs)
        .map_err(|err| err.to_string())?;
    assert_eq!(
        outcome,
        FloatingTipOutcome::BlockedOnFailure {
            candidate_id: id,
            failed_drv_id: expected_drv,
            tip_recipe_digest: octet_recipe,
            exit_code: 3,
            diagnostic: "octet verified_purity violation".to_owned(),
        }
    );
    assert_eq!(train.queue.len(), 1);

    Ok(())
}
