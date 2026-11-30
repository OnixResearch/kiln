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
    EffectTerminal, FreshnessError, Generation, Identity, ImmutablePlan, Limits, OperationDraft,
    PersistenceBinding, PersistenceDecision, PersistenceState, PlanningInput,
    PublicationClassification, PublicationIntent, PublicationObservation, PublishedReservation,
    QuarantineStatus, ReadBackObservation, RecoveryDecision, ReopenIntent, ReservationObservation,
    Revision, TerminalObservation, UnknownOutcomeAcknowledgement, abandon_attempt, admit_dispatch,
    admit_published, build_plan, check_freshness, classify_commit, classify_publication,
    plan_publication, plan_retry, reconcile_read_back, recover_attempt, reserve_attempt,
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

fn derive_rollout_identity(
    domain: &[u8],
    parts: &[&[u8]],
) -> Result<Identity, RolloutReconcileError> {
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
    let publication_intent = plan_publication(&plan, &current_facts, successor_content_identity)?;
    let operation = plan
        .operations()
        .first()
        .ok_or(RolloutReconcileError::Core(CoreError::EmptyPlan))?;
    let reservation = reserve_attempt(&plan, operation.idempotency_identity(), attempt_identity)?;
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
        RecoveryDecision::Terminal(terminal) => Ok(RolloutRecoveryAction::Settled {
            published,
            terminal,
        }),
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

const FINALIZER_DESIRED_DOMAIN: &[u8] = b"kiln.fleet.finalizer.desired.v1";
const FINALIZER_POLICY_DOMAIN: &[u8] = b"kiln.fleet.finalizer.policy.v1";
const FINALIZER_SCOPE_DOMAIN: &[u8] = b"kiln.fleet.finalizer.scope.v1";
const FINALIZER_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.attempt.v1";
const FINALIZER_CONTENT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.content.v1";
const FINALIZER_RECEIPT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.receipt.v1";

/// Maximum number of hosts accepted in one dependency-ordered rollout wave graph.
pub const MAX_ROLLOUT_WAVE_HOSTS: usize = 256;
/// Maximum number of explicit ordering dependencies accepted for one host.
pub const MAX_ROLLOUT_HOST_DEPS: usize = 32;

/// Compare current control facts against every precondition of an immutable rollout plan.
///
/// # Errors
/// Returns [`FreshnessError`] identifying the exact stale precondition (`Revision`,
/// `DesiredState`, `Policy`, or `Prerequisites`).
pub fn check_rollout_freshness(
    plan: &ImmutablePlan,
    current_revision: u64,
    desired_state_identity: Identity,
    policy_identity: Identity,
) -> Result<(), FreshnessError> {
    let current_facts = CurrentFacts::new(
        Revision::observed(current_revision),
        desired_state_identity,
        policy_identity,
        Vec::new(),
    );
    check_freshness(plan, &current_facts)
}

/// Pure input snapshot for [`plan_finalizer_cleanup_transition`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizerCleanupInput {
    pub attempt_id: String,
    pub key: FinalizerKey,
    pub failed_attempts: u32,
    pub last_attempt_ms: u64,
    pub now_ms: u64,
    pub observed_revision: u64,
    pub current_revision: u64,
    pub cleanup_attempt_key: String,
    pub reservation_state: RolloutReservationState,
    pub commit_observation: Option<CommitObservation>,
    pub read_back_observation: Option<ReadBackObservation>,
    pub terminal_observation: Option<RolloutEffectAck>,
}

/// Deterministic transactional transition for one finalizer cleanup obligation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalizerCleanupDecision {
    /// Failed cleanup attempts reached `policy.max_attempts`; escalate to stuck without auto-clear.
    EscalateStuck {
        attempt_id: String,
        key: FinalizerKey,
        attempts: u32,
        reason: String,
    },
    /// Exponential backoff delay (capped by `policy.max_backoff_ms`) has not elapsed yet.
    WaitBackoff {
        attempt_id: String,
        key: FinalizerKey,
        delay_ms: u64,
        retry_at_ms: u64,
    },
    /// Durable reservation must be persisted via CAS before running the cleanup effect.
    ReserveBeforeCleanup {
        plan: ImmutablePlan,
        publication_intent: PublicationIntent,
        reservation: AttemptReservation,
        binding: PersistenceBinding,
        attempt_number: u32,
    },
    /// Exact durable reservation confirmed; cleanup effect dispatch is admitted.
    ExecuteCleanup {
        plan: ImmutablePlan,
        reservation: AttemptReservation,
        binding: PersistenceBinding,
        dispatch: DispatchIntent,
        attempt_number: u32,
    },
    /// Uncertain commit or cleanup acknowledgement: probe read-only without duplicate mutation.
    ReconcileOnly {
        persistence: PersistenceDecision,
        reopen_intent: Option<ReopenIntent>,
    },
    /// CAS commit was not applied and prior state remains current; safe to re-plan CAS.
    RepublishRequired { persistence: PersistenceDecision },
    /// Exact durable terminal outcome settled the cleanup attempt.
    Settled {
        published: PublishedReservation,
        terminal: EffectTerminal,
    },
}

// r[impl kiln.eco.core.reconciliation]
// r[impl kiln.eco.core.reconciliation.backoff]
/// Purely evaluate one finalizer cleanup obligation using bounded exponential backoff,
/// terminal stuck escalation, and `transactional_reconciliation_core` reserve-before-effect
/// and uncertain-outcome recovery.
///
/// # Errors
/// Returns [`RolloutReconcileError`] when bounded text validation fails, control facts are
/// stale, or a foreign reservation mismatches the active cleanup attempt.
pub fn plan_finalizer_cleanup_transition(
    input: &FinalizerCleanupInput,
    policy: &FinalizerBackoffPolicy,
) -> Result<FinalizerCleanupDecision, RolloutReconcileError> {
    if !bounded_line(&input.attempt_id, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("attempt_id"));
    }
    if !bounded_line(&input.cleanup_attempt_key, MAX_ROLLOUT_TEXT_BYTES) {
        return Err(RolloutReconcileError::InvalidInput("cleanup_attempt_key"));
    }

    if input.failed_attempts >= policy.max_attempts {
        return Ok(FinalizerCleanupDecision::EscalateStuck {
            attempt_id: input.attempt_id.clone(),
            key: input.key,
            attempts: input.failed_attempts,
            reason: format!(
                "exhausted {}/{} cleanup attempts for {}",
                input.failed_attempts,
                policy.max_attempts,
                input.key.as_str()
            ),
        });
    }

    let delay_ms = finalizer_backoff_ms(policy, input.failed_attempts);
    let retry_at_ms = input.last_attempt_ms.saturating_add(delay_ms);
    if input.now_ms < retry_at_ms
        && input.commit_observation.is_none()
        && input.terminal_observation.is_none()
    {
        return Ok(FinalizerCleanupDecision::WaitBackoff {
            attempt_id: input.attempt_id.clone(),
            key: input.key,
            delay_ms,
            retry_at_ms,
        });
    }

    let key_bytes = input.key.as_str().as_bytes();
    let failed_bytes = input.failed_attempts.to_le_bytes();
    let max_attempts_bytes = policy.max_attempts.to_le_bytes();
    let max_backoff_bytes = policy.max_backoff_ms.to_le_bytes();

    let desired_state_identity = derive_rollout_identity(
        FINALIZER_DESIRED_DOMAIN,
        &[input.attempt_id.as_bytes(), key_bytes],
    )?;
    let policy_identity = derive_rollout_identity(
        FINALIZER_POLICY_DOMAIN,
        &[&max_attempts_bytes, &max_backoff_bytes],
    )?;
    let subject = derive_rollout_identity(
        FINALIZER_SCOPE_DOMAIN,
        &[b"attempt", input.attempt_id.as_bytes()],
    )?;
    let op_input = derive_rollout_identity(FINALIZER_SCOPE_DOMAIN, &[key_bytes, &failed_bytes])?;
    let effect_scope = derive_rollout_identity(
        FINALIZER_SCOPE_DOMAIN,
        &[b"finalizer", input.attempt_id.as_bytes(), key_bytes],
    )?;
    let attempt_identity = derive_rollout_identity(
        FINALIZER_ATTEMPT_DOMAIN,
        &[
            input.attempt_id.as_bytes(),
            key_bytes,
            input.cleanup_attempt_key.as_bytes(),
        ],
    )?;
    let predecessor_content_identity = derive_rollout_identity(
        FINALIZER_CONTENT_DOMAIN,
        &[
            b"pending",
            input.attempt_id.as_bytes(),
            key_bytes,
            &failed_bytes,
        ],
    )?;
    let successor_content_identity = derive_rollout_identity(
        FINALIZER_CONTENT_DOMAIN,
        &[
            b"reserved",
            input.attempt_id.as_bytes(),
            key_bytes,
            input.cleanup_attempt_key.as_bytes(),
        ],
    )?;

    let one = Bound::new(1)?;
    let limits = Limits::new(one, one);
    let draft = OperationDraft::new(
        subject,
        op_input,
        Generation::observed(u64::from(input.failed_attempts).saturating_add(1)),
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
    let publication_intent = plan_publication(&plan, &current_facts, successor_content_identity)?;
    let operation = plan
        .operations()
        .first()
        .ok_or(RolloutReconcileError::Core(CoreError::EmptyPlan))?;
    let reservation = reserve_attempt(&plan, operation.idempotency_identity(), attempt_identity)?;
    let binding = PersistenceBinding::new(
        publication_intent,
        reservation,
        predecessor_content_identity,
    )?;

    if let Some(commit_obs) = input.commit_observation {
        let mut persistence = classify_commit(binding, commit_obs);
        if persistence.quarantine() != QuarantineStatus::Clear
            && let Some(read_back) = input.read_back_observation
        {
            persistence = reconcile_read_back(persistence, read_back)?;
        }
        if persistence.quarantine() != QuarantineStatus::Clear {
            return Ok(FinalizerCleanupDecision::ReconcileOnly {
                persistence,
                reopen_intent: persistence.reopen_intent(),
            });
        }
        if persistence.state() == PersistenceState::NotPublished {
            return Ok(FinalizerCleanupDecision::RepublishRequired { persistence });
        }
        let published = admit_published(persistence, reservation)?;
        let terminal_obs = match input.terminal_observation.as_ref() {
            Some(RolloutEffectAck::Succeeded { receipt }) => {
                if !bounded_line(receipt, MAX_ROLLOUT_TEXT_BYTES) {
                    return Err(RolloutReconcileError::InvalidInput("receipt"));
                }
                let receipt_id = derive_rollout_identity(
                    FINALIZER_RECEIPT_DOMAIN,
                    &[input.attempt_id.as_bytes(), key_bytes, receipt.as_bytes()],
                )?;
                Some(TerminalObservation::new(
                    reservation.plan_identity(),
                    reservation.operation_identity(),
                    reservation.attempt_identity(),
                    EffectTerminal::Succeeded(receipt_id),
                ))
            }
            Some(RolloutEffectAck::Failed { receipt }) => {
                if !bounded_line(receipt, MAX_ROLLOUT_TEXT_BYTES) {
                    return Err(RolloutReconcileError::InvalidInput("receipt"));
                }
                let receipt_id = derive_rollout_identity(
                    FINALIZER_RECEIPT_DOMAIN,
                    &[input.attempt_id.as_bytes(), key_bytes, receipt.as_bytes()],
                )?;
                Some(TerminalObservation::new(
                    reservation.plan_identity(),
                    reservation.operation_identity(),
                    reservation.attempt_identity(),
                    EffectTerminal::Failed(receipt_id),
                ))
            }
            Some(RolloutEffectAck::Unknown) | None => None,
        };
        return match recover_attempt(reservation, terminal_obs) {
            RecoveryDecision::Terminal(terminal) => Ok(FinalizerCleanupDecision::Settled {
                published,
                terminal,
            }),
            RecoveryDecision::PendingUnobserved => Ok(FinalizerCleanupDecision::ReconcileOnly {
                persistence,
                reopen_intent: None,
            }),
        };
    }

    let attempt_number = input.failed_attempts.saturating_add(1);
    match &input.reservation_state {
        RolloutReservationState::Missing => {
            let _ = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Missing,
            );
            Ok(FinalizerCleanupDecision::ReserveBeforeCleanup {
                plan,
                publication_intent,
                reservation,
                binding,
                attempt_number,
            })
        }
        RolloutReservationState::ConfirmedCurrent => {
            let dispatch = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Durable(reservation),
            )?;
            Ok(FinalizerCleanupDecision::ExecuteCleanup {
                plan,
                reservation,
                binding,
                dispatch,
                attempt_number,
            })
        }
        RolloutReservationState::ForeignAttempt {
            foreign_attempt_key,
        } => {
            if !bounded_line(foreign_attempt_key, MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutReconcileError::InvalidInput("foreign_attempt_key"));
            }
            let foreign_id = derive_rollout_identity(
                FINALIZER_ATTEMPT_DOMAIN,
                &[
                    input.attempt_id.as_bytes(),
                    key_bytes,
                    foreign_attempt_key.as_bytes(),
                ],
            )?;
            let foreign_res = reserve_attempt(&plan, operation.idempotency_identity(), foreign_id)?;
            let dispatch = admit_dispatch(
                &plan,
                &current_facts,
                reservation,
                ReservationObservation::Foreign(foreign_res),
            )?;
            Ok(FinalizerCleanupDecision::ExecuteCleanup {
                plan,
                reservation,
                binding,
                dispatch,
                attempt_number,
            })
        }
    }
}

/// Host node with explicit prerequisite rollout ordering edges.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RolloutWaveNode {
    pub machine: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// Deterministic validation failure for dependency-ordered rollout waves.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutWaveError {
    GraphTooLarge,
    TooManyDependencies { machine: String },
    InvalidHost { machine: String },
    DuplicateHost { machine: String },
    UnknownDependency { machine: String, dependency: String },
    CyclicDependency { hosts: Vec<String> },
}

impl fmt::Display for RolloutWaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GraphTooLarge => write!(
                f,
                "rollout wave graph exceeds {MAX_ROLLOUT_WAVE_HOSTS} hosts"
            ),
            Self::TooManyDependencies { machine } => write!(
                f,
                "rollout host {machine} exceeds {MAX_ROLLOUT_HOST_DEPS} dependencies"
            ),
            Self::InvalidHost { machine } => write!(f, "invalid rollout host label: {machine:?}"),
            Self::DuplicateHost { machine } => write!(f, "duplicate rollout host: {machine}"),
            Self::UnknownDependency {
                machine,
                dependency,
            } => write!(
                f,
                "rollout host {machine} depends on unknown host {dependency}"
            ),
            Self::CyclicDependency { hosts } => {
                write!(f, "cyclic rollout dependency across hosts: {hosts:?}")
            }
        }
    }
}

impl core::error::Error for RolloutWaveError {}

/// Ordered rollout waves plus the next bounded [`DriftReconcilePlan`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OrderedRolloutWavePlan {
    pub waves: Vec<Vec<String>>,
    pub blocked_hosts: Vec<String>,
    pub next_plan: DriftReconcilePlan,
}

// r[impl kiln.eco.core.execution_graph.cycle]
/// Compute deterministic topological rollout waves from host ordering edges,
/// failing closed on cycles, duplicates, unknown dependencies, or graph bounds
/// without emitting partial waves.
///
/// # Errors
/// Returns [`RolloutWaveError`] if validation or cycle detection fails.
pub fn compute_rollout_waves(
    nodes: &[RolloutWaveNode],
) -> Result<Vec<Vec<String>>, RolloutWaveError> {
    if nodes.len() > MAX_ROLLOUT_WAVE_HOSTS {
        return Err(RolloutWaveError::GraphTooLarge);
    }

    let mut deps_by_host: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in nodes {
        if !bounded_line(&node.machine, MAX_ROLLOUT_TEXT_BYTES) {
            return Err(RolloutWaveError::InvalidHost {
                machine: node.machine.clone(),
            });
        }
        if node.depends_on.len() > MAX_ROLLOUT_HOST_DEPS {
            return Err(RolloutWaveError::TooManyDependencies {
                machine: node.machine.clone(),
            });
        }
        if deps_by_host.contains_key(&node.machine) {
            return Err(RolloutWaveError::DuplicateHost {
                machine: node.machine.clone(),
            });
        }
        let mut dep_set = BTreeSet::new();
        for dep in &node.depends_on {
            if !bounded_line(dep, MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutWaveError::InvalidHost {
                    machine: dep.clone(),
                });
            }
            dep_set.insert(dep.clone());
        }
        deps_by_host.insert(node.machine.clone(), dep_set);
    }

    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    for (host, deps) in &deps_by_host {
        in_degree.insert(host.clone(), deps.len());
        for dep in deps {
            if !deps_by_host.contains_key(dep) {
                return Err(RolloutWaveError::UnknownDependency {
                    machine: host.clone(),
                    dependency: dep.clone(),
                });
            }
            if dep == host {
                return Err(RolloutWaveError::CyclicDependency {
                    hosts: alloc::vec![host.clone()],
                });
            }
            dependents
                .entry(dep.clone())
                .or_default()
                .push(host.clone());
        }
    }

    let mut waves: Vec<Vec<String>> = Vec::new();
    let mut scheduled: usize = 0;

    loop {
        let ready: Vec<String> = in_degree
            .iter()
            .filter(|&(_, deg)| *deg == 0)
            .map(|(host, _)| host.clone())
            .collect();
        if ready.is_empty() {
            break;
        }
        for host in &ready {
            in_degree.remove(host);
            if let Some(children) = dependents.get(host) {
                for child in children {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                    }
                }
            }
        }
        scheduled = scheduled.saturating_add(ready.len());
        waves.push(ready);
    }

    if scheduled != deps_by_host.len() {
        let cycle_hosts: Vec<String> = in_degree.keys().cloned().collect();
        return Err(RolloutWaveError::CyclicDependency { hosts: cycle_hosts });
    }

    Ok(waves)
}

// r[impl kiln.eco.core.execution_graph.waves]
/// Plan the next bounded rolling deployment wave while enforcing host ordering
/// edges, concurrency caps, `FleetDisruptionBudget` quorum, and halt-on-degraded gates.
///
/// A drifted host is held in `blocked_hosts` until every host in its `depends_on`
/// list is classified `InSync`.
///
/// # Errors
/// Returns [`RolloutWaveError`] if the dependency topology is invalid or cyclic.
pub fn plan_ordered_rollout_waves(
    nodes: &[RolloutWaveNode],
    hosts: &[HostReconcileInput],
    budgets: &[FleetDisruptionBudget],
    policy: &RolloutPolicy,
    now_ms: u64,
) -> Result<OrderedRolloutWavePlan, RolloutWaveError> {
    let waves = compute_rollout_waves(nodes)?;
    let dep_map: BTreeMap<&str, Vec<&str>> = nodes
        .iter()
        .map(|node| {
            (
                node.machine.as_str(),
                node.depends_on.iter().map(String::as_str).collect(),
            )
        })
        .collect();

    let baseline = plan_drift_reconcile(hosts, budgets, policy, now_ms);
    if policy.halt_on_any_degraded && !baseline.degraded_hosts.is_empty() {
        return Ok(OrderedRolloutWavePlan {
            waves,
            blocked_hosts: Vec::new(),
            next_plan: baseline,
        });
    }

    let in_sync_set: BTreeSet<&str> = baseline.in_sync_hosts.iter().map(String::as_str).collect();
    let drifted_set: BTreeSet<&str> = baseline.drifted_hosts.iter().map(String::as_str).collect();

    let mut blocked_set: BTreeSet<String> = BTreeSet::new();
    for host in &baseline.drifted_hosts {
        if let Some(deps) = dep_map.get(host.as_str())
            && deps.iter().any(|dep| !in_sync_set.contains(dep))
        {
            blocked_set.insert(host.clone());
        }
    }

    let gated_hosts: Vec<HostReconcileInput> = hosts
        .iter()
        .map(|host| {
            if blocked_set.contains(&host.machine) && drifted_set.contains(host.machine.as_str()) {
                let mut masked = host.clone();
                masked.spec = None;
                masked
            } else {
                host.clone()
            }
        })
        .collect();

    let mut next_plan = plan_drift_reconcile(&gated_hosts, budgets, policy, now_ms);
    next_plan.in_sync_hosts = baseline.in_sync_hosts;
    next_plan.drifted_hosts = baseline.drifted_hosts;
    next_plan.degraded_hosts = baseline.degraded_hosts;
    next_plan.unknown_hosts = baseline.unknown_hosts;

    Ok(OrderedRolloutWavePlan {
        waves,
        blocked_hosts: blocked_set.into_iter().collect(),
        next_plan,
    })
}

#[cfg(test)]
#[path = "reconciler_tests.rs"]
mod tests;

#[cfg(test)]
mod phase2_tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;
    use crate::fleet::drift::{ConditionStatus, MachineCondition, MachineConditionKind};

    const TEST_NOW_MS: u64 = 1_800_000_000_000;

    fn make_drifted(machine: &str) -> HostReconcileInput {
        HostReconcileInput {
            machine: machine.to_string(),
            spec: Some(MachineSpec {
                machine: machine.to_string(),
                target_rev: "rev-2".to_string(),
                target_flake_ref: alloc::format!("github:OnixResearch/onix-core#{machine}"),
                spec_generation: 2,
                updated_ms: TEST_NOW_MS.saturating_sub(5_000),
            }),
            status: Some(MachineObservedStatus {
                machine: machine.to_string(),
                observed_rev: Some("rev-1".to_string()),
                observed_generation: 1,
                system_path: None,
                conditions: vec![MachineCondition {
                    kind: MachineConditionKind::Ready,
                    status: ConditionStatus::True,
                    observed_generation: 1,
                    reason: "ready".to_string(),
                    updated_ms: TEST_NOW_MS.saturating_sub(1_000),
                }],
                reported_ms: TEST_NOW_MS,
            }),
            cordon: None,
            active_attempts: 0,
            system_claim_held: false,
        }
    }

    fn make_in_sync(machine: &str) -> HostReconcileInput {
        HostReconcileInput {
            machine: machine.to_string(),
            spec: Some(MachineSpec {
                machine: machine.to_string(),
                target_rev: "rev-2".to_string(),
                target_flake_ref: alloc::format!("github:OnixResearch/onix-core#{machine}"),
                spec_generation: 2,
                updated_ms: TEST_NOW_MS.saturating_sub(5_000),
            }),
            status: Some(MachineObservedStatus {
                machine: machine.to_string(),
                observed_rev: Some("rev-2".to_string()),
                observed_generation: 2,
                system_path: None,
                conditions: vec![MachineCondition {
                    kind: MachineConditionKind::Ready,
                    status: ConditionStatus::True,
                    observed_generation: 2,
                    reason: "ready".to_string(),
                    updated_ms: TEST_NOW_MS.saturating_sub(1_000),
                }],
                reported_ms: TEST_NOW_MS,
            }),
            cordon: None,
            active_attempts: 0,
            system_claim_held: false,
        }
    }

    #[test]
    fn check_rollout_freshness_detects_revision_desired_and_policy_drift()
    -> Result<(), RolloutReconcileError> {
        let planned = plan_reserve_before_deploy(&RolloutReserveInput {
            machine: "aspen1".to_string(),
            target_rev: "rev-new".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
            spec_generation: 5,
            observed_revision: 10,
            current_revision: 10,
            prior_rev: "rev-old".to_string(),
            attempt_key: "attempt-1".to_string(),
            reservation_state: RolloutReservationState::Missing,
        })?;

        assert_eq!(
            check_rollout_freshness(
                &planned.plan,
                10,
                planned.desired_state_identity,
                planned.policy_identity,
            ),
            Ok(())
        );
        assert_eq!(
            check_rollout_freshness(
                &planned.plan,
                11,
                planned.desired_state_identity,
                planned.policy_identity,
            ),
            Err(FreshnessError::Revision)
        );
        assert_eq!(
            check_rollout_freshness(
                &planned.plan,
                10,
                planned.policy_identity,
                planned.policy_identity,
            ),
            Err(FreshnessError::DesiredState)
        );
        assert_eq!(
            check_rollout_freshness(
                &planned.plan,
                10,
                planned.desired_state_identity,
                planned.desired_state_identity,
            ),
            Err(FreshnessError::Policy)
        );
        Ok(())
    }

    // r[verify kiln.eco.core.reconciliation.backoff]
    #[test]
    fn finalizer_cleanup_transition_bounds_backoff_handles_uncertain_and_escalates()
    -> Result<(), RolloutReconcileError> {
        let policy = FinalizerBackoffPolicy::default();

        // 1. After 2 failures, delay is 10_000ms (capped <= DEFAULT_CLEANUP_MAX_BACKOFF_MS).
        let wait_input = FinalizerCleanupInput {
            attempt_id: "att-42".to_string(),
            key: FinalizerKey::ClaimReleased,
            failed_attempts: 2,
            last_attempt_ms: TEST_NOW_MS.saturating_sub(4_000),
            now_ms: TEST_NOW_MS,
            observed_revision: 7,
            current_revision: 7,
            cleanup_attempt_key: "cleanup-3".to_string(),
            reservation_state: RolloutReservationState::Missing,
            commit_observation: None,
            read_back_observation: None,
            terminal_observation: None,
        };
        let wait_decision = plan_finalizer_cleanup_transition(&wait_input, &policy)?;
        assert_eq!(
            wait_decision,
            FinalizerCleanupDecision::WaitBackoff {
                attempt_id: "att-42".to_string(),
                key: FinalizerKey::ClaimReleased,
                delay_ms: 10_000,
                retry_at_ms: TEST_NOW_MS.saturating_add(6_000),
            }
        );

        // 2. Once backoff elapses, missing reservation requires ReserveBeforeCleanup, then ConfirmedCurrent executes.
        let mut ready_input = wait_input.clone();
        ready_input.now_ms = TEST_NOW_MS.saturating_add(6_000);
        let reserved = plan_finalizer_cleanup_transition(&ready_input, &policy)?;
        let binding = match reserved {
            FinalizerCleanupDecision::ReserveBeforeCleanup {
                binding,
                attempt_number,
                ..
            } => {
                assert_eq!(attempt_number, 3);
                binding
            }
            other => {
                assert_eq!(format!("{other:?}"), "ReserveBeforeCleanup");
                return Err(RolloutReconcileError::InvalidInput("unexpected"));
            }
        };

        ready_input.reservation_state = RolloutReservationState::ConfirmedCurrent;
        let exec = plan_finalizer_cleanup_transition(&ready_input, &policy)?;
        assert!(matches!(
            exec,
            FinalizerCleanupDecision::ExecuteCleanup {
                attempt_number: 3,
                ..
            }
        ));

        // 3. Uncertain commit enters ReconcileOnly without issuing duplicate cleanup.
        ready_input.commit_observation = Some(CommitObservation::OutcomeUnknown);
        let uncertain = plan_finalizer_cleanup_transition(&ready_input, &policy)?;
        assert!(matches!(
            uncertain,
            FinalizerCleanupDecision::ReconcileOnly {
                reopen_intent: Some(_),
                ..
            }
        ));

        // 4. Applied commit + Succeeded receipt settles cleanly.
        ready_input.commit_observation = Some(CommitObservation::Applied(binding));
        ready_input.terminal_observation = Some(RolloutEffectAck::Succeeded {
            receipt: "claim-released-ok".to_string(),
        });
        let settled = plan_finalizer_cleanup_transition(&ready_input, &policy)?;
        assert!(matches!(
            settled,
            FinalizerCleanupDecision::Settled {
                terminal: EffectTerminal::Succeeded(_),
                ..
            }
        ));

        // 5. High failure count still caps delay at DEFAULT_CLEANUP_MAX_BACKOFF_MS (300_000 ms).
        let high_cap_policy = FinalizerBackoffPolicy {
            max_attempts: 20,
            ..FinalizerBackoffPolicy::default()
        };
        assert_eq!(
            finalizer_backoff_ms(&high_cap_policy, 12),
            DEFAULT_CLEANUP_MAX_BACKOFF_MS
        );

        // 6. Reaching DEFAULT_MAX_CLEANUP_ATTEMPTS escalates to stuck immediately.
        let mut cap_input = wait_input;
        cap_input.failed_attempts = DEFAULT_MAX_CLEANUP_ATTEMPTS;
        let escalated = plan_finalizer_cleanup_transition(&cap_input, &policy)?;
        assert!(matches!(
            escalated,
            FinalizerCleanupDecision::EscalateStuck {
                attempts,
                ..
            } if attempts == DEFAULT_MAX_CLEANUP_ATTEMPTS
        ));
        Ok(())
    }

    // r[verify kiln.eco.core.execution_graph.cycle]
    // r[verify kiln.eco.core.execution_graph.waves]
    #[test]
    fn ordered_rollout_waves_reject_cycles_and_enforce_edges_concurrency_and_degraded_halt()
    -> Result<(), RolloutWaveError> {
        // Negative: cycle A -> B -> A fails closed with zero partial waves.
        let cyclic = vec![
            RolloutWaveNode {
                machine: "aspen1".to_string(),
                depends_on: vec!["aspen3".to_string()],
            },
            RolloutWaveNode {
                machine: "aspen3".to_string(),
                depends_on: vec!["aspen1".to_string()],
            },
        ];
        assert_eq!(
            compute_rollout_waves(&cyclic),
            Err(RolloutWaveError::CyclicDependency {
                hosts: vec!["aspen1".to_string(), "aspen3".to_string()],
            })
        );

        // Negative: unknown dependency fails closed.
        let unknown_dep = vec![RolloutWaveNode {
            machine: "aspen1".to_string(),
            depends_on: vec!["ghost-host".to_string()],
        }];
        assert_eq!(
            compute_rollout_waves(&unknown_dep),
            Err(RolloutWaveError::UnknownDependency {
                machine: "aspen1".to_string(),
                dependency: "ghost-host".to_string(),
            })
        );

        // Positive: 4 drifted hosts with ordering edges + max_concurrent_rollouts = 1.
        let dag = vec![
            RolloutWaveNode {
                machine: "canary".to_string(),
                depends_on: vec![],
            },
            RolloutWaveNode {
                machine: "aspen1".to_string(),
                depends_on: vec!["canary".to_string()],
            },
            RolloutWaveNode {
                machine: "aspen3".to_string(),
                depends_on: vec!["canary".to_string()],
            },
            RolloutWaveNode {
                machine: "desktop".to_string(),
                depends_on: vec!["aspen1".to_string(), "aspen3".to_string()],
            },
        ];
        let hosts = vec![
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            make_drifted("canary"),
        ];
        let policy = RolloutPolicy::default();
        let wave1 = plan_ordered_rollout_waves(&dag, &hosts, &[], &policy, TEST_NOW_MS)?;
        assert_eq!(
            wave1.waves,
            vec![
                vec!["canary".to_string()],
                vec!["aspen1".to_string(), "aspen3".to_string()],
                vec!["desktop".to_string()],
            ]
        );
        assert_eq!(
            wave1.blocked_hosts,
            vec![
                "aspen1".to_string(),
                "aspen3".to_string(),
                "desktop".to_string(),
            ]
        );
        assert_eq!(
            wave1.next_plan.actions,
            vec![DriftReconcileAction::AcquireDeployClaim {
                machine: "canary".to_string(),
                target_rev: "rev-2".to_string(),
                spec_generation: 2,
            }]
        );

        // Once canary is InSync, aspen1 and aspen3 unblock, and max_concurrent_rollouts=1 schedules only aspen1.
        let hosts_wave2 = vec![
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            make_in_sync("canary"),
        ];
        let wave2 = plan_ordered_rollout_waves(&dag, &hosts_wave2, &[], &policy, TEST_NOW_MS)?;
        assert_eq!(wave2.blocked_hosts, vec!["desktop".to_string()]);
        assert_eq!(
            wave2.next_plan.actions,
            vec![DriftReconcileAction::AcquireDeployClaim {
                machine: "aspen1".to_string(),
                target_rev: "rev-2".to_string(),
                spec_generation: 2,
            }]
        );

        // Any degraded host halts subsequent waves immediately.
        let mut degraded_canary = make_in_sync("canary");
        if let Some(status) = degraded_canary.status.as_mut() {
            status.conditions.push(MachineCondition {
                kind: MachineConditionKind::Degraded,
                status: ConditionStatus::True,
                observed_generation: 2,
                reason: "deploy-guard-failed".to_string(),
                updated_ms: TEST_NOW_MS,
            });
        }
        let hosts_degraded = vec![
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            degraded_canary,
        ];
        let halted = plan_ordered_rollout_waves(&dag, &hosts_degraded, &[], &policy, TEST_NOW_MS)?;
        assert_eq!(
            halted.next_plan.actions,
            vec![DriftReconcileAction::HaltRollout {
                reason: RolloutHaltReason::DegradedHosts {
                    hosts: vec!["canary".to_string()],
                },
            }]
        );
        Ok(())
    }
}
