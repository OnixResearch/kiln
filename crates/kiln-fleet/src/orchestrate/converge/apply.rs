//! Reconciliation executor state, policy configuration, and batch loop.

/// Thin shell executor that applies pure
/// [`kiln_fleet_core::reconciler::DriftReconcilePlan`] and
/// [`kiln_fleet_core::reconciler::FinalizerReconcilePlan`] actions against
/// [`kiln_implementer::Implementer`] and a [`super::port::DeployDriver`],
/// maintaining bounded per-host and per-finalizer failure counters and failing
/// closed on any CAS or FDB conflict.
pub struct ReconcileExecutor {
    pub(super) coordinator: String,
    pub(super) driver: std::sync::Arc<dyn super::port::DeployDriver>,
    rollout_policy: kiln_fleet_core::reconciler::RolloutPolicy,
    finalizer_policy: kiln_fleet_core::reconciler::FinalizerBackoffPolicy,
    pub(super) max_consecutive_failures: u32,
    pub(super) host_failures: std::collections::BTreeMap<String, u32>,
    pub(super) finalizer_attempts:
        std::collections::BTreeMap<(String, kiln_fleet_core::finalizers::FinalizerKey), (u32, u64)>,
    /// Active `<machine> system` deploy claims held by this reconciler, keyed by machine label.
    pub(super) active_deploy_claims:
        std::collections::BTreeMap<String, (kiln_types::ContentId, u64)>,
}

impl std::fmt::Debug for ReconcileExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReconcileExecutor")
            .field("coordinator", &self.coordinator)
            .field("rollout_policy", &self.rollout_policy)
            .field("finalizer_policy", &self.finalizer_policy)
            .field("max_consecutive_failures", &self.max_consecutive_failures)
            .field("host_failures", &self.host_failures)
            .field("finalizer_attempts", &self.finalizer_attempts)
            .field("active_deploy_claims", &self.active_deploy_claims.len())
            .finish_non_exhaustive()
    }
}

impl ReconcileExecutor {
    /// Construct an executor using the default safe
    /// [`super::port::DryRunDeployDriver`].
    #[must_use]
    pub fn new_dry_run(coordinator: impl Into<String>) -> Self {
        Self::new(
            coordinator,
            std::sync::Arc::new(super::port::DryRunDeployDriver::new()),
        )
    }

    /// Construct an executor with an explicit [`super::port::DeployDriver`].
    #[must_use]
    pub fn new(
        coordinator: impl Into<String>,
        driver: std::sync::Arc<dyn super::port::DeployDriver>,
    ) -> Self {
        Self {
            coordinator: coordinator.into(),
            driver,
            rollout_policy: kiln_fleet_core::reconciler::RolloutPolicy {
                max_concurrent_rollouts:
                    kiln_fleet_core::reconciler::DEFAULT_MAX_CONCURRENT_ROLLOUTS,
                stale_status_after_ms: kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                halt_on_any_degraded: true,
            },
            finalizer_policy: kiln_fleet_core::reconciler::FinalizerBackoffPolicy {
                base_backoff_ms: kiln_fleet_core::reconciler::DEFAULT_CLEANUP_BASE_BACKOFF_MS,
                max_backoff_ms: kiln_fleet_core::reconciler::DEFAULT_CLEANUP_MAX_BACKOFF_MS,
                max_attempts: kiln_fleet_core::reconciler::DEFAULT_MAX_CLEANUP_ATTEMPTS,
            },
            max_consecutive_failures: super::port::MAX_CONSECUTIVE_FAILURES,
            host_failures: std::collections::BTreeMap::new(),
            finalizer_attempts: std::collections::BTreeMap::new(),
            active_deploy_claims: std::collections::BTreeMap::new(),
        }
    }

    /// Replace the active [`super::port::DeployDriver`].
    pub fn set_driver(&mut self, driver: std::sync::Arc<dyn super::port::DeployDriver>) {
        self.driver = driver;
    }

    /// Configure custom rollout and finalizer policies.
    #[must_use]
    pub fn with_policies(
        mut self,
        rollout_policy: kiln_fleet_core::reconciler::RolloutPolicy,
        finalizer_policy: kiln_fleet_core::reconciler::FinalizerBackoffPolicy,
    ) -> Self {
        self.rollout_policy = rollout_policy;
        self.finalizer_policy = finalizer_policy;
        self
    }

    /// Override the bounded consecutive failure escalation threshold (`>= 1`).
    #[must_use]
    pub fn with_max_consecutive_failures(mut self, limit: u32) -> Self {
        self.max_consecutive_failures = limit.max(1);
        self
    }

    #[must_use]
    pub const fn rollout_policy(&self) -> &kiln_fleet_core::reconciler::RolloutPolicy {
        &self.rollout_policy
    }

    #[must_use]
    pub const fn finalizer_policy(&self) -> &kiln_fleet_core::reconciler::FinalizerBackoffPolicy {
        &self.finalizer_policy
    }

    /// Consecutive failure count currently recorded for `host`.
    #[must_use]
    pub fn host_failure_count(&self, host: &str) -> u32 {
        self.host_failures.get(host).copied().unwrap_or(0)
    }

    /// Tracked `(attempt_count, last_attempt_ms)` map supplied back to
    /// `plan_finalizer_reconcile` between ticks so exponential backoff windows
    /// are honored accurately.
    #[must_use]
    pub const fn finalizer_attempt_counts(
        &self,
    ) -> &std::collections::BTreeMap<(String, kiln_fleet_core::finalizers::FinalizerKey), (u32, u64)>
    {
        &self.finalizer_attempts
    }

    // r[impl kiln.fleet.reconcile.rolling_wave]
    // r[impl kiln.fleet.reconcile.finalizer_backoff]
    /// Execute one planned drift rollout wave and one planned finalizer cleanup
    /// pass against `store`, failing closed on any CAS or FDB conflict.
    pub fn execute_plans(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        batch: super::model::ReconcilePlanBatch<'_>,
    ) -> super::model::ReconcileExecutionReport {
        self.execute_plans_with_service(None, store, batch)
    }

    /// Execute one planned drift rollout wave and one planned finalizer cleanup
    /// pass, routing mutations through `service`'s replicated Raft paths when
    /// cluster replication is active and refusing execution on Raft followers.
    pub(crate) fn execute_plans_with_service(
        &mut self,
        service: Option<&crate::api::Service>,
        store: &mut kiln_implementer::Implementer,
        batch: super::model::ReconcilePlanBatch<'_>,
    ) -> super::model::ReconcileExecutionReport {
        let super::model::ReconcilePlanBatch {
            expected_rv,
            drift_plan,
            finalizer_plan,
            foreign_claims,
            now_ms,
        } = batch;
        let mut current_rv = expected_rv;
        let mut report = super::model::ReconcileExecutionReport {
            observed_ms: now_ms,
            expected_rv,
            final_rv: expected_rv,
            drift_results: Vec::with_capacity(drift_plan.actions.len()),
            finalizer_results: Vec::with_capacity(finalizer_plan.actions.len()),
            aborted_on_conflict: false,
        };
        if service.is_some_and(|svc| svc.cluster().is_some() && !svc.is_commit_authority()) {
            return report;
        }

        for action in &drift_plan.actions {
            let outcome = self.execute_drift_action(
                service,
                store,
                &mut current_rv,
                action,
                foreign_claims,
                now_ms,
            );
            let should_stop = matches!(
                outcome,
                super::model::ActionExecutionOutcome::ConflictFailClosed { .. }
                    | super::model::ActionExecutionOutcome::Halted { .. }
            );
            if matches!(
                outcome,
                super::model::ActionExecutionOutcome::ConflictFailClosed { .. }
            ) {
                report.aborted_on_conflict = true;
            }
            report.drift_results.push(super::model::DriftActionResult {
                action: action.clone(),
                outcome,
            });
            if should_stop {
                break;
            }
        }

        if !report.aborted_on_conflict {
            for action in &finalizer_plan.actions {
                let outcome =
                    self.execute_finalizer_action(service, store, &mut current_rv, action, now_ms);
                let is_conflict = matches!(
                    outcome,
                    super::model::ActionExecutionOutcome::ConflictFailClosed { .. }
                );
                report
                    .finalizer_results
                    .push(super::model::FinalizerActionResult {
                        action: action.clone(),
                        outcome,
                    });
                if is_conflict {
                    report.aborted_on_conflict = true;
                    break;
                }
            }
        }

        report.final_rv = current_rv;
        report
    }

    pub(super) fn check_host_escalation(
        &self,
        machine: &str,
    ) -> Option<super::model::ActionExecutionOutcome> {
        let count = self.host_failure_count(machine);
        if count >= self.max_consecutive_failures {
            Some(super::model::ActionExecutionOutcome::Escalated {
                reason: format!(
                    "host {machine} reached {count}/{} consecutive reconciliation failures",
                    self.max_consecutive_failures
                ),
            })
        } else {
            None
        }
    }

    pub(super) fn record_host_failure(
        &mut self,
        machine: &str,
        error: String,
    ) -> super::model::ActionExecutionOutcome {
        let next = self
            .host_failure_count(machine)
            .saturating_add(1)
            .min(self.max_consecutive_failures);
        self.host_failures.insert(machine.to_owned(), next);
        let sanitized =
            super::wave::sanitize_single_line(&error, super::port::MAX_ERROR_LINE_BYTES);
        if next >= self.max_consecutive_failures {
            super::model::ActionExecutionOutcome::Escalated {
                reason: format!(
                    "host {machine} escalated after {next}/{} consecutive failures: {sanitized}",
                    self.max_consecutive_failures
                ),
            }
        } else {
            super::model::ActionExecutionOutcome::Failed {
                error: sanitized,
                consecutive_failures: next,
            }
        }
    }
}
