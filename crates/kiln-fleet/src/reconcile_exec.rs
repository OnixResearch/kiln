//! Thin imperative shell executing pure rolling-drift and finalizer
//! reconciliation plans emitted by `kiln_core::fleet::reconciler`.
//!
//! All rollout ordering, Fleet Disruption Budget quorum checks, degraded-host
//! halts, and exponential finalizer backoff schedules remain in the pure
//! `kiln_core::fleet::reconciler` core. This shell performs bounded side effects
//! against [`Implementer`] and a pluggable [`DeployDriver`], fails closed on any
//! CAS or FDB conflict, persists finalizer failure counters in the durable
//! store, and defaults to [`DryRunDeployDriver`] so no external deploy process
//! is ever launched unless explicitly configured.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kiln_core::fleet::finalizers::{AttemptLifecyclePhase, FinalizerCommand, FinalizerKey};
use kiln_core::fleet::reconciler::{
    DEFAULT_ROLLOUT_CLAIM_LEASE_MS, DriftReconcileAction, DriftReconcilePlan,
    FinalizerBackoffPolicy, FinalizerReconcileAction, FinalizerReconcilePlan, RolloutPolicy,
};
use kiln_core::fleet::scheduling::DEFAULT_DRAIN_TIMEOUT_MS;
use kiln_core::fleet::{
    ClaimCommand, ClaimConflict, ClaimOutcome, FleetAgent, ForeignClaim, parse_scope,
};
use kiln_implementer::Implementer;
use serde::{Deserialize, Serialize};

use crate::config::machine_label;
use crate::exec::Child;

/// Bounded consecutive failure threshold before a host or finalizer escalates
/// and halts automatic retries.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// Default bounded subprocess timeout for `onix-deploy` (10 minutes).
pub const DEFAULT_DEPLOY_TIMEOUT_MS: u64 = 600_000;
/// Default bounded stdout/stderr capture limit for deploy subprocesses.
pub const DEFAULT_DEPLOY_MAX_OUTPUT_BYTES: usize = 65_536;
/// Claim holder tool label used for rolling deployment whole-machine claims.
pub const RECONCILER_HOLDER_TOOL: &str = "kiln-reconciler";
/// Claim session prefix used for rolling deployment whole-machine claims.
pub const RECONCILER_SESSION_PREFIX: &str = "reconciler";
/// Maximum recorded actions kept in memory by [`DryRunDeployDriver`].
pub const MAX_RECORDED_DRY_RUN_ACTIONS: usize = 256;
/// Maximum single-line byte length for persisted finalizer failure diagnostics.
const MAX_ERROR_LINE_BYTES: usize = 240;
/// Maximum byte length accepted for a revision or cleanup argument.
const MAX_DRIVER_ARG_BYTES: usize = 256;

/// Versioned imperative driver port for rolling host deployments and finalizer
/// resource cleanup.
pub trait DeployDriver: Send + Sync {
    /// Deploy `target_rev` onto `host`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation fails or deployment fails.
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String>;

    /// Perform cleanup for finalizer resource `(key, kind)`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation fails or cleanup fails.
    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String>;
}

/// Action recorded by [`DryRunDeployDriver`] without launching external
/// processes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DryRunAction {
    Deploy { host: String, target_rev: String },
    CleanupFinalizer { key: String, kind: String },
}

/// Default safe dry-run [`DeployDriver`] that records planned deploy and
/// finalizer cleanup actions without invoking external processes.
#[derive(Debug, Default)]
pub struct DryRunDeployDriver {
    actions: Mutex<Vec<DryRunAction>>,
}

impl DryRunDeployDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot all recorded dry-run actions in execution order.
    #[must_use]
    pub fn recorded_actions(&self) -> Vec<DryRunAction> {
        self.actions
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn record(&self, action: DryRunAction) -> Result<(), String> {
        let mut guard = self
            .actions
            .lock()
            .map_err(|_| "reconcile_dry_run_lock: dry-run driver lock is poisoned".to_owned())?;
        if guard.len() >= MAX_RECORDED_DRY_RUN_ACTIONS {
            let overflow = guard
                .len()
                .saturating_sub(MAX_RECORDED_DRY_RUN_ACTIONS.saturating_sub(1));
            guard.drain(0..overflow);
        }
        guard.push(action);
        Ok(())
    }
}

impl DeployDriver for DryRunDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        validate_driver_host(host)?;
        validate_driver_arg("target_rev", target_rev)?;
        self.record(DryRunAction::Deploy {
            host: host.to_owned(),
            target_rev: target_rev.to_owned(),
        })
    }

    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
        validate_driver_arg("key", key)?;
        validate_driver_arg("kind", kind)?;
        self.record(DryRunAction::CleanupFinalizer {
            key: key.to_owned(),
            kind: kind.to_owned(),
        })
    }
}

/// Bounded subprocess [`DeployDriver`] invoking `onix-deploy` (and an optional
/// cleanup helper binary) through `bounded-exec` when explicitly configured.
#[derive(Clone, Debug)]
pub struct SubprocessDeployDriver {
    deploy_binary: PathBuf,
    working_dir: PathBuf,
    cleanup_binary: Option<PathBuf>,
    timeout_ms: u64,
    max_output_bytes: usize,
    environment: Vec<(OsString, OsString)>,
}

impl SubprocessDeployDriver {
    /// Construct a bounded subprocess deploy driver pointing at `deploy_binary`
    /// (typically `onix-deploy`) and `working_dir`.
    #[must_use]
    pub fn new(deploy_binary: PathBuf, working_dir: PathBuf) -> Self {
        Self {
            deploy_binary,
            working_dir,
            cleanup_binary: None,
            timeout_ms: DEFAULT_DEPLOY_TIMEOUT_MS,
            max_output_bytes: DEFAULT_DEPLOY_MAX_OUTPUT_BYTES,
            environment: Vec::new(),
        }
    }

    /// Attach an explicit bounded helper binary for finalizer cleanup.
    #[must_use]
    pub fn with_cleanup_binary(mut self, cleanup_binary: PathBuf) -> Self {
        self.cleanup_binary = Some(cleanup_binary);
        self
    }

    /// Override the per-invocation subprocess timeout in milliseconds.
    #[must_use]
    pub const fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// Override the maximum captured stdout/stderr bytes.
    #[must_use]
    pub const fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    /// Append an explicit environment variable passed to the cleared child
    /// environment.
    #[must_use]
    pub fn with_env(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn deploy_binary(&self) -> &Path {
        &self.deploy_binary
    }
}

impl DeployDriver for SubprocessDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        validate_driver_host(host)?;
        validate_driver_arg("target_rev", target_rev)?;
        let mut child = Child::new(
            &self.deploy_binary,
            &self.working_dir,
            self.timeout_ms,
            self.max_output_bytes,
        )
        .arg(host)
        .env("KILN_TARGET_REV", target_rev);
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        child.run()?.require_success().map(|_| ())
    }

    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
        validate_driver_arg("key", key)?;
        validate_driver_arg("kind", kind)?;
        let Some(binary) = &self.cleanup_binary else {
            return Err(
                "reconcile_cleanup_unconfigured: no finalizer cleanup binary is configured"
                    .to_owned(),
            );
        };
        let mut child = Child::new(
            binary,
            &self.working_dir,
            self.timeout_ms,
            self.max_output_bytes,
        )
        .arg(key)
        .arg(kind);
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        child.run()?.require_success().map(|_| ())
    }
}

/// Outcome recorded for one planned drift or finalizer action.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ActionExecutionOutcome {
    Executed {
        detail: String,
    },
    Deferred {
        reason: String,
    },
    Halted {
        reason: String,
    },
    ConflictFailClosed {
        reason: String,
    },
    Escalated {
        reason: String,
    },
    Failed {
        error: String,
        consecutive_failures: u32,
    },
}

/// Execution record for one [`DriftReconcileAction`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DriftActionResult {
    pub action: DriftReconcileAction,
    pub outcome: ActionExecutionOutcome,
}

/// Execution record for one [`FinalizerReconcileAction`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerActionResult {
    pub action: FinalizerReconcileAction,
    pub outcome: ActionExecutionOutcome,
}

/// Structured report emitted by [`ReconcileExecutor::execute_plans`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReconcileExecutionReport {
    pub observed_ms: u64,
    pub expected_rv: u64,
    pub final_rv: u64,
    pub drift_results: Vec<DriftActionResult>,
    pub finalizer_results: Vec<FinalizerActionResult>,
    pub aborted_on_conflict: bool,
}

impl ReconcileExecutionReport {
    /// Returns `true` if any store mutation succeeded during this tick.
    #[must_use]
    pub fn performed_mutation(&self) -> bool {
        self.drift_results.iter().any(|item| {
            matches!(item.outcome, ActionExecutionOutcome::Executed { .. })
                && !matches!(item.action, DriftReconcileAction::WaitDrain { .. })
        }) || self.finalizer_results.iter().any(|item| {
            matches!(
                item.outcome,
                ActionExecutionOutcome::Executed { .. }
                    | ActionExecutionOutcome::Failed { .. }
                    | ActionExecutionOutcome::Escalated { .. }
            )
        })
    }
}

/// Thin shell executor that applies pure [`DriftReconcilePlan`] and
/// [`FinalizerReconcilePlan`] actions against [`Implementer`] and a
/// [`DeployDriver`], maintaining bounded per-host and per-finalizer failure
/// counters and failing closed on any CAS or FDB conflict.
pub struct ReconcileExecutor {
    coordinator: String,
    driver: Arc<dyn DeployDriver>,
    rollout_policy: RolloutPolicy,
    finalizer_policy: FinalizerBackoffPolicy,
    max_consecutive_failures: u32,
    host_failures: BTreeMap<String, u32>,
    finalizer_attempts: BTreeMap<(String, FinalizerKey), (u32, u64)>,
}

impl fmt::Debug for ReconcileExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReconcileExecutor")
            .field("coordinator", &self.coordinator)
            .field("rollout_policy", &self.rollout_policy)
            .field("finalizer_policy", &self.finalizer_policy)
            .field("max_consecutive_failures", &self.max_consecutive_failures)
            .field("host_failures", &self.host_failures)
            .field("finalizer_attempts", &self.finalizer_attempts)
            .finish_non_exhaustive()
    }
}

impl ReconcileExecutor {
    /// Construct an executor using the default safe [`DryRunDeployDriver`].
    #[must_use]
    pub fn new_dry_run(coordinator: impl Into<String>) -> Self {
        Self::new(coordinator, Arc::new(DryRunDeployDriver::new()))
    }

    /// Construct an executor with an explicit [`DeployDriver`].
    #[must_use]
    pub fn new(coordinator: impl Into<String>, driver: Arc<dyn DeployDriver>) -> Self {
        Self {
            coordinator: coordinator.into(),
            driver,
            rollout_policy: RolloutPolicy::default(),
            finalizer_policy: FinalizerBackoffPolicy::default(),
            max_consecutive_failures: MAX_CONSECUTIVE_FAILURES,
            host_failures: BTreeMap::new(),
            finalizer_attempts: BTreeMap::new(),
        }
    }

    /// Replace the active [`DeployDriver`].
    pub fn set_driver(&mut self, driver: Arc<dyn DeployDriver>) {
        self.driver = driver;
    }

    /// Configure custom rollout and finalizer policies.
    #[must_use]
    pub fn with_policies(
        mut self,
        rollout_policy: RolloutPolicy,
        finalizer_policy: FinalizerBackoffPolicy,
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
    pub const fn rollout_policy(&self) -> &RolloutPolicy {
        &self.rollout_policy
    }

    #[must_use]
    pub const fn finalizer_policy(&self) -> &FinalizerBackoffPolicy {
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
    pub const fn finalizer_attempt_counts(&self) -> &BTreeMap<(String, FinalizerKey), (u32, u64)> {
        &self.finalizer_attempts
    }

    // r[impl kiln.fleet.reconcile.rolling_wave]
    // r[impl kiln.fleet.reconcile.finalizer_backoff]
    /// Execute one planned drift rollout wave and one planned finalizer cleanup
    /// pass against `store`, failing closed on any CAS or FDB conflict.
    pub fn execute_plans(
        &mut self,
        store: &mut Implementer,
        expected_rv: u64,
        drift_plan: &DriftReconcilePlan,
        finalizer_plan: &FinalizerReconcilePlan,
        foreign_claims: &[ForeignClaim],
        now_ms: u64,
    ) -> ReconcileExecutionReport {
        let mut current_rv = expected_rv;
        let mut report = ReconcileExecutionReport {
            observed_ms: now_ms,
            expected_rv,
            final_rv: expected_rv,
            drift_results: Vec::with_capacity(drift_plan.actions.len()),
            finalizer_results: Vec::with_capacity(finalizer_plan.actions.len()),
            aborted_on_conflict: false,
        };

        for action in &drift_plan.actions {
            let outcome =
                self.execute_drift_action(store, &mut current_rv, action, foreign_claims, now_ms);
            let should_stop = matches!(
                outcome,
                ActionExecutionOutcome::ConflictFailClosed { .. }
                    | ActionExecutionOutcome::Halted { .. }
            );
            if matches!(outcome, ActionExecutionOutcome::ConflictFailClosed { .. }) {
                report.aborted_on_conflict = true;
            }
            report.drift_results.push(DriftActionResult {
                action: action.clone(),
                outcome,
            });
            if should_stop {
                break;
            }
        }

        if !report.aborted_on_conflict {
            for action in &finalizer_plan.actions {
                let outcome = self.execute_finalizer_action(store, &mut current_rv, action, now_ms);
                let conflict = matches!(outcome, ActionExecutionOutcome::ConflictFailClosed { .. });
                report.finalizer_results.push(FinalizerActionResult {
                    action: action.clone(),
                    outcome,
                });
                if conflict {
                    report.aborted_on_conflict = true;
                    break;
                }
            }
        }

        report.final_rv = current_rv;
        report
    }

    fn execute_drift_action(
        &mut self,
        store: &mut Implementer,
        current_rv: &mut u64,
        action: &DriftReconcileAction,
        foreign_claims: &[ForeignClaim],
        now_ms: u64,
    ) -> ActionExecutionOutcome {
        match action {
            DriftReconcileAction::AcquireDeployClaim {
                machine,
                target_rev,
                spec_generation,
            } => {
                if let Some(escalated) = self.check_host_escalation(machine) {
                    return escalated;
                }
                if let Some(conflict) = verify_cas_rv(store, *current_rv) {
                    return conflict;
                }
                let scope = match parse_scope(machine, "system") {
                    Ok(scope) => scope,
                    Err(err) => {
                        return self.record_host_failure(
                            machine,
                            format!("invalid deploy scope: {}", err.message),
                        );
                    }
                };
                let holder = FleetAgent {
                    tool: RECONCILER_HOLDER_TOOL.to_owned(),
                    host: self.coordinator.clone(),
                    session: format!("{RECONCILER_SESSION_PREFIX}-{machine}-gen-{spec_generation}"),
                };
                let purpose = format!(
                    "rolling deploy of {target_rev} (spec generation {spec_generation}) to {machine}"
                );
                match store.fleet_claim(
                    ClaimCommand::Acquire {
                        scope,
                        holder,
                        purpose,
                        lease_ms: DEFAULT_ROLLOUT_CLAIM_LEASE_MS,
                        attempt: None,
                    },
                    now_ms,
                    &self.coordinator,
                    foreign_claims,
                ) {
                    Ok((ClaimOutcome::Granted(claim), _)) => {
                        if let Ok(head_rv) = store.fleet_head_rv() {
                            *current_rv = head_rv;
                        }
                        ActionExecutionOutcome::Executed {
                            detail: format!("acquired deploy claim {}", claim.identity.as_str()),
                        }
                    }
                    Ok((ClaimOutcome::Existing(claim), _)) => {
                        if let Ok(head_rv) = store.fleet_head_rv() {
                            *current_rv = head_rv;
                        }
                        ActionExecutionOutcome::Executed {
                            detail: format!(
                                "reused existing deploy claim {}",
                                claim.identity.as_str()
                            ),
                        }
                    }
                    Ok((ClaimOutcome::Conflict(conflict), _)) => {
                        ActionExecutionOutcome::ConflictFailClosed {
                            reason: format!(
                                "deploy claim for {machine} conflicted with {}",
                                claim_conflict_scope(&conflict)
                            ),
                        }
                    }
                    Ok((other, _)) => ActionExecutionOutcome::ConflictFailClosed {
                        reason: format!("unexpected claim outcome for {machine}: {other:?}"),
                    },
                    Err(error) if is_cas_or_fdb_conflict(&error) => {
                        ActionExecutionOutcome::ConflictFailClosed { reason: error }
                    }
                    Err(error) => self.record_host_failure(machine, error),
                }
            }
            DriftReconcileAction::CordonHost { machine, reason } => {
                if let Some(escalated) = self.check_host_escalation(machine) {
                    return escalated;
                }
                let deadline = now_ms.saturating_add(DEFAULT_DRAIN_TIMEOUT_MS);
                match store.fleet_cordon_machine(
                    machine,
                    reason.clone(),
                    deadline,
                    Some(*current_rv),
                    &self.coordinator,
                    true,
                    now_ms,
                ) {
                    Ok((_, new_rv)) => {
                        *current_rv = new_rv;
                        ActionExecutionOutcome::Executed {
                            detail: format!("cordoned {machine} at rv {new_rv}"),
                        }
                    }
                    Err(error) if is_cas_or_fdb_conflict(&error) => {
                        ActionExecutionOutcome::ConflictFailClosed { reason: error }
                    }
                    Err(error) => self.record_host_failure(machine, error),
                }
            }
            DriftReconcileAction::WaitDrain {
                machine,
                active_attempts,
            } => ActionExecutionOutcome::Deferred {
                reason: format!("waiting for {active_attempts} active attempt(s) on {machine}"),
            },
            DriftReconcileAction::RunDeploy {
                machine,
                target_rev,
                target_flake_ref,
                spec_generation,
            } => {
                if let Some(escalated) = self.check_host_escalation(machine) {
                    return escalated;
                }
                if let Some(conflict) = verify_cas_rv(store, *current_rv) {
                    return conflict;
                }
                match self.driver.run_deploy(machine, target_rev) {
                    Ok(()) => {
                        self.host_failures.remove(machine);
                        ActionExecutionOutcome::Executed {
                            detail: format!(
                                "deployed {target_rev} ({target_flake_ref}, gen {spec_generation}) to {machine}"
                            ),
                        }
                    }
                    Err(error) => self.record_host_failure(machine, error),
                }
            }
            DriftReconcileAction::UncordonHost { machine, reason } => {
                match store.fleet_uncordon_machine(
                    machine,
                    Some(*current_rv),
                    &self.coordinator,
                    true,
                    now_ms,
                ) {
                    Ok((_, new_rv)) => {
                        *current_rv = new_rv;
                        self.host_failures.remove(machine);
                        ActionExecutionOutcome::Executed {
                            detail: format!("uncordoned {machine} at rv {new_rv}: {reason}"),
                        }
                    }
                    Err(error) if is_cas_or_fdb_conflict(&error) => {
                        ActionExecutionOutcome::ConflictFailClosed { reason: error }
                    }
                    Err(error) => self.record_host_failure(machine, error),
                }
            }
            DriftReconcileAction::HaltRollout { reason } => ActionExecutionOutcome::Halted {
                reason: format!("{reason:?}"),
            },
        }
    }

    fn execute_finalizer_action(
        &mut self,
        store: &mut Implementer,
        current_rv: &mut u64,
        action: &FinalizerReconcileAction,
        now_ms: u64,
    ) -> ActionExecutionOutcome {
        match action {
            FinalizerReconcileAction::ExecuteCleanup {
                attempt_id,
                key,
                attempt_number,
            } => match self.driver.cleanup_finalizer(attempt_id, key.as_str()) {
                Ok(()) => match store.fleet_step_finalizer(
                    attempt_id,
                    FinalizerCommand::Complete { key: *key, now_ms },
                    now_ms,
                ) {
                    Ok((_, _, new_rv)) => {
                        *current_rv = new_rv;
                        self.finalizer_attempts.remove(&(attempt_id.clone(), *key));
                        ActionExecutionOutcome::Executed {
                            detail: format!(
                                "completed finalizer {} for {attempt_id} on attempt {attempt_number}",
                                key.as_str()
                            ),
                        }
                    }
                    Err(error) if is_cas_or_fdb_conflict(&error) => {
                        ActionExecutionOutcome::ConflictFailClosed { reason: error }
                    }
                    Err(error) => ActionExecutionOutcome::Failed {
                        error,
                        consecutive_failures: *attempt_number,
                    },
                },
                Err(error) => {
                    let sanitized = sanitize_single_line(&error, MAX_ERROR_LINE_BYTES);
                    match store.fleet_step_finalizer(
                        attempt_id,
                        FinalizerCommand::FailAttempt {
                            key: *key,
                            error: sanitized.clone(),
                            now_ms,
                        },
                        now_ms,
                    ) {
                        Ok((next_state, _, new_rv)) => {
                            *current_rv = new_rv;
                            let recorded = next_state
                                .attempts
                                .get(key)
                                .copied()
                                .unwrap_or(*attempt_number);
                            self.finalizer_attempts
                                .insert((attempt_id.clone(), *key), (recorded, now_ms));
                            if matches!(
                                next_state.phase,
                                AttemptLifecyclePhase::FinalizerStuck { .. }
                            ) {
                                ActionExecutionOutcome::Escalated {
                                    reason: format!(
                                        "finalizer {} for {attempt_id} escalated to stuck after {recorded} failure(s): {sanitized}",
                                        key.as_str()
                                    ),
                                }
                            } else {
                                ActionExecutionOutcome::Failed {
                                    error: sanitized,
                                    consecutive_failures: recorded,
                                }
                            }
                        }
                        Err(store_err) if is_cas_or_fdb_conflict(&store_err) => {
                            ActionExecutionOutcome::ConflictFailClosed { reason: store_err }
                        }
                        Err(store_err) => {
                            let recorded = self
                                .finalizer_attempts
                                .get(&(attempt_id.clone(), *key))
                                .map_or(*attempt_number, |(count, _)| count.saturating_add(1))
                                .min(self.max_consecutive_failures);
                            self.finalizer_attempts
                                .insert((attempt_id.clone(), *key), (recorded, now_ms));
                            ActionExecutionOutcome::Failed {
                                error: format!("{sanitized} (persist failed: {store_err})"),
                                consecutive_failures: recorded,
                            }
                        }
                    }
                }
            },
            FinalizerReconcileAction::EscalateStuck {
                attempt_id,
                key,
                reason,
            } => {
                let sanitized = sanitize_single_line(reason, MAX_ERROR_LINE_BYTES);
                if let Ok(finalizers) = store.fleet_finalizers()
                    && let Some(state) = finalizers.get(attempt_id)
                    && matches!(state.phase, AttemptLifecyclePhase::Terminating { .. })
                    && state.pending.contains(key)
                    && let Ok((_, _, new_rv)) = store.fleet_step_finalizer(
                        attempt_id,
                        FinalizerCommand::FailAttempt {
                            key: *key,
                            error: sanitized.clone(),
                            now_ms,
                        },
                        now_ms,
                    )
                {
                    *current_rv = new_rv;
                }
                ActionExecutionOutcome::Escalated { reason: sanitized }
            }
            FinalizerReconcileAction::WaitBackoff {
                attempt_id,
                key,
                retry_at_ms,
            } => ActionExecutionOutcome::Deferred {
                reason: format!(
                    "backoff for {attempt_id} finalizer {} until {retry_at_ms}",
                    key.as_str()
                ),
            },
        }
    }

    fn check_host_escalation(&self, machine: &str) -> Option<ActionExecutionOutcome> {
        let count = self.host_failure_count(machine);
        if count >= self.max_consecutive_failures {
            Some(ActionExecutionOutcome::Escalated {
                reason: format!(
                    "host {machine} reached {count}/{} consecutive reconciliation failures",
                    self.max_consecutive_failures
                ),
            })
        } else {
            None
        }
    }

    fn record_host_failure(&mut self, machine: &str, error: String) -> ActionExecutionOutcome {
        let next = self
            .host_failure_count(machine)
            .saturating_add(1)
            .min(self.max_consecutive_failures);
        self.host_failures.insert(machine.to_owned(), next);
        let sanitized = sanitize_single_line(&error, MAX_ERROR_LINE_BYTES);
        if next >= self.max_consecutive_failures {
            ActionExecutionOutcome::Escalated {
                reason: format!(
                    "host {machine} escalated after {next}/{} consecutive failures: {sanitized}",
                    self.max_consecutive_failures
                ),
            }
        } else {
            ActionExecutionOutcome::Failed {
                error: sanitized,
                consecutive_failures: next,
            }
        }
    }
}

fn claim_conflict_scope(conflict: &ClaimConflict) -> &str {
    match conflict {
        ClaimConflict::Claim { scope, .. }
        | ClaimConflict::Attempt { scope, .. }
        | ClaimConflict::Foreign { scope, .. } => scope.as_str(),
    }
}

fn verify_cas_rv(store: &mut Implementer, expected_rv: u64) -> Option<ActionExecutionOutcome> {
    match store.fleet_head_rv() {
        Ok(actual_rv) if actual_rv == expected_rv => None,
        Ok(actual_rv) => Some(ActionExecutionOutcome::ConflictFailClosed {
            reason: format!(
                "fleet_resource_version_conflict: expected rv {expected_rv}, observed head rv {actual_rv}"
            ),
        }),
        Err(error) => Some(ActionExecutionOutcome::ConflictFailClosed { reason: error }),
    }
}

fn is_cas_or_fdb_conflict(error: &str) -> bool {
    error.contains("fleet_resource_version_conflict")
        || error.contains("fleet_disruption")
        || error.contains("fleet_fdb")
        || error.contains("disruption budget")
        || error.contains("resource_version")
        || error.contains("conflict")
}

fn validate_driver_host(host: &str) -> Result<(), String> {
    if !machine_label(host) {
        return Err(format!(
            "reconcile_driver_host: invalid machine label '{host}'"
        ));
    }
    Ok(())
}

fn validate_driver_arg(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_DRIVER_ARG_BYTES
        || value.starts_with('-')
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(format!(
            "reconcile_driver_arg: invalid {field} argument for deploy driver"
        ));
    }
    Ok(())
}

fn sanitize_single_line(text: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if out.len().saturating_add(mapped.len_utf8()) > max_bytes {
            break;
        }
        out.push(mapped);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "reconciler execution failed".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use kiln_core::fleet::drift::{
        ConditionStatus, MachineCondition, MachineConditionKind, MachineObservedStatus,
        SpecUpdateRequest,
    };
    use kiln_core::fleet::finalizers::TargetOutcome;
    use kiln_core::fleet::reconciler::{
        HostReconcileInput, RolloutHaltReason, plan_drift_reconcile, plan_finalizer_reconcile,
    };
    use kiln_core::fleet::scheduling::{CordonState, FleetDisruptionBudget};
    use kiln_core::implementation::Enrollment;

    use super::*;

    const COORDINATOR: &str = "britton-desktop";
    const HOST_A: &str = "aspen1";
    const HOST_B: &str = "aspen3";
    const NOW_MS: u64 = 1_760_000_000_000;

    type TestResult = Result<(), String>;

    #[derive(Debug)]
    struct ScriptedDriver {
        fail_deploy: AtomicBool,
        fail_cleanup: AtomicBool,
        deploy_calls: AtomicU32,
        cleanup_calls: AtomicU32,
    }

    impl ScriptedDriver {
        fn new(fail_deploy: bool, fail_cleanup: bool) -> Self {
            Self {
                fail_deploy: AtomicBool::new(fail_deploy),
                fail_cleanup: AtomicBool::new(fail_cleanup),
                deploy_calls: AtomicU32::new(0),
                cleanup_calls: AtomicU32::new(0),
            }
        }
    }

    impl DeployDriver for ScriptedDriver {
        fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
            self.deploy_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_deploy.load(Ordering::SeqCst) {
                Err(format!("deploy failed for {host}@{target_rev}"))
            } else {
                Ok(())
            }
        }

        fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
            self.cleanup_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_cleanup.load(Ordering::SeqCst) {
                Err(format!("cleanup failed for {key} ({kind})"))
            } else {
                Ok(())
            }
        }
    }

    fn open_test_store() -> Result<(tempfile::TempDir, Implementer), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_owned()]),
            actors: BTreeSet::from([COORDINATOR.to_owned()]),
        };
        let store = Implementer::open_with_local_operator(
            &dir.path().join("implementer.sqlite"),
            enrollment,
            COORDINATOR,
        )?;
        Ok((dir, store))
    }

    fn empty_finalizer_plan() -> FinalizerReconcilePlan {
        FinalizerReconcilePlan {
            actions: Vec::new(),
            terminating_attempts: 0,
            stuck_attempts: 0,
        }
    }

    fn empty_drift_plan() -> DriftReconcilePlan {
        DriftReconcilePlan {
            actions: Vec::new(),
            in_sync_hosts: Vec::new(),
            drifted_hosts: Vec::new(),
            degraded_hosts: Vec::new(),
            unknown_hosts: Vec::new(),
        }
    }

    #[test]
    fn executes_all_drift_reconcile_actions_end_to_end_with_dry_run_driver() -> TestResult {
        let (_dir, mut store) = open_test_store()?;
        let driver = Arc::new(DryRunDeployDriver::new());
        let mut executor = ReconcileExecutor::new(COORDINATOR, Arc::clone(&driver) as Arc<_>);

        // Seed host spec + drifted observed status so uncordon later sees healthy status.
        store.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                expected_generation: None,
            },
            None,
            COORDINATOR,
            true,
            NOW_MS,
        )?;
        store.fleet_report_machine_status(
            MachineObservedStatus {
                machine: HOST_A.to_owned(),
                observed_rev: Some("rev-1".to_owned()),
                observed_generation: 1,
                system_path: Some("/nix/store/old".to_owned()),
                conditions: vec![MachineCondition {
                    kind: MachineConditionKind::Ready,
                    status: ConditionStatus::True,
                    observed_generation: 1,
                    reason: "ok".to_owned(),
                    updated_ms: NOW_MS,
                }],
                reported_ms: NOW_MS,
            },
            NOW_MS,
        )?;

        // 1. AcquireDeployClaim
        let rv1 = store.fleet_head_rv()?;
        let plan1 = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::AcquireDeployClaim {
                machine: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                spec_generation: 1,
            }],
            in_sync_hosts: Vec::new(),
            drifted_hosts: vec![HOST_A.to_owned()],
            degraded_hosts: Vec::new(),
            unknown_hosts: Vec::new(),
        };
        let r1 = executor.execute_plans(
            &mut store,
            rv1,
            &plan1,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 10,
        );
        assert!(!r1.aborted_on_conflict);
        assert!(matches!(
            r1.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Executed { .. })
        ));
        let state = store.fleet_state()?;
        assert_eq!(state.claims.live(NOW_MS + 10).count(), 1);

        // 2. CordonHost
        let rv2 = store.fleet_head_rv()?;
        let plan2 = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::CordonHost {
                machine: HOST_A.to_owned(),
                reason: "rolling-deploy: rev-2".to_owned(),
            }],
            ..empty_drift_plan()
        };
        let r2 = executor.execute_plans(
            &mut store,
            rv2,
            &plan2,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 20,
        );
        assert!(!r2.aborted_on_conflict);
        assert!(matches!(
            r2.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Executed { .. })
        ));
        assert!(matches!(
            store.fleet_scheduling_state()?.cordons.get(HOST_A),
            Some(CordonState::Cordoned { .. })
        ));

        // 3. WaitDrain (non-mutating defer)
        let rv3 = store.fleet_head_rv()?;
        let plan3 = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::WaitDrain {
                machine: HOST_A.to_owned(),
                active_attempts: 2,
            }],
            ..empty_drift_plan()
        };
        let r3 = executor.execute_plans(
            &mut store,
            rv3,
            &plan3,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 30,
        );
        assert!(!r3.aborted_on_conflict);
        assert!(!r3.performed_mutation());
        assert!(matches!(
            r3.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Deferred { .. })
        ));

        // 4. RunDeploy (records dry-run deploy without spawning subprocess)
        let rv4 = store.fleet_head_rv()?;
        let plan4 = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::RunDeploy {
                machine: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                spec_generation: 1,
            }],
            ..empty_drift_plan()
        };
        let r4 = executor.execute_plans(
            &mut store,
            rv4,
            &plan4,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 40,
        );
        assert!(!r4.aborted_on_conflict);
        assert!(matches!(
            r4.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Executed { .. })
        ));
        assert_eq!(
            driver.recorded_actions(),
            vec![DryRunAction::Deploy {
                host: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
            }]
        );

        // 5. UncordonHost
        let rv5 = store.fleet_head_rv()?;
        let plan5 = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::UncordonHost {
                machine: HOST_A.to_owned(),
                reason: "rollout-complete".to_owned(),
            }],
            ..empty_drift_plan()
        };
        let r5 = executor.execute_plans(
            &mut store,
            rv5,
            &plan5,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 50,
        );
        assert!(!r5.aborted_on_conflict);
        assert!(matches!(
            r5.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Executed { .. })
        ));
        assert_eq!(
            store.fleet_scheduling_state()?.cordons.get(HOST_A),
            Some(&CordonState::Active)
        );

        // 6. HaltRollout stops drift execution cleanly
        let rv6 = store.fleet_head_rv()?;
        let plan6 = DriftReconcilePlan {
            actions: vec![
                DriftReconcileAction::HaltRollout {
                    reason: RolloutHaltReason::DegradedHosts {
                        hosts: vec![HOST_B.to_owned()],
                    },
                },
                DriftReconcileAction::RunDeploy {
                    machine: HOST_A.to_owned(),
                    target_rev: "rev-3".to_owned(),
                    target_flake_ref: "github:onix/onix-core/rev-3".to_owned(),
                    spec_generation: 2,
                },
            ],
            ..empty_drift_plan()
        };
        let r6 = executor.execute_plans(
            &mut store,
            rv6,
            &plan6,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 60,
        );
        assert_eq!(r6.drift_results.len(), 1);
        assert!(matches!(
            r6.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Halted { .. })
        ));
        Ok(())
    }

    #[test]
    fn fails_closed_on_cas_conflict_and_fdb_violation() -> TestResult {
        let (_dir, mut store) = open_test_store()?;
        let driver = Arc::new(ScriptedDriver::new(false, false));
        let mut executor = ReconcileExecutor::new(COORDINATOR, Arc::clone(&driver) as Arc<_>);

        // Advance rv with a spec write, then pass a stale expected_rv.
        let (_, head_rv) = store.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                expected_generation: None,
            },
            None,
            COORDINATOR,
            true,
            NOW_MS,
        )?;
        let stale_rv = head_rv.saturating_sub(1);

        // Stale CAS on RunDeploy must fail closed without invoking driver.
        let deploy_plan = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::RunDeploy {
                machine: HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                spec_generation: 1,
            }],
            ..empty_drift_plan()
        };
        let cas_report = executor.execute_plans(
            &mut store,
            stale_rv,
            &deploy_plan,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 10,
        );
        assert!(cas_report.aborted_on_conflict);
        assert_eq!(driver.deploy_calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            cas_report.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::ConflictFailClosed { .. })
        ));

        // Configure a strict FDB requiring all hosts available (max_unavailable = 0),
        // then verify CordonHost fails closed on FDB rejection.
        let (_, fdb_rv) = store.fleet_set_disruption_budgets(
            vec![FleetDisruptionBudget {
                name: "gpu-pool".to_owned(),
                hosts: vec![HOST_A.to_owned()],
                max_unavailable: 0,
            }],
            None,
            COORDINATOR,
            true,
            NOW_MS + 20,
        )?;
        let cordon_plan = DriftReconcilePlan {
            actions: vec![
                DriftReconcileAction::CordonHost {
                    machine: HOST_A.to_owned(),
                    reason: "rolling-deploy: rev-2".to_owned(),
                },
                DriftReconcileAction::RunDeploy {
                    machine: HOST_A.to_owned(),
                    target_rev: "rev-2".to_owned(),
                    target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                    spec_generation: 1,
                },
            ],
            ..empty_drift_plan()
        };
        let fdb_report = executor.execute_plans(
            &mut store,
            fdb_rv,
            &cordon_plan,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 30,
        );
        assert!(fdb_report.aborted_on_conflict);
        assert_eq!(fdb_report.drift_results.len(), 1);
        assert_eq!(driver.deploy_calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            fdb_report.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::ConflictFailClosed { .. })
        ));
        Ok(())
    }

    #[test]
    fn host_deploy_failures_escalate_at_max_consecutive_failures() -> TestResult {
        let (_dir, mut store) = open_test_store()?;
        let driver = Arc::new(ScriptedDriver::new(true, false));
        let mut executor = ReconcileExecutor::new(COORDINATOR, Arc::clone(&driver) as Arc<_>);
        let plan = DriftReconcilePlan {
            actions: vec![DriftReconcileAction::RunDeploy {
                machine: HOST_A.to_owned(),
                target_rev: "rev-bad".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-bad".to_owned(),
                spec_generation: 1,
            }],
            ..empty_drift_plan()
        };

        for attempt in 1..=MAX_CONSECUTIVE_FAILURES {
            let rv = store.fleet_head_rv()?;
            let report = executor.execute_plans(
                &mut store,
                rv,
                &plan,
                &empty_finalizer_plan(),
                &[],
                NOW_MS + u64::from(attempt),
            );
            assert_eq!(executor.host_failure_count(HOST_A), attempt);
            let outcome = report.drift_results.first().map(|r| &r.outcome);
            if attempt < MAX_CONSECUTIVE_FAILURES {
                assert!(matches!(
                    outcome,
                    Some(ActionExecutionOutcome::Failed {
                        consecutive_failures,
                        ..
                    }) if *consecutive_failures == attempt
                ));
            } else {
                assert!(matches!(
                    outcome,
                    Some(ActionExecutionOutcome::Escalated { .. })
                ));
            }
        }
        assert_eq!(
            driver.deploy_calls.load(Ordering::SeqCst),
            MAX_CONSECUTIVE_FAILURES
        );

        // Next tick must escalate immediately without invoking the driver again.
        let rv = store.fleet_head_rv()?;
        let suppressed = executor.execute_plans(
            &mut store,
            rv,
            &plan,
            &empty_finalizer_plan(),
            &[],
            NOW_MS + 100,
        );
        assert_eq!(
            driver.deploy_calls.load(Ordering::SeqCst),
            MAX_CONSECUTIVE_FAILURES
        );
        assert!(matches!(
            suppressed.drift_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Escalated { .. })
        ));
        Ok(())
    }

    #[test]
    fn finalizer_failures_persist_and_escalate_to_stuck_and_success_completes() -> TestResult {
        let (_dir, mut store) = open_test_store()?;
        let driver = Arc::new(ScriptedDriver::new(false, true));
        let mut executor = ReconcileExecutor::new(COORDINATOR, Arc::clone(&driver) as Arc<_>);

        // Create a terminating attempt with two finalizers.
        let attempt_fail = "att-fail-1";
        store.fleet_step_finalizer(
            attempt_fail,
            FinalizerCommand::Attach {
                key: FinalizerKey::WorktreePruned,
            },
            NOW_MS,
        )?;
        store.fleet_step_finalizer(
            attempt_fail,
            FinalizerCommand::RequestFinish {
                target: TargetOutcome::Failed,
                now_ms: NOW_MS + 1,
            },
            NOW_MS + 1,
        )?;

        // Failure 1 -> persisted attempt=1, next immediate tick yields WaitBackoff.
        let mut clock = NOW_MS + 10;
        let state1 = store.fleet_finalizers()?;
        let fplan1 = plan_finalizer_reconcile(
            &state1,
            executor.finalizer_attempt_counts(),
            executor.finalizer_policy(),
            clock,
        );
        let rv = store.fleet_head_rv()?;
        let rep1 = executor.execute_plans(&mut store, rv, &empty_drift_plan(), &fplan1, &[], clock);
        assert!(matches!(
            rep1.finalizer_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Failed {
                consecutive_failures: 1,
                ..
            })
        ));

        // Before backoff elapses, plan emits WaitBackoff and executor defers without calling driver.
        let state_wait = store.fleet_finalizers()?;
        let fplan_wait = plan_finalizer_reconcile(
            &state_wait,
            executor.finalizer_attempt_counts(),
            executor.finalizer_policy(),
            clock + 1_000,
        );
        assert!(matches!(
            fplan_wait.actions.first(),
            Some(FinalizerReconcileAction::WaitBackoff { .. })
        ));
        let rv = store.fleet_head_rv()?;
        let rep_wait = executor.execute_plans(
            &mut store,
            rv,
            &empty_drift_plan(),
            &fplan_wait,
            &[],
            clock + 1_000,
        );
        assert!(matches!(
            rep_wait.finalizer_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Deferred { .. })
        ));
        assert_eq!(driver.cleanup_calls.load(Ordering::SeqCst), 1);

        // Failures 2 and 3 after backoff -> persists FinalizerStuck.
        for expected_count in 2..=MAX_CONSECUTIVE_FAILURES {
            clock += 600_000;
            let st = store.fleet_finalizers()?;
            let fp = plan_finalizer_reconcile(
                &st,
                executor.finalizer_attempt_counts(),
                executor.finalizer_policy(),
                clock,
            );
            let rv = store.fleet_head_rv()?;
            let rep = executor.execute_plans(&mut store, rv, &empty_drift_plan(), &fp, &[], clock);
            let outcome = rep.finalizer_results.first().map(|r| &r.outcome);
            if expected_count < MAX_CONSECUTIVE_FAILURES {
                assert!(matches!(
                    outcome,
                    Some(ActionExecutionOutcome::Failed {
                        consecutive_failures,
                        ..
                    }) if *consecutive_failures == expected_count
                ));
            } else {
                assert!(matches!(
                    outcome,
                    Some(ActionExecutionOutcome::Escalated { .. })
                ));
            }
        }
        let persisted = store.fleet_finalizers()?;
        assert!(matches!(
            persisted.get(attempt_fail).map(|s| &s.phase),
            Some(AttemptLifecyclePhase::FinalizerStuck {
                stuck_key: FinalizerKey::WorktreePruned,
                ..
            })
        ));

        // Flip driver to succeed and verify a second terminating attempt completes to Terminal.
        driver.fail_cleanup.store(false, Ordering::SeqCst);
        let attempt_ok = "att-ok-1";
        store.fleet_step_finalizer(
            attempt_ok,
            FinalizerCommand::Attach {
                key: FinalizerKey::ClaimReleased,
            },
            clock + 1,
        )?;
        store.fleet_step_finalizer(
            attempt_ok,
            FinalizerCommand::RequestFinish {
                target: TargetOutcome::Succeeded,
                now_ms: clock + 2,
            },
            clock + 2,
        )?;
        let st_ok = store.fleet_finalizers()?;
        let fp_ok = plan_finalizer_reconcile(
            &st_ok,
            executor.finalizer_attempt_counts(),
            executor.finalizer_policy(),
            clock + 10,
        );
        let rv = store.fleet_head_rv()?;
        let rep_ok =
            executor.execute_plans(&mut store, rv, &empty_drift_plan(), &fp_ok, &[], clock + 10);
        assert!(matches!(
            rep_ok.finalizer_results.first().map(|r| &r.outcome),
            Some(ActionExecutionOutcome::Executed { .. })
        ));
        let persisted_ok = store.fleet_finalizers()?;
        assert!(matches!(
            persisted_ok.get(attempt_ok).map(|s| &s.phase),
            Some(AttemptLifecyclePhase::Terminal {
                force_cleared: false,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn subprocess_driver_rejects_invalid_host_and_unconfigured_cleanup() {
        let driver = SubprocessDeployDriver::new(
            PathBuf::from("/nonexistent/onix-deploy"),
            PathBuf::from("/tmp"),
        );
        assert!(driver.run_deploy("--bad-host", "rev-1").is_err());
        assert!(driver.run_deploy("aspen1", "--flag-injection").is_err());
        assert!(driver.run_deploy("aspen1", "rev with space").is_err());
        let cleanup_err = driver.cleanup_finalizer("att-1", "kiln.worktree/pruned");
        assert!(
            cleanup_err
                .as_ref()
                .is_err_and(|msg| msg.contains("reconcile_cleanup_unconfigured"))
        );

        // Sanity-check pure drift plan integration produces deterministic action.
        let inputs = vec![HostReconcileInput {
            machine: HOST_A.to_owned(),
            spec: None,
            status: None,
            cordon: None,
            active_attempts: 0,
            system_claim_held: false,
        }];
        let plan = plan_drift_reconcile(&inputs, &[], &RolloutPolicy::default(), NOW_MS);
        assert!(plan.actions.is_empty());
    }
}
