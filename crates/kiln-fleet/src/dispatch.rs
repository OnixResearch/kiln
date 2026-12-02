//! The dispatch thread: one tick every `policy.tick_ms`.
//!
//! Each tick recovers expired attempts, sweeps claims, reconciles and
//! performs swarm mirror posts, observes live herdr sessions, asks the pure
//! core for effects (`fleet_plan`), performs them and records what it
//! performed (`fleet_record_issued`). Every decision is the core's; this
//! shell only performs effects and reports observations. Herdr outcomes that
//! are unknown are reconciled by listing before any retry.

#[path = "placement.rs"]
pub mod placement;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use kiln_adapter_herdr::{
    AgentKind, AgentObservation, AgentStatus as HerdrStatus, FailureClass, HerdrClient,
    HerdrFailure, HerdrInventory, HerdrMachine, MachineLoad, Occupancy, PressurePolicy, agent_name,
    attempt_short, evaluate_queued_rebalance, place, place_with_policy,
};
use kiln_adapter_linear::mirror::LinearClaimMirrorEvent;
use kiln_adapter_swarm::Article;
use kiln_fleet_core::finalizers::{FinalizerCommand, FinalizerKey, TargetOutcome};
use kiln_fleet_core::placement::MoveRequest;
use kiln_fleet_core::reconciler::{
    HostReconcileInput, plan_drift_reconcile, plan_finalizer_reconcile,
};
use kiln_fleet_core::scheduling::{
    DEFAULT_CPU_SHED_PCT, DEFAULT_MEMORY_SHED_PCT, PauseState, SchedulingMatch,
    evaluate_machine_placement, synthesize_pressure_taints,
};
use kiln_fleet_core::{
    AgentStatus, ClaimCommand, ClaimEffect, ClaimOutcome, FleetAgent, FleetEffect, FleetScope,
    FleetSession, FleetTarget, ForeignClaim, HandoffInstructions, Observation, Placement,
    ScopePath, SessionState, SessionWorkspace, branch_name, overlaps, parse_scope,
    render_attempt_prompt,
};
use kiln_impl_core::{
    DISPATCH_PLAN_SCHEMA, DispatchControls, DispatchWorkspace, FailureClass as AttemptFailure,
    INTERACTIVE_AGENT_EFFECT, INTERACTIVE_PROVIDER_PROFILE, ImplementationAttempt,
    ImplementationDispatchPlan, ImplementationWork, MAX_DISPATCH_TOKENS, WorkspaceIsolation,
};
use kiln_implementer::Implementer;
use kiln_implementer::verification::HERDR_CANDIDATE_RECEIPT_SCHEMA;
use kiln_types::{ContentId, ExternalRef, ProviderProfileId};
use serde_json::json;

use crate::api::Service;
use crate::capture::{Capturer, HandoffSource, Placeholders};
use crate::config::read_bounded;
use crate::controls::{DeferredItem, filter_draining_occupancy, summarize_tick};
use crate::log;
use crate::reconcile_exec::{DeployDriver, ReconcileExecutor};
use crate::swarm::{learned_message_ids, mirror_status};
use crate::telemetry::PressureSampler;

/// Holder tool of the claims Kiln takes for its own attempts.
pub const KILN_HOLDER_TOOL: &str = "kiln";
/// Interactive agents are not token-metered by Kiln; the plan declares the
/// admitted maximum explicitly.
pub const INTERACTIVE_TOKEN_BUDGET: u64 = MAX_DISPATCH_TOKENS;
/// One interactive session is one invocation.
pub const INTERACTIVE_INVOCATION_BUDGET: u32 = 1;
/// Upper bound of an interactive plan's deadline; the work budget may be lower.
pub const MAX_INTERACTIVE_DEADLINE_MINUTES: u32 = 24 * 60;
pub const WORKSPACE_IDENTITY_SCHEMA: &str = "kiln.fleet-dispatch-workspace.v1";
pub const EXPECTED_OUTPUT_SCHEMA: &str = HERDR_CANDIDATE_RECEIPT_SCHEMA;
/// External reference recorded as the attempt's execution.
pub const SESSION_REFERENCE_NAMESPACE: &str = "herdr";
pub const SESSION_REFERENCE_KIND: &str = "fleet-session";
pub const WORKSPACE_CLOSED_KIND: &str = "workspace-closed";
pub const MAX_MIRROR_POSTS_PER_TICK: usize = 16;
pub const MAX_INVENTORY_BYTES: u64 = 1_024 * 1_024;
pub const STOP_NOTE: &str = "attempt ended";
pub const DECISION_SUBJECT_PREFIX: &str = "DECISION";
/// Characters of an identity used in human-facing labels.
pub const SHORT_IDENTITY_CHARS: usize = 12;
/// Characters of a stored failure reason.
pub const MAX_REASON_CHARS: usize = 400;
/// Bounded number of planned reconcile actions included per structured telemetry log.
const MAX_RECONCILE_LOG_ACTIONS: usize = 16;

/// What one tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub free_slots: u32,
    pub planned: Vec<FleetEffect>,
    pub performed: Vec<FleetEffect>,
}

/// The dispatch thread's state. It owns its own store connection.
#[derive(Debug)]
pub struct Dispatcher {
    service: Arc<Service>,
    store: Implementer,
    herdr: Option<HerdrClient>,
    capturer: Option<Capturer>,
    pressure_sampler: PressureSampler,
    last_deferred: Vec<(String, String)>,
    reconciler: ReconcileExecutor,
    last_cairn_import_ms: Option<u64>,
}

impl Dispatcher {
    /// Load the inventory when dispatch is enabled and open the store.
    ///
    /// # Errors
    /// Returns an inventory, store or cross-configuration diagnostic.
    pub fn new(service: Arc<Service>) -> Result<Self, String> {
        let config = Arc::clone(&service.config);
        let (herdr, capturer) = if config.dispatch.enabled {
            let inventory = HerdrInventory::from_json(
                std::str::from_utf8(&read_bounded(&config.inventory, MAX_INVENTORY_BYTES)?)
                    .map_err(|_| "inventory is not UTF-8".to_owned())?,
            )?;
            let machines = config.machines();
            if let Some(unknown) = inventory
                .machines
                .iter()
                .find(|machine| !machines.contains(machine.label.as_str()))
            {
                return Err(format!(
                    "inventory machine {} is neither the coordinator nor a peer, so its handoffs could not be authenticated",
                    unknown.label
                ));
            }
            if let Some(unreachable) = inventory
                .machines
                .iter()
                .find(|machine| machine.ssh_target.is_none() && machine.label != config.machine)
            {
                return Err(format!(
                    "inventory machine {} has no ssh_target, so Kiln could not fetch its handoffs",
                    unreachable.label
                ));
            }
            let environment: Vec<(OsString, OsString)> = inventory
                .environment
                .entries()
                .into_iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                .collect();
            let capturer = config
                .capture
                .clone()
                .map(|capture| Capturer::new(capture, environment));
            (Some(HerdrClient::new(inventory)?), capturer)
        } else {
            (None, None)
        };
        let store = service.store.open_coordinator()?;
        if let Some(client) = &herdr {
            service.set_herdr(client.clone());
        }
        let reconciler = ReconcileExecutor::new_dry_run(&config.machine);
        Ok(Self {
            store,
            service,
            herdr,
            capturer,
            pressure_sampler: PressureSampler::default(),
            last_deferred: Vec::new(),
            reconciler,
            last_cairn_import_ms: None,
        })
    }

    /// Replace the reconciliation [`DeployDriver`] (defaults to dry-run).
    pub fn set_reconcile_driver(&mut self, driver: Arc<dyn DeployDriver>) {
        self.reconciler.set_driver(driver);
    }

    /// Enable or disable live host `/proc` and SSH resource pressure sampling.
    /// Enabled by default in production; hermetic dispatch tests disable it so
    /// builder machine load cannot make deterministic tests flaky.
    pub fn set_pressure_sampling_enabled(&mut self, enabled: bool) {
        self.pressure_sampler.set_enabled(enabled);
    }

    /// Tick forever on the configured cadence.
    pub fn run(mut self) {
        loop {
            let now_ms = (self.service.clock)();
            match self.tick(now_ms) {
                Ok(report) if !report.performed.is_empty() => {
                    self.service.notify_watch();
                    log::info(
                        "dispatch.tick",
                        bounded_tick_log_fields(report.free_slots, &report.performed),
                    );
                }
                Ok(_) => {}
                Err(error) => log::warn(
                    "dispatch.tick_failed",
                    json!({ "error": bounded_reason(&error) }),
                ),
            }
            let tick_ms = self
                .service
                .live_policy_snapshot()
                .tick_ms
                .unwrap_or(self.service.config.policy.tick_ms);
            std::thread::sleep(Duration::from_millis(tick_ms));
        }
    }

    // r[impl kiln.fleet.dispatch]
    /// One tick at `now_ms`.
    ///
    /// # Errors
    /// Returns a store diagnostic that stopped the tick.
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, String> {
        let config = Arc::clone(&self.service.config);
        let live_policy = self.service.live_policy_snapshot();
        if self.herdr.is_some() {
            let recovery = self.store.recover(now_ms)?;
            if !recovery.expired.is_empty() {
                log::info(
                    "dispatch.expired",
                    json!({
                        "total": recovery.expired.len(),
                        "truncated": recovery.expired.len() > MAX_LOGGED_TICK_ITEMS,
                        "attempts": recovery.expired.iter().take(MAX_LOGGED_TICK_ITEMS).collect::<Vec<_>>(),
                    }),
                );
            }
        }
        let window = match &self.service.swarm {
            Some(swarm) => match swarm.refresh(now_ms) {
                Ok(articles) => Some(articles),
                Err(error) => {
                    log::warn("swarm.read_failed", json!({ "error": error }));
                    None
                }
            },
            None => None,
        };
        let foreign: Option<Vec<ForeignClaim>> = match (&self.service.swarm, &window) {
            (Some(swarm), Some(articles)) => Some(swarm.foreign_in(articles, now_ms)),
            (Some(_), None) => None,
            (None, _) => Some(Vec::new()),
        };
        let (outcome, _) = self.store.fleet_claim(
            ClaimCommand::Sweep,
            now_ms,
            &config.machine,
            foreign.as_deref().unwrap_or_default(),
        )?;
        if let ClaimOutcome::Swept(swept) = &outcome
            && !swept.is_empty()
        {
            if self.service.linear_mirror.is_some()
                && let Ok(state) = self.store.fleet_state()
            {
                for claim_id in swept {
                    if let Some(claim) = state.claims.claims.get(claim_id)
                        && let Some(issue_identifier) = self
                            .service
                            .resolve_linear_issue_for_claim(claim, &mut self.store)
                    {
                        self.service
                            .mirror_linear_event(LinearClaimMirrorEvent::Release {
                                issue_identifier,
                                holder: format!(
                                    "{}@{}/{}",
                                    claim.holder.tool, claim.holder.host, claim.holder.session
                                ),
                                scope: claim.scope.text(),
                                fence: claim.fence,
                                reason: "lease expired".to_owned(),
                                expired: true,
                            });
                    }
                }
            }
            log::info(
                "claims.swept",
                json!({
                    "total": swept.len(),
                    "truncated": swept.len() > MAX_LOGGED_TICK_ITEMS,
                    "claims": swept.iter().take(MAX_LOGGED_TICK_ITEMS).collect::<Vec<_>>(),
                }),
            );
        }
        self.mirror(window.as_deref())?;
        if config.dispatch.cairn_auto_import {
            self.cairn_auto_import_step(now_ms);
        }
        if live_policy.autonomous_reconcile {
            self.autonomous_reconcile_step(now_ms, foreign.as_deref().unwrap_or_default());
        }
        let Some(herdr) = self.herdr.clone() else {
            self.service
                .record_tick_summary(summarize_tick(now_ms, 0, 0, 0, Vec::new()));
            return Ok(TickReport::default());
        };
        self.observe_sessions(&herdr, now_ms)?;
        let mut session_counts = BTreeMap::new();
        let mut occupancy = herdr.occupancy_with_session_counts(|machine, sessions| {
            session_counts.insert(machine.to_owned(), sessions);
        });
        let sampled_pressure =
            self.pressure_sampler
                .sample(&config.machine, herdr.inventory(), now_ms);
        occupancy.pressure.clone_from(&sampled_pressure);
        for (machine, load) in &occupancy.machines {
            let sessions = session_counts.get(machine).copied().flatten();
            self.service
                .record_machine_load(machine, sessions, load.clone());
            if let Some(pressure) = sampled_pressure.get(machine) {
                self.service
                    .record_machine_pressure(machine, pressure.clone());
            }
        }
        let controls = self.service.controls_snapshot();
        let dispatch_paused = controls.dispatch_pause.paused;
        let mut dispatch_occupancy = filter_draining_occupancy(&occupancy, &controls);
        if !live_policy.machine_slot_overrides.is_empty() {
            let mut capped_out = BTreeSet::new();
            for (machine, load) in &dispatch_occupancy.machines {
                if !live_policy.machine_slot_overrides.contains_key(machine) {
                    continue;
                }
                let cap = self.service.effective_machine_slots(machine);
                let used = match load {
                    MachineLoad::Available(counts) => config
                        .dispatch
                        .kinds
                        .iter()
                        .map(|kind| counts.get(kind).copied().unwrap_or(0))
                        .fold(0_u32, u32::saturating_add),
                    _ => u32::MAX,
                };
                if used >= cap {
                    capped_out.insert(machine.clone());
                }
            }
            if !capped_out.is_empty() {
                dispatch_occupancy
                    .machines
                    .retain(|label, _| !capped_out.contains(label));
                dispatch_occupancy
                    .pressure
                    .retain(|label, _| !capped_out.contains(label));
            }
        }
        if let Ok(scheduling) = self.store.fleet_scheduling_state() {
            let mut rejected = BTreeSet::new();
            for machine in dispatch_occupancy.machines.keys() {
                let pause = scheduling
                    .pauses
                    .get(machine)
                    .cloned()
                    .unwrap_or(PauseState::Active);
                let mut taints = scheduling.taints.get(machine).cloned().unwrap_or_default();
                if let Some(pressure) = sampled_pressure.get(machine) {
                    let policy = PressurePolicy::default();
                    let cpu_pct = u8::try_from((pressure.cpu_permille / 10).min(100)).ok();
                    let mem_pct = u8::try_from((pressure.memory_permille / 10).min(100)).ok();
                    let cpu_shed = u8::try_from((policy.max_cpu_permille / 10).min(100))
                        .unwrap_or(DEFAULT_CPU_SHED_PCT);
                    let mem_shed = u8::try_from((policy.max_memory_permille / 10).min(100))
                        .unwrap_or(DEFAULT_MEMORY_SHED_PCT);
                    taints.extend(synthesize_pressure_taints(
                        cpu_pct, mem_pct, cpu_shed, mem_shed,
                    ));
                }
                if matches!(
                    evaluate_machine_placement(&pause, &taints, &[]),
                    SchedulingMatch::RejectHard { .. }
                ) {
                    rejected.insert(machine.clone());
                }
            }
            if !rejected.is_empty() {
                dispatch_occupancy
                    .machines
                    .retain(|label, _| !rejected.contains(label));
                dispatch_occupancy
                    .pressure
                    .retain(|label, _| !rejected.contains(label));
            }
        }
        let raw_free_slots = free_slots_with_overrides(
            herdr.inventory(),
            &dispatch_occupancy,
            &config.dispatch.kinds,
            |machine| {
                live_policy
                    .machine_slot_overrides
                    .contains_key(machine)
                    .then(|| self.service.effective_machine_slots(machine))
            },
        );
        let total_unfiltered_slots = free_slots_with_overrides(
            herdr.inventory(),
            &occupancy,
            &config.dispatch.kinds,
            |machine| {
                live_policy
                    .machine_slot_overrides
                    .contains_key(machine)
                    .then(|| self.service.effective_machine_slots(machine))
            },
        );
        let free_slots = if dispatch_paused { 0 } else { raw_free_slots };
        let policy = config.policy.fleet();
        let planned = self.store.fleet_plan(now_ms, free_slots, &policy)?;
        let mut deferred_items = Vec::new();
        if dispatch_paused {
            let reason = controls.dispatch_pause.reason.as_deref().map_or_else(
                || "dispatch is paused".to_owned(),
                |reason| format!("dispatch is paused: {reason}"),
            );
            deferred_items.push(DeferredItem { work: None, reason });
        } else if raw_free_slots == 0 && total_unfiltered_slots > 0 {
            deferred_items.push(DeferredItem {
                work: None,
                reason: "all available machines are draining".to_owned(),
            });
        }
        let mut performed = Vec::new();
        for effect in &planned {
            if dispatch_paused
                && matches!(effect, FleetEffect::ClaimNext | FleetEffect::Place { .. })
            {
                continue;
            }
            if self.perform(
                &herdr,
                effect,
                now_ms,
                &dispatch_occupancy,
                foreign.as_deref(),
                &mut deferred_items,
            ) {
                performed.push(effect.clone());
            }
        }
        self.store
            .fleet_record_issued_with_policy(now_ms, free_slots, &performed, &policy)?;
        self.service.record_tick_summary(summarize_tick(
            now_ms,
            free_slots,
            planned.len(),
            performed.len(),
            deferred_items,
        ));
        Ok(TickReport {
            free_slots,
            planned,
            performed,
        })
    }

    /// Run a bounded periodic Cairn auto-import sweep across enrolled projects
    /// at most once per `dispatch.cairn_auto_import_interval_ms`.
    fn cairn_auto_import_step(&mut self, now_ms: u64) {
        let interval_ms = self
            .service
            .config
            .dispatch
            .cairn_auto_import_interval_ms
            .max(crate::config::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS);
        if let Some(last_ms) = self.last_cairn_import_ms
            && now_ms.saturating_sub(last_ms) < interval_ms
        {
            return;
        }
        self.last_cairn_import_ms = Some(now_ms);
        let mut store = self.service.store.clone();
        store.enrollment = self
            .service
            .projects
            .effective_enrollment(&self.service.store.enrollment);
        let Ok(mut implementer) = store.open_pooled(&BTreeSet::new()) else {
            return;
        };
        match crate::cairn_dag_slurm::sync_all_enrolled_cairns(
            &self.service.projects,
            &mut implementer,
            &self.service.store.enrollment.actors,
            &self.service.config.machine,
            false,
            now_ms,
        ) {
            Ok(resp) if resp.total_imported > 0 => {
                self.service.notify_watch();
                log::info(
                    "dispatch.cairn_auto_import",
                    json!({
                        "total_imported": resp.total_imported,
                        "total_skipped": resp.total_skipped,
                        "total_failed": resp.total_failed,
                        "repositories": resp.summaries.len(),
                    }),
                );
            }
            Ok(_) => {}
            Err(error) => {
                log::warn(
                    "dispatch.cairn_auto_import_failed",
                    json!({ "error": error.message() }),
                );
            }
        }
    }

    /// Compute and execute the bounded fleet drift and finalizer reconciliation
    /// plans via [`ReconcileExecutor`] when `autonomous_reconcile` is enabled.
    fn autonomous_reconcile_step(&mut self, now_ms: u64, foreign_claims: &[ForeignClaim]) {
        let state = match self.store.fleet_state() {
            Ok(state) => state,
            Err(error) => {
                log::warn(
                    "dispatch.autonomous_reconcile_failed",
                    json!({ "observed_ms": now_ms, "error": error }),
                );
                return;
            }
        };
        let head_rv = match self.store.fleet_head_rv() {
            Ok(rv) => rv,
            Err(error) => {
                log::warn(
                    "dispatch.autonomous_reconcile_failed",
                    json!({ "observed_ms": now_ms, "error": error }),
                );
                return;
            }
        };
        let live_claims: Vec<_> = state.claims.live(now_ms).collect();
        let inputs: Vec<HostReconcileInput> = self
            .service
            .config
            .machines()
            .into_iter()
            .map(|host| {
                let active_attempts = state
                    .sessions
                    .sessions
                    .values()
                    .filter(|session| session.machine == host && !session.state.is_ended())
                    .count();
                let system_claim_held = live_claims.iter().any(|claim| {
                    matches!(
                        (&claim.scope.target, &claim.scope.path),
                        (FleetTarget::Machine(claimed_host), ScopePath::Whole)
                            if claimed_host == host
                    ) || matches!(
                        (&claim.scope.target, &claim.scope.path),
                        (FleetTarget::Machine(claimed_host), ScopePath::Path(path))
                            if claimed_host == host && path == "system"
                    )
                });
                HostReconcileInput {
                    machine: host.to_owned(),
                    spec: state.machine_specs.get(host).cloned(),
                    status: state.machine_statuses.get(host).cloned(),
                    pause: state.machine_pauses.get(host).cloned(),
                    active_attempts,
                    system_claim_held,
                }
            })
            .collect();
        let drift_plan = plan_drift_reconcile(
            &inputs,
            &state.disruption_budgets,
            self.reconciler.rollout_policy(),
            now_ms,
        );
        let finalizer_plan = plan_finalizer_reconcile(
            &state.finalizers,
            self.reconciler.finalizer_attempt_counts(),
            self.reconciler.finalizer_policy(),
            now_ms,
        );
        let exec_report = self.reconciler.execute_plans(
            &mut self.store,
            head_rv,
            &drift_plan,
            &finalizer_plan,
            foreign_claims,
            now_ms,
        );
        if exec_report.performed_mutation() {
            self.service.notify_watch();
        }
        let drift_actions: Vec<_> = drift_plan
            .actions
            .iter()
            .take(MAX_RECONCILE_LOG_ACTIONS)
            .collect();
        let finalizer_actions: Vec<_> = finalizer_plan
            .actions
            .iter()
            .take(MAX_RECONCILE_LOG_ACTIONS)
            .collect();
        let drift_results: Vec<_> = exec_report
            .drift_results
            .iter()
            .take(MAX_RECONCILE_LOG_ACTIONS)
            .collect();
        let finalizer_results: Vec<_> = exec_report
            .finalizer_results
            .iter()
            .take(MAX_RECONCILE_LOG_ACTIONS)
            .collect();
        log::info(
            "dispatch.autonomous_reconcile",
            json!({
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

    // r[impl kiln.fleet.mirror]
    fn mirror(&mut self, window: Option<&[Article]>) -> Result<(), String> {
        let Some(swarm) = self.service.swarm.clone() else {
            return Ok(());
        };
        let coordinator = self.service.config.machine.clone();
        if let Some(articles) = window {
            let state = self.store.fleet_state()?;
            for (identity, release, message_id) in
                learned_message_ids(&state.claims, articles, swarm.own_address())
            {
                let observed = self.store.fleet_claim(
                    ClaimCommand::MirrorObserved {
                        identity: identity.clone(),
                        release,
                        status: kiln_fleet_core::MirrorStatus::Posted {
                            message_id: Some(message_id.clone()),
                        },
                    },
                    (self.service.clock)(),
                    &coordinator,
                    &[],
                );
                if let Err(error) = observed {
                    log::warn(
                        "mirror.learn_failed",
                        json!({ "claim": identity, "error": error }),
                    );
                }
            }
        }
        for effect in self
            .store
            .fleet_pending_mirror(&coordinator)?
            .into_iter()
            .take(MAX_MIRROR_POSTS_PER_TICK)
        {
            let (identity, release) = match &effect {
                ClaimEffect::PostClaim { identity, .. } => (identity.clone(), false),
                ClaimEffect::PostRelease { identity, .. } => (identity.clone(), true),
            };
            let receipt = swarm.post(&effect);
            log::info(
                "mirror.post",
                json!({ "claim": identity, "release": release, "outcome": receipt.outcome.as_str() }),
            );
            if let Some(status) = mirror_status(receipt) {
                self.store.fleet_claim(
                    ClaimCommand::MirrorObserved {
                        identity,
                        release,
                        status,
                    },
                    (self.service.clock)(),
                    &coordinator,
                    &[],
                )?;
            }
        }
        Ok(())
    }

    fn observe(
        &mut self,
        session: &ContentId,
        observation: Observation,
        now_ms: u64,
    ) -> Option<FleetSession> {
        let label = format!("{observation:?}");
        match self.store.fleet_observe(session, observation, now_ms) {
            Ok(observed) => Some(observed),
            Err(error) => {
                log::warn(
                    "dispatch.observe_failed",
                    json!({ "session": session, "observation": label, "error": error }),
                );
                None
            }
        }
    }

    fn observe_sessions(&mut self, herdr: &HerdrClient, now_ms: u64) -> Result<(), String> {
        let state = self.store.fleet_state()?;
        for session in state.sessions.sessions.values() {
            if session.state.is_ended() || session.stop_requested {
                continue;
            }
            match &session.state {
                SessionState::Placing => self.advance_placing(herdr, &session.identity, now_ms),
                SessionState::HandoffReceived { .. } | SessionState::Captured => {}
                SessionState::Starting => self.reconcile_starting(herdr, session, now_ms),
                _ => self.observe_status(herdr, session, now_ms),
            }
        }
        Ok(())
    }

    fn status(herdr: &HerdrClient, session: &FleetSession) -> Option<AgentObservation> {
        let agent = session.agent_name.as_deref()?;
        match herdr.status(&session.machine, agent) {
            Ok(observation) => Some(observation),
            Err(failure) => {
                log::warn(
                    "herdr.status_failed",
                    json!({ "session": session.identity, "failure": failure.to_string() }),
                );
                None
            }
        }
    }

    fn observe_status(&mut self, herdr: &HerdrClient, session: &FleetSession, now_ms: u64) {
        let Some(observation) = Self::status(herdr, session) else {
            return;
        };
        match observation {
            AgentObservation::Gone => {
                self.observe(&session.identity, Observation::Gone, now_ms);
            }
            AgentObservation::Status(status) => {
                // A prompt whose delivery was unknown is settled by the next
                // known status: the agent either took the turn or is idle.
                if session.prompt_pending && status != HerdrStatus::Unknown {
                    self.observe(&session.identity, Observation::Prompted, now_ms);
                }
                self.observe(
                    &session.identity,
                    Observation::Status {
                        status: core_status(status),
                    },
                    now_ms,
                );
            }
        }
    }

    /// A started agent whose first prompt is unconfirmed: a working or
    /// blocked agent took it; an idle one did not and is prompted again.
    fn reconcile_starting(&mut self, herdr: &HerdrClient, session: &FleetSession, now_ms: u64) {
        match Self::status(herdr, session) {
            Some(AgentObservation::Gone) => {
                self.observe(&session.identity, Observation::Gone, now_ms);
            }
            Some(AgentObservation::Status(
                status @ (HerdrStatus::Working | HerdrStatus::Blocked),
            )) => {
                self.observe(&session.identity, Observation::Prompted, now_ms);
                self.observe(
                    &session.identity,
                    Observation::Status {
                        status: core_status(status),
                    },
                    now_ms,
                );
            }
            Some(AgentObservation::Status(HerdrStatus::Idle | HerdrStatus::Done)) => {
                self.send_first_prompt(herdr, &session.identity, now_ms);
            }
            Some(AgentObservation::Status(HerdrStatus::Unknown)) | None => {}
        }
    }

    fn perform(
        &mut self,
        herdr: &HerdrClient,
        effect: &FleetEffect,
        now_ms: u64,
        occupancy: &Occupancy,
        foreign: Option<&[ForeignClaim]>,
        deferred: &mut Vec<DeferredItem>,
    ) -> bool {
        let outcome = match effect {
            FleetEffect::ClaimNext => self.claim_next(herdr, now_ms, occupancy, foreign, deferred),
            FleetEffect::Place { attempt, fence } => {
                self.place(herdr, attempt, *fence, now_ms, occupancy, deferred)
            }
            FleetEffect::Prompt { session, text } => self.prompt(herdr, session, text, now_ms),
            FleetEffect::Renew { attempt, fence } => self.renew(attempt, *fence, now_ms),
            FleetEffect::Capture { session, commit } => {
                self.capture(herdr, session, commit, now_ms)
            }
            FleetEffect::RaiseDecision { session, question } => {
                self.raise_decision(session, question, now_ms)
            }
            FleetEffect::Cancel {
                attempt,
                fence,
                cause,
            } => self.cancel(attempt, *fence, cause, now_ms),
            FleetEffect::Stop { session } => self.stop(herdr, session, now_ms),
        };
        match outcome {
            Ok(performed) => performed,
            Err(error) => {
                log::warn(
                    "dispatch.effect_failed",
                    json!({ "effect": effect, "error": error }),
                );
                false
            }
        }
    }

    // r[impl kiln.fleet.dispatch]
    fn claim_next(
        &mut self,
        herdr: &HerdrClient,
        now_ms: u64,
        occupancy: &Occupancy,
        foreign: Option<&[ForeignClaim]>,
        deferred: &mut Vec<DeferredItem>,
    ) -> Result<bool, String> {
        let Some(foreign) = foreign else {
            // Foreign claims could not be read: take no new work blind.
            deferred.push(DeferredItem {
                work: None,
                reason: "foreign swarm claims unavailable".to_owned(),
            });
            return Ok(false);
        };
        let config = Arc::clone(&self.service.config);
        let state = self.store.fleet_state()?;
        let held: Vec<FleetScope> = state
            .claims
            .live(now_ms)
            .map(|claim| claim.scope.clone())
            .chain(foreign.iter().map(|claim| claim.scope.clone()))
            .collect();
        let inventory = herdr.inventory();
        let chosen: RefCell<Option<(ContentId, String)>> = RefCell::new(None);
        let defer = |work: &ImplementationWork| -> Option<String> {
            if !work.permitted_effects.contains(INTERACTIVE_AGENT_EFFECT) {
                return Some("work does not permit interactive_agent; left for Lattice".to_owned());
            }
            if git_base(work).is_none() {
                return Some("work has no exact git base commit".to_owned());
            }
            let scopes = work_scopes(work);
            if let Some(scope) = held
                .iter()
                .find(|claim| scopes.iter().any(|scope| overlaps(scope, claim)))
            {
                return Some(format!("overlaps the live claim on {}", scope.text()));
            }
            let policy = PressurePolicy::default();
            let Some(machine) = choose_machine_with_policy(
                inventory,
                occupancy,
                &config.dispatch.kinds,
                &work.repository,
                now_ms,
                &policy,
            ) else {
                return Some(format!(
                    "no free slot within resource ceilings on a machine with a checkout of {}",
                    work.repository
                ));
            };
            let identity = work.identity().ok()?;
            chosen.replace(Some((identity, machine)));
            None
        };
        let selection =
            self.store
                .claim_next_deferred(now_ms, config.policy.attempt_lease_ms, &defer)?;
        if !selection.deferred.is_empty() {
            if selection.deferred != self.last_deferred {
                log::info(
                    "dispatch.deferred",
                    bounded_deferred_log_fields(&selection.deferred),
                );
                self.last_deferred = selection.deferred.clone();
            }
            for (work, reason) in &selection.deferred {
                deferred.push(DeferredItem {
                    work: Some(work.clone()),
                    reason: reason.clone(),
                });
            }
        } else if !self.last_deferred.is_empty() {
            self.last_deferred.clear();
        }
        let Some(attempt) = selection.attempt else {
            return Ok(false);
        };
        let Some((work_identity, machine)) = chosen.into_inner() else {
            return Err("claimed work had no chosen machine".to_owned());
        };
        if work_identity != attempt.work_identity {
            self.abandon(
                &attempt,
                "claimed work differs from the placed work",
                now_ms,
            );
            return Ok(true);
        }
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let Some(machine) = inventory.machine(&machine).cloned() else {
            return Err("chosen machine left the inventory".to_owned());
        };
        let plan = match interactive_plan(&work, &attempt, &machine) {
            Ok(plan) => plan,
            Err(error) => {
                self.abandon(&attempt, &error, now_ms);
                return Ok(true);
            }
        };
        if let Err(error) =
            self.store
                .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, now_ms, &plan)
        {
            self.abandon(
                &attempt,
                &format!("interactive plan refused: {error}"),
                now_ms,
            );
            return Ok(true);
        }
        // Attach canonical cleanup finalizers so the attempt cannot finish without
        // confirmed worktree, pane, and claim cleanup.
        for key in [
            FinalizerKey::WorktreePruned,
            FinalizerKey::HerdrPaneClosed,
            FinalizerKey::ClaimReleased,
        ] {
            let _ = self.store.fleet_step_finalizer(
                attempt.identity.as_str(),
                FinalizerCommand::Attach { key },
                now_ms,
            );
        }
        let short = short_identity(&attempt.identity);
        let scope = work_scopes(&work)
            .into_iter()
            .next()
            .ok_or("work has no claimable scope")?;
        let (outcome, _) = self.store.fleet_claim(
            ClaimCommand::Acquire {
                scope,
                holder: FleetAgent {
                    tool: KILN_HOLDER_TOOL.to_owned(),
                    host: config.machine.clone(),
                    session: short.clone(),
                },
                purpose: format!("Kiln implementation attempt {short}"),
                lease_ms: config.policy.claim_lease_ms,
                attempt: Some(attempt.identity.clone()),
            },
            now_ms,
            &config.machine,
            foreign,
        )?;
        if let ClaimOutcome::Conflict(conflict) = outcome {
            self.abandon(
                &attempt,
                &format!("attempt scope conflicts with {}", json!(conflict)),
                now_ms,
            );
            return Ok(true);
        }
        if let ClaimOutcome::Granted(ref claim) = outcome
            && let Some(issue_identifier) = self
                .service
                .resolve_linear_issue_for_claim(claim, &mut self.store)
        {
            self.service
                .mirror_linear_event(LinearClaimMirrorEvent::Grant {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    expires_ms: claim.expires_ms,
                    purpose: claim.purpose.clone(),
                });
        }
        log::info(
            "dispatch.claimed",
            json!({ "attempt": attempt.identity, "fence": attempt.fence, "work": attempt.work_identity, "machine": machine.label }),
        );
        Ok(true)
    }

    fn abandon(&mut self, attempt: &ImplementationAttempt, cause: &str, now_ms: u64) {
        let cause = bounded_reason(cause);
        log::warn(
            "dispatch.abandoned",
            json!({ "attempt": attempt.identity, "cause": cause }),
        );
        if let Err(error) = self
            .store
            .cancel(&attempt.identity, attempt.fence, now_ms, &cause)
        {
            log::warn(
                "dispatch.cancel_failed",
                json!({ "attempt": attempt.identity, "error": error }),
            );
        }
    }

    fn place(
        &mut self,
        herdr: &HerdrClient,
        attempt: &ContentId,
        fence: u64,
        now_ms: u64,
        occupancy: &Occupancy,
        deferred: &mut Vec<DeferredItem>,
    ) -> Result<bool, String> {
        let config = Arc::clone(&self.service.config);
        let unplaced = |store: &mut Implementer,
                        deferred: &mut Vec<DeferredItem>,
                        work_id: Option<String>,
                        reason: &str|
         -> Result<bool, String> {
            log::info(
                "dispatch.place_deferred",
                json!({ "attempt": attempt, "reason": reason }),
            );
            deferred.push(DeferredItem {
                work: work_id,
                reason: reason.to_owned(),
            });
            store.fleet_clear_placing(attempt)?;
            Ok(false)
        };
        let record = self
            .store
            .attempt(attempt)?
            .ok_or("attempt is not retained")?;
        let work_id = Some(record.work_identity.as_str().to_owned());
        let work = self.store.active_work(attempt, fence, now_ms)?;
        let Some(plan) = self.store.dispatch_plan(attempt)? else {
            return unplaced(
                &mut self.store,
                deferred,
                work_id,
                "attempt has no dispatch plan",
            );
        };
        let Some(reservation) = &record.dispatch else {
            return unplaced(
                &mut self.store,
                deferred,
                work_id,
                "attempt has no reservation",
            );
        };
        // These reads can race a queued rebind; prove their exact association.
        if !kiln_impl_core::admit_dispatch_plan(&work, &record, &plan)
            .is_ok_and(|identity| identity == reservation.plan)
        {
            return unplaced(
                &mut self.store,
                deferred,
                work_id,
                "reservation changed during placement",
            );
        }
        let explicit_placement = match self
            .store
            .fleet_check_explicit_launch(attempt, fence, now_ms)
        {
            Ok(explicit) => explicit.is_some(),
            Err(error) => return unplaced(&mut self.store, deferred, work_id, &error),
        };
        let inventory = herdr.inventory();
        let pressure_policy = PressurePolicy::default();
        let mut reservation = reservation.clone();
        let mut record = record;
        let mut plan = plan;
        let mut machine = match planned_machine(inventory, &plan, &record, &work) {
            Some(machine) => machine,
            None => {
                return unplaced(
                    &mut self.store,
                    deferred,
                    work_id,
                    "no inventory machine matches the planned workspace",
                );
            }
        };

        // Respect explicit operator placement pins (move/split); only auto-rebalance
        // Kiln-owned automatic reservations.
        let controls = self.service.controls_snapshot();
        let draining_set: BTreeSet<String> = controls.draining_machines().into_iter().collect();
        if !explicit_placement
            && let Some(decision) = evaluate_queued_rebalance(
                &machine.label,
                &work.repository,
                inventory,
                occupancy,
                &config.dispatch.kinds,
                &draining_set,
                now_ms,
                &pressure_policy,
            )
        {
            match self.auto_rebalance_queued(
                inventory,
                attempt,
                fence,
                &reservation.effect_id,
                &decision.to,
                now_ms,
            ) {
                Ok(()) => {
                    log::info(
                        "dispatch.auto_rebalanced",
                        json!({
                            "attempt": attempt,
                            "from": decision.from,
                            "to": decision.to,
                            "reason": decision.reason,
                            "from_score": decision.from_score,
                            "to_score": decision.to_score,
                        }),
                    );
                    record = self
                        .store
                        .attempt(attempt)?
                        .ok_or("attempt disappeared after auto-rebalance")?;
                    let Some(new_plan) = self.store.dispatch_plan(attempt)? else {
                        return unplaced(
                            &mut self.store,
                            deferred,
                            work_id,
                            "rebalanced attempt has no dispatch plan",
                        );
                    };
                    let Some(new_res) = record.dispatch.clone() else {
                        return unplaced(
                            &mut self.store,
                            deferred,
                            work_id,
                            "rebalanced attempt has no reservation",
                        );
                    };
                    plan = new_plan;
                    reservation = new_res;
                    let Some(new_machine) = planned_machine(inventory, &plan, &record, &work)
                    else {
                        return unplaced(
                            &mut self.store,
                            deferred,
                            work_id,
                            "rebalanced workspace has no matching inventory machine",
                        );
                    };
                    machine = new_machine;
                }
                Err(error) => {
                    log::warn(
                        "dispatch.auto_rebalance_skipped",
                        json!({
                            "attempt": attempt,
                            "from": decision.from,
                            "to": decision.to,
                            "reason": decision.reason,
                            "error": error,
                        }),
                    );
                }
            }
        }

        if self.service.is_machine_draining(&machine.label) {
            return unplaced(
                &mut self.store,
                deferred,
                work_id,
                &format!("planned machine {} is draining", machine.label),
            );
        }
        let only: Occupancy = Occupancy {
            machines: occupancy
                .machines
                .iter()
                .filter(|(label, _)| **label == machine.label)
                .map(|(label, load)| (label.clone(), load.clone()))
                .collect(),
            pressure: occupancy
                .pressure
                .iter()
                .filter(|(label, _)| **label == machine.label)
                .map(|(label, reading)| (label.clone(), reading.clone()))
                .collect(),
        };
        let Some(chosen) = place_with_policy(
            inventory,
            &only,
            &config.dispatch.kinds,
            now_ms,
            &pressure_policy,
        ) else {
            return unplaced(
                &mut self.store,
                deferred,
                work_id,
                "the planned machine has no free slot within resource ceilings",
            );
        };
        let session = match self.store.fleet_bind_reserved_session(
            Placement {
                attempt: attempt.clone(),
                fence,
                work: record.work_identity.clone(),
                work_revision: record.work_revision,
                machine: chosen.machine.clone(),
                kind: chosen.kind.as_str().to_owned(),
            },
            &reservation.effect_id,
            now_ms,
        ) {
            Ok(session) => session,
            Err(error) => return unplaced(&mut self.store, deferred, work_id, &error),
        };
        log::info(
            "dispatch.placed",
            json!({ "attempt": attempt, "session": session.identity, "machine": chosen.machine, "kind": chosen.kind.as_str() }),
        );
        self.advance_placing(herdr, &session.identity, now_ms);
        Ok(true)
    }

    fn auto_rebalance_queued(
        &mut self,
        inventory: &HerdrInventory,
        attempt: &ContentId,
        fence: u64,
        reservation_id: &kiln_types::EffectId,
        destination: &str,
        now_ms: u64,
    ) -> Result<(), String> {
        let dest_machine = inventory
            .machine(destination)
            .ok_or_else(|| format!("destination {destination} is not in inventory"))?;
        let request = MoveRequest {
            attempt: attempt.clone(),
            fence,
            reservation: reservation_id.clone(),
            destination: destination.to_owned(),
        };
        let preview = self
            .store
            .fleet_prepare_move(&request, None, now_ms, |work, att, old| {
                let source = planned_machine(inventory, old, att, work)
                    .ok_or("no enrolled host matches old reservation")?;
                let workspace = interactive_plan(work, att, dest_machine)
                    .map_err(|error| format!("rebalance workspace: {error}"))?
                    .workspace
                    .identity;
                Ok((source.label.clone(), workspace))
            })?;
        let expected = preview.plan.identity;
        self.store
            .fleet_prepare_move(&request, Some(&expected), now_ms, |work, att, old| {
                let source = planned_machine(inventory, old, att, work)
                    .ok_or("no enrolled host matches old reservation")?;
                let workspace = interactive_plan(work, att, dest_machine)
                    .map_err(|error| format!("rebalance workspace: {error}"))?
                    .workspace
                    .identity;
                Ok((source.label.clone(), workspace))
            })?;
        Ok(())
    }

    /// Bring a `Placing` session to a started, prompted agent. Every step is
    /// reconciled first, so a retry after an unknown outcome never creates a
    /// second worktree or agent.
    fn advance_placing(&mut self, herdr: &HerdrClient, session_id: &ContentId, now_ms: u64) {
        if let Err(error) = self.try_advance_placing(herdr, session_id, now_ms) {
            log::warn(
                "dispatch.placing_pending",
                json!({ "session": session_id, "error": error }),
            );
        }
    }

    fn try_advance_placing(
        &mut self,
        herdr: &HerdrClient,
        session_id: &ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        let state = self.store.fleet_state()?;
        let session = state
            .sessions
            .sessions
            .get(session_id)
            .ok_or("session is not recorded")?
            .clone();
        if session.state != SessionState::Placing {
            return Ok(());
        }
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let explicit =
            self.store
                .fleet_check_explicit_launch(&attempt.identity, attempt.fence, now_ms)?;
        let base = git_base(&work).ok_or("work has no exact git base commit")?;
        let machine = herdr
            .inventory()
            .machine(&session.machine)
            .cloned()
            .ok_or("session machine left the inventory")?;
        if explicit.is_some() {
            let plan = self
                .store
                .dispatch_plan(&attempt.identity)?
                .ok_or("native reservation is missing")?;
            if machine.checkout(&work.repository).is_none()
                || !planned_machine(herdr.inventory(), &plan, &attempt, &work)
                    .is_some_and(|planned| planned.label == machine.label)
            {
                return Err(
                    "explicit destination checkout or workspace no longer matches its reservation"
                        .into(),
                );
            }
        }
        let kind = AgentKind::parse(&session.kind).ok_or("session kind is not admitted")?;
        let name = agent_name(&attempt.identity)?;
        let branch = branch_name(
            &work.identity().map_err(|error| error.message)?,
            &attempt.identity,
        );
        let path = worktree_path(&machine, &attempt.identity)?;

        // Every branch below can start or prompt a credentialed agent, the
        // recovered one too: an agent created before a crash is found here
        // and prompted without a new start. The exact Dispatch request is
        // admitted again first, so a grant revoked or a fence replaced since
        // the bind starts and prompts nothing; a denial leaves the session
        // placing for the next tick.
        self.store
            .fleet_authorize_launch(&session.identity, now_ms)?;
        let agents = herdr
            .list_agents(&machine.label)
            .map_err(|failure| failure.to_string())?;
        if let Some(agent) = agents.iter().find(|agent| {
            agent.name.as_deref() == Some(name.as_str())
                && (explicit.is_some() || agent.kind.is_some())
        }) {
            if let Some(issued) = explicit {
                if !issued || agent.admitted_kind() != Some(kind) {
                    return Err(
                        "listed agent has no matching explicit launch intent or kind".into(),
                    );
                }
                let worktrees = herdr
                    .list_worktrees(&machine.label, &work.repository)
                    .map_err(|failure| failure.to_string())?;
                if !worktrees.iter().any(|tree| {
                    tree.path == path
                        && tree.branch.as_deref() == Some(branch.as_str())
                        && tree.open_workspace_id.as_deref() == Some(agent.workspace_id.as_str())
                }) {
                    return Err(
                        "listed agent has no matching explicit worktree and workspace observation"
                            .into(),
                    );
                }
            }
            let workspace =
                SessionWorkspace::new(&agent.workspace_id, &agent.pane_id, &path, &branch, &base)
                    .map_err(|error| error.message)?;
            return self.started(herdr, &session, name, workspace, now_ms);
        }
        if let Some(issued) = explicit {
            let controls = self.service.controls_snapshot();
            if controls.dispatch_pause.paused || controls.is_draining(&machine.label) {
                return Err("explicit destination is draining or dispatch is paused".into());
            }
            let counts = kiln_adapter_herdr::count_occupancy(&agents);
            if counts.get(&kind).copied().unwrap_or(0) >= machine.slots(kind) {
                return Err(
                    "explicit destination no longer has capacity for the selected agent kind"
                        .into(),
                );
            }
            if issued {
                return Err(
                    "explicit launch outcome requires exact provider observation before any retry"
                        .into(),
                );
            }
        }
        let worktrees = herdr
            .list_worktrees(&machine.label, &work.repository)
            .map_err(|failure| failure.to_string())?;
        if worktrees.iter().any(|worktree| worktree.path == path) {
            self.observe(
                &session.identity,
                Observation::StartFailed {
                    reason: "an unconfirmed worktree exists without a recorded pane".to_owned(),
                },
                now_ms,
            );
            return Ok(());
        }
        if explicit.is_some() && !self.store.fleet_begin_explicit_launch(&session, now_ms)? {
            return Err(
                "explicit launch outcome requires exact provider observation before any retry"
                    .into(),
            );
        }
        let created = match herdr.create_worktree(
            &machine.label,
            &work.repository,
            &branch,
            &base,
            &attempt.identity,
        ) {
            Ok(created) => created,
            Err(failure) => return self.start_failure(&session, &failure, now_ms),
        };
        if let Err(failure) = herdr.start_agent(&machine.label, &created.pane_id, &name, kind) {
            if failure.class == FailureClass::Rejected {
                let _ = herdr.close_workspace(&machine.label, &created.workspace_id);
            }
            return self.start_failure(&session, &failure, now_ms);
        }
        let workspace = SessionWorkspace::new(
            &created.workspace_id,
            &created.pane_id,
            &created.path,
            &created.branch,
            &base,
        )
        .map_err(|error| error.message)?;
        self.started(herdr, &session, name, workspace, now_ms)
    }

    fn start_failure(
        &mut self,
        session: &FleetSession,
        failure: &HerdrFailure,
        now_ms: u64,
    ) -> Result<(), String> {
        if failure.class == FailureClass::Rejected {
            self.observe(
                &session.identity,
                Observation::StartFailed {
                    reason: bounded_reason(&failure.to_string()),
                },
                now_ms,
            );
            return Ok(());
        }
        // Unavailable changed nothing; unknown is reconciled by listing on
        // the next tick before any retry.
        Err(failure.to_string())
    }

    fn started(
        &mut self,
        herdr: &HerdrClient,
        session: &FleetSession,
        name: String,
        workspace: SessionWorkspace,
        now_ms: u64,
    ) -> Result<(), String> {
        if self
            .observe(
                &session.identity,
                Observation::Started {
                    agent_name: name,
                    workspace,
                },
                now_ms,
            )
            .is_none()
        {
            return Err("the started agent could not be recorded".to_owned());
        }
        let reference = ExternalRef::new(
            SESSION_REFERENCE_NAMESPACE,
            SESSION_REFERENCE_KIND,
            session.identity.as_str(),
        )
        .map_err(|error| error.message)?;
        if let Err(error) =
            self.store
                .start_execution(&session.attempt, session.fence, now_ms, &reference)
        {
            log::warn(
                "dispatch.execution_failed",
                json!({ "session": session.identity, "error": error }),
            );
        }
        self.send_first_prompt(herdr, &session.identity, now_ms);
        Ok(())
    }

    /// Deliver a started agent's first prompt. Its exact Dispatch request is
    /// admitted again immediately before, whether the start was just recorded
    /// or is being reconciled after a restart, so a revoked grant never starts
    /// the agent's work.
    fn send_first_prompt(&mut self, herdr: &HerdrClient, session_id: &ContentId, now_ms: u64) {
        let outcome = (|| -> Result<(), String> {
            self.store.fleet_authorize_launch(session_id, now_ms)?;
            let state = self.store.fleet_state()?;
            let session = state
                .sessions
                .sessions
                .get(session_id)
                .ok_or("session is not recorded")?;
            let _ =
                self.store
                    .fleet_check_explicit_launch(&session.attempt, session.fence, now_ms)?;
            let workspace = session
                .workspace
                .as_ref()
                .ok_or("session has no workspace")?;
            let agent = session
                .agent_name
                .as_deref()
                .ok_or("session has no agent")?;
            let attempt = self
                .store
                .attempt(&session.attempt)?
                .ok_or("attempt is not retained")?;
            let work = self
                .store
                .active_work(&attempt.identity, attempt.fence, now_ms)?;
            let text =
                render_attempt_prompt(&work, &attempt, workspace, &HandoffInstructions::default())
                    .map_err(|error| error.message)?;
            herdr
                .prompt(&session.machine, agent, &text)
                .map_err(|failure| failure.to_string())?;
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                self.observe(session_id, Observation::Prompted, now_ms);
            }
            Err(error) => log::warn(
                "dispatch.first_prompt_failed",
                json!({ "session": session_id, "error": error }),
            ),
        }
    }

    fn session(&mut self, session: &ContentId) -> Result<FleetSession, String> {
        self.store
            .fleet_state()?
            .sessions
            .sessions
            .get(session)
            .cloned()
            .ok_or_else(|| "fleet_session_unknown: no such fleet session".to_owned())
    }

    fn prompt(
        &mut self,
        herdr: &HerdrClient,
        session_id: &ContentId,
        text: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let session = self.session(session_id)?;
        let agent = session
            .agent_name
            .as_deref()
            .ok_or("session has no agent")?;
        match herdr.prompt(&session.machine, agent, text) {
            Ok(()) => {
                self.observe(session_id, Observation::Prompted, now_ms);
                Ok(true)
            }
            // The prompt may have landed: record it as issued; the next known
            // status settles it.
            Err(failure) if failure.class == FailureClass::Unknown => Ok(true),
            Err(failure) => Err(failure.to_string()),
        }
    }

    fn renew(&mut self, attempt: &ContentId, fence: u64, now_ms: u64) -> Result<bool, String> {
        let config = Arc::clone(&self.service.config);
        self.store
            .renew(attempt, fence, now_ms, config.policy.attempt_lease_ms)?;
        let state = self.store.fleet_state()?;
        let claims: Vec<_> = state
            .claims
            .live(now_ms)
            .filter(|claim| claim.attempt.as_ref() == Some(attempt))
            .map(|claim| (claim.identity.clone(), claim.fence, claim.expires_ms))
            .collect();
        for (identity, claim_fence, previous_expires_ms) in claims {
            match self.store.fleet_claim(
                ClaimCommand::Renew {
                    identity: identity.clone(),
                    fence: claim_fence,
                    lease_ms: config.policy.claim_lease_ms,
                },
                now_ms,
                &config.machine,
                &[],
            ) {
                Ok((ClaimOutcome::Renewed(ref claim), _)) => {
                    if let Some(issue_identifier) = self
                        .service
                        .resolve_linear_issue_for_claim(claim, &mut self.store)
                    {
                        self.service
                            .mirror_linear_event(LinearClaimMirrorEvent::Renew {
                                issue_identifier,
                                holder: format!(
                                    "{}@{}/{}",
                                    claim.holder.tool, claim.holder.host, claim.holder.session
                                ),
                                scope: claim.scope.text(),
                                fence: claim.fence,
                                previous_expires_ms,
                                expires_ms: claim.expires_ms,
                            });
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    log::warn(
                        "dispatch.claim_renew_failed",
                        json!({ "claim": identity, "error": error }),
                    );
                }
            }
        }
        Ok(true)
    }

    // r[impl kiln.fleet.decisions]
    fn raise_decision(
        &mut self,
        session_id: &ContentId,
        question: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let decision = self
            .store
            .fleet_raise_decision(session_id, question.to_owned(), now_ms)?;
        let config = Arc::clone(&self.service.config);
        log::info(
            "dispatch.decision",
            json!({ "decision": decision.identity, "session": session_id }),
        );
        if let Some(swarm) = &self.service.swarm {
            let subject = format!(
                "{DECISION_SUBJECT_PREFIX} {} attempt {}",
                config.machine,
                short_identity(&decision.attempt)
            );
            let body = format!(
                "{}\n\nAnswer from an operator machine:\nkiln-fleet answer --decision {} --text 'ANSWER'\n\n— kiln on {}\n",
                decision.question,
                decision.identity.as_str(),
                config.machine
            );
            if let Err(error) = swarm.post_article(&config.decision_group, &subject, &body) {
                log::warn(
                    "dispatch.decision_post_failed",
                    json!({ "decision": decision.identity, "error": error }),
                );
            }
        }
        Ok(true)
    }

    fn cancel(
        &mut self,
        attempt: &ContentId,
        fence: u64,
        cause: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        self.store
            .cancel(attempt, fence, now_ms, &bounded_reason(cause))?;
        let state = self.store.fleet_state()?;
        let live: Vec<ContentId> = state
            .sessions
            .sessions
            .values()
            .filter(|session| {
                &session.attempt == attempt && session.fence == fence && !session.state.is_ended()
            })
            .map(|session| session.identity.clone())
            .collect();
        for session in live {
            self.observe(
                &session,
                Observation::Cancelled {
                    cause: bounded_reason(cause),
                },
                now_ms,
            );
        }
        Ok(true)
    }

    fn stop(
        &mut self,
        herdr: &HerdrClient,
        session_id: &ContentId,
        now_ms: u64,
    ) -> Result<bool, String> {
        let session = self.session(session_id)?;
        let attempt = self.store.attempt(&session.attempt)?;
        let explicit_unknown = attempt.as_ref().is_some_and(|attempt| {
            attempt.fence == session.fence
                && attempt.failure == Some(AttemptFailure::Unknown)
                && attempt.dispatch_request_binding.is_some()
                && attempt.dispatch.as_ref().is_some_and(|reservation| {
                    reservation.provider_profile.as_str() == INTERACTIVE_PROVIDER_PROFILE
                })
        });
        if explicit_unknown && (session.agent_name.is_none() || session.workspace.is_none()) {
            return Err(
                "explicit provider outcome is unknown; there is no exact workspace to retire"
                    .into(),
            );
        }
        let tolerated = |outcome: Result<(), HerdrFailure>| match outcome {
            Ok(()) => Ok(()),
            Err(failure) if failure.class == FailureClass::Rejected => Ok(()),
            Err(failure) => Err(failure.to_string()),
        };
        let attempt_key = session.attempt.as_str().to_owned();
        let target_outcome = if matches!(session.state, SessionState::Cancelled { .. }) {
            TargetOutcome::Cancelled
        } else if matches!(session.state, SessionState::Captured) {
            TargetOutcome::Succeeded
        } else {
            TargetOutcome::Failed
        };
        let _ = self.store.fleet_step_finalizer(
            &attempt_key,
            FinalizerCommand::RequestFinish {
                target: target_outcome,
                now_ms,
            },
            now_ms,
        );
        if let Some(agent) = &session.agent_name
            && let Err(error) = tolerated(herdr.interrupt(&session.machine, agent))
        {
            let _ = self.store.fleet_step_finalizer(
                &attempt_key,
                FinalizerCommand::FailAttempt {
                    key: FinalizerKey::HerdrPaneClosed,
                    error: error.clone(),
                    now_ms,
                },
                now_ms,
            );
            return Err(error);
        }
        let _ = self.store.fleet_step_finalizer(
            &attempt_key,
            FinalizerCommand::Complete {
                key: FinalizerKey::HerdrPaneClosed,
                now_ms,
            },
            now_ms,
        );
        if let Some(workspace) = &session.workspace {
            let closure = herdr.close_workspace(&session.machine, &workspace.herdr_workspace);
            let close_result =
                if explicit_unknown {
                    closure.map_err(|failure| failure.to_string()).and_then(|()| {
                    let agents = herdr
                        .list_agents(&session.machine)
                        .map_err(|failure| failure.to_string())?;
                    if agents
                        .iter()
                        .any(|agent| agent.name.as_deref() == session.agent_name.as_deref())
                    {
                        Err("agent from explicit placement still listed after workspace closure"
                            .into())
                    } else {
                        Ok(())
                    }
                })
                } else {
                    tolerated(closure)
                };
            if let Err(error) = close_result {
                let _ = self.store.fleet_step_finalizer(
                    &attempt_key,
                    FinalizerCommand::FailAttempt {
                        key: FinalizerKey::WorktreePruned,
                        error: error.clone(),
                        now_ms,
                    },
                    now_ms,
                );
                return Err(error);
            }
        }
        let _ = self.store.fleet_step_finalizer(
            &attempt_key,
            FinalizerCommand::Complete {
                key: FinalizerKey::WorktreePruned,
                now_ms,
            },
            now_ms,
        );
        let config = Arc::clone(&self.service.config);
        let state = self.store.fleet_state()?;
        let claims: Vec<_> = state
            .claims
            .claims
            .values()
            .filter(|claim| {
                claim.attempt.as_ref() == Some(&session.attempt)
                    && claim.state == kiln_fleet_core::ClaimState::Open
            })
            .map(|claim| (claim.identity.clone(), claim.fence))
            .collect();
        for (identity, fence) in claims {
            match self.store.fleet_claim(
                ClaimCommand::Release {
                    identity,
                    fence,
                    note: STOP_NOTE.to_owned(),
                },
                now_ms,
                &config.machine,
                &[],
            ) {
                Ok((ClaimOutcome::Released(ref claim), _)) => {
                    if let Some(issue_identifier) = self
                        .service
                        .resolve_linear_issue_for_claim(claim, &mut self.store)
                    {
                        self.service
                            .mirror_linear_event(LinearClaimMirrorEvent::Release {
                                issue_identifier,
                                holder: format!(
                                    "{}@{}/{}",
                                    claim.holder.tool, claim.holder.host, claim.holder.session
                                ),
                                scope: claim.scope.text(),
                                fence: claim.fence,
                                reason: STOP_NOTE.to_owned(),
                                expired: false,
                            });
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    let _ = self.store.fleet_step_finalizer(
                        &attempt_key,
                        FinalizerCommand::FailAttempt {
                            key: FinalizerKey::ClaimReleased,
                            error: error.clone(),
                            now_ms,
                        },
                        now_ms,
                    );
                    return Err(error);
                }
            }
        }
        let _ = self.store.fleet_step_finalizer(
            &attempt_key,
            FinalizerCommand::Complete {
                key: FinalizerKey::ClaimReleased,
                now_ms,
            },
            now_ms,
        );
        if let Some(attempt) = attempt
            && attempt.fence == session.fence
            && attempt.failure == Some(AttemptFailure::Unknown)
        {
            let termination = ExternalRef::new(
                SESSION_REFERENCE_NAMESPACE,
                WORKSPACE_CLOSED_KIND,
                session.identity.as_str(),
            )
            .map_err(|error| error.message)?;
            if let Err(error) =
                self.store
                    .reconcile_unknown(&attempt.identity, attempt.fence, &termination)
            {
                log::warn(
                    "dispatch.reconcile_failed",
                    json!({ "attempt": attempt.identity, "error": error }),
                );
            }
        }
        log::info(
            "dispatch.stopped",
            json!({ "session": session_id, "attempt": session.attempt }),
        );
        Ok(true)
    }

    // r[impl kiln.fleet.capture]
    fn capture(
        &mut self,
        herdr: &HerdrClient,
        session_id: &ContentId,
        commit: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let outcome = self.try_capture(herdr, session_id, commit, now_ms);
        let observation = match &outcome {
            Ok(_) => Observation::Captured,
            Err(error) => Observation::CaptureFailed {
                reason: bounded_reason(error),
            },
        };
        log::event(
            if outcome.is_ok() { "info" } else { "warn" },
            "dispatch.capture",
            json!({ "session": session_id, "commit": commit, "error": outcome.as_ref().err() }),
        );
        self.store.fleet_observe(session_id, observation, now_ms)?;
        if let (Ok(placeholders), Some(capturer)) = (outcome, self.capturer.clone()) {
            let config = Arc::clone(&self.service.config);
            let spawned = std::thread::Builder::new()
                .name("kiln-fleet-verify".into())
                .spawn(move || capturer.run_commands(&config, &placeholders));
            if let Err(error) = spawned {
                log::warn(
                    "dispatch.verify_spawn_failed",
                    json!({ "error": error.to_string() }),
                );
            }
        }
        Ok(true)
    }

    fn try_capture(
        &mut self,
        herdr: &HerdrClient,
        session_id: &ContentId,
        commit: &str,
        now_ms: u64,
    ) -> Result<Placeholders, String> {
        let capturer = self.capturer.clone().ok_or("capture is not configured")?;
        let session = self.session(session_id)?;
        let workspace = session
            .workspace
            .clone()
            .ok_or("session has no workspace")?;
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        if attempt.fence != session.fence {
            return Err("the attempt fence moved past this session".to_owned());
        }
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let plan = self
            .store
            .dispatch_plan(&attempt.identity)?
            .ok_or("attempt has no dispatch plan")?;
        let machine = herdr
            .inventory()
            .machine(&session.machine)
            .ok_or("session machine left the inventory")?;
        let location = fetch_location(machine, &self.service.config.machine, &workspace.path)?;
        let source = HandoffSource {
            location,
            branch: workspace.branch.clone(),
            commit: commit.to_owned(),
            session: session.identity.clone(),
        };
        let prepared = capturer.prepare(&work, &attempt, &plan, &source)?;
        log::info(
            "dispatch.exported",
            json!({ "session": session_id, "export": prepared.candidate_root.display().to_string() }),
        );
        let handoff = Capturer::materialize(&prepared, &work, &attempt, &plan)?;
        self.store.admit_candidate_handoff(
            &work,
            &attempt.identity,
            attempt.fence,
            now_ms,
            &handoff,
        )?;
        Ok(Placeholders {
            attempt: attempt.identity.as_str().to_owned(),
            fence: attempt.fence,
            verification_profile: prepared.profile_path,
            authority: prepared.authority_path,
            handoff: prepared.handoff_path,
            repository: work.repository,
        })
    }
}

/// Free slots of the dispatch kinds on machines observed this round.
#[must_use]
pub fn free_slots(inventory: &HerdrInventory, occupancy: &Occupancy, kinds: &[AgentKind]) -> u32 {
    free_slots_with_overrides(inventory, occupancy, kinds, |_| None)
}

/// Free slots of the dispatch kinds on machines observed this round, honoring
/// any live per-machine slot cap overrides returned by `override_cap`.
#[must_use]
pub fn free_slots_with_overrides<F>(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kinds: &[AgentKind],
    mut override_cap: F,
) -> u32
where
    F: FnMut(&str) -> Option<u32>,
{
    inventory
        .machines
        .iter()
        .filter_map(|machine| match occupancy.machines.get(&machine.label) {
            Some(MachineLoad::Available(counts)) => {
                if let Some(cap) = override_cap(&machine.label) {
                    if !machine
                        .agents
                        .iter()
                        .any(|agent| kinds.contains(&agent.kind))
                    {
                        return Some(0);
                    }
                    let used = kinds
                        .iter()
                        .map(|kind| counts.get(kind).copied().unwrap_or(0))
                        .fold(0_u32, u32::saturating_add);
                    Some(cap.saturating_sub(used))
                } else {
                    Some(
                        kinds
                            .iter()
                            .map(|kind| {
                                machine
                                    .slots(*kind)
                                    .saturating_sub(counts.get(kind).copied().unwrap_or(0))
                            })
                            .fold(0_u32, u32::saturating_add),
                    )
                }
            }
            _ => None,
        })
        .fold(0_u32, u32::saturating_add)
}

/// The machine the provider would place `repository`'s work on now.
#[must_use]
pub fn choose_machine(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kinds: &[AgentKind],
    repository: &str,
) -> Option<String> {
    let filtered = occupancy_for_repository(inventory, occupancy, repository);
    place(inventory, &filtered, kinds).map(|placement| placement.machine)
}

/// The machine the provider would place `repository`'s work on now under
/// explicit resource pressure ceilings and freshness policy.
#[must_use]
pub fn choose_machine_with_policy(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kinds: &[AgentKind],
    repository: &str,
    now_ms: u64,
    policy: &PressurePolicy,
) -> Option<String> {
    let filtered = occupancy_for_repository(inventory, occupancy, repository);
    place_with_policy(inventory, &filtered, kinds, now_ms, policy)
        .map(|placement| placement.machine)
}

fn occupancy_for_repository(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    repository: &str,
) -> Occupancy {
    let with_checkout: BTreeSet<&str> = inventory
        .machines
        .iter()
        .filter(|machine| machine.checkout(repository).is_some())
        .map(|machine| machine.label.as_str())
        .collect();
    Occupancy {
        machines: occupancy
            .machines
            .iter()
            .filter(|(label, _)| with_checkout.contains(label.as_str()))
            .map(|(label, load)| (label.clone(), load.clone()))
            .collect(),
        pressure: occupancy
            .pressure
            .iter()
            .filter(|(label, _)| with_checkout.contains(label.as_str()))
            .map(|(label, reading)| (label.clone(), reading.clone()))
            .collect(),
    }
}

/// Maximum number of deferred items sampled into one `dispatch.deferred` log line.
const MAX_LOGGED_DEFERRED_ITEMS: usize = 8;
/// Maximum number of distinct deferral reasons included in `dispatch.deferred` summary counts.
const MAX_LOGGED_DEFERRED_REASONS: usize = 8;
/// Maximum byte length of a single deferral reason emitted in structured logs.
const MAX_LOGGED_REASON_BYTES: usize = 128;
/// Maximum number of items sampled into `dispatch.tick` / `dispatch.expired` / `claims.swept`.
const MAX_LOGGED_TICK_ITEMS: usize = 8;

fn truncate_log_text(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    raw.get(..end).unwrap_or_default().to_owned()
}

/// Pure bounded structured-log payload builder for `dispatch.deferred`.
///
/// Guarantees every emitted JSON field stays strictly within
/// [`crate::log::MAX_LOG_FIELD_VALUE_BYTES`] even when hundreds of work items
/// are deferred in one tick.
#[must_use]
pub fn bounded_deferred_log_fields(deferred: &[(String, String)]) -> serde_json::Value {
    let mut reason_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, reason) in deferred {
        let key = truncate_log_text(reason, MAX_LOGGED_REASON_BYTES);
        *reason_counts.entry(key).or_insert(0) += 1;
    }
    let reasons: BTreeMap<String, usize> = reason_counts
        .into_iter()
        .take(MAX_LOGGED_DEFERRED_REASONS)
        .collect();
    let sample: Vec<[String; 2]> = deferred
        .iter()
        .take(MAX_LOGGED_DEFERRED_ITEMS)
        .map(|(work, reason)| {
            let short = work.get(..12).unwrap_or(work.as_str()).to_owned();
            [short, truncate_log_text(reason, MAX_LOGGED_REASON_BYTES)]
        })
        .collect();
    json!({
        "total": deferred.len(),
        "truncated": deferred.len() > MAX_LOGGED_DEFERRED_ITEMS,
        "reasons": reasons,
        "deferred": sample,
    })
}

fn bounded_tick_log_fields(free_slots: u32, performed: &[FleetEffect]) -> serde_json::Value {
    let sample: Vec<&FleetEffect> = performed.iter().take(MAX_LOGGED_TICK_ITEMS).collect();
    json!({
        "free_slots": free_slots,
        "total": performed.len(),
        "truncated": performed.len() > MAX_LOGGED_TICK_ITEMS,
        "performed": sample,
    })
}

/// The exact git base commit of the work.
#[must_use]
pub fn git_base(work: &ImplementationWork) -> Option<String> {
    work.base
        .as_ref()
        .filter(|base| {
            base.provider_namespace.as_str() == "git" && base.native_kind.as_str() == "commit"
        })
        .map(|base| base.native_id.as_str().to_owned())
}

/// Fleet scopes of the work's permitted paths: each path up to its first
/// glob segment, the whole repository when a path is empty, all glob or
/// unparseable (never narrower than the work).
#[must_use]
pub fn work_scopes(work: &ImplementationWork) -> Vec<FleetScope> {
    let whole = || parse_scope(&work.repository, kiln_fleet_core::WHOLE_REPOSITORY_PATH).ok();
    if work.permitted_paths.is_empty() {
        return whole().into_iter().collect();
    }
    let mut scopes = Vec::new();
    for path in &work.permitted_paths {
        let root: Vec<&str> = path
            .split('/')
            .take_while(|segment| !segment.contains(['*', '?', '[', '{']))
            .collect();
        let root = root.join("/");
        let scope = if root.is_empty() {
            whole()
        } else {
            parse_scope(&work.repository, &root).ok().or_else(whole)
        };
        if let Some(scope) = scope
            && !scopes.contains(&scope)
        {
            scopes.push(scope);
        }
    }
    scopes
}

/// `<worktree_root>/<attempt12>`, the path the herdr adapter creates.
///
/// # Errors
/// Returns a diagnostic for an invalid attempt identity.
pub fn worktree_path(machine: &HerdrMachine, attempt: &ContentId) -> Result<String, String> {
    Ok(format!(
        "{}/{}",
        machine.worktree_root.trim_end_matches('/'),
        attempt_short(attempt)?
    ))
}

/// BLAKE3 over the attempt, fence, machine, worktree path, branch and base:
/// the interactive plan's workspace identity, which the herdr receipt binds.
///
/// # Errors
/// Returns a diagnostic for an invalid identity.
pub fn workspace_identity(
    attempt: &ContentId,
    fence: u64,
    machine: &str,
    path: &str,
    branch: &str,
    base: &str,
) -> Result<ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    for field in [WORKSPACE_IDENTITY_SCHEMA, attempt.as_str()] {
        length_prefixed(&mut hasher, field);
    }
    hasher.update(&fence.to_be_bytes());
    for field in [machine, path, branch, base] {
        length_prefixed(&mut hasher, field);
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .map_err(|error| error.message)
}

fn length_prefixed(hasher: &mut blake3::Hasher, field: &str) {
    hasher.update(&u64::try_from(field.len()).unwrap_or(u64::MAX).to_be_bytes());
    hasher.update(field.as_bytes());
}

fn expected_output() -> Result<ContentId, String> {
    ContentId::from_blake3_hex(
        blake3::hash(EXPECTED_OUTPUT_SCHEMA.as_bytes())
            .to_hex()
            .to_string(),
    )
    .map_err(|error| error.message)
}

// r[impl kiln.fleet.transport]
/// The interactive dispatch plan for one claimed attempt on `machine`.
///
/// # Errors
/// Returns a diagnostic when the work has no git base or identities fail.
pub fn interactive_plan(
    work: &ImplementationWork,
    attempt: &ImplementationAttempt,
    machine: &HerdrMachine,
) -> Result<ImplementationDispatchPlan, String> {
    let work_identity = work.identity().map_err(|error| error.message)?;
    let base = git_base(work).ok_or("work has no exact git base commit")?;
    let branch = branch_name(&work_identity, &attempt.identity);
    let path = worktree_path(machine, &attempt.identity)?;
    let mut paths = Vec::new();
    for path in &work.permitted_paths {
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    Ok(ImplementationDispatchPlan {
        schema: DISPATCH_PLAN_SCHEMA.to_owned(),
        work_identity,
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: DispatchWorkspace {
            identity: workspace_identity(
                &attempt.identity,
                attempt.fence,
                &machine.label,
                &path,
                &branch,
                &base,
            )?,
            isolation: WorkspaceIsolation::InteractiveWorktree,
            network: true,
            credentials: true,
            projection: None,
        },
        provider_profile: ProviderProfileId::new(INTERACTIVE_PROVIDER_PROFILE)
            .map_err(|error| error.message)?,
        permitted_paths: paths,
        permitted_effects: work.permitted_effects.clone(),
        controls: DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: work
            .budget
            .minutes_per_attempt
            .min(MAX_INTERACTIVE_DEADLINE_MINUTES),
        token_budget: INTERACTIVE_TOKEN_BUDGET,
        invocation_budget: INTERACTIVE_INVOCATION_BUDGET,
        expected_output: expected_output()?,
        execution: None,
    })
}

/// The inventory machine whose workspace identity the plan carries.
#[must_use]
pub fn planned_machine<'a>(
    inventory: &'a HerdrInventory,
    plan: &ImplementationDispatchPlan,
    attempt: &ImplementationAttempt,
    work: &ImplementationWork,
) -> Option<&'a HerdrMachine> {
    let work_identity = work.identity().ok()?;
    let base = git_base(work)?;
    let branch = branch_name(&work_identity, &attempt.identity);
    inventory.machines.iter().find(|machine| {
        worktree_path(machine, &attempt.identity)
            .and_then(|path| {
                workspace_identity(
                    &attempt.identity,
                    attempt.fence,
                    &machine.label,
                    &path,
                    &branch,
                    &base,
                )
            })
            .is_ok_and(|identity| identity == plan.workspace.identity)
    })
}

const fn core_status(status: HerdrStatus) -> AgentStatus {
    match status {
        HerdrStatus::Idle => AgentStatus::Idle,
        HerdrStatus::Working => AgentStatus::Working,
        HerdrStatus::Blocked => AgentStatus::Blocked,
        HerdrStatus::Done => AgentStatus::Done,
        HerdrStatus::Unknown => AgentStatus::Unknown,
    }
}

/// Map a herdr status observation onto the core observation.
#[must_use]
pub const fn core_observation(observation: AgentObservation) -> Observation {
    match observation {
        AgentObservation::Gone => Observation::Gone,
        AgentObservation::Status(status) => Observation::Status {
            status: core_status(status),
        },
    }
}

fn short_identity(identity: &ContentId) -> String {
    identity
        .as_str()
        .chars()
        .take(SHORT_IDENTITY_CHARS)
        .collect()
}

/// Where Kiln fetches a session's commit: through the machine's ssh target,
/// which keeps Kiln's account out of the agents' homes, or, only on the
/// coordinator without one, from the worktree path directly.
fn fetch_location(machine: &HerdrMachine, coordinator: &str, path: &str) -> Result<String, String> {
    match &machine.ssh_target {
        Some(target) => Ok(format!("{target}:{path}")),
        None if machine.label == coordinator => Ok(path.to_owned()),
        None => Err(format!(
            "machine {} has no ssh_target to fetch handoffs from",
            machine.label
        )),
    }
}

fn bounded_reason(reason: &str) -> String {
    let cleaned: String = reason
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(MAX_REASON_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "unspecified".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_adapter_herdr::{AgentSlots, HerdrEnvironment, INVENTORY_SCHEMA, KindCounts};
    use std::collections::BTreeMap;

    fn machine(label: &str, repository: bool, slots: u32) -> HerdrMachine {
        HerdrMachine {
            label: label.into(),
            herdr_machine: None,
            ssh_target: Some(format!("kiln@{label}")),
            worktree_root: "/srv/worktrees".into(),
            repositories: if repository {
                BTreeMap::from([("OnixResearch/kiln".into(), "/srv/kiln".into())])
            } else {
                BTreeMap::new()
            },
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots,
                args: vec![],
            }],
        }
    }

    fn inventory() -> HerdrInventory {
        HerdrInventory {
            schema: INVENTORY_SCHEMA.into(),
            executable: "/bin/herdr".into(),
            backend: None,
            session: "kiln".into(),
            environment: HerdrEnvironment {
                home: "/home/kiln".into(),
                path: "/bin".into(),
                xdg_runtime_dir: None,
                xdg_config_home: None,
                ssh_auth_sock: None,
            },
            timeout_ms: 1_000,
            start_timeout_ms: 1_000,
            max_output_bytes: 4_096,
            machines: vec![machine("aspen1", false, 4), machine("aspen3", true, 2)],
        }
    }

    #[test]
    // r[verify kiln.fleet.capture]
    fn handoffs_are_fetched_through_the_ssh_target_even_on_the_coordinator() {
        let path = "/srv/worktrees/aaaaaaaaaaaa";
        let mut local = machine("britton-desktop", true, 1);
        assert_eq!(
            fetch_location(&local, "britton-desktop", path),
            Ok(format!("kiln@britton-desktop:{path}"))
        );
        assert_eq!(
            fetch_location(&machine("aspen3", true, 1), "britton-desktop", path),
            Ok(format!("kiln@aspen3:{path}"))
        );
        local.ssh_target = None;
        assert_eq!(
            fetch_location(&local, "britton-desktop", path),
            Ok(path.to_owned())
        );
        let mut remote = machine("aspen3", true, 1);
        remote.ssh_target = None;
        assert!(fetch_location(&remote, "britton-desktop", path).is_err());
    }

    #[test]
    // r[verify kiln.fleet.dispatch]
    fn free_slots_and_placement_follow_observed_occupancy_and_checkouts() {
        let inventory = inventory();
        let counts = |used: u32| MachineLoad::Available(KindCounts::from([(AgentKind::Omp, used)]));
        let occupancy = Occupancy {
            machines: BTreeMap::from([("aspen1".into(), counts(1)), ("aspen3".into(), counts(1))]),
            pressure: BTreeMap::new(),
        };
        assert_eq!(free_slots(&inventory, &occupancy, &[AgentKind::Omp]), 4);
        assert_eq!(free_slots(&inventory, &occupancy, &[AgentKind::Claude]), 0);
        assert_eq!(
            choose_machine(
                &inventory,
                &occupancy,
                &[AgentKind::Omp],
                "onixresearch/KILN"
            ),
            Some("aspen3".to_owned())
        );
        assert_eq!(
            choose_machine(&inventory, &occupancy, &[AgentKind::Omp], "other/repo"),
            None
        );
        let full = Occupancy {
            machines: BTreeMap::from([("aspen3".into(), counts(2))]),
            pressure: BTreeMap::new(),
        };
        assert_eq!(free_slots(&inventory, &full, &[AgentKind::Omp]), 0);
        assert_eq!(
            choose_machine(&inventory, &full, &[AgentKind::Omp], "OnixResearch/kiln"),
            None
        );
    }

    #[test]
    fn choose_machine_with_policy_routes_around_saturated_host() {
        let inventory = HerdrInventory {
            schema: kiln_adapter_herdr::INVENTORY_SCHEMA.to_owned(),
            executable: std::path::PathBuf::from("/bin/herdr"),
            backend: None,
            session: "kiln".to_owned(),
            environment: kiln_adapter_herdr::HerdrEnvironment {
                home: "/home/kiln".to_owned(),
                path: "/bin".to_owned(),
                xdg_runtime_dir: None,
                xdg_config_home: None,
                ssh_auth_sock: None,
            },
            timeout_ms: 1_000,
            start_timeout_ms: 1_000,
            max_output_bytes: 4_096,
            machines: vec![machine("aspen1", true, 2), machine("aspen3", true, 2)],
        };
        let counts = |used: u32| MachineLoad::Available(KindCounts::from([(AgentKind::Omp, used)]));
        let now_ms = 500_000;
        let occupancy = Occupancy {
            machines: BTreeMap::from([("aspen1".into(), counts(0)), ("aspen3".into(), counts(1))]),
            pressure: BTreeMap::from([
                (
                    "aspen1".into(),
                    kiln_adapter_herdr::HostPressure {
                        cpu_permille: 980,
                        memory_permille: 500,
                        gpu_permille: None,
                        observed_at_ms: now_ms,
                    },
                ),
                (
                    "aspen3".into(),
                    kiln_adapter_herdr::HostPressure {
                        cpu_permille: 200,
                        memory_permille: 300,
                        gpu_permille: Some(150),
                        observed_at_ms: now_ms,
                    },
                ),
            ]),
        };
        // aspen1 has 0 agents but exceeds CPU ceiling -> chooses aspen3 despite 1 active agent.
        assert_eq!(
            choose_machine_with_policy(
                &inventory,
                &occupancy,
                &[AgentKind::Omp],
                "OnixResearch/kiln",
                now_ms,
                &PressurePolicy::default(),
            ),
            Some("aspen3".to_owned())
        );
    }

    #[test]
    fn statuses_map_one_to_one_and_missing_agents_are_gone() {
        assert_eq!(core_observation(AgentObservation::Gone), Observation::Gone);
        for (herdr, core) in [
            (HerdrStatus::Idle, AgentStatus::Idle),
            (HerdrStatus::Working, AgentStatus::Working),
            (HerdrStatus::Blocked, AgentStatus::Blocked),
            (HerdrStatus::Done, AgentStatus::Done),
            (HerdrStatus::Unknown, AgentStatus::Unknown),
        ] {
            assert_eq!(
                core_observation(AgentObservation::Status(herdr)),
                Observation::Status { status: core }
            );
        }
    }

    #[test]
    fn workspace_identity_binds_every_field() {
        let attempt = ContentId::from_blake3_hex("a".repeat(64)).unwrap_or_else(|_| unreachable!());
        let base = workspace_identity(&attempt, 1, "aspen3", "/w/a", "b", "c");
        assert!(base.is_ok());
        for other in [
            workspace_identity(&attempt, 2, "aspen3", "/w/a", "b", "c"),
            workspace_identity(&attempt, 1, "aspen1", "/w/a", "b", "c"),
            workspace_identity(&attempt, 1, "aspen3", "/w/b", "b", "c"),
            workspace_identity(&attempt, 1, "aspen3", "/w/a", "x", "c"),
            workspace_identity(&attempt, 1, "aspen3", "/w/a", "b", "d"),
        ] {
            assert_ne!(other, base);
        }
    }

    #[test]
    fn free_slots_with_overrides_applies_live_slot_caps() {
        let inventory = inventory();
        let counts = |used: u32| MachineLoad::Available(KindCounts::from([(AgentKind::Omp, used)]));
        let occupancy = Occupancy {
            machines: BTreeMap::from([("aspen1".into(), counts(1)), ("aspen3".into(), counts(1))]),
            pressure: BTreeMap::new(),
        };
        // Static: aspen1 (4 - 1 = 3) + aspen3 (2 - 1 = 1) = 4.
        assert_eq!(
            free_slots_with_overrides(&inventory, &occupancy, &[AgentKind::Omp], |_| None),
            4
        );
        // Live override raises aspen3 from 2 -> 6 and throttles aspen1 from 4 -> 1 (0 free).
        assert_eq!(
            free_slots_with_overrides(&inventory, &occupancy, &[AgentKind::Omp], |label| {
                match label {
                    "aspen1" => Some(1),
                    "aspen3" => Some(6),
                    _ => None,
                }
            }),
            5
        );
        // Unsupported kind still yields 0 even with a non-zero live override.
        assert_eq!(
            free_slots_with_overrides(&inventory, &occupancy, &[AgentKind::Claude], |_| Some(8)),
            0
        );
    }

    #[test]
    fn bounded_deferred_log_fields_stays_admissible_for_large_backlog() {
        let large_backlog: Vec<(String, String)> = (0..400_u32)
            .map(|idx| {
                (
                    format!("{idx:064x}"),
                    "work has no exact git base commit".to_owned(),
                )
            })
            .collect();

        // Negative proof: raw unbounded deferred array triggers FieldOverBound.
        assert_eq!(
            crate::log::admit_log_fields(
                "info",
                "dispatch.deferred",
                &json!({ "deferred": large_backlog }),
            ),
            Err(crate::log::LogAdmissionError::FieldOverBound)
        );

        // Positive proof: bounded summary is admitted cleanly by bounded-observability-core.
        let bounded = bounded_deferred_log_fields(&large_backlog);
        assert_eq!(bounded.get("total"), Some(&json!(400)));
        assert_eq!(bounded.get("truncated"), Some(&json!(true)));
        assert_eq!(
            bounded.pointer("/reasons/work has no exact git base commit"),
            Some(&json!(400))
        );
        assert_eq!(
            bounded
                .get("deferred")
                .and_then(|v| v.as_array())
                .map(Vec::len),
            Some(MAX_LOGGED_DEFERRED_ITEMS)
        );
        assert!(
            crate::log::admit_log_fields("info", "dispatch.deferred", &bounded).is_ok(),
            "bounded dispatch.deferred payload must pass log admission"
        );
    }
}
