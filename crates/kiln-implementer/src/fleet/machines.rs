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
use super::{Access, FleetSchedulingState, MachineDriftReport, MachineForgetOutcome};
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

    /// Forget a retired machine's persisted spec, observed status, pause, and
    /// taint records (including normalized SQLite rows) after verifying that
    /// the machine has no open fleet claims or active attempts.
    ///
    /// # Errors
    /// Returns `fleet_operator_required`, `fleet_machine_active_claim`,
    /// `fleet_machine_active_attempt`, or a store error.
    pub fn fleet_forget_machine(
        &mut self,
        machine: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(MachineForgetOutcome, u64), String> {
        self.with_fleet_ledgers_tx(Access::Write, |transaction, ledgers, fleet| {
            if !actor_is_operator {
                return Err(
                    "fleet_operator_required: only an operator may forget a machine".to_owned(),
                );
            }
            if let Some(claim) = fleet.claims.live(now_ms).find(|claim| {
                claim.holder.host == machine
                    || std::iter::once(&claim.scope)
                        .chain(&claim.extra_scopes)
                        .any(|scope| {
                            matches!(
                                &scope.target,
                                kiln_fleet_core::FleetTarget::Machine(target)
                                    if target == machine
                            )
                        })
            }) {
                return Err(format!(
                    "fleet_machine_active_claim: machine `{machine}` has an open claim ({})",
                    claim.identity.as_str()
                ));
            }
            if let Some(session) = fleet.sessions.sessions.values().find(|session| {
                session.machine == machine
                    && (!session.state.is_ended()
                        || ledgers
                            .attempts
                            .is_current(&session.attempt, session.fence, now_ms))
            }) {
                return Err(format!(
                    "fleet_machine_active_attempt: machine `{machine}` has an active attempt ({})",
                    session.attempt.as_str()
                ));
            }
            let removed_spec = fleet.machine_specs.remove(machine).is_some();
            let removed_status = fleet.machine_statuses.remove(machine).is_some();
            let removed_pause = fleet.machine_pauses.remove(machine).is_some();
            let removed_taints = fleet.machine_taints.remove(machine).is_some();
            let outcome = MachineForgetOutcome {
                machine: machine.to_owned(),
                removed_spec,
                removed_status,
                removed_pause,
                removed_taints,
            };
            let rv = if removed_spec || removed_status || removed_pause || removed_taints {
                let payload = serde_json::to_string(&outcome).ok();
                record_watch_event(
                    transaction,
                    fleet,
                    WatchEventKind::Deleted,
                    WatchResourceKind::MachineDrift,
                    machine.to_owned(),
                    now_ms,
                    payload,
                )?
                .rv
            } else {
                fleet.watch.head_rv()
            };
            Ok((outcome, rv))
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kiln_fleet_core::drift::{MachineObservedStatus, SpecUpdateRequest};
    use kiln_fleet_core::scheduling::{MachineTaint, TaintEffect};
    use kiln_fleet_core::{
        ClaimCommand, ClaimOutcome, FleetAgent, FleetSession, Placement, parse_scope,
    };
    use kiln_impl_core::Enrollment;
    use kiln_types::ContentId;

    use super::super::Access;
    use crate::{Implementer, MachineForgetOutcome, text};

    fn test_enrollment() -> Enrollment {
        Enrollment {
            repositories: BTreeSet::new(),
            actors: BTreeSet::new(),
        }
    }

    #[test]
    fn fleet_forget_machine_clears_spec_status_pause_taints_and_normalized_tables()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let now_ms = 10_000;

        {
            let mut imp = Implementer::open(&db_path, test_enrollment())?;
            let _ = imp.fleet_set_machine_spec(
                &SpecUpdateRequest {
                    machine: "retired-box".to_owned(),
                    target_rev: "rev-old".to_owned(),
                    target_flake_ref: "github:onixcomputer/onix-core/rev-old".to_owned(),
                    expected_generation: None,
                },
                None,
                "britton-desktop",
                true,
                now_ms,
            )?;
            let _ = imp.fleet_report_machine_status(
                MachineObservedStatus {
                    machine: "retired-box".to_owned(),
                    observed_rev: Some("rev-old".to_owned()),
                    observed_generation: 7,
                    system_path: Some("/nix/store/retired-7".to_owned()),
                    conditions: Vec::new(),
                    reported_ms: now_ms,
                },
                now_ms,
            )?;
            let _ = imp.fleet_pause_machine(
                "retired-box",
                "decommissioning".to_owned(),
                now_ms + 60_000,
                None,
                "britton-desktop",
                true,
                now_ms,
            )?;
            let _ = imp.fleet_set_machine_taints(
                "retired-box",
                vec![MachineTaint {
                    key: "retired".to_owned(),
                    value: "true".to_owned(),
                    effect: TaintEffect::NoSchedule,
                }],
                None,
                "britton-desktop",
                true,
                now_ms,
            )?;

            // Non-operator is refused cleanly.
            let non_op = imp.fleet_forget_machine("retired-box", false, now_ms + 1);
            assert!(
                non_op
                    .as_ref()
                    .is_err_and(|err| err.starts_with("fleet_operator_required:")),
                "expected fleet_operator_required, got {non_op:?}"
            );

            // Operator forget succeeds and removes all 4 records.
            let (outcome, rv) = imp.fleet_forget_machine("retired-box", true, now_ms + 2)?;
            assert_eq!(
                outcome,
                MachineForgetOutcome {
                    machine: "retired-box".to_owned(),
                    removed_spec: true,
                    removed_status: true,
                    removed_pause: true,
                    removed_taints: true,
                }
            );
            assert!(rv > 0);

            // Drift report no longer contains the retired machine.
            let drift = imp.fleet_machine_drift(&[], 120_000, now_ms + 3)?;
            assert!(!drift.contains_key("retired-box"));

            // Normalized SQLite tables have zero remaining rows for retired-box.
            for table in [
                "fleet_machine_specs",
                "fleet_machine_statuses",
                "fleet_pauses",
                "fleet_taints",
            ] {
                let count: i64 = imp
                    .connection
                    .query_row(
                        &format!("SELECT COUNT(*) FROM {table} WHERE host = ?1"),
                        ["retired-box"],
                        |row| row.get(0),
                    )
                    .map_err(text)?;
                assert_eq!(count, 0, "stale row left in {table}");
            }

            // Re-forgetting is idempotent and does not bump rv.
            let (repeat, rv_repeat) = imp.fleet_forget_machine("retired-box", true, now_ms + 4)?;
            assert_eq!(
                repeat,
                MachineForgetOutcome {
                    machine: "retired-box".to_owned(),
                    removed_spec: false,
                    removed_status: false,
                    removed_pause: false,
                    removed_taints: false,
                }
            );
            assert_eq!(rv_repeat, rv);
        }

        // Reopen confirms deletion is durable.
        let mut reopened = Implementer::open(&db_path, test_enrollment())?;
        let drift = reopened.fleet_machine_drift(&[], 120_000, now_ms + 5)?;
        assert!(!drift.contains_key("retired-box"));
        Ok(())
    }

    #[test]
    fn fleet_forget_machine_refuses_open_claims_and_active_attempts() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let now_ms = 50_000;
        let mut imp = Implementer::open(&db_path, test_enrollment())?;

        // 1. Open claim targeting the machine (`aspen-old system`) blocks forget.
        let (outcome, _) = imp.fleet_claim(
            ClaimCommand::Acquire {
                scope: parse_scope("aspen-old", "system").map_err(|d| d.message)?,
                holder: FleetAgent {
                    tool: "onix-deploy".to_owned(),
                    host: "britton-desktop".to_owned(),
                    session: "deploy-1".to_owned(),
                },
                purpose: "deploy".to_owned(),
                lease_ms: 60_000,
                attempt: None,
            },
            now_ms,
            "britton-desktop",
            &[],
        )?;
        let target_claim = match outcome {
            ClaimOutcome::Granted(claim) => claim,
            other => return Err(format!("expected Granted, got {other:?}")),
        };
        let blocked = imp.fleet_forget_machine("aspen-old", true, now_ms + 10);
        assert!(
            blocked
                .as_ref()
                .is_err_and(|err| err.starts_with("fleet_machine_active_claim:")),
            "expected fleet_machine_active_claim for target machine, got {blocked:?}"
        );
        let _ = imp.fleet_claim(
            ClaimCommand::Release {
                identity: target_claim.identity,
                fence: target_claim.fence,
                note: "done".to_owned(),
            },
            now_ms + 20,
            "britton-desktop",
            &[],
        )?;

        // 2. Open claim held by an agent ON the machine blocks forget.
        let (outcome, _) = imp.fleet_claim(
            ClaimCommand::Acquire {
                scope: parse_scope("onixresearch/kiln", "crates/kiln-fleet")
                    .map_err(|d| d.message)?,
                holder: FleetAgent {
                    tool: "omp".to_owned(),
                    host: "aspen-old".to_owned(),
                    session: "sess-1".to_owned(),
                },
                purpose: "edit".to_owned(),
                lease_ms: 60_000,
                attempt: None,
            },
            now_ms + 30,
            "aspen-old",
            &[],
        )?;
        let holder_claim = match outcome {
            ClaimOutcome::Granted(claim) => claim,
            other => return Err(format!("expected Granted, got {other:?}")),
        };
        let blocked_holder = imp.fleet_forget_machine("aspen-old", true, now_ms + 40);
        assert!(
            blocked_holder
                .as_ref()
                .is_err_and(|err| err.starts_with("fleet_machine_active_claim:")),
            "expected fleet_machine_active_claim for holder host, got {blocked_holder:?}"
        );
        let _ = imp.fleet_claim(
            ClaimCommand::Release {
                identity: holder_claim.identity,
                fence: holder_claim.fence,
                note: "done".to_owned(),
            },
            now_ms + 50,
            "aspen-old",
            &[],
        )?;

        // 3. Active session/attempt on the machine blocks forget.
        let attempt_id = ContentId::from_blake3_hex("a".repeat(64)).map_err(|d| d.message)?;
        let work_id = ContentId::from_blake3_hex("b".repeat(64)).map_err(|d| d.message)?;
        let session = FleetSession::placing(
            Placement {
                attempt: attempt_id,
                fence: 1,
                work: work_id,
                work_revision: 1,
                machine: "aspen-old".to_owned(),
                kind: "omp".to_owned(),
            },
            now_ms + 60,
        )
        .map_err(|d| d.message)?;
        imp.with_fleet(Access::Write, |fleet| {
            fleet
                .sessions
                .sessions
                .insert(session.identity.clone(), session);
            Ok(())
        })?;
        let blocked_attempt = imp.fleet_forget_machine("aspen-old", true, now_ms + 70);
        assert!(
            blocked_attempt
                .as_ref()
                .is_err_and(|err| err.starts_with("fleet_machine_active_attempt:")),
            "expected fleet_machine_active_attempt, got {blocked_attempt:?}"
        );

        Ok(())
    }
}
