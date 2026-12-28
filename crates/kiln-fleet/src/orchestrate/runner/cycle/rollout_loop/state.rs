//! Pure autonomous rollout state, bounded rings, and snapshot projection.

use super::{
    MAX_ADMITTED_SPECULATIVE_TICKETS, ROLLOUT_TRANSITION_RING_CAPACITY, RolloutLoopSnapshot,
    RolloutTransitionEvent, RolloutTransitionKind, SpeculativeAdmissionMode, SpeculativeWorkTicket,
};

/// Hard bound on retained recent watchdog health-gate evaluation records.
pub const MAX_RETAINED_ROLLOUT_EVALUATIONS: usize = 64;

/// Input supplied to one autonomous speculative-build & watchdog-probe tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolloutTickInput {
    /// Repository identifier (defaults to `onixcomputer/onix-core`).
    pub repo: Option<String>,
    /// Optional `jj` change identifier (defaults to `target_rev`).
    pub change_id: Option<String>,
    /// Target commit revision to plan speculatively (deduped against
    /// [`AutonomousRolloutState::last_speculative_rev`]).
    pub target_rev: Option<String>,
    /// Optional explicit affected hosts. When empty, derived deterministically
    /// from the live hydrated fleet builders filtered by `target_arches`.
    pub affected_hosts: Vec<kiln_fleet_core::speculative_build::AffectedHost>,
    /// Optional target architecture filter (defaults to both `x86_64-linux` and
    /// `aarch64-linux`).
    pub target_arches: Vec<kiln_fleet_core::speculative_build::TargetArch>,
    /// Already-cached `(commit_sha, target_host)` closures in Iroh CAS.
    pub cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    /// Optional CAS publish target override.
    pub default_cas_publish_target: Option<String>,
    /// Optional incoming `onix-watchdog` health probes to evaluate fail-closed.
    pub watchdog_probes: Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe>,
    /// Optional watchdog health-gate policy bounds.
    pub watchdog_policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    /// Optional canary rollout plan to gate against live fleet readiness.
    pub canary_plan: Option<kiln_fleet_core::canary_rollout::RolloutPlan>,
    /// Optional rollout events applied to `canary_plan` under live fleet gating.
    pub canary_events: Vec<kiln_fleet_core::canary_rollout::RolloutEvent>,
}

/// Recorded execution outcome for one watchdog rollout action processed by
/// [`super::run_autonomous_rollout_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutedWatchdogAction {
    pub observed_ms: u64,
    pub host: String,
    pub action: kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    pub host_paused: bool,
    pub host_resumed: bool,
    pub canary_commands: Vec<kiln_fleet_core::canary_rollout::RolloutCommand>,
}

/// Active canary rollout state machine driven by autonomous watchdog probes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCanaryRollout {
    pub machine: kiln_fleet_core::canary_rollout::CanaryRolloutMachine,
    pub fence_epoch: u64,
    pub emitted_commands: Vec<kiln_fleet_core::canary_rollout::RolloutCommand>,
}

/// Bounded revision-dedup and evaluation telemetry owned by [`super::super::Dispatcher`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutonomousRolloutState {
    /// Config gate: disabled by default so default `Dispatcher::tick` loops have
    /// zero unexpected side effects.
    pub enabled: bool,
    /// Work admission policy for [`SpeculativeWorkAdmissionBridge`]
    /// (`DryRunPlanOnly` default; zero external work-queue mutations).
    pub admission_mode: SpeculativeAdmissionMode,
    /// Optional local VCS checkout watched read-only on each enabled
    /// [`super::super::Dispatcher::tick`] for commit head advances.
    pub watched_checkout: Option<std::path::PathBuf>,
    /// Last commit revision already planned speculatively (idempotent per-rev dedup).
    pub last_speculative_rev: Option<String>,
    /// Total enabled autonomous rollout ticks or reconciliation steps executed.
    pub ticks_total: u64,
    /// Timestamp (ms) of the most recent autonomous rollout tick, if any.
    pub last_tick_ms: Option<u64>,
    /// Most recent bounded VCS head revision observed by the rollout loop.
    pub last_observed_head: Option<String>,
    /// Total speculative build plans produced across ticks.
    pub speculative_plans_total: u64,
    /// Total duplicate-revision ticks skipped as clean no-ops.
    pub speculative_dedup_skips_total: u64,
    /// Total speculative work tickets planned across speculative build plans.
    pub work_tickets_planned_total: u64,
    /// Total speculative work tickets durably admitted into `Service`'s Fleet work queue.
    pub work_tickets_admitted_total: u64,
    /// Total speculative work tickets skipped due to per-`(repo, commit_sha, arch)` deduplication.
    pub work_tickets_dedup_skipped_total: u64,
    /// Total fail-closed speculative work admission errors recorded without panicking.
    pub work_tickets_admission_errors_total: u64,
    /// Total fail-closed VCS head observation errors encountered without dispatching.
    pub vcs_watch_errors_total: u64,
    /// Total live-ingested `onix-watchdog` probes drained from `Service`'s inbox.
    pub watchdog_probes_drained_total: u64,
    /// Total `onix-watchdog` probes evaluated across ticks.
    pub watchdog_probes_evaluated_total: u64,
    /// Total `AdvanceNextWave` actions emitted by watchdog evaluation.
    pub watchdog_advances_total: u64,
    /// Total `HoldAndRetry` actions emitted by watchdog evaluation.
    pub watchdog_holds_total: u64,
    /// Total `AutoRollback` actions emitted by watchdog evaluation.
    pub watchdog_rollbacks_total: u64,
    /// Total `AutoRollback` actions actually executed by `run_autonomous_rollout_step`.
    pub watchdog_auto_rollbacks_executed_total: u64,
    /// Total `AdvanceNextWave` actions actually executed by `run_autonomous_rollout_step`.
    pub watchdog_wave_advances_executed_total: u64,
    /// Most recent `WatchdogHealthOutcome` (`"healthy" | "degraded" | "failed"`), if any.
    pub last_watchdog_outcome: Option<String>,
    /// Bounded FIFO history of recent watchdog evaluations.
    pub recent_watchdog_evaluations:
        std::collections::VecDeque<kiln_fleet_core::canary_rollout::WatchdogGateEvaluation>,
    /// Bounded FIFO history of watchdog actions executed by `run_autonomous_rollout_step`.
    pub recent_executed_watchdog_actions: std::collections::VecDeque<ExecutedWatchdogAction>,
    /// Hosts paused by the autonomous rollout loop due to `AutoRollback`.
    pub watchdog_paused_hosts: std::collections::BTreeSet<String>,
    /// Optional active canary rollout state machine stepped by drained watchdog actions.
    pub active_canary_rollout: Option<ActiveCanaryRollout>,
    /// Optional queued tick input consumed on the next enabled `Dispatcher::tick`.
    pub pending_input: Option<RolloutTickInput>,
    /// Last live-policy generation synced into `enabled`, `admission_mode`, and `watched_checkout`.
    pub synced_live_policy_generation: u64,
    /// Bounded FIFO order of deduplicated `"<repo>:<commit_sha>:<arch>"` keys
    /// (capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    admitted_ticket_dedup_order: std::collections::VecDeque<String>,
    /// Membership index mirroring `admitted_ticket_dedup_order` for deterministic O(log N) lookup.
    admitted_ticket_dedup_set: std::collections::BTreeSet<String>,
    /// Bounded FIFO history of recent [`SpeculativeWorkTicket`] entries
    /// (capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    pub(super) recent_work_tickets: std::collections::VecDeque<SpeculativeWorkTicket>,
    /// Total autonomous rollout state transitions recorded across the lifetime
    /// of this rollout loop (monotonically increasing; never resets on eviction).
    pub transitions_total: u64,
    /// Bounded chronological FIFO audit ring of recent rollout transitions
    /// (capped at [`ROLLOUT_TRANSITION_RING_CAPACITY`]).
    recent_transitions: std::collections::VecDeque<RolloutTransitionEvent>,
}

impl AutonomousRolloutState {
    #[must_use]
    pub(in super::super) fn from_live_policy(
        policy: &kiln_fleet_core::live_policy::LivePolicyState,
    ) -> Self {
        Self {
            enabled: policy.autonomous_rollout_enabled,
            admission_mode: policy.speculative_admission_mode,
            watched_checkout: policy
                .autonomous_rollout_checkout
                .as_deref()
                .map(std::path::PathBuf::from),
            synced_live_policy_generation: policy.generation,
            ..Self::default()
        }
    }

    pub(in super::super) fn sync_from_live_policy(
        &mut self,
        policy: &kiln_fleet_core::live_policy::LivePolicyState,
        now_ms: u64,
    ) -> bool {
        if policy.generation != self.synced_live_policy_generation {
            let prev_enabled = self.enabled;
            let prev_mode = self.admission_mode;
            self.enabled = policy.autonomous_rollout_enabled;
            self.admission_mode = policy.speculative_admission_mode;
            self.watched_checkout = policy
                .autonomous_rollout_checkout
                .as_deref()
                .map(std::path::PathBuf::from);
            self.synced_live_policy_generation = policy.generation;
            if self.enabled != prev_enabled || self.admission_mode != prev_mode {
                let detail = format!(
                    "Live policy gen {} synced: autonomous_rollout_enabled={}, speculative_admission_mode={}",
                    policy.generation,
                    self.enabled,
                    self.admission_mode.as_str()
                );
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::PolicyModeSynced,
                    None,
                    None,
                    &detail,
                );
                return true;
            }
        }
        false
    }

    /// Inspect the bounded FIFO history of recent speculative work tickets
    /// (strictly capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    #[must_use]
    pub const fn recent_work_tickets(&self) -> &std::collections::VecDeque<SpeculativeWorkTicket> {
        &self.recent_work_tickets
    }

    /// Inspect the bounded chronological FIFO audit ring of recent rollout
    /// transitions (strictly capped at [`ROLLOUT_TRANSITION_RING_CAPACITY`]).
    #[must_use]
    pub const fn recent_transitions(&self) -> &std::collections::VecDeque<RolloutTransitionEvent> {
        &self.recent_transitions
    }

    /// True if `ticket_key` (`"<repo>:<commit_sha>:<arch>"`) is currently present
    /// in the bounded deduplication ring.
    #[must_use]
    pub fn has_dedup_ticket_key(&self, ticket_key: &str) -> bool {
        self.admitted_ticket_dedup_set.contains(ticket_key)
    }

    /// Current occupancy of the bounded per-`(repo, commit_sha, arch)` deduplication ring.
    #[must_use]
    pub fn dedup_ring_len(&self) -> usize {
        self.admitted_ticket_dedup_order.len()
    }

    /// Build a bounded [`RolloutLoopSnapshot`] for lock-free publication into
    /// [`crate::api::Service`].
    #[must_use]
    pub fn snapshot(&self) -> RolloutLoopSnapshot {
        RolloutLoopSnapshot {
            ticks_total: self.ticks_total,
            last_tick_ms: self.last_tick_ms,
            last_observed_head: self.last_observed_head.clone(),
            speculative_tickets_planned_total: self.work_tickets_planned_total,
            speculative_tickets_admitted_total: self.work_tickets_admitted_total,
            speculative_tickets_deduped_total: self.work_tickets_dedup_skipped_total,
            dedup_ring_len: self.dedup_ring_len(),
            dedup_ring_capacity: MAX_ADMITTED_SPECULATIVE_TICKETS,
            watchdog_probes_drained_total: self.watchdog_probes_drained_total,
            watchdog_advances_total: self.watchdog_advances_total,
            watchdog_rollbacks_total: self.watchdog_rollbacks_total,
            last_watchdog_outcome: self.last_watchdog_outcome.clone(),
            transitions_total: self.transitions_total,
            transition_ring_capacity: ROLLOUT_TRANSITION_RING_CAPACITY,
            recent_transitions: self.recent_transitions.iter().cloned().collect(),
            filtered_since_seq: None,
            cursor_gap_detected: None,
        }
    }

    pub(crate) fn record_transition(
        &mut self,
        observed_ms: u64,
        kind: RolloutTransitionKind,
        host: Option<&str>,
        vcs_head: Option<&str>,
        detail: &str,
    ) {
        let seq = self.transitions_total.saturating_add(1);
        self.transitions_total = seq;
        let bounded_host = host
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                kiln_types::truncate_utf8(
                    value,
                    crate::gateway::core::MAX_ROLLOUT_TRANSITION_HOST_BYTES,
                )
            });
        let bounded_head = vcs_head
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                kiln_types::truncate_utf8(
                    value,
                    crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES,
                )
            });
        let bounded_detail = kiln_types::truncate_utf8(
            detail.trim(),
            crate::gateway::core::MAX_ROLLOUT_TRANSITION_DETAIL_BYTES,
        );
        while self.recent_transitions.len() >= ROLLOUT_TRANSITION_RING_CAPACITY {
            let _ = self.recent_transitions.pop_front();
        }
        self.recent_transitions.push_back(RolloutTransitionEvent {
            seq,
            observed_ms,
            kind,
            host: bounded_host,
            vcs_head: bounded_head,
            detail: bounded_detail,
        });
    }

    pub(super) fn record_observed_head(&mut self, rev: &str, now_ms: u64) {
        let trimmed = rev.trim();
        if trimmed.is_empty() {
            return;
        }
        let bounded = kiln_types::truncate_utf8_str(
            trimmed,
            crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES,
        );
        if self.last_observed_head.as_deref() == Some(bounded) {
            return;
        }
        let previous = self.last_observed_head.replace(bounded.to_owned());
        let detail = match previous {
            Some(prev) => format!("VCS head advanced from {prev} to {bounded}"),
            None => format!("Observed initial VCS head {bounded}"),
        };
        self.record_transition(
            now_ms,
            RolloutTransitionKind::VcsHeadObserved,
            None,
            Some(bounded),
            &detail,
        );
    }

    pub(super) fn insert_dedup_ticket_key(&mut self, ticket_key: String) {
        if self.admitted_ticket_dedup_set.contains(&ticket_key) {
            return;
        }
        while self.admitted_ticket_dedup_order.len() >= MAX_ADMITTED_SPECULATIVE_TICKETS {
            if let Some(evicted) = self.admitted_ticket_dedup_order.pop_front() {
                let _ = self.admitted_ticket_dedup_set.remove(&evicted);
            }
        }
        let _ = self.admitted_ticket_dedup_set.insert(ticket_key.clone());
        self.admitted_ticket_dedup_order.push_back(ticket_key);
    }

    pub(super) fn record_work_ticket(&mut self, ticket: SpeculativeWorkTicket) {
        while self.recent_work_tickets.len() >= MAX_ADMITTED_SPECULATIVE_TICKETS {
            let _ = self.recent_work_tickets.pop_front();
        }
        self.recent_work_tickets.push_back(ticket);
    }

    pub(super) fn record_watchdog_evaluation(
        &mut self,
        evaluation: kiln_fleet_core::canary_rollout::WatchdogGateEvaluation,
        now_ms: u64,
    ) {
        self.watchdog_probes_evaluated_total =
            self.watchdog_probes_evaluated_total.saturating_add(1);
        let outcome_label = match evaluation.outcome {
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Healthy => "healthy",
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Degraded => "degraded",
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Failed => "failed",
        };
        self.last_watchdog_outcome = Some(outcome_label.to_owned());
        match evaluation.action {
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave => {
                self.watchdog_advances_total = self.watchdog_advances_total.saturating_add(1);
                let detail = if evaluation.summary.trim().is_empty() {
                    format!(
                        "Watchdog probe healthy for {}; advancing canary wave",
                        evaluation.host
                    )
                } else {
                    format!(
                        "Watchdog advance ({}): {}",
                        evaluation.host, evaluation.summary
                    )
                };
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::WatchdogCanaryAdvanced,
                    Some(&evaluation.host),
                    None,
                    &detail,
                );
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry { .. } => {
                self.watchdog_holds_total = self.watchdog_holds_total.saturating_add(1);
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback => {
                self.watchdog_rollbacks_total = self.watchdog_rollbacks_total.saturating_add(1);
                let reasons = if evaluation.reasons.is_empty() {
                    evaluation.summary.clone()
                } else {
                    evaluation
                        .reasons
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                let detail = format!(
                    "Watchdog auto-rollback for {}: {}",
                    evaluation.host, reasons
                );
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::WatchdogCanaryRolledBack,
                    Some(&evaluation.host),
                    None,
                    &detail,
                );
            }
        }
        while self.recent_watchdog_evaluations.len() >= MAX_RETAINED_ROLLOUT_EVALUATIONS {
            let _ = self.recent_watchdog_evaluations.pop_front();
        }
        self.recent_watchdog_evaluations.push_back(evaluation);
    }
}

/// Deterministic report returned by one autonomous rollout reconciliation step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RolloutTickReport {
    pub observed_ms: u64,
    /// Revision evaluated in this tick, if any.
    pub target_rev: Option<String>,
    /// True when `target_rev` matched `last_speculative_rev` and was skipped as a no-op.
    pub speculative_skipped_duplicate: bool,
    /// Speculative build plan produced on a new revision (`None` if no rev or duplicate).
    pub speculative_plan: Option<kiln_fleet_core::speculative_build::SpeculativeBuildPlan>,
    /// Live hydrated builder summary returned by Wave 30's fleet hydration.
    pub speculative_live_fleet: Option<serde_json::Value>,
    /// Deterministic per-`(repo, commit_sha, arch)` speculative work-admission tickets
    /// emitted or deduplicated during this tick.
    pub speculative_work_tickets: Vec<SpeculativeWorkTicket>,
    /// Watchdog health-gate evaluations for every probe in `input.watchdog_probes`.
    pub watchdog_evaluations: Vec<kiln_fleet_core::canary_rollout::WatchdogGateEvaluation>,
    /// Deterministic `(host, action)` pairs derived from `watchdog_evaluations`.
    pub watchdog_actions: Vec<(
        String,
        kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    )>,
    /// Optional live-gated canary plan evaluation result (when `canary_plan` is supplied).
    pub canary_evaluation: Option<serde_json::Value>,
}
