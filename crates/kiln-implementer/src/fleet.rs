//! Durable fleet state: claims, interactive sessions and decisions.
//!
//! The state is one versioned JSON row, [`FleetState`], under kind
//! [`FLEET_STATE_KIND`] in `implementation_state`. Every mutating method loads
//! it, decides with the pure rules in `kiln_core::fleet` and saves it in one
//! immediate SQLite transaction, like the work and attempt ledgers. Methods
//! that need attempt facts read the work and attempt ledgers in that same
//! transaction; this module never writes them. Read-only methods use a
//! deferred transaction and save nothing.

use std::collections::{BTreeMap, BTreeSet};

use kiln_core::fleet::admission::{
    AdmissionContext, AdmissionMutationKind, AdmissionRejection, AdmissionRequest, admit_mutation,
};
use kiln_core::fleet::drift::{
    DEFAULT_STATUS_STALE_AFTER_MS, MachineDriftState, MachineObservedStatus, MachineSpec,
    SpecUpdateError, SpecUpdateRequest, apply_spec_update, classify_machine_drift,
};
use kiln_core::fleet::finalizers::{
    FinalizerCommand, FinalizerEffect, FinalizerError, FinalizerState, step_finalizers,
};
use kiln_core::fleet::scheduling::{CordonState, FleetDisruptionBudget, MachineTaint};
use kiln_core::fleet::watch::{
    WatchError, WatchEvent, WatchEventKind, WatchResourceKind, WatchRing,
};
use kiln_core::fleet::{
    self, AttemptScope, AttemptView, AttemptViewState, BoardPost, BoardPostKind, BoardReadResult,
    ClaimCommand, ClaimContext, ClaimEffect, ClaimOutcome, Decision, DecisionLedger,
    FleetClaimRegistry, FleetEffect, FleetPolicy, FleetSession, ForeignClaim, MentionGraph,
    MentionTarget, Observation, Placement, QuotaFailoverRequest, SessionLedger, SpawnMemberRequest,
    SwarmLedger, SwarmMember, SwarmMemberState, SwarmRun, SwarmRunConfig, TickInput,
    VerdictDecision, VerdictOutcome, VerifierVerdict, WHOLE_REPOSITORY_PATH, WatchdogAction,
};
use kiln_core::implementation::{
    AttemptLedger, DEFAULT_LEASE_MS, INTERACTIVE_PROVIDER_PROFILE, ImplementationAttempt,
    TransportLaunches, WorkLedger,
};
use kiln_core::types::{ContentId, Diagnostic, EffectId};
use rusqlite::{Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::authority_bridge::{self, DispatchGate};
use crate::{
    ATTEMPT_KIND, Implementer, TRANSPORT_LAUNCH_KIND, WORK_KIND, diagnostic, load, load_version,
    save, text,
};

/// `implementation_state` row holding the fleet state.
pub const FLEET_STATE_KIND: &str = "fleet";
pub const FLEET_STATE_SCHEMA: &str = "kiln.fleet-state.v1";
/// Lease used only to probe whether ranked work could be claimed now. The
/// probe runs on a scratch copy of the attempt ledger; nothing is claimed.
const READINESS_PROBE_LEASE_MS: u64 = DEFAULT_LEASE_MS;
/// Maximum number of durable watch events retained in `fleet_watch_log`.
const MAX_DURABLE_WATCH_LOG_ROWS: u64 = 10_000;
/// Maximum number of watch events returned per `fleet_watch_since` query.
const WATCH_LOG_QUERY_LIMIT: usize = 512;

/// Fleet claims, sessions, decisions, swarm runs, drift, scheduling, finalizers and watch ring,
/// persisted as one versioned blob.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetState {
    pub schema: String,
    pub claims: FleetClaimRegistry,
    pub sessions: SessionLedger,
    pub decisions: DecisionLedger,
    #[serde(default)]
    pub swarms: SwarmLedger,
    #[serde(default)]
    pub machine_specs: BTreeMap<String, MachineSpec>,
    #[serde(default)]
    pub machine_statuses: BTreeMap<String, MachineObservedStatus>,
    #[serde(default)]
    pub machine_cordons: BTreeMap<String, CordonState>,
    #[serde(default)]
    pub machine_taints: BTreeMap<String, Vec<MachineTaint>>,
    #[serde(default)]
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    #[serde(default)]
    pub finalizers: BTreeMap<String, FinalizerState>,
    #[serde(default)]
    pub watch: WatchRing,
}

impl Default for FleetState {
    fn default() -> Self {
        Self {
            schema: FLEET_STATE_SCHEMA.to_string(),
            claims: FleetClaimRegistry::default(),
            sessions: SessionLedger::default(),
            decisions: DecisionLedger::default(),
            swarms: SwarmLedger::default(),
            machine_specs: BTreeMap::new(),
            machine_statuses: BTreeMap::new(),
            machine_cordons: BTreeMap::new(),
            machine_taints: BTreeMap::new(),
            disruption_budgets: Vec::new(),
            finalizers: BTreeMap::new(),
            watch: WatchRing::default(),
        }
    }
}

/// Consistent single-transaction read snapshot of fleet, work, and attempt state.
#[derive(Clone, Debug)]
pub struct FleetSnapshot {
    pub observation_version: String,
    pub head_rv: u64,
    pub fleet: FleetState,
    pub work: WorkLedger,
    pub attempts: AttemptLedger,
    pub ready_work: u32,
    pub attempt_views: Vec<AttemptView>,
}

/// Combined spec, observed status, and deterministic drift classification for one machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineDriftReport {
    pub machine: String,
    pub spec: Option<MachineSpec>,
    pub status: Option<MachineObservedStatus>,
    pub drift: MachineDriftState,
}

/// Persisted scheduling controls snapshot (cordons, static taints, disruption budgets).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetSchedulingState {
    pub cordons: BTreeMap<String, CordonState>,
    pub taints: BTreeMap<String, Vec<MachineTaint>>,
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
}

/// Work and attempt ledgers read beside the fleet state.
struct Ledgers {
    work: WorkLedger,
    attempts: AttemptLedger,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Access {
    Read,
    Write,
}

impl Implementer {
    /// The persisted fleet state; empty before the first fleet write.
    ///
    /// # Errors
    /// Returns the store diagnostic, or `fleet_state_schema` for a row written
    /// under another schema.
    pub fn fleet_state(&mut self) -> Result<FleetState, String> {
        self.with_fleet(Access::Read, |fleet| Ok(fleet.clone()))
    }

    /// Monotonic version of the persisted fleet state row. Readers use it to
    /// observe changes without copying or deserializing the registry blob.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_version(&mut self) -> Result<u64, String> {
        let transaction = begin(&mut self.connection, Access::Read)?;
        let version = load_version(&transaction, FLEET_STATE_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(version)
    }

    /// BLAKE3 identity of the fleet, work and attempt row versions. A change in
    /// any projection the console reads changes this value, even when the
    /// fleet claim registry itself is untouched. Reads only the integer version
    /// columns without deserializing any ledger blobs.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_observation_version(&mut self) -> Result<String, String> {
        let transaction = begin(&mut self.connection, Access::Read)?;
        let fleet = load_version(&transaction, FLEET_STATE_KIND)?;
        let work = load_version(&transaction, WORK_KIND)?;
        let attempts = load_version(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(
            blake3::hash(format!("{fleet}:{work}:{attempts}").as_bytes())
                .to_hex()
                .to_string(),
        )
    }

    /// Single-transaction consistent snapshot of fleet, work, and attempt ledgers
    /// plus derived observation version, ready count, and attempt views.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_snapshot(&mut self, now_ms: u64) -> Result<FleetSnapshot, String> {
        let transaction = begin(&mut self.connection, Access::Read)?;
        let (fleet, fleet_ver) = load_fleet(&transaction)?;
        let (work, work_ver) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, attempts_ver) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        let observation_version = blake3::hash(
            format!("{fleet_ver}:{work_ver}:{attempts_ver}").as_bytes(),
        )
        .to_hex()
        .to_string();
        let ready = ready_work(&work, &attempts, now_ms);
        let views = attempt_views(&attempts, &fleet.sessions, now_ms);
        let head_rv = fleet.watch.head_rv();
        Ok(FleetSnapshot {
            observation_version,
            head_rv,
            fleet,
            work,
            attempts,
            ready_work: ready,
            attempt_views: views,
        })
    }

    /// Current monotonic `resourceVersion` head of the fleet watch ring.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_head_rv(&mut self) -> Result<u64, String> {
        let transaction = begin(&mut self.connection, Access::Read)?;
        if let Some((_, head_rv)) = watch_log_bounds(&transaction)? {
            transaction.commit().map_err(text)?;
            return Ok(head_rv);
        }
        let (fleet, _) = load_fleet(&transaction)?;
        transaction.commit().map_err(text)?;
        Ok(fleet.watch.head_rv())
    }

    /// Return all watch events strictly after `cursor_rv`, or a [`WatchError`]
    /// if the cursor has been evicted (`TooOld`) or is ahead of `head_rv`.
    ///
    /// # Errors
    /// Returns the store diagnostic on SQLite/decoding failure.
    pub fn fleet_watch_since(
        &mut self,
        cursor_rv: u64,
    ) -> Result<Result<(u64, Vec<WatchEvent>), WatchError>, String> {
        let transaction = begin(&mut self.connection, Access::Read)?;
        let Some((oldest_rv, head_rv)) = watch_log_bounds(&transaction)? else {
            let (fleet, _) = load_fleet(&transaction)?;
            transaction.commit().map_err(text)?;
            let head_rv = fleet.watch.head_rv();
            return Ok(fleet
                .watch
                .watch_since(cursor_rv)
                .map(|events| (head_rv, events)));
        };

        if cursor_rv > head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::CursorAhead {
                cursor_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv > 0 && cursor_rv.saturating_add(1) < oldest_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv == head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Ok((head_rv, Vec::new())));
        }

        let events = query_watch_log_since(&transaction, cursor_rv, WATCH_LOG_QUERY_LIMIT)?;
        transaction.commit().map_err(text)?;
        Ok(Ok((head_rv, events)))
    }

    /// Update one machine's desired `MachineSpec` with optimistic generation CAS
    /// and validating admission.
    ///
    /// # Errors
    /// Returns a diagnostic string (`fleet_drift_generation_stale`, `fleet_resource_version_conflict`,
    /// `fleet_operator_required`, `fleet_drift_invalid`, or store error).
    pub fn fleet_set_machine_spec(
        &mut self,
        request: &SpecUpdateRequest,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(MachineSpec, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineSpecUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            let current = fleet.machine_specs.get(&request.machine);
            let next = apply_spec_update(current, request, now_ms).map_err(spec_error)?;
            let kind = if current.is_some() {
                WatchEventKind::Modified
            } else {
                WatchEventKind::Added
            };
            fleet
                .machine_specs
                .insert(request.machine.clone(), next.clone());
            let payload = serde_json::to_string(&next).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                kind,
                WatchResourceKind::MachineDrift,
                request.machine.clone(),
                now_ms,
                payload,
            )?;
            Ok((next, event.rv))
        })
    }

    /// Record a machine's observed NixOS status and conditions.
    ///
    /// # Errors
    /// Returns a diagnostic string on invalid input or store error.
    pub fn fleet_report_machine_status(
        &mut self,
        status: MachineObservedStatus,
        now_ms: u64,
    ) -> Result<(MachineDriftReport, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let machine = status.machine.clone();
            let existed = fleet.machine_statuses.contains_key(&machine);
            fleet.machine_statuses.insert(machine.clone(), status.clone());
            let spec = fleet.machine_specs.get(&machine).cloned();
            let drift = classify_machine_drift(
                spec.as_ref(),
                Some(&status),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let report = MachineDriftReport {
                machine: machine.clone(),
                spec,
                status: Some(status),
                drift,
            };
            let payload = serde_json::to_string(&report).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::MachineDrift,
                machine,
                now_ms,
                payload,
            )?;
            Ok((report, event.rv))
        })
    }

    /// Compute deterministic drift classifications across all known machines.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_machine_drift(
        &mut self,
        machines: &[String],
        stale_after_ms: u64,
        now_ms: u64,
    ) -> Result<BTreeMap<String, MachineDriftReport>, String> {
        self.with_fleet(Access::Read, |fleet| {
            let mut names: BTreeSet<String> = machines.iter().cloned().collect();
            names.extend(fleet.machine_specs.keys().cloned());
            names.extend(fleet.machine_statuses.keys().cloned());
            let mut reports = BTreeMap::new();
            for machine in names {
                let spec = fleet.machine_specs.get(&machine).cloned();
                let status = fleet.machine_statuses.get(&machine).cloned();
                let drift = classify_machine_drift(
                    spec.as_ref(),
                    status.as_ref(),
                    stale_after_ms,
                    now_ms,
                );
                reports.insert(
                    machine.clone(),
                    MachineDriftReport {
                        machine,
                        spec,
                        status,
                        drift,
                    },
                );
            }
            Ok(reports)
        })
    }

    /// Cordon a machine for maintenance/deploy after checking validating admission
    /// and every applicable [`FleetDisruptionBudget`].
    ///
    /// # Errors
    /// Returns `fleet_disruption_budget_exceeded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    pub fn fleet_cordon_machine(
        &mut self,
        machine: &str,
        reason: String,
        drain_deadline_ms: u64,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(CordonState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineCordon,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: Some(machine.to_owned()),
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            let state = CordonState::Cordoned {
                reason,
                since_ms: now_ms,
                drain_deadline_ms,
            };
            fleet
                .machine_cordons
                .insert(machine.to_owned(), state.clone());
            let payload = serde_json::to_string(&state).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((state, event.rv))
        })
    }

    /// Uncordon a machine back into active scheduling, refusing degraded machines.
    ///
    /// # Errors
    /// Returns `fleet_machine_degraded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    pub fn fleet_uncordon_machine(
        &mut self,
        machine: &str,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(CordonState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let drift = classify_machine_drift(
                fleet.machine_specs.get(machine),
                fleet.machine_statuses.get(machine),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let is_degraded = matches!(drift, MachineDriftState::Degraded { .. });
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineUncordon,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: is_degraded,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet
                .machine_cordons
                .insert(machine.to_owned(), CordonState::Active);
            let payload = serde_json::to_string(&CordonState::Active).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((CordonState::Active, event.rv))
        })
    }

    /// Replace static scheduling taints on one machine.
    ///
    /// # Errors
    /// Returns admission or store diagnostics.
    pub fn fleet_set_machine_taints(
        &mut self,
        machine: &str,
        taints: Vec<MachineTaint>,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(Vec<MachineTaint>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineTaintUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet
                .machine_taints
                .insert(machine.to_owned(), taints.clone());
            let payload = serde_json::to_string(&taints).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((taints, event.rv))
        })
    }

    /// Replace active [`FleetDisruptionBudget`] policies.
    ///
    /// # Errors
    /// Returns admission or store diagnostics.
    pub fn fleet_set_disruption_budgets(
        &mut self,
        budgets: Vec<FleetDisruptionBudget>,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(Vec<FleetDisruptionBudget>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::DisruptionBudgetUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet.disruption_budgets = budgets.clone();
            let payload = serde_json::to_string(&budgets).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::DisruptionBudget,
                "disruption_budgets".to_owned(),
                now_ms,
                payload,
            )?;
            Ok((budgets, event.rv))
        })
    }

    /// Read persisted scheduling controls (cordons, taints, disruption budgets).
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_scheduling_state(&mut self) -> Result<FleetSchedulingState, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(FleetSchedulingState {
                cordons: fleet.machine_cordons.clone(),
                taints: fleet.machine_taints.clone(),
                disruption_budgets: fleet.disruption_budgets.clone(),
            })
        })
    }

    /// Apply one pure [`FinalizerCommand`] to `attempt_id`'s lifecycle finalizer state
    /// and record the resulting watch event.
    ///
    /// # Errors
    /// Returns a formatted `fleet_finalizer_*` diagnostic or store error.
    pub fn fleet_step_finalizer(
        &mut self,
        attempt_id: &str,
        command: FinalizerCommand,
        now_ms: u64,
    ) -> Result<(FinalizerState, Vec<FinalizerEffect>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let current = fleet
                .finalizers
                .get(attempt_id)
                .cloned()
                .unwrap_or_default();
            let existed = fleet.finalizers.contains_key(attempt_id);
            let (next, effects) = step_finalizers(&current, command).map_err(finalizer_error)?;
            fleet
                .finalizers
                .insert(attempt_id.to_owned(), next.clone());
            let payload = serde_json::to_string(&next).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::Finalizer,
                attempt_id.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((next, effects, event.rv))
        })
    }

    /// Read all tracked attempt finalizer states.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_finalizers(&mut self) -> Result<BTreeMap<String, FinalizerState>, String> {
        self.with_fleet(Access::Read, |fleet| Ok(fleet.finalizers.clone()))
    }

    /// The repository and permitted paths of every current, unexpired attempt
    /// in a claimed, executing, candidate-produced or verifying phase.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_attempt_scopes(&mut self, now_ms: u64) -> Result<Vec<AttemptScope>, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, _| {
            Ok(attempt_scopes(&ledgers.work, &ledgers.attempts, now_ms))
        })
    }

    // r[impl kiln.fleet.claims]
    /// Decide one claim command against the fleet claims, the live attempts'
    /// scopes (derived in the same transaction) and the caller's open foreign
    /// swarm claims. A conflict is an `Ok` outcome with no effects.
    ///
    /// # Errors
    /// Returns the claim diagnostic (`fleet_claim_stale`, `fleet_claim_lease`,
    /// ...) or the store diagnostic; nothing is saved then.
    pub fn fleet_claim(
        &mut self,
        command: ClaimCommand,
        now_ms: u64,
        coordinator: &str,
        foreign: &[ForeignClaim],
    ) -> Result<(ClaimOutcome, Vec<ClaimEffect>), String> {
        self.with_fleet_ledgers_tx(Access::Write, |transaction, ledgers, fleet| {
            // Enforce Fleet Disruption Budgets on whole-machine (`<host> system`) claims.
            if let ClaimCommand::Acquire { ref scope, .. } = command
                && scope.is_whole_machine()
            {
                let host = scope.target_text();
                let mut unavailable = unavailable_hosts(fleet, now_ms);
                // Re-claiming a host already cordoned/unavailable is idempotent;
                // only reject if adding `host` exceeds a budget.
                let ctx = AdmissionContext {
                    head_rv: fleet.watch.head_rv(),
                    budgets: fleet.disruption_budgets.clone(),
                    unavailable_hosts: std::mem::take(&mut unavailable),
                };
                let req = AdmissionRequest {
                    kind: AdmissionMutationKind::ClaimAcquire,
                    actor: coordinator.to_owned(),
                    expected_resource_version: None,
                    require_operator: false,
                    actor_is_operator: true,
                    disruption_candidate: Some(host.to_owned()),
                    target_machine_degraded: false,
                };
                admit_mutation(&req, &ctx).map_err(admission_error)?;
            }
            let attempts = attempt_scopes(&ledgers.work, &ledgers.attempts, now_ms);
            let context = ClaimContext {
                now_ms,
                attempts: &attempts,
                foreign,
                coordinator,
            };
            let (claims, outcome, effects) =
                fleet::decide(&fleet.claims, command, &context).map_err(diagnostic)?;
            fleet.claims = claims;
            record_claim_watch_outcome(transaction, fleet, &outcome, now_ms)?;
            Ok((outcome, effects))
        })
    }

    // r[impl kiln.fleet.mirror]
    /// Claim and release articles still pending, rendered again for posting.
    ///
    /// # Errors
    /// Returns the rendering or store diagnostic.
    pub fn fleet_pending_mirror(&mut self, coordinator: &str) -> Result<Vec<ClaimEffect>, String> {
        self.with_fleet(Access::Read, |fleet| {
            fleet::pending_mirror_effects(&fleet.claims, coordinator).map_err(diagnostic)
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.implementation.authority.dispatch]
    /// Bind a new `Placing` session for a placed attempt: the durable launch
    /// record every later launch effect of the fleet tick needs.
    ///
    /// After the fence, work and session refusals, the launch's exact
    /// `Dispatch` request (the attempt's reservation effect, plan, machine and
    /// agent kind) is admitted in the same transaction, before the session is
    /// saved; a denial binds nothing.
    ///
    /// # Errors
    /// Refuses an attempt and fence that do not own the current unexpired
    /// claim (`implementation_fence_stale`), a placement whose work is not the
    /// attempt's frozen work, an attempt that already has a live session,
    /// every `session::bind` refusal and the redacted authority denial.
    pub fn fleet_bind_session(
        &mut self,
        placement: Placement,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, None, now_ms)
    }

    /// Bind only if the dispatcher still holds the exact reservation it selected.
    pub fn fleet_bind_reserved_session(
        &mut self,
        placement: Placement,
        expected: &EffectId,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, Some(expected), now_ms)
    }

    fn bind_session(
        &mut self,
        placement: Placement,
        expected: Option<&EffectId>,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.with_fleet_dispatch(Access::Write, now_ms, |tx, ledgers, fleet, gate| {
            let attempt = ledgers
                .attempts
                .get(&placement.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, placement.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            let reserved = attempt.dispatch.as_ref().map(|reservation| &reservation.effect_id);
            if expected.is_some() && expected != reserved {
                return Err("fleet_placement_stale: reservation changed before session bind".into());
            }
            let (moved, _) = load::<Option<kiln_core::fleet::placement::MovePlan>>(
                tx, &crate::admission::moved_attempt_row(&placement.attempt),
            )?;
            if let Some(moved) = moved
                && (expected != Some(&moved.new_reservation) || placement.machine != moved.request.destination)
            {
                return Err("fleet_placement_stale: session bind must match the moved reservation and destination".into());
            }
            if attempt.work_identity != placement.work
                || attempt.work_revision != placement.work_revision
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "placement.work",
                    "placement work is not the attempt's frozen work",
                )));
            }
            if fleet
                .sessions
                .sessions
                .values()
                .any(|session| session.attempt == placement.attempt && !session.state.is_ended())
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "session.attempt",
                    "the attempt already has a live session",
                )));
            }
            let session = FleetSession::placing(placement, now_ms).map_err(diagnostic)?;
            let sessions = fleet::bind(&fleet.sessions, session.clone()).map_err(diagnostic)?;
            authorize_launch(gate, ledgers, attempt, &session)?;
            fleet.sessions = sessions;
            Ok(session)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit a bound session's exact `Dispatch` request again, immediately
    /// before each launch effect: worktree creation and agent start, adopting
    /// an agent found already created after a restart, and the first prompt.
    /// It saves nothing. In the process that bound the session this
    /// revalidates the bind's session; a revoked grant, a stale revocation
    /// view or a replaced fence therefore starts and prompts nothing.
    ///
    /// # Errors
    /// Returns `fleet_session_unknown`, `implementation_fence_stale` or the
    /// redacted authority denial.
    pub fn fleet_authorize_launch(
        &mut self,
        session: &ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        self.with_fleet_dispatch(Access::Read, now_ms, |_, ledgers, fleet, gate| {
            let session = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            let attempt = ledgers
                .attempts
                .get(&session.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, session.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            authorize_launch(gate, ledgers, attempt, session)
        })
    }

    /// Forget an issued `Place` that could not bind a session.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_clear_placing(&mut self, attempt: &ContentId) -> Result<(), String> {
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::clear_placing(&fleet.sessions, attempt);
            Ok(())
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.fleet.decisions]
    /// Admit one observation of a session. When the session has ended, its
    /// open decisions close without delivery in the same transaction. When a
    /// fresh observation arrives for a live session, any open
    /// stale-observation decision closes automatically without operator action.
    ///
    /// # Errors
    /// Returns the `session::observe` refusal or the store diagnostic.
    pub fn fleet_observe(
        &mut self,
        session: &ContentId,
        observation: Observation,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        let fresh_observation = matches!(
            observation,
            Observation::Started { .. }
                | Observation::Prompted
                | Observation::Status { .. }
                | Observation::Handoff { .. }
        );
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::observe(&fleet.sessions, session, observation, now_ms)
                .map_err(diagnostic)?;
            let observed = fleet
                .sessions
                .sessions
                .get(session)
                .cloned()
                .ok_or_else(|| unknown_session("session"))?;
            if observed.state.is_ended() {
                let (decisions, _) =
                    fleet::close_for_ended_sessions(&fleet.decisions, &fleet.sessions, now_ms);
                fleet.decisions = decisions;
            } else if fresh_observation {
                let (decisions, _) =
                    fleet::close_stale_for_session(&fleet.decisions, session, now_ms);
                fleet.decisions = decisions;
            }
            Ok(observed)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Raise an operator decision for a live session.
    ///
    /// # Errors
    /// Refuses an unknown or ended session (an ended session's decision would
    /// close at once without delivery), and every `decision::raise` refusal.
    pub fn fleet_raise_decision(
        &mut self,
        session: &ContentId,
        question: String,
        now_ms: u64,
    ) -> Result<Decision, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            if current.state.is_ended() {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_decision_session",
                    "session",
                    "the session has ended",
                )));
            }
            let (decisions, decision) = fleet::raise(
                &fleet.decisions,
                session,
                &current.attempt,
                &question,
                now_ms,
            )
            .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(decision)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Record the one answer to a decision and return the prompt that
    /// delivers it. The dispatch tick issues that prompt to the session.
    ///
    /// # Errors
    /// Returns every `decision::answer` refusal, including a non-operator
    /// answerer, or the store diagnostic.
    pub fn fleet_answer_decision(
        &mut self,
        decision: &ContentId,
        text: String,
        by: &str,
        operator: bool,
        now_ms: u64,
    ) -> Result<String, String> {
        self.with_fleet(Access::Write, |fleet| {
            let (decisions, prompt) =
                fleet::answer(&fleet.decisions, decision, &text, by, operator, now_ms)
                    .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(prompt)
        })
    }

    /// One view per attempt that owns its work's current unexpired claim, and
    /// one per attempt a fleet session follows, so the tick sees an ended
    /// attempt as `Terminal`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_attempt_views(&mut self, now_ms: u64) -> Result<Vec<AttemptView>, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            Ok(attempt_views(&ledgers.attempts, &fleet.sessions, now_ms))
        })
    }

    /// Ranked ready work that a claim would admit now.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_ready_work(&mut self, now_ms: u64) -> Result<u32, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, _| {
            Ok(ready_work(&ledgers.work, &ledgers.attempts, now_ms))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Plan one dispatch tick over a read-only snapshot.
    ///
    /// # Errors
    /// Refuses a policy outside its bounds, or returns the store diagnostic.
    pub fn fleet_plan(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        policy: &FleetPolicy,
    ) -> Result<Vec<FleetEffect>, String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            Ok(fleet::plan_tick(&input, policy))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects so the next tick does not repeat them. The
    /// tick input is rebuilt from the current state in this transaction.
    ///
    /// # Errors
    /// Returns the `session::record_issued` refusal or the store diagnostic.
    pub fn fleet_record_issued(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
    ) -> Result<(), String> {
        self.fleet_record_issued_with_policy(now_ms, free_slots, effects, &FleetPolicy::default())
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects under `policy` so the next tick does not
    /// repeat them and bounded stale-observation extensions follow the
    /// configured policy.
    ///
    /// # Errors
    /// Returns the policy or `session::record_issued_with_policy` refusal, or
    /// the store diagnostic.
    pub fn fleet_record_issued_with_policy(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
        policy: &FleetPolicy,
    ) -> Result<(), String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Write, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            let sessions =
                fleet::record_issued_with_policy(&input, effects, policy).map_err(diagnostic)?;
            fleet.sessions = sessions;
            Ok(())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// List all persisted swarm runs in deterministic identity order.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_swarms(&mut self) -> Result<Vec<SwarmRun>, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(fleet.swarms.runs.values().cloned().collect())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Read one swarm run by identity.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_swarm(&mut self, identity: &ContentId) -> Result<Option<SwarmRun>, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(fleet.swarms.runs.get(identity).cloned())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Create and persist a new swarm run.
    ///
    /// # Errors
    /// Returns the swarm configuration/limit diagnostic or store diagnostic.
    pub fn fleet_swarm_create(
        &mut self,
        config: SwarmRunConfig,
        now_ms: u64,
    ) -> Result<SwarmRun, String> {
        self.with_fleet(Access::Write, |fleet| {
            let (swarms, run) =
                fleet::create_swarm_run(&fleet.swarms, config, now_ms).map_err(diagnostic)?;
            fleet.swarms = swarms;
            Ok(run)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.delegation]
    /// Admit and persist one bounded member spawn inside a swarm run, checked
    /// atomically against the live `FleetClaimRegistry`.
    ///
    /// # Errors
    /// Returns the delegation/conflict diagnostic or store diagnostic.
    pub fn fleet_swarm_spawn(
        &mut self,
        identity: &ContentId,
        requester: Option<&str>,
        request: SpawnMemberRequest,
        now_ms: u64,
    ) -> Result<(SwarmMember, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member, post) =
                fleet::admit_spawn(current, requester, request, &fleet.claims, now_ms)
                    .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((member, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Update one swarm member's state and measured budget draw.
    ///
    /// # Errors
    /// Returns the member/state diagnostic or store diagnostic.
    pub fn fleet_swarm_update_member(
        &mut self,
        identity: &ContentId,
        member: &str,
        state: SwarmMemberState,
        budget_draw_delta: u64,
        now_ms: u64,
    ) -> Result<SwarmMember, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member) =
                fleet::update_member_state(current, member, state, budget_draw_delta, now_ms)
                    .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok(member)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    /// Append one untrusted board post to a swarm run.
    ///
    /// # Errors
    /// Returns the board diagnostic or store diagnostic.
    #[allow(clippy::too_many_arguments)]
    pub fn fleet_swarm_post(
        &mut self,
        identity: &ContentId,
        sender: &str,
        kind: BoardPostKind,
        mentions: Vec<MentionTarget>,
        body: String,
        in_reply_to: Option<u64>,
        candidate_commit: Option<String>,
        now_ms: u64,
    ) -> Result<BoardPost, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, post) = fleet::post_to_board(
                current,
                sender,
                kind,
                mentions,
                body,
                in_reply_to,
                candidate_commit,
                now_ms,
            )
            .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok(post)
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Read posts and unread mentions from a swarm run board without mutating state.
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown`, `fleet_swarm_member_unknown`, or the store diagnostic.
    pub fn fleet_swarm_read_board(
        &mut self,
        identity: &ContentId,
        member: Option<&str>,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: Option<usize>,
    ) -> Result<BoardReadResult, String> {
        self.with_fleet(Access::Read, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            fleet::read_board(current, member, since, seqs, limit).map_err(diagnostic)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.verdict]
    /// Submit and persist a separated `@verifier` verdict bound to an exact commit.
    ///
    /// # Errors
    /// Returns the verdict diagnostic or store diagnostic.
    pub fn fleet_swarm_verdict(
        &mut self,
        identity: &ContentId,
        verifier: &str,
        author: &str,
        commit: String,
        decision: VerdictDecision,
        now_ms: u64,
    ) -> Result<(VerifierVerdict, VerdictOutcome, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, verdict, outcome, post) =
                fleet::submit_verdict(current, verifier, author, commit, decision, now_ms)
                    .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((verdict, outcome, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    /// Run deterministic watchdog evaluation (and optionally wake waiting members
    /// and record one auditable `Watchdog` board entry).
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown`, a board bound diagnostic, or the store diagnostic.
    pub fn fleet_swarm_watchdog(
        &mut self,
        identity: &ContentId,
        apply: bool,
        now_ms: u64,
    ) -> Result<(Vec<WatchdogAction>, Option<BoardPost>), String> {
        let access = if apply { Access::Write } else { Access::Read };
        self.with_fleet(access, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, actions, post) =
                fleet::record_watchdog_pass(current, &fleet.claims, apply, now_ms)
                    .map_err(diagnostic)?;
            if apply && post.is_some() {
                fleet.swarms.runs.insert(identity.clone(), updated);
            }
            Ok((actions, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    /// Apply quota failover to a `PausedQuota` member, preserving its board
    /// cursor, checkpoint commit, and attempt lineage.
    ///
    /// # Errors
    /// Returns the failover diagnostic or store diagnostic.
    pub fn fleet_swarm_failover(
        &mut self,
        identity: &ContentId,
        request: QuotaFailoverRequest,
        now_ms: u64,
    ) -> Result<(SwarmMember, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member, post) =
                fleet::apply_quota_failover(current, request, now_ms).map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((member, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Compute the deterministic replayable mention graph up to `up_to_seq`.
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown` or the store diagnostic.
    pub fn fleet_swarm_graph(
        &mut self,
        identity: &ContentId,
        up_to_seq: Option<u64>,
    ) -> Result<MentionGraph, String> {
        self.with_fleet(Access::Read, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            Ok(current.mention_graph(up_to_seq))
        })
    }

    fn with_fleet<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_tx(access, |_, state| apply(state))
    }

    fn with_fleet_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let transaction = begin(&mut self.connection, access)?;
        let (mut state, version) = load_fleet(&transaction)?;
        let result = apply(&transaction, &mut state)?;
        finish(transaction, access, version, &state)?;
        Ok(result)
    }

    fn with_fleet_ledgers<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_ledgers_tx(access, |_, ledgers, state| apply(ledgers, state))
    }

    fn with_fleet_ledgers_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (mut state, version) = load_fleet(&transaction)?;
        let result = apply(&transaction, &Ledgers { work, attempts }, &mut state)?;
        finish(transaction, access, version, &state)?;
        Ok(result)
    }

    /// `with_fleet_ledgers` plus a [`DispatchGate`] over the selected
    /// authority and the attempts' recorded launches, read in the same
    /// transaction. An error from `apply`, including an authority denial,
    /// saves nothing.
    fn with_fleet_dispatch<T>(
        &mut self,
        access: Access,
        now_ms: u64,
        apply: impl FnOnce(
            &Transaction<'_>,
            &Ledgers,
            &mut FleetState,
            &mut DispatchGate<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (mut state, version) = load_fleet(&transaction)?;
        let mut gate = DispatchGate {
            authority: &mut self.authority,
            profile: &self.authority_profile,
            last: &mut self.authority_last,
            launches: &launches,
            now_ms,
        };
        let result = apply(
            &transaction,
            &Ledgers { work, attempts },
            &mut state,
            &mut gate,
        )?;
        finish(transaction, access, version, &state)?;
        Ok(result)
    }
}

fn begin(connection: &mut rusqlite::Connection, access: Access) -> Result<Transaction<'_>, String> {
    let behavior = match access {
        Access::Read => TransactionBehavior::Deferred,
        Access::Write => TransactionBehavior::Immediate,
    };
    connection.transaction_with_behavior(behavior).map_err(text)
}

fn finish(
    transaction: Transaction<'_>,
    access: Access,
    version: u64,
    state: &FleetState,
) -> Result<(), String> {
    if access == Access::Write {
        save(&transaction, FLEET_STATE_KIND, version, state)?;
    }
    transaction.commit().map_err(text)
}

fn load_fleet(transaction: &Transaction<'_>) -> Result<(FleetState, u64), String> {
    let (state, version) = load::<FleetState>(transaction, FLEET_STATE_KIND)?;
    if state.schema != FLEET_STATE_SCHEMA {
        return Err(diagnostic(Diagnostic::new(
            "fleet_state_schema",
            "fleet.schema",
            "fleet state schema is unsupported",
        )));
    }
    Ok((state, version))
}

fn unknown_session(field: &str) -> String {
    diagnostic(Diagnostic::new(
        "fleet_session_unknown",
        field,
        "no such fleet session",
    ))
}

fn unknown_swarm() -> String {
    diagnostic(Diagnostic::new(
        "fleet_swarm_unknown",
        "swarm",
        "no such swarm run",
    ))
}

fn fence_stale() -> String {
    diagnostic(Diagnostic::new(
        "implementation_fence_stale",
        "attempt.fence",
        "attempt does not own the current unexpired claim",
    ))
}

/// Admit the exact `Dispatch` request of one session's launch: the
/// attempt's reservation effect and plan, and the session's machine and
/// agent kind, over the attempt's frozen work.
fn authorize_launch(
    gate: &mut DispatchGate<'_>,
    ledgers: &Ledgers,
    attempt: &ImplementationAttempt,
    session: &FleetSession,
) -> Result<(), String> {
    let work = authority_bridge::frozen_work(&ledgers.work, attempt).ok_or_else(|| {
        diagnostic(Diagnostic::new(
            "fleet_session_bind",
            "placement.work",
            "the attempt's frozen work is not retained",
        ))
    })?;
    let plan = attempt
        .dispatch
        .as_ref()
        .map(|dispatch| dispatch.plan.as_str())
        .unwrap_or_default();
    authority_bridge::authorize_dispatch(
        gate,
        work,
        attempt,
        &[plan, session.machine.as_str(), session.kind.as_str()],
    )
}

/// Scopes of every current, unexpired, active attempt.
///
/// Implementation paths are admitted under the implementation path rules,
/// which allow text the fleet scope grammar refuses (whitespace, non-ASCII, a
/// subject over the swarm bound). Such a path cannot be compared by
/// containment, so it is widened to the whole repository rather than dropped:
/// a fleet claim must never be granted inside a live attempt's paths. A
/// repository the fleet grammar refuses is skipped, because no fleet scope can
/// name it and so none can overlap it.
fn attempt_scopes(work: &WorkLedger, attempts: &AttemptLedger, now_ms: u64) -> Vec<AttemptScope> {
    let mut scopes = Vec::new();
    for attempt in attempts
        .attempts()
        .filter(|attempt| attempts.is_current(&attempt.identity, attempt.fence, now_ms))
    {
        let Some(frozen) = authority_bridge::frozen_work(work, attempt) else {
            continue;
        };
        let defaults = [WHOLE_REPOSITORY_PATH]
            .into_iter()
            .filter(|_| frozen.permitted_paths.is_empty());
        for path in frozen
            .permitted_paths
            .iter()
            .map(String::as_str)
            .chain(defaults)
        {
            let Ok(scope) = fleet::parse_scope(&frozen.repository, path)
                .or_else(|_| fleet::parse_scope(&frozen.repository, WHOLE_REPOSITORY_PATH))
            else {
                continue;
            };
            scopes.push(AttemptScope {
                attempt: attempt.identity.clone(),
                scope,
            });
        }
    }
    scopes
}

fn attempt_views(
    attempts: &AttemptLedger,
    sessions: &SessionLedger,
    now_ms: u64,
) -> Vec<AttemptView> {
    attempts
        .attempts()
        .filter_map(|attempt| {
            let followed = sessions.for_attempt(&attempt.identity).is_some();
            if !followed && !attempts.is_current(&attempt.identity, attempt.fence, now_ms) {
                return None;
            }
            let interactive = attempts
                .dispatch_plan(&attempt.identity)
                .is_some_and(|plan| plan.provider_profile.as_str() == INTERACTIVE_PROVIDER_PROFILE);
            Some(AttemptView {
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                state: AttemptViewState::from_phase(attempt.phase),
                lease_expires_ms: attempt.lease_until_ms,
                held_by_fleet: interactive || followed,
            })
        })
        .collect()
}

/// Count ranked ready work whose claim would be admitted now. Each candidate
/// is probed with the ledger's own claim rule on one scratch copy, so held,
/// budget-exhausted, verified and unreconciled work is excluded exactly as
/// `claim_next` skips it. Candidates are distinct canonical keys, so earlier
/// probes cannot change a later one's outcome.
fn ready_work(work: &WorkLedger, attempts: &AttemptLedger, now_ms: u64) -> u32 {
    let mut probe = attempts.clone();
    let mut ready: u32 = 0;
    for row in work.ranked() {
        let Some(candidate) = work.get(&row.canonical_key) else {
            continue;
        };
        if probe
            .claim(candidate, now_ms, READINESS_PROBE_LEASE_MS)
            .is_ok()
        {
            ready = ready.saturating_add(1);
        }
    }
    ready
}

fn unavailable_hosts(fleet: &FleetState, now_ms: u64) -> BTreeSet<String> {
    let mut unavailable = BTreeSet::new();
    for (host, cordon) in &fleet.machine_cordons {
        if matches!(cordon, CordonState::Cordoned { .. }) {
            unavailable.insert(host.clone());
        }
    }
    for claim in fleet.claims.live(now_ms) {
        if claim.scope.is_whole_machine() {
            unavailable.insert(claim.scope.target_text().to_owned());
        }
    }
    unavailable
}

fn admission_context(fleet: &FleetState) -> AdmissionContext {
    let mut unavailable = BTreeSet::new();
    for (host, cordon) in &fleet.machine_cordons {
        if matches!(cordon, CordonState::Cordoned { .. }) {
            unavailable.insert(host.clone());
        }
    }
    AdmissionContext {
        head_rv: fleet.watch.head_rv(),
        budgets: fleet.disruption_budgets.clone(),
        unavailable_hosts: unavailable,
    }
}

fn admission_error(rejection: AdmissionRejection) -> String {
    format!("{}: {}", rejection.code, rejection.message)
}

fn spec_error(error: SpecUpdateError) -> String {
    match error {
        SpecUpdateError::GenerationConflict { expected, actual } => {
            format!(
                "fleet_drift_generation_stale: spec generation conflict: expected {expected}, actual {actual}"
            )
        }
        SpecUpdateError::InvalidInput { field, message } => {
            format!("fleet_drift_invalid: {field}: {message}")
        }
    }
}

fn finalizer_error(error: FinalizerError) -> String {
    match error {
        FinalizerError::InvalidPhaseForAttach
        | FinalizerError::InvalidPhaseForComplete
        | FinalizerError::InvalidPhaseForFailAttempt
        | FinalizerError::InvalidPhaseForForceClear => {
            format!("fleet_finalizer_phase: {error}")
        }
        FinalizerError::FinalizerNotPending { .. } => {
            format!("fleet_finalizer_not_pending: {error}")
        }
        FinalizerError::InvalidErrorMessage
        | FinalizerError::InvalidForceClearOperator
        | FinalizerError::InvalidForceClearReason => {
            format!("fleet_finalizer_invalid: {error}")
        }
    }
}

fn encode_watch_kind(kind: WatchEventKind) -> Result<String, String> {
    match serde_json::to_value(kind).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch kind: {other}")),
    }
}

fn decode_watch_kind(raw: &str) -> Result<WatchEventKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

fn encode_watch_resource(resource: WatchResourceKind) -> Result<String, String> {
    match serde_json::to_value(resource).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch resource: {other}")),
    }
}

fn decode_watch_resource(raw: &str) -> Result<WatchResourceKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

fn append_watch_log_row(transaction: &Transaction<'_>, event: &WatchEvent) -> Result<(), String> {
    let rv = i64::try_from(event.rv).map_err(text)?;
    let observed_ms = i64::try_from(event.observed_ms).map_err(text)?;
    let kind = encode_watch_kind(event.kind)?;
    let resource = encode_watch_resource(event.resource)?;
    transaction
        .execute(
            "INSERT OR REPLACE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                rv,
                kind,
                resource,
                event.key,
                observed_ms,
                event.payload_json
            ],
        )
        .map_err(text)?;
    if event.rv > MAX_DURABLE_WATCH_LOG_ROWS {
        let prune_through =
            i64::try_from(event.rv.saturating_sub(MAX_DURABLE_WATCH_LOG_ROWS)).map_err(text)?;
        transaction
            .execute(
                "DELETE FROM fleet_watch_log WHERE rv <= ?1",
                rusqlite::params![prune_through],
            )
            .map_err(text)?;
    }
    Ok(())
}

fn record_watch_event(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    kind: WatchEventKind,
    resource: WatchResourceKind,
    key: String,
    observed_ms: u64,
    payload_json: Option<String>,
) -> Result<WatchEvent, String> {
    let event = fleet
        .watch
        .record(kind, resource, key, observed_ms, payload_json)
        .map_err(|error| format!("fleet_watch_record: {error}"))?;
    append_watch_log_row(transaction, &event)?;
    Ok(event)
}

fn record_claim_watch_outcome(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    outcome: &ClaimOutcome,
    now_ms: u64,
) -> Result<(), String> {
    let single = match outcome {
        ClaimOutcome::Granted(claim) => Some((
            WatchEventKind::Added,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Renewed(claim)
        | ClaimOutcome::Widened(claim)
        | ClaimOutcome::Narrowed(claim) => Some((
            WatchEventKind::Modified,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Released(claim) => Some((
            WatchEventKind::Deleted,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Swept(swept) => {
            for claim_id in swept {
                if let Ok(event) = fleet.watch.record(
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    claim_id.as_str().to_owned(),
                    now_ms,
                    None,
                ) {
                    append_watch_log_row(transaction, &event)?;
                }
            }
            None
        }
        _ => None,
    };
    if let Some((kind, key, payload)) = single
        && let Ok(event) =
            fleet
                .watch
                .record(kind, WatchResourceKind::Claim, key, now_ms, payload)
    {
        append_watch_log_row(transaction, &event)?;
    }
    Ok(())
}

fn watch_log_table_exists(transaction: &Transaction<'_>) -> Result<bool, String> {
    match transaction.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fleet_watch_log' LIMIT 1",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

fn watch_log_bounds(transaction: &Transaction<'_>) -> Result<Option<(u64, u64)>, String> {
    if !watch_log_table_exists(transaction)? {
        return Ok(None);
    }
    let (oldest, head): (Option<i64>, Option<i64>) = transaction
        .query_row(
            "SELECT MIN(rv), MAX(rv) FROM fleet_watch_log",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(text)?;
    match (oldest, head) {
        (Some(oldest), Some(head)) => Ok(Some((
            u64::try_from(oldest).map_err(text)?,
            u64::try_from(head).map_err(text)?,
        ))),
        (None, None) => Ok(None),
        _ => Err("fleet_watch_log bounds were inconsistent".to_owned()),
    }
}

fn query_watch_log_since(
    transaction: &Transaction<'_>,
    cursor_rv: u64,
    limit: usize,
) -> Result<Vec<WatchEvent>, String> {
    let cursor = i64::try_from(cursor_rv).map_err(text)?;
    let limit = i64::try_from(limit).map_err(text)?;
    let mut statement = transaction
        .prepare(
            "SELECT rv, kind, resource, key, observed_ms, payload_json
             FROM fleet_watch_log
             WHERE rv > ?1
             ORDER BY rv ASC
             LIMIT ?2",
        )
        .map_err(text)?;
    let mut rows = statement
        .query(rusqlite::params![cursor, limit])
        .map_err(text)?;
    let mut events = Vec::new();
    while let Some(row) = rows.next().map_err(text)? {
        let rv = u64::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
        let kind_raw: String = row.get(1).map_err(text)?;
        let resource_raw: String = row.get(2).map_err(text)?;
        let key: String = row.get(3).map_err(text)?;
        let observed_ms = u64::try_from(row.get::<_, i64>(4).map_err(text)?).map_err(text)?;
        let payload_json: Option<String> = row.get(5).map_err(text)?;
        events.push(WatchEvent {
            rv,
            kind: decode_watch_kind(&kind_raw)?,
            resource: decode_watch_resource(&resource_raw)?,
            key,
            observed_ms,
            payload_json,
        });
    }
    Ok(events)
}

#[cfg(test)]
mod watch_log_tests {
    use std::collections::BTreeSet;

    use kiln_core::fleet::finalizers::FinalizerKey;
    use kiln_core::implementation::Enrollment;

    use super::*;

    fn test_enrollment() -> Enrollment {
        Enrollment {
            repositories: BTreeSet::new(),
            actors: BTreeSet::new(),
        }
    }

    #[test]
    fn fleet_watch_log_persists_across_reopen_and_resumes_in_order() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");

        {
            let mut implementer = Implementer::open(&db_path, test_enrollment())?;
            assert_eq!(implementer.fleet_head_rv()?, 0);
            assert_eq!(implementer.fleet_watch_since(0)?, Ok((0, Vec::new())));

            let (_, rv1) = implementer.fleet_set_machine_spec(
                &SpecUpdateRequest {
                    machine: "aspen3".to_owned(),
                    target_rev: "rev-1".to_owned(),
                    target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                    expected_generation: None,
                },
                None,
                "operator",
                true,
                1_000,
            )?;
            assert_eq!(rv1, 1);

            let (_, rv2) = implementer.fleet_cordon_machine(
                "aspen3",
                "deploy maintenance".to_owned(),
                5_000,
                Some(rv1),
                "operator",
                true,
                2_000,
            )?;
            assert_eq!(rv2, 2);

            let (_, _, rv3) = implementer.fleet_step_finalizer(
                "attempt-1",
                FinalizerCommand::Attach {
                    key: FinalizerKey::WorktreePruned,
                },
                3_000,
            )?;
            assert_eq!(rv3, 3);

            let row_count: i64 = implementer
                .connection
                .query_row("SELECT COUNT(*) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(text)?;
            assert_eq!(row_count, 3);
        }

        let mut reopened = Implementer::open(&db_path, test_enrollment())?;
        assert_eq!(reopened.fleet_head_rv()?, 3);

        let (head_rv, all_events) = reopened
            .fleet_watch_since(0)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head_rv, 3);
        let rvs: Vec<u64> = all_events.iter().map(|event| event.rv).collect();
        assert_eq!(rvs, vec![1, 2, 3]);
        assert_eq!(
            all_events.first().map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Added,
                WatchResourceKind::MachineDrift,
                "aspen3",
                1_000
            ))
        );
        assert_eq!(
            all_events.get(1).map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                "aspen3",
                2_000
            ))
        );
        assert_eq!(
            all_events.get(2).map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Added,
                WatchResourceKind::Finalizer,
                "attempt-1",
                3_000
            ))
        );
        assert!(all_events.iter().all(|event| event.payload_json.is_some()));

        let (head_after_1, resumed) = reopened
            .fleet_watch_since(1)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head_after_1, 3);
        let resumed_rvs: Vec<u64> = resumed.iter().map(|event| event.rv).collect();
        assert_eq!(resumed_rvs, vec![2, 3]);
        assert_eq!(reopened.fleet_watch_since(3)?, Ok((3, Vec::new())));
        Ok(())
    }

    #[test]
    fn fleet_watch_since_rejects_cursor_ahead_and_evicted_cursor() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        let (_, rv1) = implementer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen1".to_owned(),
                target_rev: "rev-1".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            1_000,
        )?;
        let (_, rv2) = implementer.fleet_cordon_machine(
            "aspen1",
            "drain".to_owned(),
            4_000,
            Some(rv1),
            "operator",
            true,
            2_000,
        )?;
        let (_, _, rv3) = implementer.fleet_step_finalizer(
            "attempt-2",
            FinalizerCommand::Attach {
                key: FinalizerKey::ClaimReleased,
            },
            3_000,
        )?;
        assert_eq!(rv2, 2);
        assert_eq!(rv3, 3);

        assert_eq!(
            implementer.fleet_watch_since(4)?,
            Err(WatchError::CursorAhead {
                cursor_rv: 4,
                current_head_rv: 3,
            })
        );

        let pruned_head = MAX_DURABLE_WATCH_LOG_ROWS.saturating_add(2);
        {
            let transaction = begin(&mut implementer.connection, Access::Write)?;
            append_watch_log_row(
                &transaction,
                &WatchEvent {
                    rv: pruned_head,
                    kind: WatchEventKind::Modified,
                    resource: WatchResourceKind::MachineDrift,
                    key: "aspen1".to_owned(),
                    observed_ms: 9_000,
                    payload_json: None,
                },
            )?;
            transaction.commit().map_err(text)?;
        }

        assert_eq!(
            implementer.fleet_watch_since(1)?,
            Err(WatchError::TooOld {
                cursor_rv: 1,
                oldest_rv: 3,
                current_head_rv: pruned_head,
            })
        );

        let (head, tail) = implementer
            .fleet_watch_since(2)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head, pruned_head);
        let tail_rvs: Vec<u64> = tail.iter().map(|event| event.rv).collect();
        assert_eq!(tail_rvs, vec![3, pruned_head]);
        Ok(())
    }

    #[test]
    fn fleet_watch_since_falls_back_to_blob_ring_when_watch_log_is_empty() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        let _ = implementer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen2".to_owned(),
                target_rev: "rev-1".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            1_000,
        )?;
        let _ = implementer.fleet_cordon_machine(
            "aspen2",
            "maintenance".to_owned(),
            5_000,
            None,
            "operator",
            true,
            2_000,
        )?;

        implementer
            .connection
            .execute("DELETE FROM fleet_watch_log", [])
            .map_err(text)?;

        assert_eq!(implementer.fleet_head_rv()?, 2);
        let (head, events) = implementer
            .fleet_watch_since(1)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head, 2);
        let rvs: Vec<u64> = events.iter().map(|event| event.rv).collect();
        assert_eq!(rvs, vec![2]);
        Ok(())
    }
}
