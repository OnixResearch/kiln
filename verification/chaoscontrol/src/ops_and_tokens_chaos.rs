//! ChaosControl-guided adversarial harness for Pass 4 Kiln pure-core subsystems:
//!
//! 1. `kiln_fleet_core::reconciler`: rolling drift FDB quorum safety (including offline
//!    `Unknown` hosts), backoff clock-saturation safety at `u64::MAX`, and wave ordering.
//! 2. `kiln_fleet_core::renewal`: `RenewalSchedule` expiry consistency (`is_expired` vs
//!    `should_renew`), absorbing stopped schedules, and proactive renewal intervals.
//! 3. `kiln_fleet_core::tokens`: API token verification, duplicate/revoked fail-closed
//!    dominance, role RBAC boundaries, and repository scope enforcement.
//! 4. `kiln_fleet_core::finalizers`: attempt finalizer lifecycle, stuck escalation,
//!    operator force-clear audit, and absorbing terminal phase.

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::drift::{
    ConditionStatus, MachineCondition, MachineConditionKind, MachineObservedStatus, MachineSpec,
};
use kiln_fleet_core::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, FinalizerState, TargetOutcome,
    step_finalizers,
};
use kiln_fleet_core::reconciler::{
    DriftReconcileAction, FinalizerBackoffPolicy, FinalizerReconcileAction, HostReconcileInput,
    RolloutPolicy, plan_drift_reconcile, plan_finalizer_reconcile,
};
use kiln_fleet_core::renewal::{RenewalAction, RenewalSchedule};
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, PauseState};
use kiln_fleet_core::tokens::{
    ApiTokenAction, ApiTokenMintSpec, TokenRole, VerifyApiTokenInput, mint_api_token_record,
    revoke_api_token, verify_api_token,
};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

fn run_reconciler_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let mut saw_unknown_fdb_block = false;

    for step in 0..steps {
        let now_ms: u64 = 1_733_500_000_000;
        let stale_after_ms: u64 = 60_000;

        // Build a 2-host FDB quorum (max_unavailable = 1) where host-a can be Unknown (stale/offline),
        // InSync, Paused, or Drifted, and host-b is Drifted.
        let host_a_offline = entropy.choose(3) == 0;
        let host_a_reported_ms = if host_a_offline {
            now_ms.saturating_sub(stale_after_ms.saturating_add(10_000))
        } else {
            now_ms.saturating_sub(1_000)
        };
        let host_a_rev = if entropy.choose(2) == 0 {
            "rev-target"
        } else {
            "rev-old"
        };
        let host_a = HostReconcileInput {
            machine: "aspen1".to_owned(),
            spec: Some(MachineSpec {
                machine: "aspen1".to_owned(),
                target_rev: "rev-target".to_owned(),
                target_flake_ref: "path:/srv/onix#aspen1".to_owned(),
                spec_generation: 2,
                updated_ms: now_ms.saturating_sub(5_000),
            }),
            status: if host_a_offline && entropy.choose(2) == 0 {
                None
            } else {
                Some(MachineObservedStatus {
                    machine: "aspen1".to_owned(),
                    observed_rev: Some(host_a_rev.to_owned()),
                    observed_generation: if host_a_rev == "rev-target" { 2 } else { 1 },
                    system_path: None,
                    reported_ms: host_a_reported_ms,
                    conditions: vec![MachineCondition {
                        kind: MachineConditionKind::Ready,
                        status: ConditionStatus::True,
                        reason: String::new(),
                        observed_generation: if host_a_rev == "rev-target" { 2 } else { 1 },
                        updated_ms: host_a_reported_ms,
                    }],
                })
            },
            pause: Some(PauseState::Active),
            active_attempts: 0,
            system_claim_held: false,
        };
        let host_b = HostReconcileInput {
            machine: "aspen2".to_owned(),
            spec: Some(MachineSpec {
                machine: "aspen2".to_owned(),
                target_rev: "rev-target".to_owned(),
                target_flake_ref: "path:/srv/onix#aspen2".to_owned(),
                spec_generation: 2,
                updated_ms: now_ms.saturating_sub(5_000),
            }),
            status: Some(MachineObservedStatus {
                machine: "aspen2".to_owned(),
                observed_rev: Some("rev-old".to_owned()),
                observed_generation: 1,
                system_path: None,
                reported_ms: now_ms.saturating_sub(1_000),
                conditions: vec![MachineCondition {
                    kind: MachineConditionKind::Ready,
                    status: ConditionStatus::True,
                    reason: String::new(),
                    observed_generation: 1,
                    updated_ms: now_ms.saturating_sub(1_000),
                }],
            }),
            pause: Some(PauseState::Active),
            active_attempts: 0,
            system_claim_held: false,
        };

        let budgets = vec![FleetDisruptionBudget {
            name: "aspen-quorum".to_owned(),
            hosts: vec!["aspen1".to_owned(), "aspen2".to_owned()],
            max_unavailable: 1,
        }];
        let policy = RolloutPolicy {
            max_concurrent_rollouts: 2,
            stale_status_after_ms: stale_after_ms,
            halt_on_any_degraded: true,
        };

        let plan = plan_drift_reconcile(&[host_a, host_b], &budgets, &policy, now_ms);

        // Invariant 1: If aspen1 is Unknown (offline/stale) in a max_unavailable=1 FDB with aspen2,
        // reconciler MUST NOT start disrupting aspen2 (quorum would drop to 0/2)!
        if plan.unknown_hosts.iter().any(|h| h == "aspen1") {
            let disrupts_aspen2 = plan.actions.iter().any(|act| {
                matches!(
                    act,
                    DriftReconcileAction::AcquireDeployClaim { machine, .. }
                        | DriftReconcileAction::PauseHost { machine, .. }
                        | DriftReconcileAction::RunDeploy { machine, .. }
                        if machine == "aspen2"
                )
            });
            let safe = !disrupts_aspen2;
            if safe {
                saw_unknown_fdb_block = true;
            }
            cc_assert_always!(
                safe,
                "kiln.reconciler.fdb_counts_unknown_hosts_as_unavailable",
                &json!({ "step": step, "unknown": plan.unknown_hosts, "actions": format!("{:?}", plan.actions) })
            );
            oracle.record(
                "kiln.reconciler.fdb_counts_unknown_hosts_as_unavailable",
                PropertyKind::Always,
                safe,
            );
        }

        // Invariant 2: Finalizer backoff must not be bypassed when last_attempt_ms == now_ms == u64::MAX!
        let mut fin_map = BTreeMap::new();
        let mut st = FinalizerState {
            phase: AttemptLifecyclePhase::Terminating {
                target: TargetOutcome::Failed,
                started_ms: 100,
            },
            ..FinalizerState::default()
        };
        st.pending.insert(FinalizerKey::WorktreePruned);
        st.attempts.insert(FinalizerKey::WorktreePruned, 1);
        fin_map.insert("att-1".to_owned(), st);

        let mut counts = BTreeMap::new();
        let probe_now = match entropy.choose(3) {
            0 => u64::MAX,
            1 => u64::MAX - 1_000,
            _ => 10_000,
        };
        counts.insert(("att-1".to_owned(), FinalizerKey::WorktreePruned), (1, probe_now));
        let backoff_policy = FinalizerBackoffPolicy {
            base_backoff_ms: 5_000,
            max_backoff_ms: 60_000,
            max_attempts: 3,
        };
        let fin_plan = plan_finalizer_reconcile(&fin_map, &counts, &backoff_policy, probe_now);
        let waited = matches!(
            fin_plan.actions.first(),
            Some(FinalizerReconcileAction::WaitBackoff { .. })
        );
        cc_assert_always!(
            waited,
            "kiln.reconciler.backoff_not_bypassed_at_u64_max",
            &json!({ "step": step, "probe_now": probe_now, "actions": format!("{:?}", fin_plan.actions) })
        );
        oracle.record(
            "kiln.reconciler.backoff_not_bypassed_at_u64_max",
            PropertyKind::Always,
            waited,
        );

        hasher.update(&(plan.actions.len() as u64).to_le_bytes());
    }

    cc_assert_sometimes!(
        saw_unknown_fdb_block,
        "kiln.reconciler.unknown_fdb_protection_exercised",
        &json!({ "saw": saw_unknown_fdb_block })
    );
    oracle.record(
        "kiln.reconciler.unknown_fdb_protection_exercised",
        PropertyKind::Sometimes,
        saw_unknown_fdb_block,
    );
}

fn run_renewal_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let mut sched = RenewalSchedule::new(1_000, 1_050, 60_000, 61_000, 1);
    let mut now_ms: u64 = 1_050;

    for step in 0..steps {
        let prev_stopped = sched.stopped;
        let prev_fence = sched.fence;
        let prev_expires = sched.expires_ms;

        match entropy.choose(5) {
            0 => now_ms = now_ms.saturating_add(5_000),
            1 => now_ms = sched.expires_ms.saturating_add(1),
            2 => {
                let _ = sched.record_transient_error(now_ms);
            }
            3 => {
                let _ = sched.record_fatal_conflict();
            }
            _ => {
                sched.record_renewed(
                    now_ms,
                    now_ms.saturating_add(20),
                    sched.fence.saturating_add(1),
                    now_ms.saturating_add(60_000),
                );
            }
        }

        // Invariant 1: An expired lease MUST NEVER report should_renew == true.
        let expiry_consistent = !sched.is_expired(now_ms)
            || (!sched.should_renew(now_ms) && sched.next_action(now_ms) == RenewalAction::Expired);
        cc_assert_always!(
            expiry_consistent,
            "kiln.renewal.expired_lease_never_should_renew",
            &json!({
                "step": step,
                "now_ms": now_ms,
                "expires_ms": sched.expires_ms,
                "should_renew": sched.should_renew(now_ms),
                "stopped": sched.stopped,
            })
        );
        oracle.record(
            "kiln.renewal.expired_lease_never_should_renew",
            PropertyKind::Always,
            expiry_consistent,
        );

        // Invariant 2: Once stopped, schedule is absorbing — record_renewed must not mutate stopped state.
        if prev_stopped {
            let absorbing =
                sched.stopped && sched.fence == prev_fence && sched.expires_ms == prev_expires;
            cc_assert_always!(
                absorbing,
                "kiln.renewal.stopped_schedule_is_absorbing",
                &json!({
                    "step": step,
                    "prev_fence": prev_fence,
                    "cur_fence": sched.fence,
                    "prev_expires": prev_expires,
                    "cur_expires": sched.expires_ms,
                })
            );
            oracle.record(
                "kiln.renewal.stopped_schedule_is_absorbing",
                PropertyKind::Always,
                absorbing,
            );
            if entropy.choose(3) == 0 {
                sched = RenewalSchedule::new(1_000, 1_050, 60_000, 61_000, 1);
                now_ms = 1_050;
            }
        }
        hasher.update(&sched.fence.to_le_bytes());
    }
}

fn run_tokens_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let roles = [
        TokenRole::Admin,
        TokenRole::RepoWriter,
        TokenRole::PrAuthor,
        TokenRole::ReadOnly,
    ];
    let actions = [
        ApiTokenAction::ReadFleet,
        ApiTokenAction::ManageClaims,
        ApiTokenAction::ApprovePr,
        ApiTokenAction::ManageTokens,
        ApiTokenAction::PaneControl,
    ];

    for step in 0..steps {
        let role = roles
            .get(entropy.choose(roles.len()))
            .copied()
            .unwrap_or(TokenRole::ReadOnly);
        let plaintext = format!("kiln_chaos_token_secret_{step:04}");
        let spec = ApiTokenMintSpec {
            label: format!("tok-{step}"),
            owner: "alice@onix.dev".to_owned(),
            role,
            allowed_repos: vec!["onixresearch/kiln".to_owned()],
            ttl_secs: Some(3_600),
        };
        let Ok(active_rec) = mint_api_token_record(&spec, &plaintext, 1_000_000) else {
            continue;
        };
        let Ok(revoked_rec) = revoke_api_token(&active_rec, 1_005_000) else {
            continue;
        };

        // Invariant 1: Duplicate records where ANY matching digest is revoked MUST fail closed,
        // regardless of record order in the slice!
        let records = if entropy.choose(2) == 0 {
            vec![active_rec.clone(), revoked_rec]
        } else {
            vec![revoked_rec, active_rec.clone()]
        };
        let dup_revoked_res = verify_api_token(&VerifyApiTokenInput {
            plaintext: &plaintext,
            records: &records,
            action: ApiTokenAction::ReadFleet,
            repository: Some("onixresearch/kiln"),
            now_ms: 1_010_000,
            revocation_snapshot: None,
        });
        let revoked_denied = dup_revoked_res.is_err();
        cc_assert_always!(
            revoked_denied,
            "kiln.tokens.revoked_record_always_denied_even_with_duplicates",
            &json!({ "step": step, "ok": dup_revoked_res.is_ok() })
        );
        oracle.record(
            "kiln.tokens.revoked_record_always_denied_even_with_duplicates",
            PropertyKind::Always,
            revoked_denied,
        );

        // Invariant 2: Out-of-scope repo & expired timestamp & privilege escalation always denied.
        let action = actions
            .get(entropy.choose(actions.len()))
            .copied()
            .unwrap_or(ApiTokenAction::ManageTokens);
        let wrong_repo = verify_api_token(&VerifyApiTokenInput {
            plaintext: &plaintext,
            records: core::slice::from_ref(&active_rec),
            action: ApiTokenAction::ReadFleet,
            repository: Some("onixresearch/aspen"),
            now_ms: 1_010_000,
            revocation_snapshot: None,
        });
        let expired = verify_api_token(&VerifyApiTokenInput {
            plaintext: &plaintext,
            records: core::slice::from_ref(&active_rec),
            action: ApiTokenAction::ReadFleet,
            repository: Some("onixresearch/kiln"),
            now_ms: active_rec.expires_ms,
            revocation_snapshot: None,
        });
        let action_res = verify_api_token(&VerifyApiTokenInput {
            plaintext: &plaintext,
            records: core::slice::from_ref(&active_rec),
            action,
            repository: Some("onixresearch/kiln"),
            now_ms: 1_010_000,
            revocation_snapshot: None,
        });
        let priv_ok = !(role == TokenRole::ReadOnly
            && action != ApiTokenAction::ReadFleet
            && action_res.is_ok())
            && !(role != TokenRole::Admin
                && action == ApiTokenAction::ManageTokens
                && action_res.is_ok());
        let strict_ok = wrong_repo.is_err() && expired.is_err() && priv_ok;
        cc_assert_always!(
            strict_ok,
            "kiln.tokens.role_expiry_and_repo_scope_strict",
            &json!({ "step": step, "role": format!("{role:?}"), "action": format!("{action:?}") })
        );
        oracle.record(
            "kiln.tokens.role_expiry_and_repo_scope_strict",
            PropertyKind::Always,
            strict_ok,
        );
        hasher.update(active_rec.token_id.as_bytes());
    }
}

fn run_finalizers_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let mut state = FinalizerState::default();
    let mut now_ms: u64 = 1_000;
    let mut saw_stuck_and_force_clear = false;

    for step in 0..steps {
        now_ms = now_ms.saturating_add(1_000);
        let was_terminal = state.phase.is_terminal();
        let prev_state = state.clone();

        let random_key = FinalizerKey::ALL
            .get(entropy.choose(FinalizerKey::ALL.len()))
            .copied()
            .unwrap_or(FinalizerKey::WorktreePruned);
        let active_key = match &state.phase {
            AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => *stuck_key,
            AttemptLifecyclePhase::Terminating { .. } => state
                .pending
                .iter()
                .next()
                .copied()
                .unwrap_or(random_key),
            AttemptLifecyclePhase::Running | AttemptLifecyclePhase::Terminal { .. } => random_key,
        };

        let cmd = match entropy.choose(5) {
            0 => FinalizerCommand::Attach { key: random_key },
            1 => FinalizerCommand::RequestFinish {
                target: TargetOutcome::Succeeded,
                now_ms,
            },
            2 => FinalizerCommand::Complete {
                key: random_key,
                now_ms,
            },
            3 => FinalizerCommand::FailAttempt {
                key: active_key,
                error: "disk busy".to_owned(),
                now_ms,
            },
            _ => FinalizerCommand::OperatorForceClear {
                key: active_key,
                operator: "britton".to_owned(),
                reason: "manual cleanup verified".to_owned(),
                now_ms,
            },
        };

        if let Ok((next, _)) = step_finalizers(&state, cmd) {
            if matches!(state.phase, AttemptLifecyclePhase::FinalizerStuck { .. })
                && next.force_clear_audit.is_some()
            {
                saw_stuck_and_force_clear = true;
            }
            state = next;
        }

        let phase_valid = match &state.phase {
            AttemptLifecyclePhase::Terminal { force_cleared, .. } => {
                state.pending.is_empty() && (*force_cleared == state.force_clear_audit.is_some())
            }
            AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
                state.pending.contains(stuck_key)
            }
            AttemptLifecyclePhase::Terminating { .. } => !state.pending.is_empty(),
            AttemptLifecyclePhase::Running => true,
        };
        let terminal_absorbing = !was_terminal || state == prev_state;
        let ok = phase_valid && terminal_absorbing;
        cc_assert_always!(
            ok,
            "kiln.finalizers.phase_and_terminal_invariants",
            &json!({ "step": step, "phase_valid": phase_valid, "terminal_absorbing": terminal_absorbing })
        );
        oracle.record(
            "kiln.finalizers.phase_and_terminal_invariants",
            PropertyKind::Always,
            ok,
        );

        if state.phase.is_terminal() && entropy.choose(4) == 0 {
            state = FinalizerState::default();
        }
        hasher.update(&(state.pending.len() as u64).to_le_bytes());
    }

    cc_assert_sometimes!(
        saw_stuck_and_force_clear,
        "kiln.finalizers.stuck_force_clear_exercised",
        &json!({ "saw": saw_stuck_and_force_clear })
    );
    oracle.record(
        "kiln.finalizers.stuck_force_clear_exercised",
        PropertyKind::Sometimes,
        saw_stuck_and_force_clear,
    );
}

pub fn run_ops_and_tokens_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    run_reconciler_chaos(entropy, steps / 2, oracle, &mut hasher);
    run_renewal_chaos(entropy, steps / 2, oracle, &mut hasher);
    run_tokens_chaos(entropy, steps / 3, oracle, &mut hasher);
    run_finalizers_chaos(entropy, steps, oracle, &mut hasher);

    cc_assert_reachable!(
        "kiln.pass4.ops_and_tokens_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.pass4.ops_and_tokens_completed",
        PropertyKind::Reachable,
        true,
    );
    (hasher.finalize().to_hex().to_string(), steps)
}
