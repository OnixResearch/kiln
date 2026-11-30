//! Pure rolling machine drift and finalizer reconcilers (`no_std + alloc`).
//!
//! Computes deterministic, side-effect-free reconciliation plans from a read-only
//! fleet snapshot and a monotonic millisecond clock (`now_ms`). Shells execute
//! the emitted actions and persist updated state between ticks.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};
use transactional_reconciliation_core::{
    AbandonDecision, AttemptReservation, AttemptState, Blake3IdentityDeriver, Bound,
    CommitObservation, CoreError, CurrentFacts, DispatchIntent, DuplicateRiskAcknowledgement,
    EffectTerminal, Generation, Identity, ImmutablePlan, Limits, OperationDraft,
    PersistenceBinding, PersistenceDecision, PersistenceState, PlanningInput,
    PublicationClassification, PublicationIntent, PublicationObservation, PublishedReservation,
    QuarantineStatus, ReadBackObservation, RecoveryDecision, ReopenIntent, ReservationObservation,
    Revision, TerminalObservation, UnknownOutcomeAcknowledgement, abandon_attempt, admit_dispatch,
    admit_published, build_plan, classify_commit, classify_publication, plan_publication,
    plan_retry, reconcile_read_back, recover_attempt, reserve_attempt,
};

use super::bounded_line;

use super::drift::{
    DEFAULT_STATUS_STALE_AFTER_MS, MachineDriftState, MachineObservedStatus, MachineSpec,
    classify_machine_drift,
};
use super::finalizers::{AttemptLifecyclePhase, FinalizerKey, FinalizerState};
use super::scheduling::{CordonState, FleetDisruptionBudget, admit_disruption, can_uncordon};

/// Default maximum number of hosts rolling concurrently across the fleet.
pub const DEFAULT_MAX_CONCURRENT_ROLLOUTS: usize = 1;
/// Default lease duration (30 minutes) for a whole-machine `<host> system` deploy claim.
pub const DEFAULT_ROLLOUT_CLAIM_LEASE_MS: u64 = 1_800_000;
/// Default initial backoff delay (5 seconds) before retrying a failed finalizer cleanup.
pub const DEFAULT_CLEANUP_BASE_BACKOFF_MS: u64 = 5_000;
/// Default maximum capped backoff delay (5 minutes) between finalizer cleanup retries.
pub const DEFAULT_CLEANUP_MAX_BACKOFF_MS: u64 = 300_000;
/// Default maximum cleanup attempts per finalizer obligation before escalating to stuck.
/// Matches [`super::finalizers::MAX_FINALIZER_ATTEMPTS`].
pub const DEFAULT_MAX_CLEANUP_ATTEMPTS: u32 = super::finalizers::MAX_FINALIZER_ATTEMPTS;

const ROLLOUT_CORDON_REASON: &str = "rolling-deploy";
const ROLLOUT_UNCORDON_REASON: &str = "rollout-complete";

/// Per-host read-only snapshot evaluated by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostReconcileInput {
    pub machine: String,
    pub spec: Option<MachineSpec>,
    pub status: Option<MachineObservedStatus>,
    pub cordon: Option<CordonState>,
    pub active_attempts: usize,
    pub system_claim_held: bool,
}

/// Fleet-wide rolling deployment policy governing drift reconciliation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RolloutPolicy {
    pub max_concurrent_rollouts: usize,
    pub stale_status_after_ms: u64,
    pub halt_on_any_degraded: bool,
}

impl Default for RolloutPolicy {
    fn default() -> Self {
        Self {
            max_concurrent_rollouts: DEFAULT_MAX_CONCURRENT_ROLLOUTS,
            stale_status_after_ms: DEFAULT_STATUS_STALE_AFTER_MS,
            halt_on_any_degraded: true,
        }
    }
}

/// Structured reason why rolling machine reconciliation halted without advancing further hosts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutHaltReason {
    DegradedHosts { hosts: Vec<String> },
    FdbBlocked { host: String, budget: String },
    ConcurrencyCapReached { active_hosts: Vec<String> },
}

/// Pure, ordered action emitted by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftReconcileAction {
    AcquireDeployClaim {
        machine: String,
        target_rev: String,
        spec_generation: u64,
    },
    CordonHost {
        machine: String,
        reason: String,
    },
    WaitDrain {
        machine: String,
        active_attempts: usize,
    },
    RunDeploy {
        machine: String,
        target_rev: String,
        target_flake_ref: String,
        spec_generation: u64,
    },
    UncordonHost {
        machine: String,
        reason: String,
    },
    HaltRollout {
        reason: RolloutHaltReason,
    },
}

/// Deterministic drift classification and rollout plan for the entire fleet snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DriftReconcilePlan {
    pub actions: Vec<DriftReconcileAction>,
    pub in_sync_hosts: Vec<String>,
    pub drifted_hosts: Vec<String>,
    pub degraded_hosts: Vec<String>,
    pub unknown_hosts: Vec<String>,
}

/// Bounded exponential backoff policy governing [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerBackoffPolicy {
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub max_attempts: u32,
}

impl Default for FinalizerBackoffPolicy {
    fn default() -> Self {
        Self {
            base_backoff_ms: DEFAULT_CLEANUP_BASE_BACKOFF_MS,
            max_backoff_ms: DEFAULT_CLEANUP_MAX_BACKOFF_MS,
            max_attempts: DEFAULT_MAX_CLEANUP_ATTEMPTS,
        }
    }
}

/// Scheduled or queued finalizer cleanup work item with retry metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerWorkItem {
    pub attempt_id: String,
    pub key: FinalizerKey,
    pub attempt_number: u32,
    pub next_retry_after_ms: u64,
}

/// Pure cleanup or escalation directive emitted by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizerReconcileAction {
    ExecuteCleanup {
        attempt_id: String,
        key: FinalizerKey,
        attempt_number: u32,
    },
    EscalateStuck {
        attempt_id: String,
        key: FinalizerKey,
        reason: String,
    },
    WaitBackoff {
        attempt_id: String,
        key: FinalizerKey,
        retry_at_ms: u64,
    },
}

/// Deterministic cleanup plan and attempt counts produced by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerReconcilePlan {
    pub actions: Vec<FinalizerReconcileAction>,
    pub terminating_attempts: usize,
    pub stuck_attempts: usize,
}

fn is_cordoned(cordon: Option<&CordonState>) -> bool {
    matches!(cordon, Some(CordonState::Cordoned { .. }))
}

fn cordon_reason(cordon: Option<&CordonState>) -> Option<&str> {
    match cordon {
        Some(CordonState::Cordoned { reason, .. }) => Some(reason.as_str()),
        Some(CordonState::Active) | None => None,
    }
}

fn is_rollout_cordon_reason(reason: &str) -> bool {
    reason.starts_with(ROLLOUT_CORDON_REASON)
        || reason.starts_with("rollout")
        || reason.starts_with("reconciler")
}

fn build_unavailable_set(
    classified: &[(&HostReconcileInput, MachineDriftState)],
    candidate_host: &str,
    extra_planned: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut unavailable = extra_planned.clone();
    for (host, drift) in classified {
        if is_cordoned(host.cordon.as_ref())
            || matches!(drift, MachineDriftState::Degraded { .. })
            || (host.system_claim_held && host.machine != candidate_host)
        {
            unavailable.insert(host.machine.clone());
        }
    }
    unavailable
}

// r[impl kiln.fleet.reconcile.rolling_wave]
// r[impl kiln.fleet.reconcile.wave_order]
// r[impl kiln.fleet.reconcile.halt_on_degraded]
// r[impl kiln.fleet.reconcile.degraded_halts]
/// Purely classify fleet machine drift and plan the next bounded rolling deployment actions.
///
/// Evaluates hosts in deterministic lexicographical order by machine name, halts immediately
/// if any host is `Degraded` (when `policy.halt_on_any_degraded` is set), uncordons completed
/// `InSync` hosts that were cordoned for rollout, enforces `FleetDisruptionBudget` quorum via
/// [`admit_disruption`], and advances at most `policy.max_concurrent_rollouts` `Drifted` hosts
/// through `AcquireDeployClaim -> CordonHost -> WaitDrain -> RunDeploy`.
#[must_use]
pub fn plan_drift_reconcile(
    hosts: &[HostReconcileInput],
    budgets: &[FleetDisruptionBudget],
    policy: &RolloutPolicy,
    now_ms: u64,
) -> DriftReconcilePlan {
    let mut sorted: Vec<&HostReconcileInput> = hosts.iter().collect();
    sorted.sort_by(|a, b| a.machine.cmp(&b.machine));

    let mut in_sync_hosts = Vec::new();
    let mut drifted_hosts = Vec::new();
    let mut degraded_hosts = Vec::new();
    let mut unknown_hosts = Vec::new();
    let mut classified = Vec::with_capacity(sorted.len());

    for host in sorted {
        let state = classify_machine_drift(
            host.spec.as_ref(),
            host.status.as_ref(),
            policy.stale_status_after_ms,
            now_ms,
        );
        match &state {
            MachineDriftState::InSync { .. } => in_sync_hosts.push(host.machine.clone()),
            MachineDriftState::Drifted { .. } => drifted_hosts.push(host.machine.clone()),
            MachineDriftState::Degraded { .. } => degraded_hosts.push(host.machine.clone()),
            MachineDriftState::Unknown { .. } => unknown_hosts.push(host.machine.clone()),
        }
        classified.push((host, state));
    }

    if policy.halt_on_any_degraded && !degraded_hosts.is_empty() {
        return DriftReconcilePlan {
            actions: alloc::vec![DriftReconcileAction::HaltRollout {
                reason: RolloutHaltReason::DegradedHosts {
                    hosts: degraded_hosts.clone(),
                },
            }],
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let mut actions = Vec::new();

    for (host, state) in &classified {
        if matches!(state, MachineDriftState::InSync { .. })
            && let Some(reason) = cordon_reason(host.cordon.as_ref())
            && is_rollout_cordon_reason(reason)
            && can_uncordon(false).is_ok()
        {
            actions.push(DriftReconcileAction::UncordonHost {
                machine: host.machine.clone(),
                reason: ROLLOUT_UNCORDON_REASON.to_string(),
            });
        }
    }

    if drifted_hosts.is_empty() {
        return DriftReconcilePlan {
            actions,
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let active_hosts: Vec<String> = classified
        .iter()
        .filter(|(host, state)| {
            matches!(state, MachineDriftState::Drifted { .. })
                && (is_cordoned(host.cordon.as_ref()) || host.system_claim_held)
        })
        .map(|(host, _)| host.machine.clone())
        .collect();

    if policy.max_concurrent_rollouts == 0 || active_hosts.len() > policy.max_concurrent_rollouts {
        actions.push(DriftReconcileAction::HaltRollout {
            reason: RolloutHaltReason::ConcurrencyCapReached { active_hosts },
        });
        return DriftReconcilePlan {
            actions,
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let mut planned_count: usize = 0;
    let mut planned_unavailable: BTreeSet<String> = BTreeSet::new();
    let active_set: BTreeSet<&str> = active_hosts.iter().map(String::as_str).collect();
    let remaining_slots = policy
        .max_concurrent_rollouts
        .saturating_sub(active_hosts.len());
    let mut new_starts: usize = 0;

    for (host, state) in &classified {
        if !matches!(state, MachineDriftState::Drifted { .. }) {
            continue;
        }
        let Some(spec) = host.spec.as_ref() else {
            continue;
        };

        let is_active = active_set.contains(host.machine.as_str());
        if !is_active {
            if new_starts >= remaining_slots {
                continue;
            }
        } else if planned_count >= policy.max_concurrent_rollouts {
            continue;
        }

        let cordoned = is_cordoned(host.cordon.as_ref());
        if !cordoned {
            let unavailable =
                build_unavailable_set(&classified, &host.machine, &planned_unavailable);
            if let Err(violation) = admit_disruption(budgets, &unavailable, &host.machine) {
                if planned_count == 0 {
                    actions.push(DriftReconcileAction::HaltRollout {
                        reason: RolloutHaltReason::FdbBlocked {
                            host: violation.candidate_host,
                            budget: violation.budget,
                        },
                    });
                }
                break;
            }
        }

        if !host.system_claim_held {
            actions.push(DriftReconcileAction::AcquireDeployClaim {
                machine: host.machine.clone(),
                target_rev: spec.target_rev.clone(),
                spec_generation: spec.spec_generation,
            });
        } else if !cordoned {
            actions.push(DriftReconcileAction::CordonHost {
                machine: host.machine.clone(),
                reason: format!("{ROLLOUT_CORDON_REASON}: {}", spec.target_rev),
            });
        } else if host.active_attempts > 0 {
            actions.push(DriftReconcileAction::WaitDrain {
                machine: host.machine.clone(),
                active_attempts: host.active_attempts,
            });
        } else {
            actions.push(DriftReconcileAction::RunDeploy {
                machine: host.machine.clone(),
                target_rev: spec.target_rev.clone(),
                target_flake_ref: spec.target_flake_ref.clone(),
                spec_generation: spec.spec_generation,
            });
        }

        planned_unavailable.insert(host.machine.clone());
        planned_count = planned_count.saturating_add(1);
        if !is_active {
            new_starts = new_starts.saturating_add(1);
        }
    }

    DriftReconcilePlan {
        actions,
        in_sync_hosts,
        drifted_hosts,
        degraded_hosts,
        unknown_hosts,
    }
}

/// Computes the bounded exponential backoff delay in milliseconds after `failed_attempts`
/// failed cleanup attempts.
///
/// Returns `0` when `failed_attempts == 0` so initial cleanup runs immediately; otherwise returns
/// `min(base_backoff_ms * 2^(failed_attempts - 1), max_backoff_ms)`.
#[must_use]
pub fn finalizer_backoff_ms(policy: &FinalizerBackoffPolicy, failed_attempts: u32) -> u64 {
    if failed_attempts == 0 {
        return 0;
    }
    let shift = failed_attempts.saturating_sub(1).min(31);
    let multiplier = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    policy
        .base_backoff_ms
        .saturating_mul(multiplier)
        .min(policy.max_backoff_ms)
}

// r[impl kiln.fleet.reconcile.finalizer_backoff]
// r[impl kiln.fleet.reconcile.stuck_escalation]
/// Purely evaluate all terminating attempts' pending finalizer obligations and plan
/// cleanup executions, backoff waits, or operator stuck escalations.
///
/// Attempts already in [`AttemptLifecyclePhase::FinalizerStuck`] are counted in
/// `stuck_attempts` without being auto-cleared; explicit operator force-clear remains
/// mandatory.
#[must_use]
pub fn plan_finalizer_reconcile(
    finalizers: &BTreeMap<String, FinalizerState>,
    attempt_counts: &BTreeMap<(String, FinalizerKey), (u32, u64)>,
    policy: &FinalizerBackoffPolicy,
    now_ms: u64,
) -> FinalizerReconcilePlan {
    let mut actions = Vec::new();
    let mut terminating_attempts: usize = 0;
    let mut stuck_attempts: usize = 0;

    for (attempt_id, state) in finalizers {
        match &state.phase {
            AttemptLifecyclePhase::Terminating { started_ms, .. } => {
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

                    if attempts >= policy.max_attempts {
                        actions.push(FinalizerReconcileAction::EscalateStuck {
                            attempt_id: attempt_id.clone(),
                            key,
                            reason: format!(
                                "exhausted {attempts}/{} cleanup attempts for {}",
                                policy.max_attempts,
                                key.as_str()
                            ),
                        });
                        continue;
                    }

                    let delay_ms = finalizer_backoff_ms(policy, attempts);
                    let retry_at_ms = last_attempt_ms.saturating_add(delay_ms);
                    if now_ms < retry_at_ms {
                        actions.push(FinalizerReconcileAction::WaitBackoff {
                            attempt_id: attempt_id.clone(),
                            key,
                            retry_at_ms,
                        });
                    } else {
                        let work_item = FinalizerWorkItem {
                            attempt_id: attempt_id.clone(),
                            key,
                            attempt_number: attempts.saturating_add(1),
                            next_retry_after_ms: retry_at_ms,
                        };
                        actions.push(FinalizerReconcileAction::ExecuteCleanup {
                            attempt_id: work_item.attempt_id,
                            key: work_item.key,
                            attempt_number: work_item.attempt_number,
                        });
                    }
                }
            }
            AttemptLifecyclePhase::FinalizerStuck { .. } => {
                stuck_attempts = stuck_attempts.saturating_add(1);
            }
            AttemptLifecyclePhase::Running | AttemptLifecyclePhase::Terminal { .. } => {}
        }
    }

    FinalizerReconcilePlan {
        actions,
        terminating_attempts,
        stuck_attempts,
    }
}

const ROLLOUT_IDENTITY_DOMAIN: &[u8] = b"kiln.fleet.rollout.identity.v1";
const ROLLOUT_DESIRED_DOMAIN: &[u8] = b"kiln.fleet.rollout.desired.v1";
const ROLLOUT_POLICY_DOMAIN: &[u8] = b"kiln.fleet.rollout.policy.v1";
const ROLLOUT_SCOPE_DOMAIN: &[u8] = b"kiln.fleet.rollout.scope.v1";
const ROLLOUT_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.rollout.attempt.v1";
const ROLLOUT_CONTENT_DOMAIN: &[u8] = b"kiln.fleet.rollout.content.v1";
const ROLLOUT_RECEIPT_DOMAIN: &[u8] = b"kiln.fleet.rollout.receipt.v1";
const MAX_ROLLOUT_TEXT_BYTES: usize = 512;

struct KilnBlake3Deriver;

impl Blake3IdentityDeriver for KilnBlake3Deriver {
    fn derive_identity(&self, framed_bytes: &[u8]) -> Result<Identity, CoreError> {
        let digest = blake3::hash(framed_bytes);
        Identity::new(*digest.as_bytes())
    }
}

fn derive_rollout_identity(domain: &[u8], parts: &[&[u8]]) -> Result<Identity, RolloutReconcileError> {
    let mut hasher = blake3::Hasher::new();
    let domain_len = u64::try_from(domain.len())
        .map_err(|_| RolloutReconcileError::Core(CoreError::FramingOverflow))?
        .to_le_bytes();
    hasher.update(&domain_len);
    hasher.update(domain);
    for part in parts {
        let part_len = u64::try_from(part.len())
            .map_err(|_| RolloutReconcileError::Core(CoreError::FramingOverflow))?
            .to_le_bytes();
        hasher.update(&part_len);
        hasher.update(part);
    }
    let digest = hasher.finalize();
    Identity::new(*digest.as_bytes()).map_err(RolloutReconcileError::Core)
}

/// Deterministic error returned by transactional rollout CAS and recovery helpers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutReconcileError {
    /// Input failed bounded-text validation before entering the reconciliation core.
    InvalidInput(&'static str),
    /// Rejection from `transactional_reconciliation_core`.
    Core(CoreError),
}

impl fmt::Display for RolloutReconcileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(field) => write!(f, "invalid rollout reconciliation input: {field}"),
            Self::Core(err) => write!(f, "transactional reconciliation error: {err:?}"),
        }
    }
}

impl core::error::Error for RolloutReconcileError {}

impl From<CoreError> for RolloutReconcileError {
    fn from(err: CoreError) -> Self {
        Self::Core(err)
    }
}

/// Durable reservation state observed before dispatching a rolling deploy step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RolloutReservationState {
    /// No reservation has been persisted yet for this deploy step.
    Missing,
    /// Exact reservation for `attempt_key` is durably persisted.
    ConfirmedCurrent,
    /// Another attempt reservation currently owns this deploy step.
    ForeignAttempt { foreign_attempt_key: String },
}

/// Pure input snapshot for [`plan_reserve_before_deploy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutReserveInput {
    pub machine: String,
    pub target_rev: String,
    pub target_flake_ref: String,
    pub spec_generation: u64,
    pub observed_revision: u64,
    pub current_revision: u64,
    pub prior_rev: String,
    pub attempt_key: String,
    pub reservation_state: RolloutReservationState,
}

/// Reserve-before-effect dispatch gate produced by [`plan_reserve_before_deploy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutDispatchGate {
    /// Reservation must be durably persisted via CAS before running the deploy effect.
    ReserveBeforeEffect,
    /// Exact durable reservation confirmed; deploy effect dispatch is admitted.
    Admitted(DispatchIntent),
}

/// Pure reserve-before-deploy plan backed by `transactional_reconciliation_core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutReservePlan {
    pub plan: ImmutablePlan,
    pub desired_state_identity: Identity,
    pub policy_identity: Identity,
    pub publication_intent: PublicationIntent,
    pub reservation: AttemptReservation,
    pub binding: PersistenceBinding,
    pub dispatch_gate: RolloutDispatchGate,
}

/// Observed external deploy outcome supplied to [`classify_rollout_cas_and_recovery`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RolloutEffectAck {
    /// Deploy completed successfully with a deterministic receipt string.
    Succeeded { receipt: String },
    /// Deploy failed explicitly with a deterministic receipt string.
    Failed { receipt: String },
    /// Deploy acknowledgement is uncertain (crash, timeout, or lost connection).
    Unknown,
}

/// Pure input snapshot for [`classify_rollout_cas_and_recovery`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutRecoveryInput {
    pub machine: String,
    pub plan: ImmutablePlan,
    pub current_revision: u64,
    pub desired_state_identity: Identity,
    pub policy_identity: Identity,
    pub reservation: AttemptReservation,
    pub binding: PersistenceBinding,
    pub commit_observation: CommitObservation,
    pub read_back_observation: Option<ReadBackObservation>,
    pub terminal_observation: Option<RolloutEffectAck>,
    pub retry_attempt_key: Option<String>,
    pub duplicate_risk_ack: DuplicateRiskAcknowledgement,
    pub unknown_outcome_ack: UnknownOutcomeAcknowledgement,
}

/// Deterministic CAS and uncertain-outcome recovery decision for a rolling deploy step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutRecoveryAction {
    /// Quarantine or uncertain deploy acknowledgement: probe/reconcile read-only without duplicate mutation.
    ReconcileOnly {
        persistence: PersistenceDecision,
        reopen_intent: Option<ReopenIntent>,
    },
    /// CAS commit was not applied and prior revision remains current; safe to re-plan CAS.
    RepublishRequired { persistence: PersistenceDecision },
    /// Exact durable terminal outcome settled the deploy attempt.
    Settled {
        published: PublishedReservation,
        terminal: EffectTerminal,
    },
    /// Operator acknowledged duplicate risk and a distinct retry attempt was reserved.
    RetryReserved {
        published: PublishedReservation,
        next_reservation: AttemptReservation,
    },
    /// Operator explicitly closed an uncertain deploy outcome without inventing failure.
    AbandonedUnknown {
        published: PublishedReservation,
        decision: AbandonDecision,
    },
}

// r[impl kiln.eco.core.reconciliation]
/// Plan an immutable CAS publication intent and reserve-before-effect deploy attempt
/// using `transactional_reconciliation_core`.
///
/// # Errors
/// Returns [`RolloutReconcileError`] when inputs fail bounded validation, current
/// control facts are stale against `observed_revision`, or a foreign durable
/// reservation mismatches the active attempt.
pub fn plan_reserve_before_deploy(
    input: &RolloutReserveInput,
) -> Result<RolloutReservePlan, RolloutReconcileError> {
    if !bounded_line(&input.machine, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("machine"));
    }
    if !bounded_line(&input.target_rev, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("target_rev"));
    }
    if !bounded_line(&input.target_flake_ref, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("target_flake_ref"));
    }
    if !bounded_line(&input.attempt_key, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("attempt_key"));
    }

    let spec_gen_bytes = input.spec_generation.to_le_bytes();
    let desired_state_identity = derive_rollout_identity(
        ROLLOUT_DESIRED_DOMAIN,
        &[
            input.machine.as_bytes(),
            input.target_rev.as_bytes(),
            input.target_flake_ref.as_bytes(),
        ],
    )?;
    let policy_identity = derive_rollout_identity(ROLLOUT_POLICY_DOMAIN, &[&spec_gen_bytes])?;
    let subject = derive_rollout_identity(ROLLOUT_IDENTITY_DOMAIN, &[input.machine.as_bytes()])?;
    let op_input = derive_rollout_identity(
        ROLLOUT_IDENTITY_DOMAIN,
        &[
            input.target_rev.as_bytes(),
            input.target_flake_ref.as_bytes(),
        ],
    )?;
    let effect_scope =
        derive_rollout_identity(ROLLOUT_SCOPE_DOMAIN, &[b"deploy", input.machine.as_bytes()])?;
    let attempt_identity = derive_rollout_identity(
        ROLLOUT_ATTEMPT_DOMAIN,
        &[input.machine.as_bytes(), input.attempt_key.as_bytes()],
    )?;
    let predecessor_content_identity = derive_rollout_identity(
        ROLLOUT_CONTENT_DOMAIN,
        &[input.machine.as_bytes(), input.prior_rev.as_bytes()],
    )?;
    let successor_content_identity = derive_rollout_identity(
        ROLLOUT_CONTENT_DOMAIN,
        &[
            input.machine.as_bytes(),
            input.target_rev.as_bytes(),
            input.target_flake_ref.as_bytes(),
            &spec_gen_bytes,
        ],
    )?;

    let one = Bound::new(1)?;
    let limits = Limits::new(one, one);
    let draft = OperationDraft::new(
        subject,
        op_input,
        Generation::observed(input.spec_generation),
        effect_scope,
    );
    let planning_input = PlanningInput::new(
        Revision::observed(input.observed_revision),
        desired_state_identity,
        policy_identity,
        Vec::new(),
        alloc::vec![draft],
    );
    let plan = build_plan(&KilnBlake3Deriver, limits, planning_input)?;
    let current_facts = CurrentFacts::new(
        Revision::observed(input.current_revision),
        desired_state_identity,
        policy_identity,
        Vec::new(),
    );
    let publication_intent =
        plan_publication(&plan, &current_facts, successor_content_identity)?;
    let operation = plan
        .operations()
        .first()
        .ok_or(RolloutReconcileError::Core(CoreError::EmptyPlan))?;
    let reservation =
        reserve_attempt(&plan, operation.idempotency_identity(), attempt_identity)?;
    let binding = PersistenceBinding::new(
        publication_intent,
        reservation,
        predecessor_content_identity,
    )?;

    let dispatch_gate = match &input.reservation_state {
        RolloutReservationState::Missing => {
            let _ = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Missing,
            );
            RolloutDispatchGate::ReserveBeforeEffect
        }
        RolloutReservationState::ConfirmedCurrent => {
            let intent = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Durable(reservation),
            )?;
            RolloutDispatchGate::Admitted(intent)
        }
        RolloutReservationState::ForeignAttempt {
            foreign_attempt_key,
        } => {
            if !bounded_line(foreign_attempt_key, MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutReconcileError::InvalidInput("foreign_attempt_key"));
            }
            let foreign_attempt_id = derive_rollout_identity(
                ROLLOUT_ATTEMPT_DOMAIN,
                &[input.machine.as_bytes(), foreign_attempt_key.as_bytes()],
            )?;
            let foreign_reservation =
                reserve_attempt(&plan, operation.idempotency_identity(), foreign_attempt_id)?;
            let intent = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Foreign(foreign_reservation),
            )?;
            RolloutDispatchGate::Admitted(intent)
        }
    };

    Ok(RolloutReservePlan {
        plan,
        desired_state_identity,
        policy_identity,
        publication_intent,
        reservation,
        binding,
        dispatch_gate,
    })
}

/// Purely classify a shell publication CAS observation against its planned [`PublicationIntent`].
#[must_use]
pub fn classify_rollout_publication(
    intent: &PublicationIntent,
    observation: PublicationObservation,
) -> PublicationClassification {
    classify_publication(intent, observation)
}

// r[impl kiln.eco.core.reconciliation]
// r[impl kiln.eco.core.reconciliation.recover]
/// Classify CAS persistence commit/read-back observations and uncertain deploy
/// acknowledgements without inventing terminal outcomes or issuing duplicate mutations.
///
/// # Errors
/// Returns [`RolloutReconcileError`] if inputs fail validation, read-back reconciliation
/// rejects a non-quarantined state, persistence binding mismatches, or a retry/abandonment
/// transition violates `transactional_reconciliation_core` invariants.
pub fn classify_rollout_cas_and_recovery(
    input: &RolloutRecoveryInput,
) -> Result<RolloutRecoveryAction, RolloutReconcileError> {
    if !bounded_line(&input.machine, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("machine"));
    }

    let mut persistence = classify_commit(input.binding, input.commit_observation);
    if persistence.quarantine() != QuarantineStatus::Clear
        && let Some(read_back) = input.read_back_observation
    {
        persistence = reconcile_read_back(persistence, read_back)?;
    }

    if persistence.quarantine() != QuarantineStatus::Clear {
        return Ok(RolloutRecoveryAction::ReconcileOnly {
            persistence,
            reopen_intent: persistence.reopen_intent(),
        });
    }

    if persistence.state() == PersistenceState::NotPublished {
        return Ok(RolloutRecoveryAction::RepublishRequired { persistence });
    }

    let published = admit_published(persistence, input.reservation)?;
    let terminal_observation = match input.terminal_observation.as_ref() {
        Some(RolloutEffectAck::Succeeded { receipt }) => {
            if !bounded_line(receipt, MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutReconcileError::InvalidInput("receipt"));
            }
            let receipt_id = derive_rollout_identity(
                ROLLOUT_RECEIPT_DOMAIN,
                &[input.machine.as_bytes(), receipt.as_bytes()],
            )?;
            Some(TerminalObservation::new(
                input.reservation.plan_identity(),
                input.reservation.operation_identity(),
                input.reservation.attempt_identity(),
                EffectTerminal::Succeeded(receipt_id),
            ))
        }
        Some(RolloutEffectAck::Failed { receipt }) => {
            if !bounded_line(receipt, MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutReconcileError::InvalidInput("receipt"));
            }
            let receipt_id = derive_rollout_identity(
                ROLLOUT_RECEIPT_DOMAIN,
                &[input.machine.as_bytes(), receipt.as_bytes()],
            )?;
            Some(TerminalObservation::new(
                input.reservation.plan_identity(),
                input.reservation.operation_identity(),
                input.reservation.attempt_identity(),
                EffectTerminal::Failed(receipt_id),
            ))
        }
        Some(RolloutEffectAck::Unknown) | None => None,
    };

    match recover_attempt(input.reservation, terminal_observation) {
        RecoveryDecision::Terminal(terminal) => {
            Ok(RolloutRecoveryAction::Settled { published, terminal })
        }
        RecoveryDecision::PendingUnobserved => {
            if input.unknown_outcome_ack == UnknownOutcomeAcknowledgement::Accepted {
                let decision = abandon_attempt(
                    AttemptState::PendingUnobserved(input.reservation),
                    input.unknown_outcome_ack,
                )?;
                return Ok(RolloutRecoveryAction::AbandonedUnknown {
                    published,
                    decision,
                });
            }
            if let Some(next_key) = input.retry_attempt_key.as_deref() {
                if !bounded_line(next_key, MAX_ROLLOUT_TEXT_BYTES) {
                    return Err(RolloutReconcileError::InvalidInput("retry_attempt_key"));
                }
                let next_attempt_id = derive_rollout_identity(
                    ROLLOUT_ATTEMPT_DOMAIN,
                    &[input.machine.as_bytes(), next_key.as_bytes()],
                )?;
                let current_facts = CurrentFacts::new(
                    Revision::observed(input.current_revision),
                    input.desired_state_identity,
                    input.policy_identity,
                    Vec::new(),
                );
                let next_reservation = plan_retry(
                    &input.plan,
                    &current_facts,
                    AttemptState::PendingUnobserved(input.reservation),
                    next_attempt_id,
                    input.duplicate_risk_ack,
                )?;
                return Ok(RolloutRecoveryAction::RetryReserved {
                    published,
                    next_reservation,
                });
            }
            Ok(RolloutRecoveryAction::ReconcileOnly {
                persistence,
                reopen_intent: None,
            })
        }
    }
}

#[cfg(test)]
#[path = "reconciler_tests.rs"]
mod tests;
