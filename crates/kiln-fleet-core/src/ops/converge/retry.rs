use alloc::string::ToString;

/// Computes the bounded exponential backoff delay in milliseconds after `failed_attempts`.
#[must_use]
pub fn finalizer_backoff_ms(policy: &super::FinalizerBackoffPolicy, failed_attempts: u32) -> u64 {
    if failed_attempts == 0 {
        return 0;
    }
    let shift = failed_attempts.saturating_sub(1).min(31);
    let multiplier = 1_u64 << shift;
    policy
        .base_backoff_ms
        .saturating_mul(multiplier)
        .min(policy.max_backoff_ms)
}

// r[impl kiln.fleet.reconcile.finalizer_backoff]
// r[impl kiln.fleet.reconcile.stuck_escalation]
/// Purely evaluate all terminating attempts' pending finalizer obligations and plan
/// cleanup executions, backoff waits, or operator stuck escalations.
#[must_use]
pub fn plan_finalizer_reconcile(
    finalizers: &alloc::collections::BTreeMap<
        alloc::string::String,
        crate::finalizers::FinalizerState,
    >,
    attempt_counts: &alloc::collections::BTreeMap<
        (alloc::string::String, crate::finalizers::FinalizerKey),
        (u32, u64),
    >,
    policy: &super::FinalizerBackoffPolicy,
    now_ms: u64,
) -> super::FinalizerReconcilePlan {
    let total_pending: usize = finalizers.values().map(|s| s.pending.len()).sum();
    let mut actions = alloc::vec::Vec::with_capacity(total_pending);
    let mut terminating_attempts: usize = 0;
    let mut stuck_attempts: usize = 0;

    for (attempt_id, state) in finalizers {
        match &state.phase {
            crate::finalizers::AttemptLifecyclePhase::Terminating { started_ms, .. } => {
                terminating_attempts = terminating_attempts.saturating_add(1);
                for &key in &state.pending {
                    let (attempts, last_attempt_ms) = attempt_counts
                        .get(&(attempt_id.clone(), key))
                        .copied()
                        .unwrap_or_else(|| {
                            let recorded = state.attempts.get(&key).copied().unwrap_or(0);
                            let fallback_ts = if recorded > 0 { *started_ms } else { 0 };
                            (recorded, fallback_ts)
                        });
                    actions.push(classify_pending_finalizer(
                        attempt_id,
                        key,
                        (attempts, last_attempt_ms),
                        policy,
                        now_ms,
                    ));
                }
            }
            crate::finalizers::AttemptLifecyclePhase::FinalizerStuck { .. } => {
                stuck_attempts = stuck_attempts.saturating_add(1);
            }
            crate::finalizers::AttemptLifecyclePhase::Running
            | crate::finalizers::AttemptLifecyclePhase::Terminal { .. } => {}
        }
    }

    super::FinalizerReconcilePlan {
        actions,
        terminating_attempts,
        stuck_attempts,
    }
}

fn classify_pending_finalizer(
    attempt_id: &str,
    key: crate::finalizers::FinalizerKey,
    history: (u32, u64),
    policy: &super::FinalizerBackoffPolicy,
    now_ms: u64,
) -> super::FinalizerReconcileAction {
    let (attempts, last_attempt_ms) = history;
    if attempts >= policy.max_attempts {
        return super::FinalizerReconcileAction::EscalateStuck {
            attempt_id: attempt_id.to_string(),
            key,
            reason: alloc::format!(
                "exhausted {attempts}/{} cleanup attempts for {}",
                policy.max_attempts,
                key.as_str()
            ),
        };
    }

    let delay_ms = finalizer_backoff_ms(policy, attempts);
    let retry_at_wide = u128::from(last_attempt_ms).saturating_add(u128::from(delay_ms));
    let retry_at_ms = u64::try_from(retry_at_wide).unwrap_or(u64::MAX);
    if u128::from(now_ms) < retry_at_wide {
        super::FinalizerReconcileAction::WaitBackoff {
            attempt_id: attempt_id.to_string(),
            key,
            retry_at_ms,
        }
    } else {
        let work_item = super::FinalizerWorkItem {
            attempt_id: attempt_id.to_string(),
            key,
            attempt_number: attempts.saturating_add(1),
            next_retry_after_ms: retry_at_ms,
        };
        super::FinalizerReconcileAction::ExecuteCleanup {
            attempt_id: work_item.attempt_id,
            key: work_item.key,
            attempt_number: work_item.attempt_number,
        }
    }
}
