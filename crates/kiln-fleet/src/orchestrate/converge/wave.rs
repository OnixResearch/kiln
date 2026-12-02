//! Drift rollout action execution and CAS/FDB conflict helpers.

impl super::apply::ReconcileExecutor {
    pub(super) fn execute_drift_action(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        action: &kiln_fleet_core::reconciler::DriftReconcileAction,
        foreign_claims: &[kiln_fleet_core::ForeignClaim],
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        match action {
            kiln_fleet_core::reconciler::DriftReconcileAction::AcquireDeployClaim {
                machine,
                target_rev,
                spec_generation,
            } => self.acquire_deploy_claim(
                store,
                current_rv,
                (machine, target_rev, *spec_generation),
                foreign_claims,
                now_ms,
            ),
            kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost { machine, reason } => {
                self.pause_host(store, current_rv, machine, reason, now_ms)
            }
            kiln_fleet_core::reconciler::DriftReconcileAction::WaitDrain {
                machine,
                active_attempts,
            } => super::model::ActionExecutionOutcome::Deferred {
                reason: format!("waiting for {active_attempts} active attempt(s) on {machine}"),
            },
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine,
                target_rev,
                target_flake_ref,
                spec_generation,
            } => self.run_host_deploy(
                store,
                *current_rv,
                (machine, target_rev, target_flake_ref, *spec_generation),
            ),
            kiln_fleet_core::reconciler::DriftReconcileAction::ResumeHost { machine, reason } => {
                self.resume_host(store, current_rv, machine, reason, now_ms)
            }
            kiln_fleet_core::reconciler::DriftReconcileAction::HaltRollout { reason } => {
                super::model::ActionExecutionOutcome::Halted {
                    reason: format!("{reason:?}"),
                }
            }
        }
    }

    fn acquire_deploy_claim(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        target: (&str, &str, u64),
        foreign_claims: &[kiln_fleet_core::ForeignClaim],
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        let (machine, target_rev, spec_generation) = target;
        if let Some(escalated) = self.check_host_escalation(machine) {
            return escalated;
        }
        if let Some(conflict) = verify_cas_rv(store, *current_rv) {
            return conflict;
        }
        let scope = match kiln_fleet_core::parse_scope(machine, "system") {
            Ok(scope) => scope,
            Err(err) => {
                return self.record_host_failure(
                    machine,
                    format!("invalid deploy scope: {}", err.message),
                );
            }
        };
        let holder = kiln_fleet_core::FleetAgent {
            tool: super::port::RECONCILER_HOLDER_TOOL.to_owned(),
            host: self.coordinator.clone(),
            session: format!(
                "{}-{machine}-gen-{spec_generation}",
                super::port::RECONCILER_SESSION_PREFIX
            ),
        };
        let purpose = format!(
            "rolling deploy of {target_rev} (spec generation {spec_generation}) to {machine}"
        );
        let command = kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder,
            purpose,
            lease_ms: kiln_fleet_core::reconciler::DEFAULT_ROLLOUT_CLAIM_LEASE_MS,
            attempt: None,
        };
        let result = store
            .fleet_claim(command, now_ms, &self.coordinator, foreign_claims)
            .map(|(outcome, _)| outcome);
        self.interpret_claim_result(store, current_rv, machine, result)
    }

    fn interpret_claim_result(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        machine: &str,
        result: Result<kiln_fleet_core::ClaimOutcome, String>,
    ) -> super::model::ActionExecutionOutcome {
        match result {
            Ok(kiln_fleet_core::ClaimOutcome::Granted(claim)) => {
                if let Ok(head_rv) = store.fleet_head_rv() {
                    *current_rv = head_rv;
                }
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!("acquired deploy claim {}", claim.identity.as_str()),
                }
            }
            Ok(kiln_fleet_core::ClaimOutcome::Existing(claim)) => {
                if let Ok(head_rv) = store.fleet_head_rv() {
                    *current_rv = head_rv;
                }
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!("reused existing deploy claim {}", claim.identity.as_str()),
                }
            }
            Ok(kiln_fleet_core::ClaimOutcome::Conflict(conflict)) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed {
                    reason: format!(
                        "deploy claim for {machine} conflicted with {}",
                        claim_conflict_scope(&conflict)
                    ),
                }
            }
            Ok(other) => super::model::ActionExecutionOutcome::ConflictFailClosed {
                reason: format!("unexpected claim outcome for {machine}: {other:?}"),
            },
            Err(error) if is_cas_or_fdb_conflict(&error) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed { reason: error }
            }
            Err(error) => self.record_host_failure(machine, error),
        }
    }

    fn pause_host(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        machine: &str,
        reason: &str,
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        if let Some(escalated) = self.check_host_escalation(machine) {
            return escalated;
        }
        let deadline = now_ms.saturating_add(kiln_fleet_core::scheduling::DEFAULT_DRAIN_TIMEOUT_MS);
        match store.fleet_pause_machine(
            machine,
            reason.to_owned(),
            deadline,
            Some(*current_rv),
            &self.coordinator,
            true,
            now_ms,
        ) {
            Ok((_, new_rv)) => {
                *current_rv = new_rv;
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!("paused {machine} at rv {new_rv}"),
                }
            }
            Err(error) if is_cas_or_fdb_conflict(&error) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed { reason: error }
            }
            Err(error) => self.record_host_failure(machine, error),
        }
    }

    fn run_host_deploy(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: u64,
        target: (&str, &str, &str, u64),
    ) -> super::model::ActionExecutionOutcome {
        let (machine, target_rev, target_flake_ref, spec_generation) = target;
        if let Some(escalated) = self.check_host_escalation(machine) {
            return escalated;
        }
        if let Some(conflict) = verify_cas_rv(store, current_rv) {
            return conflict;
        }
        match self.driver.run_deploy(machine, target_rev) {
            Ok(()) => {
                self.host_failures.remove(machine);
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!(
                        "deployed {target_rev} ({target_flake_ref}, gen {spec_generation}) to {machine}"
                    ),
                }
            }
            Err(error) => self.record_host_failure(machine, error),
        }
    }

    fn resume_host(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        machine: &str,
        reason: &str,
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        match store.fleet_resume_machine(
            machine,
            Some(*current_rv),
            &self.coordinator,
            true,
            now_ms,
        ) {
            Ok((_, new_rv)) => {
                *current_rv = new_rv;
                self.host_failures.remove(machine);
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!("resumed {machine} at rv {new_rv}: {reason}"),
                }
            }
            Err(error) if is_cas_or_fdb_conflict(&error) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed { reason: error }
            }
            Err(error) => self.record_host_failure(machine, error),
        }
    }
}

fn claim_conflict_scope(conflict: &kiln_fleet_core::ClaimConflict) -> &str {
    match conflict {
        kiln_fleet_core::ClaimConflict::Claim { scope, .. }
        | kiln_fleet_core::ClaimConflict::Attempt { scope, .. }
        | kiln_fleet_core::ClaimConflict::Foreign { scope, .. } => scope.as_str(),
    }
}

fn verify_cas_rv(
    store: &mut kiln_implementer::Implementer,
    expected_rv: u64,
) -> Option<super::model::ActionExecutionOutcome> {
    match store.fleet_head_rv() {
        Ok(actual_rv) if actual_rv == expected_rv => None,
        Ok(actual_rv) => Some(super::model::ActionExecutionOutcome::ConflictFailClosed {
            reason: format!(
                "fleet_resource_version_conflict: expected rv {expected_rv}, observed head rv {actual_rv}"
            ),
        }),
        Err(error) => {
            Some(super::model::ActionExecutionOutcome::ConflictFailClosed { reason: error })
        }
    }
}

pub(super) fn is_cas_or_fdb_conflict(error: &str) -> bool {
    error.contains("fleet_resource_version_conflict")
        || error.contains("fleet_disruption")
        || error.contains("fleet_fdb")
        || error.contains("disruption budget")
        || error.contains("resource_version")
        || error.contains("conflict")
}

pub(super) fn sanitize_single_line(text: &str, max_bytes: usize) -> String {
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
