//! Simulated world state, configuration, reporting, and global safety invariant oracle.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_fleet_core::claims::{FleetClaim, FleetClaimRegistry};
use kiln_fleet_core::drift::{
    ConditionStatus, DEFAULT_STATUS_STALE_AFTER_MS, MachineConditionKind, MachineDriftState,
    MachineObservedStatus, MachineSpec, classify_machine_drift,
};
use kiln_fleet_core::finalizers::{AttemptLifecyclePhase, FinalizerState};
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint, PauseState};
use kiln_fleet_core::scope::overlaps;
use kiln_fleet_core::watch::WatchRing;
use serde::{Deserialize, Serialize};

/// Fixed deterministic virtual epoch (`2027-01-15T00:00:00Z` in milliseconds).
pub const SIM_EPOCH_MS: u64 = 1_800_000_000_000;
/// Default maximum virtual clock advance per simulation step (2 minutes).
pub const DEFAULT_MAX_STEP_ADVANCE_MS: u64 = 120_000;
/// Default bounded watch ring capacity used by [`SimConfig::default`].
pub const DEFAULT_WATCH_RING_CAPACITY: usize = 64;
/// Default `max_unavailable` guardrail for [`SimConfig::default`].
pub const DEFAULT_FDB_MAX_UNAVAILABLE: usize = 1;
/// Default step count for [`SimConfig::default`].
pub const DEFAULT_SIM_STEPS: usize = 400;
/// Default seed used by [`SimConfig::default`].
pub const DEFAULT_SIM_SEED: u64 = 0x5EED_CAFE_0001;

/// Configuration for a deterministic simulation run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SimConfig {
    pub seed: u64,
    pub steps: usize,
    pub hosts: Vec<String>,
    pub initial_time_ms: u64,
    pub max_step_advance_ms: u64,
    pub watch_ring_capacity: usize,
    pub fdb_max_unavailable: usize,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            seed: DEFAULT_SIM_SEED,
            steps: DEFAULT_SIM_STEPS,
            hosts: vec![
                String::from("aspen1"),
                String::from("aspen2"),
                String::from("aspen3"),
                String::from("aspen4"),
            ],
            initial_time_ms: SIM_EPOCH_MS,
            max_step_advance_ms: DEFAULT_MAX_STEP_ADVANCE_MS,
            watch_ring_capacity: DEFAULT_WATCH_RING_CAPACITY,
            fdb_max_unavailable: DEFAULT_FDB_MAX_UNAVAILABLE,
        }
    }
}

/// Adversarial fault-injection toggles for chaos simulation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SimFaults {
    pub stale_fences: bool,
    pub host_degradation: bool,
    pub clock_jumps_and_expiry: bool,
    pub fdb_quorum_saturation: bool,
    pub forced_overrides: bool,
    pub ring_eviction_pressure: bool,
    pub finalizer_retries_and_force_clear: bool,
}

impl Default for SimFaults {
    fn default() -> Self {
        Self::all()
    }
}

impl SimFaults {
    /// Enable every adversarial fault injection mode.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            stale_fences: true,
            host_degradation: true,
            clock_jumps_and_expiry: true,
            fdb_quorum_saturation: true,
            forced_overrides: true,
            ring_eviction_pressure: true,
            finalizer_retries_and_force_clear: true,
        }
    }

    /// Disable all adversarial fault injection modes (nominal execution only).
    #[must_use]
    pub const fn none() -> Self {
        Self {
            stale_fences: false,
            host_degradation: false,
            clock_jumps_and_expiry: false,
            fdb_quorum_saturation: false,
            forced_overrides: false,
            ring_eviction_pressure: false,
            finalizer_retries_and_force_clear: false,
        }
    }
}

/// Complete in-memory state of the simulated fleet control plane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SimWorld {
    pub claims: FleetClaimRegistry,
    pub specs: BTreeMap<String, MachineSpec>,
    pub observed: BTreeMap<String, MachineObservedStatus>,
    pub pauses: BTreeMap<String, PauseState>,
    pub taints: BTreeMap<String, Vec<MachineTaint>>,
    pub budgets: Vec<FleetDisruptionBudget>,
    pub finalizers: BTreeMap<String, FinalizerState>,
    pub watch: WatchRing,
    pub now_ms: u64,
    pub hosts: Vec<String>,
    pub seed: u64,
    pub steps_executed: usize,
    pub claims_granted: u64,
    pub claims_denied: u64,
    pub pauses_applied: u64,
    pub pauses_denied_fdb: u64,
    pub drift_transitions: u64,
    pub finalizers_completed: u64,
    pub finalizers_force_cleared: u64,
    pub watch_events_emitted: u64,
    pub watch_too_old_resyncs: u64,
    pub invariants_checked: u64,
    pub last_spec_generations: BTreeMap<String, u64>,
    pub last_watch_head_rv: u64,
    pub forced_pauses: BTreeSet<String>,
    pub last_drift_states: BTreeMap<String, MachineDriftState>,
    pub fast_follower_cursor_rv: u64,
    pub slow_follower_cursor_rv: u64,
}

impl SimWorld {
    /// Construct a fresh deterministic simulation world from `config`.
    #[must_use]
    pub fn new(config: &SimConfig) -> Self {
        let mut pauses = BTreeMap::new();
        for host in &config.hosts {
            pauses.insert(host.clone(), PauseState::Active);
        }

        let budgets = if config.hosts.is_empty() {
            Vec::new()
        } else {
            vec![FleetDisruptionBudget {
                name: String::from("fleet-quorum"),
                hosts: config.hosts.clone(),
                max_unavailable: config.fdb_max_unavailable,
            }]
        };

        Self {
            claims: FleetClaimRegistry::default(),
            specs: BTreeMap::new(),
            observed: BTreeMap::new(),
            pauses,
            taints: BTreeMap::new(),
            budgets,
            finalizers: BTreeMap::new(),
            watch: WatchRing::new(config.watch_ring_capacity),
            now_ms: config.initial_time_ms,
            hosts: config.hosts.clone(),
            seed: config.seed,
            steps_executed: 0,
            claims_granted: 0,
            claims_denied: 0,
            pauses_applied: 0,
            pauses_denied_fdb: 0,
            drift_transitions: 0,
            finalizers_completed: 0,
            finalizers_force_cleared: 0,
            watch_events_emitted: 0,
            watch_too_old_resyncs: 0,
            invariants_checked: 0,
            last_spec_generations: BTreeMap::new(),
            last_watch_head_rv: 0,
            forced_pauses: BTreeSet::new(),
            last_drift_states: BTreeMap::new(),
            fast_follower_cursor_rv: 0,
            slow_follower_cursor_rv: 0,
        }
    }

    /// Snapshot the current summary report including deterministic BLAKE3 digest.
    #[must_use]
    pub fn report(&self) -> SimReport {
        SimReport {
            seed: self.seed,
            steps_executed: self.steps_executed,
            claims_granted: self.claims_granted,
            claims_denied: self.claims_denied,
            pauses_applied: self.pauses_applied,
            pauses_denied_fdb: self.pauses_denied_fdb,
            drift_transitions: self.drift_transitions,
            finalizers_completed: self.finalizers_completed,
            finalizers_force_cleared: self.finalizers_force_cleared,
            watch_events_emitted: self.watch_events_emitted,
            invariants_checked: self.invariants_checked,
            final_digest_hex: compute_world_digest_hex(self),
        }
    }
}

/// Deterministic summary emitted when a simulation completes without invariant violations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SimReport {
    pub seed: u64,
    pub steps_executed: usize,
    pub claims_granted: u64,
    pub claims_denied: u64,
    pub pauses_applied: u64,
    pub pauses_denied_fdb: u64,
    pub drift_transitions: u64,
    pub finalizers_completed: u64,
    pub finalizers_force_cleared: u64,
    pub watch_events_emitted: u64,
    pub invariants_checked: u64,
    pub final_digest_hex: String,
}

/// Named global safety invariant verified after every simulation step.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvariantKind {
    OverlappingOpenClaims,
    NonMonotonicSpecGeneration,
    NonMonotonicWatchHeadRv,
    DegradedHostClassifiedInSync,
    DisruptionBudgetViolated,
    TerminalFinalizerWithPendingKeys,
    WatchSequenceNotStrictlyIncreasing,
}

impl fmt::Display for InvariantKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::OverlappingOpenClaims => "overlapping_open_claims",
            Self::NonMonotonicSpecGeneration => "non_monotonic_spec_generation",
            Self::NonMonotonicWatchHeadRv => "non_monotonic_watch_head_rv",
            Self::DegradedHostClassifiedInSync => "degraded_host_classified_in_sync",
            Self::DisruptionBudgetViolated => "disruption_budget_violated",
            Self::TerminalFinalizerWithPendingKeys => "terminal_finalizer_with_pending_keys",
            Self::WatchSequenceNotStrictlyIncreasing => "watch_sequence_not_strictly_increasing",
        };
        f.write_str(label)
    }
}

/// Structured failure report emitted when [`check_invariants`] detects a safety breach.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InvariantViolation {
    pub seed: u64,
    pub step: usize,
    pub now_ms: u64,
    pub invariant: InvariantKind,
    pub detail: String,
}

impl InvariantViolation {
    /// Return the canonical [`crate::rng::ReproSeed`] for replaying this failure.
    #[must_use]
    pub const fn repro_seed(&self) -> crate::rng::ReproSeed {
        crate::rng::ReproSeed::new(self.seed)
    }

    /// Return the one-line `REPRO_SEED=0x...` token for this failure.
    #[must_use]
    pub fn replay_token(&self) -> String {
        self.repro_seed().format_replay_token()
    }
}

impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::fixture::fmt_invariant_violation(
            f,
            &crate::fixture::InvariantViolationView {
                label: "invariant",
                invariant: &self.invariant,
                step: self.step,
                seed: self.seed,
                now_ms: self.now_ms,
                replay_token: &self.replay_token(),
                detail: &self.detail,
            },
        )
    }
}

impl std::error::Error for InvariantViolation {}

fn violation(world: &SimWorld, invariant: InvariantKind, detail: String) -> InvariantViolation {
    InvariantViolation {
        seed: world.seed,
        step: world.steps_executed,
        now_ms: world.now_ms,
        invariant,
        detail,
    }
}

/// Returns `true` when `status` carries an active degradation or failed-smoke condition.
#[must_use]
pub fn has_degraded_condition(status: &MachineObservedStatus) -> bool {
    status.conditions.iter().any(|cond| {
        (cond.kind == MachineConditionKind::Degraded && cond.status == ConditionStatus::True)
            || (cond.kind == MachineConditionKind::SmokePassed
                && cond.status == ConditionStatus::False)
    })
}

/// Verify all 6 global fleet safety invariants on `world`.
///
/// # Errors
/// Returns [`InvariantViolation`] identifying the exact breached invariant, seed, step,
/// virtual timestamp, and diagnostic detail.
pub fn check_invariants(world: &SimWorld) -> Result<(), InvariantViolation> {
    // 1. Zero overlapping open claims in FleetClaimRegistry at `now_ms`.
    let live: Vec<&FleetClaim> = world.claims.live(world.now_ms).collect();
    for (idx, left) in live.iter().enumerate() {
        for right in live.iter().skip(idx + 1) {
            if overlaps(&left.scope, &right.scope) {
                return Err(violation(
                    world,
                    InvariantKind::OverlappingOpenClaims,
                    format!(
                        "live claims {} (fence {}) and {} (fence {}) overlap: '{}' vs '{}'",
                        left.identity.as_str(),
                        left.fence,
                        right.identity.as_str(),
                        right.fence,
                        left.scope.text(),
                        right.scope.text()
                    ),
                ));
            }
        }
    }

    // 2. Monotonic `spec_generation` and monotonic `watch.head_rv()`.
    for (host, prev_gen) in &world.last_spec_generations {
        let Some(spec) = world.specs.get(host) else {
            return Err(violation(
                world,
                InvariantKind::NonMonotonicSpecGeneration,
                format!(
                    "machine spec for '{host}' disappeared after reaching generation {prev_gen}"
                ),
            ));
        };
        if spec.spec_generation < *prev_gen {
            return Err(violation(
                world,
                InvariantKind::NonMonotonicSpecGeneration,
                format!(
                    "machine '{host}' spec_generation regressed from {prev_gen} to {}",
                    spec.spec_generation
                ),
            ));
        }
    }

    if world.watch.head_rv() < world.last_watch_head_rv {
        return Err(violation(
            world,
            InvariantKind::NonMonotonicWatchHeadRv,
            format!(
                "watch head_rv regressed from {} to {}",
                world.last_watch_head_rv,
                world.watch.head_rv()
            ),
        ));
    }

    // 3. No `Degraded` host classified as `InSync`.
    for (host, obs) in &world.observed {
        if has_degraded_condition(obs) {
            let drift = classify_machine_drift(
                world.specs.get(host),
                Some(obs),
                DEFAULT_STATUS_STALE_AFTER_MS,
                world.now_ms,
            );
            if matches!(drift, MachineDriftState::InSync { .. }) {
                return Err(violation(
                    world,
                    InvariantKind::DegradedHostClassifiedInSync,
                    format!("degraded host '{host}' was classified as InSync"),
                ));
            }
        }
    }

    // 4. No non-forced pause ever violates the active `FleetDisruptionBudget`.
    for budget in &world.budgets {
        let mut seen = BTreeSet::new();
        let mut non_forced_paused = Vec::new();
        for host in &budget.hosts {
            if !seen.insert(host.as_str()) {
                continue;
            }
            let is_paused = matches!(world.pauses.get(host), Some(PauseState::Paused { .. }));
            let is_forced = world.forced_pauses.contains(host.as_str());
            if is_paused && !is_forced {
                non_forced_paused.push(host.clone());
            }
        }
        if non_forced_paused.len() > budget.max_unavailable {
            return Err(violation(
                world,
                InvariantKind::DisruptionBudgetViolated,
                format!(
                    "budget '{}' exceeded: {} non-forced paused hosts ({:?}) > max_unavailable {}",
                    budget.name,
                    non_forced_paused.len(),
                    non_forced_paused,
                    budget.max_unavailable
                ),
            ));
        }
    }

    // 5. No `FinalizerState` transitions to `Terminal` with uncompleted pending keys
    //    unless `force_cleared == true`.
    for (attempt_id, state) in &world.finalizers {
        if let AttemptLifecyclePhase::Terminal { force_cleared, .. } = state.phase
            && !state.pending.is_empty()
            && !force_cleared
        {
            return Err(violation(
                world,
                InvariantKind::TerminalFinalizerWithPendingKeys,
                format!(
                    "attempt '{attempt_id}' entered Terminal with force_cleared=false while pending={:?}",
                    state.pending
                ),
            ));
        }
    }

    // 6. `watch_since` from valid cursor returns strictly increasing `rv` sequence.
    let valid_cursor = world
        .watch
        .oldest_rv()
        .map_or(0, |oldest| oldest.saturating_sub(1));
    let events = world.watch.watch_since(valid_cursor).map_err(|err| {
        violation(
            world,
            InvariantKind::WatchSequenceNotStrictlyIncreasing,
            format!("watch_since({valid_cursor}) failed unexpectedly: {err}"),
        )
    })?;

    let mut prev_rv: Option<u64> = None;
    for event in &events {
        if event.rv <= valid_cursor {
            return Err(violation(
                world,
                InvariantKind::WatchSequenceNotStrictlyIncreasing,
                format!(
                    "watch_since({valid_cursor}) returned event with rv {} <= cursor",
                    event.rv
                ),
            ));
        }
        if let Some(prev) = prev_rv
            && event.rv <= prev
        {
            return Err(violation(
                world,
                InvariantKind::WatchSequenceNotStrictlyIncreasing,
                format!(
                    "watch_since({valid_cursor}) returned non-increasing rv {} after {prev}",
                    event.rv
                ),
            ));
        }
        prev_rv = Some(event.rv);
    }
    if let Some(last) = events.last()
        && last.rv != world.watch.head_rv()
    {
        return Err(violation(
            world,
            InvariantKind::WatchSequenceNotStrictlyIncreasing,
            format!(
                "watch_since({valid_cursor}) ended at rv {} != head_rv {}",
                last.rv,
                world.watch.head_rv()
            ),
        ));
    }

    Ok(())
}

/// Compute a deterministic BLAKE3 hex digest over the world state and summary counters.
#[must_use]
pub fn compute_world_digest_hex(world: &SimWorld) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.world.v1");
    hasher.update(&world.seed.to_le_bytes());
    hasher.update(&(world.steps_executed as u64).to_le_bytes());
    hasher.update(&world.now_ms.to_le_bytes());
    hasher.update(&world.claims_granted.to_le_bytes());
    hasher.update(&world.claims_denied.to_le_bytes());
    hasher.update(&world.pauses_applied.to_le_bytes());
    hasher.update(&world.pauses_denied_fdb.to_le_bytes());
    hasher.update(&world.drift_transitions.to_le_bytes());
    hasher.update(&world.finalizers_completed.to_le_bytes());
    hasher.update(&world.finalizers_force_cleared.to_le_bytes());
    hasher.update(&world.watch_events_emitted.to_le_bytes());
    hasher.update(&world.watch_too_old_resyncs.to_le_bytes());
    hasher.update(&world.invariants_checked.to_le_bytes());

    hash_json(&mut hasher, &world.claims);
    hash_json(&mut hasher, &world.specs);
    hash_json(&mut hasher, &world.observed);
    hash_json(&mut hasher, &world.pauses);
    hash_json(&mut hasher, &world.taints);
    hash_json(&mut hasher, &world.budgets);
    hash_json(&mut hasher, &world.finalizers);
    hash_json(&mut hasher, &world.watch);
    hash_json(&mut hasher, &world.forced_pauses);

    hasher.finalize().to_hex().to_string()
}

pub(crate) fn hash_json<T: Serialize>(hasher: &mut blake3::Hasher, value: &T) {
    match serde_json::to_vec(value) {
        Ok(bytes) => {
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
        Err(_) => {
            hasher.update(&u64::MAX.to_le_bytes());
        }
    }
}

/// Construct a single-repository, single-actor [`kiln_impl_core::Enrollment`].
#[must_use]
pub fn single_enrollment(repository: &str, actor: &str) -> kiln_impl_core::Enrollment {
    kiln_impl_core::Enrollment {
        repositories: BTreeSet::from([String::from(repository)]),
        actors: BTreeSet::from([String::from(actor)]),
    }
}
