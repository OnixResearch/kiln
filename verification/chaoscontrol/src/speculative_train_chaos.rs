//! Deterministic multi-seed ChaosControl harness exercising the real
//! [`kiln_ci_core::speculative_train`] engine.
//!
//! Verifies:
//! - Cumulative BLAKE3 stack identity binding (`compute_stack_identity`) on every
//!   slot after enqueue, base move, bisection, and suffix re-speculation.
//! - Base-head invalidation (`TrainEvent::BaseMoved`) aborting prior stacks,
//!   advancing `generation`, and rejecting stale pre-move `stack_identity` values
//!   with [`TrainError::StaleStackIdentity`].
//! - Binary-search bisection narrowing (`lo <= probe_index < hi`), exact culprit
//!   eviction (`EvictionReason::IsolatedByBisect`), confirmed passing prefix
//!   landing (`TrainEffect::LandJjPrefix`), and suffix re-speculation.
//! - Capacity, duplicate-candidate, and empty-change-id fail-closed rejections.

// r[impl kiln.assurance.chaoscontrol_real_shells]

use std::collections::BTreeSet;

use chaoscontrol_sdk::prelude::*;
use kiln_ci_core::speculative_train::{
    AbortReason, CandidateStatus, EvictionReason, MAX_TRAIN_DEPTH, SpeculativeTrainState,
    TrainCandidate, TrainEffect, TrainError, TrainEvent, TrainPhase, compute_stack_identity,
};
use kiln_types::{CandidateId, ContentId};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

fn make_content_id(tag: &str, counter: u64) -> Option<ContentId> {
    let hex = blake3::hash(format!("{tag}:{counter}").as_bytes())
        .to_hex()
        .to_string();
    ContentId::from_blake3_hex(&hex).ok()
}

fn make_candidate(seq: u64) -> Option<TrainCandidate> {
    let candidate_id = CandidateId::new(format!("cand-{seq:04}")).ok()?;
    let source_snapshot = make_content_id("spec-train-snap", seq)?;
    let mut affected_targets = BTreeSet::new();
    affected_targets.insert(format!("crates/pkg-{}", seq % 5));
    Some(TrainCandidate {
        candidate_id,
        jj_change_id: format!("jjchg{seq:08x}"),
        source_snapshot,
        affected_targets,
    })
}

/// Check all structural invariants of a live [`SpeculativeTrainState`]:
/// 1. Slot count never exceeds `max_depth` (and `max_depth <= MAX_TRAIN_DEPTH`).
/// 2. All candidate IDs in `slots` are strictly unique.
/// 3. Every slot `i`'s `stack_identity` equals `compute_stack_identity(base, slots[0..=i])`.
/// 4. When `phase == TrainPhase::Bisecting(plan)`, `lo <= probe_index < hi < slots.len()`
///    and `plan.probe_stack_identity` equals `compute_stack_identity(base, slots[0..=probe_index])`.
#[must_use]
pub fn check_speculative_train_invariants(state: &SpeculativeTrainState) -> bool {
    if state.max_depth == 0
        || state.max_depth > MAX_TRAIN_DEPTH
        || state.slots.len() > state.max_depth
    {
        return false;
    }

    let mut seen_ids = BTreeSet::new();
    let mut prefix: Vec<TrainCandidate> = Vec::with_capacity(state.slots.len());
    for slot in &state.slots {
        if !seen_ids.insert(slot.candidate.candidate_id.as_str()) {
            return false;
        }
        prefix.push(slot.candidate.clone());
        let expected_id = compute_stack_identity(&state.base_revision, &prefix);
        if slot.stack_identity != expected_id {
            return false;
        }
        match &slot.status {
            CandidateStatus::Speculating { stack_identity }
            | CandidateStatus::Passed { stack_identity }
            | CandidateStatus::Bisecting { stack_identity } => {
                if stack_identity != &expected_id {
                    return false;
                }
            }
        }
    }

    match &state.phase {
        TrainPhase::Idle => state.slots.is_empty(),
        TrainPhase::Speculating => !state.slots.is_empty(),
        TrainPhase::Bisecting(plan) => {
            let (lo, hi) = plan.suspect_range;
            if !(lo <= plan.probe_index && plan.probe_index < hi && hi < state.slots.len()) {
                return false;
            }
            let probe_prefix: Vec<TrainCandidate> = state
                .slots
                .iter()
                .take(plan.probe_index.saturating_add(1))
                .map(|slot| slot.candidate.clone())
                .collect();
            let expected_probe = compute_stack_identity(&state.base_revision, &probe_prefix);
            plan.probe_stack_identity == expected_probe
        }
    }
}

fn record_train_invariant(
    state: &SpeculativeTrainState,
    step: usize,
    oracle: &mut AssertionOracle,
) -> bool {
    let ok = check_speculative_train_invariants(state);
    cc_assert_always!(
        ok,
        "kiln.speculative_train.stack_identity_and_bisect_invariants",
        &json!({
            "step": step,
            "slots": state.slots.len(),
            "generation": state.generation,
        })
    );
    oracle.record(
        "kiln.speculative_train.stack_identity_and_bisect_invariants",
        PropertyKind::Always,
        ok,
    );
    ok
}

/// Run the deterministic multi-seed [`kiln_ci_core::speculative_train`] chaos harness.
pub fn run_speculative_train_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let bounded_steps = steps.clamp(24, 128);
    let max_depth = 6_usize;

    // Invalid max_depth (0 and MAX_TRAIN_DEPTH + 1) must always fail closed.
    let Some(initial_base) = make_content_id("spec-base", 0) else {
        return ("base-id-error".to_owned(), 0);
    };
    let bad_depth_rejected = matches!(
        SpeculativeTrainState::new(initial_base.clone(), 0),
        Err(TrainError::InvalidMaxDepth { .. })
    ) && matches!(
        SpeculativeTrainState::new(initial_base.clone(), MAX_TRAIN_DEPTH.saturating_add(1)),
        Err(TrainError::InvalidMaxDepth { .. })
    );
    cc_assert_always!(
        bad_depth_rejected,
        "kiln.speculative_train.invalid_depth_rejected",
        &json!({ "rejected": bad_depth_rejected })
    );
    oracle.record(
        "kiln.speculative_train.invalid_depth_rejected",
        PropertyKind::Always,
        bad_depth_rejected,
    );

    let Ok(mut state) = SpeculativeTrainState::new(initial_base, max_depth) else {
        return ("train-init-error".to_owned(), 0);
    };

    let mut next_cand_seq: u64 = 1;
    let mut base_seq: u64 = 1;
    let mut stale_stack_ids: Vec<ContentId> = Vec::new();

    let mut saw_prefix_landed = false;
    let mut saw_bisect_started = false;
    let mut saw_culprit_isolated = false;
    let mut saw_base_invalidation = false;
    let mut saw_stale_stack_rejected = false;
    let mut saw_capacity_or_dup_rejected = false;

    for step in 0..bounded_steps {
        // When bisecting, drive bisect probes forward with occasional stale-id probes.
        if let TrainPhase::Bisecting(plan) = state.phase.clone() {
            let probe_id = plan.probe_stack_identity.clone();
            let prev_span = plan.suspect_range.1.saturating_sub(plan.suspect_range.0);
            let event = if entropy.choose(2) == 0 {
                TrainEvent::GatePassed {
                    stack_identity: probe_id,
                }
            } else {
                TrainEvent::GateFailed {
                    stack_identity: probe_id,
                    gate_id: format!("bisect-gate-{step}"),
                }
            };
            if let Ok((next, effects)) = state.apply(event) {
                if let TrainPhase::Bisecting(next_plan) = &next.phase {
                    let next_span = next_plan
                        .suspect_range
                        .1
                        .saturating_sub(next_plan.suspect_range.0);
                    let narrowed = next_span < prev_span;
                    cc_assert_always!(
                        narrowed,
                        "kiln.speculative_train.bisect_span_strictly_narrows",
                        &json!({ "prev_span": prev_span, "next_span": next_span })
                    );
                    oracle.record(
                        "kiln.speculative_train.bisect_span_strictly_narrows",
                        PropertyKind::Always,
                        narrowed,
                    );
                }
                for eff in &effects {
                    match eff {
                        TrainEffect::LandJjPrefix { candidates, .. } => {
                            saw_prefix_landed = true;
                            hasher.update(b"land");
                            hasher.update(&(candidates.len() as u64).to_le_bytes());
                        }
                        TrainEffect::EvictCandidate { reason, .. } => {
                            if matches!(reason, EvictionReason::IsolatedByBisect) {
                                saw_culprit_isolated = true;
                            }
                            hasher.update(b"evict");
                        }
                        TrainEffect::AbortBranchfsStack { stack_identity, .. } => {
                            stale_stack_ids.push(stack_identity.clone());
                        }
                        _ => {}
                    }
                }
                state = next;
            }
            record_train_invariant(&state, step, oracle);
            continue;
        }

        // Fill stack to depth >= 3 periodically so bisection & base invalidation trigger reliably.
        let choice = if state.slots.len() < 3 && entropy.choose(3) != 0 {
            0
        } else {
            entropy.choose(6)
        };

        match choice {
            0 => {
                // Enqueue a fresh candidate (or probe duplicate / empty change id / capacity).
                if let Some(cand) = make_candidate(next_cand_seq) {
                    next_cand_seq = next_cand_seq.saturating_add(1);
                    match state.apply(TrainEvent::Enqueue {
                        candidate: cand.clone(),
                    }) {
                        Ok((next, effects)) => {
                            let materialized = effects.iter().any(|e| {
                                matches!(e, TrainEffect::MaterializeBranchfsStack { .. })
                            });
                            let launched = effects
                                .iter()
                                .any(|e| matches!(e, TrainEffect::LaunchSpeculativeGate { .. }));
                            let enqueue_effects_ok = materialized && launched;
                            cc_assert_always!(
                                enqueue_effects_ok,
                                "kiln.speculative_train.enqueue_emits_materialize_and_gate",
                                &json!({ "step": step })
                            );
                            oracle.record(
                                "kiln.speculative_train.enqueue_emits_materialize_and_gate",
                                PropertyKind::Always,
                                enqueue_effects_ok,
                            );
                            state = next;
                            // Probe duplicate candidate (or capacity exhaustion at max_depth) fail-closed.
                            let expected_reject = if state.slots.len() >= state.max_depth {
                                matches!(
                                    state.apply(TrainEvent::Enqueue { candidate: cand }),
                                    Err(TrainError::CapacityExhausted { .. })
                                )
                            } else {
                                matches!(
                                    state.apply(TrainEvent::Enqueue { candidate: cand }),
                                    Err(TrainError::DuplicateCandidate { .. })
                                )
                            };
                            cc_assert_always!(
                                expected_reject,
                                "kiln.speculative_train.duplicate_candidate_rejected",
                                &json!({ "step": step, "slots": state.slots.len() })
                            );
                            oracle.record(
                                "kiln.speculative_train.duplicate_candidate_rejected",
                                PropertyKind::Always,
                                expected_reject,
                            );
                            saw_capacity_or_dup_rejected |= expected_reject;
                            hasher.update(b"enq");
                            hasher.update(&(state.slots.len() as u64).to_le_bytes());
                        }
                        Err(TrainError::CapacityExhausted { .. }) => {
                            saw_capacity_or_dup_rejected = true;
                            hasher.update(b"cap");
                        }
                        Err(_) => {}
                    }
                }
            }
            1 => {
                // Trigger GateFailed on a non-head slot (starts bisection when >= 2 slots!).
                if let Some(slot) = state.slots.last().cloned() {
                    let prev_len = state.slots.len();
                    if let Ok((next, effects)) = state.apply(TrainEvent::GateFailed {
                        stack_identity: slot.stack_identity.clone(),
                        gate_id: format!("gate-fail-{step}"),
                    }) {
                        if matches!(next.phase, TrainPhase::Bisecting(_)) {
                            saw_bisect_started = true;
                        }
                        for eff in &effects {
                            if let TrainEffect::AbortBranchfsStack { stack_identity, .. } = eff {
                                stale_stack_ids.push(stack_identity.clone());
                            }
                            if let TrainEffect::LandJjPrefix { .. } = eff {
                                saw_prefix_landed = true;
                            }
                        }
                        let valid_fail_transition = if prev_len >= 2 {
                            matches!(next.phase, TrainPhase::Bisecting(_))
                                || next.slots.len() < prev_len
                        } else {
                            next.slots.is_empty()
                        };
                        cc_assert_always!(
                            valid_fail_transition,
                            "kiln.speculative_train.gate_fail_bisects_or_evicts",
                            &json!({ "prev_len": prev_len, "next_len": next.slots.len() })
                        );
                        oracle.record(
                            "kiln.speculative_train.gate_fail_bisects_or_evicts",
                            PropertyKind::Always,
                            valid_fail_transition,
                        );
                        state = next;
                        hasher.update(b"fail");
                    }
                }
            }
            2 => {
                // Trigger GatePassed on an active slot -> lands prefix 0..=idx atomically.
                if !state.slots.is_empty() {
                    let idx = entropy.choose(state.slots.len());
                    if let Some(slot) = state.slots.get(idx).cloned() {
                        let prev_len = state.slots.len();
                        if let Ok((next, effects)) = state.apply(TrainEvent::GatePassed {
                            stack_identity: slot.stack_identity.clone(),
                        }) {
                            let landed_count = effects
                                .iter()
                                .find_map(|e| match e {
                                    TrainEffect::LandJjPrefix { candidates, .. } => {
                                        Some(candidates.len())
                                    }
                                    _ => None,
                                })
                                .unwrap_or(0);
                            let exact_prefix = landed_count == idx.saturating_add(1)
                                && next.slots.len() == prev_len.saturating_sub(landed_count);
                            cc_assert_always!(
                                exact_prefix,
                                "kiln.speculative_train.gate_passed_lands_exact_prefix",
                                &json!({
                                    "idx": idx,
                                    "landed_count": landed_count,
                                    "prev_len": prev_len,
                                    "next_len": next.slots.len(),
                                })
                            );
                            oracle.record(
                                "kiln.speculative_train.gate_passed_lands_exact_prefix",
                                PropertyKind::Always,
                                exact_prefix,
                            );
                            stale_stack_ids.push(slot.stack_identity);
                            saw_prefix_landed = true;
                            // Shell executes `LandJjPrefix` and reports the resulting new trunk base revision
                            // so any remaining suffix slots re-speculate onto the landed base.
                            state = if !next.slots.is_empty()
                                && let Some(landed_base) = make_content_id("spec-landed", base_seq)
                            {
                                base_seq = base_seq.saturating_add(1);
                                match next.apply(TrainEvent::BaseMoved {
                                    new_base_revision: landed_base,
                                }) {
                                    Ok((rebased, _)) => rebased,
                                    Err(_) => next,
                                }
                            } else {
                                next
                            };
                            hasher.update(b"pass");
                            hasher.update(&(landed_count as u64).to_le_bytes());
                        }
                    }
                }
            }
            3 => {
                // BaseMoved invalidates all active stacks and bumps generation.
                if let Some(new_base) = make_content_id("spec-base", base_seq) {
                    base_seq = base_seq.saturating_add(1);
                    let prev_gen = state.generation;
                    let prev_slot_count = state.slots.len();
                    let prior_ids: Vec<ContentId> =
                        state.slots.iter().map(|s| s.stack_identity.clone()).collect();
                    if let Ok((next, effects)) = state.apply(TrainEvent::BaseMoved {
                        new_base_revision: new_base,
                    }) {
                        let aborted_count = effects
                            .iter()
                            .filter(|e| {
                                matches!(
                                    e,
                                    TrainEffect::AbortBranchfsStack {
                                        reason: AbortReason::BaseMoved,
                                        ..
                                    }
                                )
                            })
                            .count();
                        let base_move_ok = aborted_count == prev_slot_count
                            && next.generation > prev_gen
                            && next.slots.len() == prev_slot_count;
                        cc_assert_always!(
                            base_move_ok,
                            "kiln.speculative_train.base_move_invalidates_and_respeculates",
                            &json!({
                                "aborted": aborted_count,
                                "prev_slots": prev_slot_count,
                                "prev_gen": prev_gen,
                                "next_gen": next.generation,
                            })
                        );
                        oracle.record(
                            "kiln.speculative_train.base_move_invalidates_and_respeculates",
                            PropertyKind::Always,
                            base_move_ok,
                        );
                        stale_stack_ids.extend(prior_ids);
                        if prev_slot_count > 0 {
                            saw_base_invalidation = true;
                        }
                        state = next;
                        hasher.update(b"base");
                        hasher.update(&state.generation.to_le_bytes());
                    }
                }
            }
            4 => {
                // Probe stale stack identity rejection fail-closed.
                if let Some(stale_id) = stale_stack_ids.pop() {
                    let pass_stale = matches!(
                        state.apply(TrainEvent::GatePassed {
                            stack_identity: stale_id.clone(),
                        }),
                        Err(TrainError::StaleStackIdentity { .. })
                    );
                    let fail_stale = matches!(
                        state.apply(TrainEvent::GateFailed {
                            stack_identity: stale_id,
                            gate_id: "stale-gate".to_owned(),
                        }),
                        Err(TrainError::StaleStackIdentity { .. })
                    );
                    let stale_rejected = pass_stale && fail_stale;
                    cc_assert_always!(
                        stale_rejected,
                        "kiln.speculative_train.stale_stack_identity_rejected",
                        &json!({ "pass_stale": pass_stale, "fail_stale": fail_stale })
                    );
                    oracle.record(
                        "kiln.speculative_train.stale_stack_identity_rejected",
                        PropertyKind::Always,
                        stale_rejected,
                    );
                    saw_stale_stack_rejected |= stale_rejected;
                    hasher.update(b"stale");
                }
            }
            _ => {
                // Cancel an active candidate (or reject empty jj_change_id).
                if let Some(slot) = state.slots.first().cloned() {
                    if let Ok((next, _effects)) = state.apply(TrainEvent::CancelCandidate {
                        candidate_id: slot.candidate.candidate_id,
                    }) {
                        stale_stack_ids.push(slot.stack_identity);
                        state = next;
                        hasher.update(b"cancel");
                    }
                } else if let (Ok(cid), Some(snap)) = (
                    CandidateId::new("cand-empty-jj"),
                    make_content_id("empty-jj", step as u64),
                ) {
                    let empty_rejected = matches!(
                        state.apply(TrainEvent::Enqueue {
                            candidate: TrainCandidate {
                                candidate_id: cid,
                                jj_change_id: String::new(),
                                source_snapshot: snap,
                                affected_targets: BTreeSet::new(),
                            },
                        }),
                        Err(TrainError::EmptyJjChangeId)
                    );
                    cc_assert_always!(
                        empty_rejected,
                        "kiln.speculative_train.empty_jj_change_id_rejected",
                        &json!({ "rejected": empty_rejected })
                    );
                    oracle.record(
                        "kiln.speculative_train.empty_jj_change_id_rejected",
                        PropertyKind::Always,
                        empty_rejected,
                    );
                }
            }
        }

        record_train_invariant(&state, step, oracle);
        hasher.update(&state.generation.to_le_bytes());
        hasher.update(state.base_revision.as_str().as_bytes());
    }

    cc_assert_sometimes!(
        saw_prefix_landed,
        "kiln.speculative_train.prefix_landed_exercised",
        &json!({ "saw": saw_prefix_landed })
    );
    oracle.record(
        "kiln.speculative_train.prefix_landed_exercised",
        PropertyKind::Sometimes,
        saw_prefix_landed,
    );

    cc_assert_sometimes!(
        saw_bisect_started && saw_culprit_isolated,
        "kiln.speculative_train.bisect_and_eviction_exercised",
        &json!({ "started": saw_bisect_started, "isolated": saw_culprit_isolated })
    );
    oracle.record(
        "kiln.speculative_train.bisect_and_eviction_exercised",
        PropertyKind::Sometimes,
        saw_bisect_started && saw_culprit_isolated,
    );

    cc_assert_sometimes!(
        saw_base_invalidation && saw_stale_stack_rejected,
        "kiln.speculative_train.base_invalidation_and_stale_rejection_exercised",
        &json!({
            "base_invalidation": saw_base_invalidation,
            "stale_rejected": saw_stale_stack_rejected,
        })
    );
    oracle.record(
        "kiln.speculative_train.base_invalidation_and_stale_rejection_exercised",
        PropertyKind::Sometimes,
        saw_base_invalidation && saw_stale_stack_rejected,
    );

    cc_assert_sometimes!(
        saw_capacity_or_dup_rejected,
        "kiln.speculative_train.duplicate_or_capacity_rejection_exercised",
        &json!({ "saw": saw_capacity_or_dup_rejected })
    );
    oracle.record(
        "kiln.speculative_train.duplicate_or_capacity_rejection_exercised",
        PropertyKind::Sometimes,
        saw_capacity_or_dup_rejected,
    );

    cc_assert_reachable!(
        "kiln.speculative_train.harness_completed",
        &json!({ "steps": bounded_steps })
    );
    oracle.record(
        "kiln.speculative_train.harness_completed",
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
    fn speculative_train_chaos_replays_deterministically_across_seeds() {
        let mut oracle_a = AssertionOracle::new();
        let mut oracle_b = AssertionOracle::new();
        for seed in 1_u64..=8 {
            let mut e1 = SeededEntropy::new(seed ^ 0x5EC7_0001);
            let mut e2 = SeededEntropy::new(seed ^ 0x5EC7_0001);
            let (d1, s1) = run_speculative_train_chaos(&mut e1, 80, &mut oracle_a);
            let (d2, s2) = run_speculative_train_chaos(&mut e2, 80, &mut oracle_b);
            assert_eq!(d1, d2);
            assert_eq!(s1, s2);
        }
        assert!(
            oracle_a.unsatisfied().is_empty(),
            "unsatisfied speculative_train properties: {:?}",
            oracle_a.unsatisfied()
        );
        assert_eq!(oracle_a.tallies(), oracle_b.tallies());
    }

    // r[verify kiln.assurance.chaoscontrol_real_shells.scenario]
    #[test]
    fn speculative_train_negative_tampered_stack_identity_fails_closed() {
        let base = make_content_id("neg-base", 1);
        let tampered = make_content_id("neg-tampered", 999);
        let cand = make_candidate(42);
        assert!(base.is_some() && tampered.is_some() && cand.is_some());
        if let (Some(base), Some(tampered), Some(cand)) = (base, tampered, cand) {
            let init = SpeculativeTrainState::new(base, 4);
            assert!(init.is_ok());
            if let Ok(state) = init {
                let applied = state.apply(TrainEvent::Enqueue { candidate: cand });
                assert!(applied.is_ok());
                if let Ok((mut next, _)) = applied {
                    // Inject a corrupted stack_identity mismatch into slot 0.
                    if let Some(slot) = next.slots.first_mut() {
                        slot.stack_identity = tampered;
                    }
                    let mut oracle = AssertionOracle::new();
                    let ok = record_train_invariant(&next, 0, &mut oracle);
                    assert!(!ok, "tampered stack_identity must fail invariant check");
                    assert!(
                        oracle
                            .unsatisfied()
                            .iter()
                            .any(|n| n == "kiln.speculative_train.stack_identity_and_bisect_invariants")
                    );
                }
            }
        }
    }
}
