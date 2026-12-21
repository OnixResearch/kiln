//! Drift rollout action execution and CAS/FDB conflict helpers.

impl super::apply::ReconcileExecutor {
    pub(super) fn execute_drift_action(
        &mut self,
        service: Option<&crate::api::Service>,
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
                service,
                store,
                current_rv,
                (machine, target_rev, *spec_generation),
                foreign_claims,
                now_ms,
            ),
            kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost { machine, reason } => {
                self.pause_host(service, store, current_rv, machine, reason, now_ms)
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
                service,
                store,
                current_rv,
                (machine, target_rev, target_flake_ref, *spec_generation),
                now_ms,
            ),
            kiln_fleet_core::reconciler::DriftReconcileAction::ResumeHost { machine, reason } => {
                self.resume_host(service, store, current_rv, machine, reason, now_ms)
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
        service: Option<&crate::api::Service>,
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
        let result = if let Some(svc) = service.filter(|svc| svc.cluster().is_some()) {
            let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
                command:
                    crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::Acquire {
                        scope: scope.text(),
                        holder,
                        purpose,
                        lease_ms: kiln_fleet_core::reconciler::DEFAULT_ROLLOUT_CLAIM_LEASE_MS,
                        attempt: None,
                    },
                coordinator: self.coordinator.clone(),
                foreign: foreign_claims
                    .iter()
                    .map(crate::gateway::leases::hold::grant::WireForeignClaim::from_core)
                    .collect(),
            };
            match svc.replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms) {
                Ok(Some(outcome)) => Ok(outcome),
                Ok(None) => Err("fleet_cluster_not_leader: reconciler claim not replicated".into()),
                Err(error) => Err(error),
            }
        } else {
            let command = kiln_fleet_core::ClaimCommand::Acquire {
                scope,
                holder,
                purpose,
                lease_ms: kiln_fleet_core::reconciler::DEFAULT_ROLLOUT_CLAIM_LEASE_MS,
                attempt: None,
            };
            store
                .fleet_claim(command, now_ms, &self.coordinator, foreign_claims)
                .map(|(outcome, _)| outcome)
        };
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
                self.active_deploy_claims
                    .insert(machine.to_owned(), (claim.identity.clone(), claim.fence));
                if let Ok(head_rv) = store.fleet_head_rv() {
                    *current_rv = head_rv;
                }
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!("acquired deploy claim {}", claim.identity.as_str()),
                }
            }
            Ok(kiln_fleet_core::ClaimOutcome::Existing(claim)) => {
                self.active_deploy_claims
                    .insert(machine.to_owned(), (claim.identity.clone(), claim.fence));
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
        service: Option<&crate::api::Service>,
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
        let pause_res: Result<u64, String> =
            if let Some(svc) = service.filter(|svc| svc.cluster().is_some()) {
                let payload = serde_json::json!({
                    "reason": reason,
                    "drain_timeout_ms": kiln_fleet_core::scheduling::DEFAULT_DRAIN_TIMEOUT_MS,
                    "expected_resource_version": *current_rv,
                });
                let path = format!("/v1/machines/{machine}/pause");
                match serde_json::to_vec(&payload)
                    .map_err(|err| err.to_string())
                    .and_then(|body| svc.replicate_internal("POST", &path, &body, now_ms))
                {
                    Ok(Some(resp)) if (200..300).contains(&resp.status) => {
                        store.fleet_head_rv().or(Ok(*current_rv))
                    }
                    Ok(Some(resp)) => Err(format!(
                        "replicated pause rejected ({}): {}",
                        resp.status, resp.body
                    )),
                    Ok(None) => Err("fleet_cluster_not_leader: pause not replicated".to_owned()),
                    Err(error) => Err(error),
                }
            } else {
                store
                    .fleet_pause_machine(
                        machine,
                        reason.to_owned(),
                        deadline,
                        Some(*current_rv),
                        &self.coordinator,
                        true,
                        now_ms,
                    )
                    .map(|(_, new_rv)| new_rv)
            };
        match pause_res {
            Ok(new_rv) => {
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
        service: Option<&crate::api::Service>,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        target: (&str, &str, &str, u64),
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        let (machine, target_rev, target_flake_ref, spec_generation) = target;
        if let Some(escalated) = self.check_host_escalation(machine) {
            return escalated;
        }
        if let Some(conflict) = verify_cas_rv(store, *current_rv) {
            return conflict;
        }
        let held_claim = self.lookup_reconciler_deploy_claim(store, machine, now_ms);
        let claim_id_ref = held_claim.as_ref().map(|(id, _)| id.as_str());
        let claim_fence = held_claim.as_ref().map(|(_, fence)| *fence);
        let deploy_res =
            self.driver
                .run_deploy_with_claim(machine, target_rev, claim_id_ref, claim_fence);
        let release_note = match &deploy_res {
            Ok(()) => format!(
                "reconciler finished deploying {target_rev} (gen {spec_generation}) to {machine}"
            ),
            Err(_) => format!(
                "reconciler releasing deploy claim after failed deploy of {target_rev} to {machine}"
            ),
        };
        if let Some((claim_id, fence)) = held_claim {
            self.release_deploy_claim(
                service,
                store,
                current_rv,
                machine,
                (claim_id, fence, &release_note),
                now_ms,
            );
        }
        match deploy_res {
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

    fn lookup_reconciler_deploy_claim(
        &self,
        store: &mut kiln_implementer::Implementer,
        machine: &str,
        now_ms: u64,
    ) -> Option<(kiln_types::ContentId, u64)> {
        if let Some(tracked) = self.active_deploy_claims.get(machine) {
            return Some(tracked.clone());
        }
        let state = store.fleet_state().ok()?;
        state
            .claims
            .live(now_ms)
            .find(|claim| {
                claim.holder.tool == super::port::RECONCILER_HOLDER_TOOL
                    && claim.holder.host == self.coordinator
                    && matches!(
                        (&claim.scope.target, &claim.scope.path),
                        (
                            kiln_fleet_core::FleetTarget::Machine(host),
                            kiln_fleet_core::ScopePath::Path(path)
                        ) if host == machine && path == "system"
                    )
            })
            .map(|claim| (claim.identity.clone(), claim.fence))
    }

    fn release_deploy_claim(
        &mut self,
        service: Option<&crate::api::Service>,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        machine: &str,
        claim: (kiln_types::ContentId, u64, &str),
        now_ms: u64,
    ) {
        let (identity, fence, note) = claim;
        self.active_deploy_claims.remove(machine);
        let release_res = if let Some(svc) = service.filter(|svc| svc.cluster().is_some()) {
            let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
                command:
                    crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::Release {
                        identity: identity.clone(),
                        fence,
                        note: note.to_owned(),
                    },
                coordinator: self.coordinator.clone(),
                foreign: Vec::new(),
            };
            match svc.replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => {
                    Err("fleet_cluster_not_leader: deploy claim release not replicated".to_owned())
                }
                Err(error) => Err(error),
            }
        } else {
            store
                .fleet_claim(
                    kiln_fleet_core::ClaimCommand::Release {
                        identity: identity.clone(),
                        fence,
                        note: note.to_owned(),
                    },
                    now_ms,
                    &self.coordinator,
                    &[],
                )
                .map(|_| ())
        };
        match release_res {
            Ok(()) => {
                if let Ok(head_rv) = store.fleet_head_rv() {
                    *current_rv = head_rv;
                }
            }
            Err(error) => {
                crate::log::warn(
                    "reconciler.deploy_claim_release_failed",
                    serde_json::json!({
                        "machine": machine,
                        "claim_id": identity,
                        "fence": fence,
                        "error": error,
                    }),
                );
            }
        }
    }

    fn resume_host(
        &mut self,
        service: Option<&crate::api::Service>,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        machine: &str,
        reason: &str,
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        if let Some((claim_id, fence)) = self.lookup_reconciler_deploy_claim(store, machine, now_ms)
        {
            self.release_deploy_claim(
                service,
                store,
                current_rv,
                machine,
                (
                    claim_id,
                    fence,
                    "reconciler releasing leftover deploy claim on resume",
                ),
                now_ms,
            );
        }
        let resume_res: Result<u64, String> = if let Some(svc) =
            service.filter(|svc| svc.cluster().is_some())
        {
            let payload = serde_json::json!({
                "expected_resource_version": *current_rv,
            });
            let path = format!("/v1/machines/{machine}/resume");
            match serde_json::to_vec(&payload)
                .map_err(|err| err.to_string())
                .and_then(|body| svc.replicate_internal("POST", &path, &body, now_ms))
            {
                Ok(Some(resp)) if (200..300).contains(&resp.status) => {
                    store.fleet_head_rv().or(Ok(*current_rv))
                }
                Ok(Some(resp)) => Err(format!(
                    "replicated resume rejected ({}): {}",
                    resp.status, resp.body
                )),
                Ok(None) => Err("fleet_cluster_not_leader: resume not replicated".to_owned()),
                Err(error) => Err(error),
            }
        } else {
            store
                .fleet_resume_machine(machine, Some(*current_rv), &self.coordinator, true, now_ms)
                .map(|(_, new_rv)| new_rv)
        };
        match resume_res {
            Ok(new_rv) => {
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
