//! Machine drift, pause, taint, disruption-budget and finalizer operations.

use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet_core::AttemptScope;
use kiln_fleet_core::admission::{AdmissionMutationKind, AdmissionRequest, admit_mutation};
use kiln_fleet_core::drift::{
    DEFAULT_STATUS_STALE_AFTER_MS, MachineDriftState, MachineObservedStatus, MachineSpec,
    SpecUpdateRequest, apply_spec_update, classify_machine_drift,
};
use kiln_fleet_core::finalizers::{
    FinalizerCommand, FinalizerEffect, FinalizerState, step_finalizers,
};
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint, PauseState};
use kiln_fleet_core::watch::{WatchEventKind, WatchResourceKind};

use super::helpers::{
    admission_context, admission_error, attempt_scopes, finalizer_error, spec_error,
};
use super::watch_log::record_watch_event;
use super::{Access, FleetSchedulingState, MachineDriftReport};
use crate::Implementer;

impl Implementer {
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
            fleet
                .machine_statuses
                .insert(machine.clone(), status.clone());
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
                let drift =
                    classify_machine_drift(spec.as_ref(), status.as_ref(), stale_after_ms, now_ms);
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

    /// Pause a machine for maintenance/deploy after checking validating admission
    /// and every applicable [`FleetDisruptionBudget`].
    ///
    /// # Errors
    /// Returns `fleet_disruption_budget_exceeded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    #[allow(clippy::too_many_arguments)]
    pub fn fleet_pause_machine(
        &mut self,
        machine: &str,
        reason: String,
        drain_deadline_ms: u64,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(PauseState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachinePause,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: Some(machine.to_owned()),
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            let state = PauseState::Paused {
                reason,
                since_ms: now_ms,
                drain_deadline_ms,
            };
            fleet
                .machine_pauses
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

    /// Resume a machine back into active scheduling, refusing degraded machines.
    ///
    /// # Errors
    /// Returns `fleet_machine_degraded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    pub fn fleet_resume_machine(
        &mut self,
        machine: &str,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(PauseState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let drift = classify_machine_drift(
                fleet.machine_specs.get(machine),
                fleet.machine_statuses.get(machine),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let is_degraded = matches!(drift, MachineDriftState::Degraded { .. });
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineResume,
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
                .machine_pauses
                .insert(machine.to_owned(), PauseState::Active);
            let payload = serde_json::to_string(&PauseState::Active).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((PauseState::Active, event.rv))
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

    /// Read persisted scheduling controls (pauses, taints, disruption budgets).
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_scheduling_state(&mut self) -> Result<FleetSchedulingState, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(FleetSchedulingState {
                pauses: fleet.machine_pauses.clone(),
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
            fleet.finalizers.insert(attempt_id.to_owned(), next.clone());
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
}
