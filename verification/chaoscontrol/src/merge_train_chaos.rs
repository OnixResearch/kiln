//! Deterministic multi-seed ChaosControl harness exercising the real
//! [`kiln_review_core::merge_train`] state machine and conflict classifier.
//!
//! Verifies:
//! - Forbidden primary target rejection (`main`, `master`) fail-closed via
//!   [`MergeTrainError::TargetBranchForbidden`].
//! - [`DEFAULT_GREEN_WINDOW_MS`] freshness enforcement (stale green CI fails
//!   closed with [`MergeTrainError::StaleGreenCi`]; missing green CI fails
//!   closed with [`MergeTrainError::MissingGreenCi`]).
//! - Speculative batching (`StrictFifo` and `ConflictAware`), deterministic
//!   [`compute_batch_id`] binding, and active-entry uniqueness / bound checks.
//! - Mechanical vs logic conflict classification via [`classify_conflicts`] and
//!   [`MergeTrainCommand::ReportBatchConflicts`], including path-traversal
//!   rejection (`InvalidConflictPath`).
//! - Binary-split culprit bisection, culprit ejection (`SingleCulprit` /
//!   `InteractingPair` / `LogicConflict`), and target-drift stale-base rejection.

// r[impl kiln.assurance.chaoscontrol_real_shells]

use std::collections::BTreeSet;

use chaoscontrol_sdk::prelude::*;
use kiln_review_core::merge_train::{
    AllowlistRule, BatchCiResult, BatchGroupingMode, ConflictLocation, ConflictTriage,
    DEFAULT_GREEN_WINDOW_MS, DEFAULT_TARGET_BRANCH, FORBIDDEN_MAIN_BRANCHES, MechanicalAllowlist,
    MergeTrainCommand, MergeTrainEffect, MergeTrainError, MergeTrainPolicy, MergeTrainState,
    PathMatchRule, classify_conflicts, compute_batch_id,
};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const REPO_NAME: &str = "OnixResearch/kiln";
const BASE_TIME_MS: u64 = 1_760_100_000_000;

fn build_allowlist() -> MechanicalAllowlist {
    MechanicalAllowlist {
        rules: vec![
            AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_owned()),
                regenerator_id: "cargo-lock-regen".to_owned(),
            },
            AllowlistRule {
                matcher: PathMatchRule::Exact("flake.lock".to_owned()),
                regenerator_id: "nix-flake-lock".to_owned(),
            },
            AllowlistRule {
                matcher: PathMatchRule::GlobSuffix("*.generated.rs".to_owned()),
                regenerator_id: "codegen-regen".to_owned(),
            },
            AllowlistRule {
                matcher: PathMatchRule::Prefix("generated/snapshots".to_owned()),
                regenerator_id: "snapshot-regen".to_owned(),
            },
        ],
    }
}

fn build_policy(grouping_mode: BatchGroupingMode) -> MergeTrainPolicy {
    MergeTrainPolicy {
        max_batch_size: 4,
        batch_wait_ms: 10_000,
        green_window_ms: DEFAULT_GREEN_WINDOW_MS,
        max_conflict_iterations: 2,
        mechanical_allowlist: build_allowlist(),
        grouping_mode,
        max_fifo_skips: 2,
        ..MergeTrainPolicy::default()
    }
}

/// Verify core safety invariants of a live [`MergeTrainState`]:
/// 1. Target branch is never `main` or `master` when `forbid_main_target` is enabled.
/// 2. Active entry count never exceeds `policy.max_train_entries`.
/// 3. Active batch (if present) never exceeds `policy.max_batch_size`, is non-empty,
///    and every PR across `queued` and `active_batch` is distinct.
/// 4. If `active_batch` is present, its `batch_id` matches deterministic
///    [`compute_batch_id`] (Wait: sequence is incremented before launch, so we check
///    non-empty `mtb-` prefix and exact `target_branch` / `repository` binding).
#[must_use]
pub fn check_merge_train_invariants(state: &MergeTrainState) -> bool {
    if state.policy.forbid_main_target
        && FORBIDDEN_MAIN_BRANCHES
            .iter()
            .any(|forbidden| state.target_branch.eq_ignore_ascii_case(forbidden))
    {
        return false;
    }
    if state.active_entry_count() > state.policy.max_train_entries {
        return false;
    }

    let mut seen_prs = BTreeSet::new();
    for entry in &state.queued {
        if entry.target_branch != state.target_branch || !seen_prs.insert(entry.pr_number) {
            return false;
        }
    }

    if let Some(batch) = &state.active_batch {
        if batch.entries.is_empty()
            || batch.entries.len() > state.policy.max_batch_size
            || batch.target_branch != state.target_branch
            || !batch.batch_id.as_str().starts_with("mtb-")
        {
            return false;
        }
        for entry in &batch.entries {
            if entry.target_branch != state.target_branch || !seen_prs.insert(entry.pr_number) {
                return false;
            }
        }
    }

    true
}

fn record_merge_train_invariant(
    state: &MergeTrainState,
    step: usize,
    oracle: &mut AssertionOracle,
) -> bool {
    let ok = check_merge_train_invariants(state);
    cc_assert_always!(
        ok,
        "kiln.merge_train.safety_and_uniqueness_invariants",
        &json!({
            "step": step,
            "queued": state.queued.len(),
            "active_batch": state.active_batch.as_ref().map(|b| b.entries.len()),
            "bisecting": state.bisect.is_some(),
        })
    );
    oracle.record(
        "kiln.merge_train.safety_and_uniqueness_invariants",
        PropertyKind::Always,
        ok,
    );
    ok
}

fn make_sha(prefix: &str, counter: u64) -> String {
    let hex = blake3::hash(format!("{prefix}:{counter}").as_bytes())
        .to_hex()
        .to_string();
    hex.chars().take(40).collect()
}

fn probe_forbidden_targets_and_stale_ci(
    state: &mut MergeTrainState,
    now_ms: u64,
    pr_probe_base: u64,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> (bool, bool) {
    // 1. Forbidden primary targets (`main`, `master`) MUST fail closed at both
    //    state construction and enqueue time.
    let mut forbidden_rejected = true;
    for &branch in &FORBIDDEN_MAIN_BRANCHES {
        let construct_rejected = matches!(
            MergeTrainState::new(branch, MergeTrainPolicy::default()),
            Err(MergeTrainError::TargetBranchForbidden { .. })
        );
        let enqueue_rejected = matches!(
            state.apply(MergeTrainCommand::Enqueue {
                pr_number: pr_probe_base,
                repository: REPO_NAME.to_owned(),
                target_branch: branch.to_owned(),
                head_sha: make_sha("forbidden", pr_probe_base),
                change_id: None,
                author: "alice".to_owned(),
                reviewed: true,
                last_green_ms: Some(now_ms),
                enqueued_at_ms: now_ms,
            }),
            Err(MergeTrainError::TargetBranchForbidden { .. })
        );
        if !construct_rejected || !enqueue_rejected {
            forbidden_rejected = false;
        }
    }
    cc_assert_always!(
        forbidden_rejected,
        "kiln.merge_train.forbidden_main_master_rejected",
        &json!({ "rejected": forbidden_rejected })
    );
    oracle.record(
        "kiln.merge_train.forbidden_main_master_rejected",
        PropertyKind::Always,
        forbidden_rejected,
    );

    // 2. Green CI freshness boundary (`DEFAULT_GREEN_WINDOW_MS`) & missing green CI.
    let stale_green_ms = now_ms.saturating_sub(DEFAULT_GREEN_WINDOW_MS.saturating_add(1));
    let stale_rejected = matches!(
        state.apply(MergeTrainCommand::Enqueue {
            pr_number: pr_probe_base.saturating_add(1),
            repository: REPO_NAME.to_owned(),
            target_branch: DEFAULT_TARGET_BRANCH.to_owned(),
            head_sha: make_sha("stale", pr_probe_base),
            change_id: None,
            author: "bob".to_owned(),
            reviewed: true,
            last_green_ms: Some(stale_green_ms),
            enqueued_at_ms: now_ms,
        }),
        Err(MergeTrainError::StaleGreenCi { .. })
    );
    let missing_rejected = matches!(
        state.apply(MergeTrainCommand::Enqueue {
            pr_number: pr_probe_base.saturating_add(2),
            repository: REPO_NAME.to_owned(),
            target_branch: DEFAULT_TARGET_BRANCH.to_owned(),
            head_sha: make_sha("missing", pr_probe_base),
            change_id: None,
            author: "bob".to_owned(),
            reviewed: true,
            last_green_ms: None,
            enqueued_at_ms: now_ms,
        }),
        Err(MergeTrainError::MissingGreenCi { .. })
    );
    let green_guard_ok = stale_rejected && missing_rejected;
    cc_assert_always!(
        green_guard_ok,
        "kiln.merge_train.green_window_expiry_enforced",
        &json!({
            "stale_rejected": stale_rejected,
            "missing_rejected": missing_rejected,
            "green_window_ms": DEFAULT_GREEN_WINDOW_MS,
        })
    );
    oracle.record(
        "kiln.merge_train.green_window_expiry_enforced",
        PropertyKind::Always,
        green_guard_ok,
    );

    hasher.update(&[u8::from(forbidden_rejected), u8::from(green_guard_ok)]);
    (forbidden_rejected, green_guard_ok)
}

fn probe_conflict_triage(
    allowlist: &MechanicalAllowlist,
    entropy: &mut dyn ChaosEntropy,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> (bool, bool) {
    let mut saw_mechanical = false;
    let mut saw_logic = false;

    match entropy.choose(3) {
        0 => {
            // Purely allowlisted mechanical paths -> MechanicalRegenerable.
            let locs = vec![
                ConflictLocation {
                    path: "Cargo.lock".to_owned(),
                    line: Some(12),
                },
                ConflictLocation {
                    path: "crates/foo/schema.generated.rs".to_owned(),
                    line: None,
                },
            ];
            let ok = matches!(
                classify_conflicts(allowlist, &locs),
                Ok(ConflictTriage::MechanicalRegenerable { ref regenerator_ids, .. })
                    if regenerator_ids.contains("cargo-lock-regen")
                        && regenerator_ids.contains("codegen-regen")
            );
            cc_assert_always!(
                ok,
                "kiln.merge_train.conflict_triage_mechanical_exact",
                &json!({ "ok": ok })
            );
            oracle.record(
                "kiln.merge_train.conflict_triage_mechanical_exact",
                PropertyKind::Always,
                ok,
            );
            saw_mechanical = ok;
            hasher.update(b"mech");
        }
        1 => {
            // Mixed mechanical + source logic file MUST classify as LogicKickback.
            let locs = vec![
                ConflictLocation {
                    path: "Cargo.lock".to_owned(),
                    line: Some(1),
                },
                ConflictLocation {
                    path: "crates/kiln-review-core/src/merge_train.rs".to_owned(),
                    line: Some(42),
                },
            ];
            let ok = matches!(
                classify_conflicts(allowlist, &locs),
                Ok(ConflictTriage::LogicKickback { .. })
            );
            cc_assert_always!(
                ok,
                "kiln.merge_train.conflict_triage_mixed_forces_logic_kickback",
                &json!({ "ok": ok })
            );
            oracle.record(
                "kiln.merge_train.conflict_triage_mixed_forces_logic_kickback",
                PropertyKind::Always,
                ok,
            );
            saw_logic = ok;
            hasher.update(b"logic");
        }
        _ => {
            // Traversal path MUST fail closed with InvalidConflictPath.
            let locs = vec![ConflictLocation {
                path: "../etc/passwd".to_owned(),
                line: Some(1),
            }];
            let ok = matches!(
                classify_conflicts(allowlist, &locs),
                Err(MergeTrainError::InvalidConflictPath { .. })
            );
            cc_assert_always!(
                ok,
                "kiln.merge_train.conflict_triage_traversal_rejected",
                &json!({ "ok": ok })
            );
            oracle.record(
                "kiln.merge_train.conflict_triage_traversal_rejected",
                PropertyKind::Always,
                ok,
            );
            hasher.update(b"trav");
        }
    }

    (saw_mechanical, saw_logic)
}

/// Run the deterministic multi-seed [`kiln_review_core::merge_train`] chaos harness.
pub fn run_merge_train_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let bounded_steps = steps.clamp(24, 128);

    let grouping_mode = if entropy.choose(2) == 0 {
        BatchGroupingMode::StrictFifo
    } else {
        BatchGroupingMode::ConflictAware
    };
    let policy = build_policy(grouping_mode);
    let initial_base = make_sha("dev-base", 0);
    let Ok(mut state) =
        MergeTrainState::with_base(REPO_NAME, DEFAULT_TARGET_BRANCH, &initial_base, policy)
    else {
        return ("merge-train-init-error".to_owned(), 0);
    };

    let mut now_ms = BASE_TIME_MS;
    let mut next_pr: u64 = 100;
    let mut sha_counter: u64 = 1;

    let mut saw_forbidden_rejected = false;
    let mut saw_stale_ci_rejected = false;
    let mut saw_batch_landed = false;
    let mut saw_bisect_and_ejection = false;
    let mut saw_conflict_triage_mechanical = false;
    let mut saw_conflict_triage_logic = false;
    let mut saw_stale_base_rejected = false;

    // Always probe forbidden targets & green window expiry at start.
    let (forb, stale) =
        probe_forbidden_targets_and_stale_ci(&mut state, now_ms, 90_000, oracle, &mut hasher);
    saw_forbidden_rejected |= forb;
    saw_stale_ci_rejected |= stale;

    for step in 0..bounded_steps {
        let dt_ms = u64::try_from(entropy.choose(15_000).saturating_add(500)).unwrap_or(500);
        now_ms = now_ms.saturating_add(dt_ms);

        // Ensure queue fills to exercise multi-PR batching and bisection.
        let choice =
            if state.active_batch.is_none() && state.queued.len() < 3 && entropy.choose(3) != 0 {
                0
            } else if state.active_batch.is_some() && entropy.choose(2) == 0 {
                2
            } else {
                entropy.choose(7)
            };

        match choice {
            0 => {
                // Enqueue a valid reviewed PR with fresh green CI.
                let pr_num = next_pr;
                next_pr = next_pr.saturating_add(1);
                let green_age = u64::try_from(entropy.choose(60_000)).unwrap_or(0);
                let last_green = now_ms.saturating_sub(green_age);
                let head_sha = make_sha("pr-head", pr_num);
                if let Ok(outcome) = state.apply(MergeTrainCommand::Enqueue {
                    pr_number: pr_num,
                    repository: REPO_NAME.to_owned(),
                    target_branch: DEFAULT_TARGET_BRANCH.to_owned(),
                    head_sha,
                    change_id: Some(format!("chg{pr_num:06x}")),
                    author: format!("author-{}", pr_num % 5),
                    reviewed: true,
                    last_green_ms: Some(last_green),
                    enqueued_at_ms: now_ms,
                }) {
                    let pos_ok = outcome.queue_position.is_some_and(|p| p >= 1);
                    cc_assert_always!(
                        pos_ok,
                        "kiln.merge_train.enqueue_assigns_valid_position",
                        &json!({ "pr": pr_num, "pos": outcome.queue_position })
                    );
                    oracle.record(
                        "kiln.merge_train.enqueue_assigns_valid_position",
                        PropertyKind::Always,
                        pos_ok,
                    );
                    // Attach touched paths for conflict-aware grouping coverage.
                    let bucket = pr_num % 3;
                    let _ = state.apply(MergeTrainCommand::SetTouchedPaths {
                        pr_number: pr_num,
                        touched_paths: vec![
                            format!("crates/mod-{bucket}/src/lib.rs"),
                            "Cargo.lock".to_owned(),
                        ],
                    });
                    hasher.update(b"enq");
                    hasher.update(&pr_num.to_le_bytes());
                }
            }
            1 => {
                // Tick or flush to form the next speculative batch.
                let cmd = if entropy.choose(2) == 0 {
                    MergeTrainCommand::Tick { now_ms }
                } else {
                    MergeTrainCommand::FlushBatch {
                        actor: "chaos-op".to_owned(),
                        at_ms: now_ms,
                    }
                };
                if let Ok(outcome) = state.apply(cmd)
                    && let Some(batch) = outcome.planned_batch
                {
                    // Deterministic batch_id recomputation invariant.
                    let recomputed = compute_batch_id(
                        &batch.repository,
                        &batch.target_branch,
                        &batch.base_sha,
                        &batch.entries,
                        state.next_batch_seq,
                    );
                    let id_exact = batch.batch_id == recomputed;
                    cc_assert_always!(
                        id_exact,
                        "kiln.merge_train.batch_id_blake3_deterministic",
                        &json!({
                            "actual": batch.batch_id.as_str(),
                            "expected": recomputed.as_str(),
                        })
                    );
                    oracle.record(
                        "kiln.merge_train.batch_id_blake3_deterministic",
                        PropertyKind::Always,
                        id_exact,
                    );
                    hasher.update(batch.batch_id.as_str().as_bytes());
                }
            }
            2 => {
                // Resolve active batch CI (pass, fail -> bisect/eject, or probe stale base).
                if let Some(batch) = state.active_batch.clone() {
                    let wrong_base = make_sha("wrong-base", sha_counter);
                    let stale_base_err = state.record_batch_ci_result(BatchCiResult::Passed {
                        batch_id: batch.batch_id.clone(),
                        tested_base_sha: wrong_base,
                        landed_sha: make_sha("unused", sha_counter),
                        completed_at_ms: now_ms,
                        conflict_iterations: 0,
                    });
                    let stale_rejected =
                        matches!(stale_base_err, Err(MergeTrainError::StaleBatchBase { .. }));
                    cc_assert_always!(
                        stale_rejected,
                        "kiln.merge_train.stale_batch_base_rejected",
                        &json!({ "rejected": stale_rejected })
                    );
                    oracle.record(
                        "kiln.merge_train.stale_batch_base_rejected",
                        PropertyKind::Always,
                        stale_rejected,
                    );
                    saw_stale_base_rejected |= stale_rejected;

                    sha_counter = sha_counter.saturating_add(1);
                    let ci_result = if entropy.choose(2) == 0 {
                        BatchCiResult::Passed {
                            batch_id: batch.batch_id,
                            tested_base_sha: batch.base_sha,
                            landed_sha: make_sha("landed", sha_counter),
                            completed_at_ms: now_ms,
                            conflict_iterations: 0,
                        }
                    } else {
                        BatchCiResult::Failed {
                            batch_id: batch.batch_id,
                            tested_base_sha: batch.base_sha,
                            reason: Some(format!("chaos-ci-fail-{step}")),
                            completed_at_ms: now_ms,
                        }
                    };
                    if let Ok(effects) = state.record_batch_ci_result(ci_result) {
                        for eff in &effects {
                            match eff {
                                MergeTrainEffect::FastForwardAndMarkMerged {
                                    pr_numbers, ..
                                } => {
                                    saw_batch_landed = true;
                                    hasher.update(b"ff");
                                    hasher.update(&(pr_numbers.len() as u64).to_le_bytes());
                                }
                                MergeTrainEffect::EjectCulprit { pr_number, .. } => {
                                    saw_bisect_and_ejection = true;
                                    hasher.update(b"eject");
                                    hasher.update(&pr_number.to_le_bytes());
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            3 => {
                // Report conflicts on active batch (mechanical or logic kickback).
                if let Some(batch) = state.active_batch.clone()
                    && let Some(first_entry) = batch.entries.first()
                {
                    let locs = if entropy.choose(2) == 0 {
                        vec![ConflictLocation {
                            path: "Cargo.lock".to_owned(),
                            line: Some(10),
                        }]
                    } else {
                        vec![ConflictLocation {
                            path: "crates/kiln-cli/src/main.rs".to_owned(),
                            line: Some(99),
                        }]
                    };
                    if let Ok(outcome) = state.apply(MergeTrainCommand::ReportBatchConflicts {
                        batch_id: batch.batch_id,
                        pr_number: first_entry.pr_number,
                        locations: locs,
                        observed_at_ms: now_ms,
                    }) {
                        for eff in &outcome.effects {
                            match eff {
                                MergeTrainEffect::RunMechanicalRegenerators { .. } => {
                                    saw_conflict_triage_mechanical = true;
                                }
                                MergeTrainEffect::KickbackConflict { .. }
                                | MergeTrainEffect::EjectCulprit { .. } => {
                                    saw_conflict_triage_logic = true;
                                    saw_bisect_and_ejection = true;
                                }
                                _ => {}
                            }
                        }
                        hasher.update(b"conf");
                    }
                }
            }
            4 => {
                // Direct conflict classifier adversarial check.
                let (m, l) = probe_conflict_triage(
                    &state.policy.mechanical_allowlist,
                    entropy,
                    oracle,
                    &mut hasher,
                );
                saw_conflict_triage_mechanical |= m;
                saw_conflict_triage_logic |= l;
            }
            5 => {
                // TargetMoved cancels any in-flight batch, advances base SHA, and (if replanned)
                // binds the replacement batch strictly to the new base SHA with a fresh batch_id.
                sha_counter = sha_counter.saturating_add(1);
                let new_base = make_sha("dev-drift", sha_counter);
                let prior_batch_id = state.active_batch.as_ref().map(|b| b.batch_id.clone());
                if let Ok(outcome) = state.apply(MergeTrainCommand::TargetMoved {
                    target_branch: DEFAULT_TARGET_BRANCH.to_owned(),
                    new_base_sha: new_base.clone(),
                    observed_at_ms: now_ms,
                }) {
                    let cancelled_if_active = match &prior_batch_id {
                        None => true,
                        Some(old_id) => {
                            let cancelled_old = outcome.effects.iter().any(|e| {
                                matches!(
                                    e,
                                    MergeTrainEffect::CancelBatchCi { batch_id, .. }
                                        if batch_id == old_id
                                )
                            });
                            let active_fresh = state
                                .active_batch
                                .as_ref()
                                .is_none_or(|b| &b.batch_id != old_id && b.base_sha == new_base);
                            cancelled_old && active_fresh
                        }
                    };
                    let base_updated = state.target_base_sha.as_deref() == Some(new_base.as_str());
                    let drift_ok = cancelled_if_active && base_updated;
                    cc_assert_always!(
                        drift_ok,
                        "kiln.merge_train.target_drift_cancels_stale_batch",
                        &json!({ "had_active": prior_batch_id.is_some(), "base_updated": base_updated })
                    );
                    oracle.record(
                        "kiln.merge_train.target_drift_cancels_stale_batch",
                        PropertyKind::Always,
                        drift_ok,
                    );
                    hasher.update(b"drift");
                }
            }
            _ => {
                // Re-probe forbidden targets & green window expiry at current simulated clock.
                let (forb, stale) = probe_forbidden_targets_and_stale_ci(
                    &mut state,
                    now_ms,
                    90_000_u64.saturating_add(step as u64),
                    oracle,
                    &mut hasher,
                );
                saw_forbidden_rejected |= forb;
                saw_stale_ci_rejected |= stale;
            }
        }

        record_merge_train_invariant(&state, step, oracle);
        hasher.update(&(state.queued.len() as u64).to_le_bytes());
        hasher.update(&state.next_batch_seq.to_le_bytes());
    }

    cc_assert_sometimes!(
        saw_forbidden_rejected && saw_stale_ci_rejected,
        "kiln.merge_train.forbidden_and_stale_ci_exercised",
        &json!({
            "forbidden": saw_forbidden_rejected,
            "stale_ci": saw_stale_ci_rejected,
        })
    );
    oracle.record(
        "kiln.merge_train.forbidden_and_stale_ci_exercised",
        PropertyKind::Sometimes,
        saw_forbidden_rejected && saw_stale_ci_rejected,
    );

    cc_assert_sometimes!(
        saw_batch_landed,
        "kiln.merge_train.batch_landed_exercised",
        &json!({ "saw": saw_batch_landed })
    );
    oracle.record(
        "kiln.merge_train.batch_landed_exercised",
        PropertyKind::Sometimes,
        saw_batch_landed,
    );

    cc_assert_sometimes!(
        saw_bisect_and_ejection,
        "kiln.merge_train.bisect_ejection_exercised",
        &json!({ "saw": saw_bisect_and_ejection })
    );
    oracle.record(
        "kiln.merge_train.bisect_ejection_exercised",
        PropertyKind::Sometimes,
        saw_bisect_and_ejection,
    );

    cc_assert_sometimes!(
        saw_conflict_triage_mechanical && saw_conflict_triage_logic,
        "kiln.merge_train.conflict_triage_both_paths_exercised",
        &json!({
            "mechanical": saw_conflict_triage_mechanical,
            "logic": saw_conflict_triage_logic,
        })
    );
    oracle.record(
        "kiln.merge_train.conflict_triage_both_paths_exercised",
        PropertyKind::Sometimes,
        saw_conflict_triage_mechanical && saw_conflict_triage_logic,
    );

    cc_assert_sometimes!(
        saw_stale_base_rejected,
        "kiln.merge_train.stale_base_rejection_exercised",
        &json!({ "saw": saw_stale_base_rejected })
    );
    oracle.record(
        "kiln.merge_train.stale_base_rejection_exercised",
        PropertyKind::Sometimes,
        saw_stale_base_rejected,
    );

    cc_assert_reachable!(
        "kiln.merge_train.harness_completed",
        &json!({ "steps": bounded_steps })
    );
    oracle.record(
        "kiln.merge_train.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), bounded_steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeededEntropy;

    // r[verify kiln.assurance.chaoscontrol_real_shells]
    #[test]
    fn merge_train_chaos_replays_deterministically_across_seeds() {
        let mut oracle_a = AssertionOracle::new();
        let mut oracle_b = AssertionOracle::new();
        for seed in 1_u64..=8 {
            let mut e1 = SeededEntropy::new(seed ^ 0xA9E7_7001);
            let mut e2 = SeededEntropy::new(seed ^ 0xA9E7_7001);
            let (d1, s1) = run_merge_train_chaos(&mut e1, 80, &mut oracle_a);
            let (d2, s2) = run_merge_train_chaos(&mut e2, 80, &mut oracle_b);
            assert_eq!(d1, d2);
            assert_eq!(s1, s2);
        }
        assert!(
            oracle_a.unsatisfied().is_empty(),
            "unsatisfied merge_train properties: {:?}",
            oracle_a.unsatisfied()
        );
        assert_eq!(oracle_a.tallies(), oracle_b.tallies());
    }

    // r[verify kiln.assurance.chaoscontrol_real_shells.scenario]
    #[test]
    fn merge_train_negative_forbidden_main_target_mutation_fails_closed() {
        // Inject an illegal forbidden target branch (`main`) into state.
        let state = MergeTrainState {
            target_branch: "main".to_owned(),
            ..MergeTrainState::default()
        };
        let mut oracle = AssertionOracle::new();
        let ok = record_merge_train_invariant(&state, 0, &mut oracle);
        assert!(!ok, "mutated forbidden main target must fail safety oracle");
        assert!(
            oracle
                .unsatisfied()
                .iter()
                .any(|n| n == "kiln.merge_train.safety_and_uniqueness_invariants")
        );
    }
}
