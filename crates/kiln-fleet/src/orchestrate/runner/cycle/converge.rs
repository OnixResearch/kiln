//! Autonomous drift and finalizer convergence execution step.

impl super::Dispatcher {
    /// Compute and execute the bounded fleet drift and finalizer reconciliation
    /// plans via [`crate::reconcile_exec::ReconcileExecutor`] when
    /// `autonomous_reconcile` is enabled.
    pub(super) fn autonomous_reconcile_step(
        &mut self,
        now_ms: u64,
        foreign_claims: &[kiln_fleet_core::ForeignClaim],
    ) {
        run_autonomous_reconcile_step(
            &self.service,
            &mut self.store,
            &mut self.reconciler,
            now_ms,
            foreign_claims,
        );
    }
}

/// Execute one bounded autonomous drift and finalizer reconciliation step using
/// the caller's dedicated SQLite store connection and [`crate::reconcile_exec::ReconcileExecutor`].
///
/// Publishes committed `fleet_watch_log` delta frames onto the shared `WatchHub`
/// via [`crate::api::Service::notify_watch`] whenever any mutation commits.
pub(super) fn run_autonomous_reconcile_step(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    reconciler: &mut crate::reconcile_exec::ReconcileExecutor,
    now_ms: u64,
    foreign_claims: &[kiln_fleet_core::ForeignClaim],
) {
    if service.cluster().is_some() && !service.is_commit_authority() {
        return;
    }
    let state = match store.fleet_state() {
        Ok(state) => state,
        Err(error) => {
            log_reconcile_failure(now_ms, &error);
            return;
        }
    };
    let head_rv = match store.fleet_head_rv() {
        Ok(rv) => rv,
        Err(error) => {
            log_reconcile_failure(now_ms, &error);
            return;
        }
    };
    let inputs = collect_host_inputs(&service.config.machines(), &state, now_ms);
    let drift_plan = kiln_fleet_core::reconciler::plan_drift_reconcile(
        &inputs,
        &state.disruption_budgets,
        reconciler.rollout_policy(),
        now_ms,
    );
    let finalizer_plan = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
        &state.finalizers,
        reconciler.finalizer_attempt_counts(),
        reconciler.finalizer_policy(),
        now_ms,
    );
    let exec_report = reconciler.execute_plans_with_service(
        Some(service),
        store,
        crate::reconcile_exec::ReconcilePlanBatch {
            expected_rv: head_rv,
            drift_plan: &drift_plan,
            finalizer_plan: &finalizer_plan,
            foreign_claims,
            now_ms,
        },
    );
    if exec_report.performed_mutation() {
        service.notify_watch();
    }
    log_reconcile_report(now_ms, &drift_plan, &finalizer_plan, &exec_report);
}

fn log_reconcile_failure(now_ms: u64, error: &str) {
    crate::log::warn(
        "dispatch.autonomous_reconcile_failed",
        serde_json::json!({ "observed_ms": now_ms, "error": error }),
    );
}

fn collect_host_inputs(
    machines: &std::collections::BTreeSet<&str>,
    state: &kiln_implementer::FleetState,
    now_ms: u64,
) -> Vec<kiln_fleet_core::reconciler::HostReconcileInput> {
    let live_claims: Vec<_> = state.claims.live(now_ms).collect();
    machines
        .iter()
        .map(|host| {
            let active_attempts = state
                .sessions
                .sessions
                .values()
                .filter(|session| session.machine == *host && !session.state.is_ended())
                .count();
            let is_system_claim_held = live_claims.iter().any(|claim| {
                matches!(
                    (&claim.scope.target, &claim.scope.path),
                    (kiln_fleet_core::FleetTarget::Machine(claimed_host), kiln_fleet_core::ScopePath::Whole)
                        if claimed_host == *host
                ) || matches!(
                    (&claim.scope.target, &claim.scope.path),
                    (kiln_fleet_core::FleetTarget::Machine(claimed_host), kiln_fleet_core::ScopePath::Path(path))
                        if claimed_host == *host && path == "system"
                )
            });
            kiln_fleet_core::reconciler::HostReconcileInput {
                machine: (*host).to_owned(),
                spec: state.machine_specs.get(*host).cloned(),
                status: state.machine_statuses.get(*host).cloned(),
                pause: state.machine_pauses.get(*host).cloned(),
                active_attempts,
                system_claim_held: is_system_claim_held,
            }
        })
        .collect()
}

fn log_reconcile_report(
    now_ms: u64,
    drift_plan: &kiln_fleet_core::reconciler::DriftReconcilePlan,
    finalizer_plan: &kiln_fleet_core::reconciler::FinalizerReconcilePlan,
    exec_report: &crate::reconcile_exec::ReconcileExecutionReport,
) {
    let limit = super::super::helpers::constants::MAX_RECONCILE_LOG_ACTIONS;
    let drift_actions: Vec<_> = drift_plan.actions.iter().take(limit).collect();
    let finalizer_actions: Vec<_> = finalizer_plan.actions.iter().take(limit).collect();
    let drift_results: Vec<_> = exec_report.drift_results.iter().take(limit).collect();
    let finalizer_results: Vec<_> = exec_report.finalizer_results.iter().take(limit).collect();
    crate::log::info(
        "dispatch.autonomous_reconcile",
        serde_json::json!({
            "observed_ms": now_ms,
            "expected_rv": exec_report.expected_rv,
            "final_rv": exec_report.final_rv,
            "aborted_on_conflict": exec_report.aborted_on_conflict,
            "in_sync_hosts": drift_plan.in_sync_hosts.len(),
            "drifted_hosts": drift_plan.drifted_hosts.len(),
            "degraded_hosts": drift_plan.degraded_hosts.len(),
            "unknown_hosts": drift_plan.unknown_hosts.len(),
            "drift_action_count": drift_plan.actions.len(),
            "drift_actions": drift_actions,
            "drift_results": drift_results,
            "terminating_attempts": finalizer_plan.terminating_attempts,
            "stuck_attempts": finalizer_plan.stuck_attempts,
            "finalizer_action_count": finalizer_plan.actions.len(),
            "finalizer_actions": finalizer_actions,
            "finalizer_results": finalizer_results,
        }),
    );
}
