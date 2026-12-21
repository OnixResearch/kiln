//! Stopping ended sessions, running cleanup finalizers, releasing claims, and
//! reconciling unknown provider outcomes.

impl super::super::cycle::Dispatcher {
    pub(crate) fn stop(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<bool, String> {
        let session = self.load_record(session_id)?;
        let attempt = self.store.attempt(&session.attempt)?;
        let is_explicit_unknown = is_explicit_unknown_attempt(&attempt, &session);
        if is_explicit_unknown && (session.agent_name.is_none() || session.workspace.is_none()) {
            return Err(
                "explicit provider outcome is unknown; there is no exact workspace to retire"
                    .into(),
            );
        }
        let attempt_key = session.attempt.as_str().to_owned();
        let target_outcome = target_outcome_for_session(&session.state);
        self.step_finalizer(
            &attempt_key,
            kiln_fleet_core::finalizers::FinalizerCommand::RequestFinish {
                target: target_outcome,
                now_ms,
            },
            now_ms,
        );
        let repository = attempt.as_ref().and_then(|att| {
            self.store
                .work()
                .ok()
                .and_then(|ledger| ledger.get(&att.work_identity).map(|w| w.repository.clone()))
        });
        let interrupt_res = self.interrupt_agent_finalizer(herdr, &session, &attempt_key, now_ms);
        let close_res = self.close_workspace_finalizer(
            herdr,
            &session,
            &attempt_key,
            repository.as_deref(),
            is_explicit_unknown,
            now_ms,
        );
        // NEVER let a failed interrupt or close_workspace (e.g., rebooted or unreachable
        // worker host) short-circuit release_claims_finalizer and lock Kiln claims for 4h!
        // HerdrPaneClosed / WorktreePruned stay pending for retry while claims release cleanly.
        let release_res = self.release_claims_finalizer(&session, &attempt_key, now_ms);
        interrupt_res?;
        close_res?;
        release_res?;
        self.reconcile_unknown_attempt(attempt.as_ref(), &session)?;
        crate::log::info(
            "dispatch.stopped",
            serde_json::json!({ "session": session_id, "attempt": session.attempt }),
        );
        Ok(true)
    }

    fn interrupt_agent_finalizer(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        attempt_key: &str,
        now_ms: u64,
    ) -> Result<(), String> {
        if let Some(agent) = &session.agent_name
            && let Err(error) = tolerate_rejected(herdr.interrupt(&session.machine, agent))
        {
            self.step_finalizer(
                attempt_key,
                kiln_fleet_core::finalizers::FinalizerCommand::FailAttempt {
                    key: kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed,
                    error: error.clone(),
                    now_ms,
                },
                now_ms,
            );
            return Err(error);
        }
        self.step_finalizer(
            attempt_key,
            kiln_fleet_core::finalizers::FinalizerCommand::Complete {
                key: kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed,
                now_ms,
            },
            now_ms,
        );
        Ok(())
    }

    fn close_workspace_finalizer(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        attempt_key: &str,
        repository: Option<&str>,
        is_explicit_unknown: bool,
        now_ms: u64,
    ) -> Result<(), String> {
        if let Some(workspace) = &session.workspace {
            let target = if workspace.herdr_workspace == kiln_adapter_herdr::HC_DEFAULT_WORKSPACE_ID
            {
                if !workspace.pane.is_empty() {
                    workspace.pane.as_str()
                } else {
                    session
                        .agent_name
                        .as_deref()
                        .unwrap_or(&workspace.herdr_workspace)
                }
            } else {
                workspace.herdr_workspace.as_str()
            };
            let closure = herdr.close_workspace_with_worktree(
                &session.machine,
                target,
                Some(&workspace.path),
                repository,
            );
            let close_result = if is_explicit_unknown {
                verify_explicit_closure(herdr, session, closure)
            } else {
                tolerate_rejected(closure)
            };
            if let Err(error) = close_result {
                self.step_finalizer(
                    attempt_key,
                    kiln_fleet_core::finalizers::FinalizerCommand::FailAttempt {
                        key: kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
                        error: error.clone(),
                        now_ms,
                    },
                    now_ms,
                );
                return Err(error);
            }
        }
        self.step_finalizer(
            attempt_key,
            kiln_fleet_core::finalizers::FinalizerCommand::Complete {
                key: kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
                now_ms,
            },
            now_ms,
        );
        Ok(())
    }

    fn release_claims_finalizer(
        &mut self,
        session: &kiln_fleet_core::FleetSession,
        attempt_key: &str,
        now_ms: u64,
    ) -> Result<(), String> {
        let config = std::sync::Arc::clone(&self.service.config);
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
            if let Err(error) = self.release_one_attempt_claim(&config, identity, fence, now_ms) {
                self.step_finalizer(
                    attempt_key,
                    kiln_fleet_core::finalizers::FinalizerCommand::FailAttempt {
                        key: kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
                        error: error.clone(),
                        now_ms,
                    },
                    now_ms,
                );
                return Err(error);
            }
        }
        self.step_finalizer(
            attempt_key,
            kiln_fleet_core::finalizers::FinalizerCommand::Complete {
                key: kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
                now_ms,
            },
            now_ms,
        );
        Ok(())
    }

    fn release_one_attempt_claim(
        &mut self,
        config: &crate::config::FleetConfig,
        identity: kiln_types::ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        let stop_note = super::super::helpers::constants::STOP_NOTE;
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
            command: crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::Release {
                identity: identity.clone(),
                fence,
                note: stop_note.to_owned(),
            },
            coordinator: config.machine.clone(),
            foreign: Vec::new(),
        };
        let outcome = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms)?
        {
            Some(outcome) => outcome,
            None => {
                self.store
                    .fleet_claim(
                        kiln_fleet_core::ClaimCommand::Release {
                            identity,
                            fence,
                            note: stop_note.to_owned(),
                        },
                        now_ms,
                        &config.machine,
                        &[],
                    )?
                    .0
            }
        };
        if let kiln_fleet_core::ClaimOutcome::Released(ref claim) = outcome
            && let Some(issue_identifier) = self
                .service
                .resolve_linear_issue_for_claim(claim, &mut self.store)
        {
            self.service.mirror_linear_event(
                kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Release {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    reason: stop_note.to_owned(),
                    expired: false,
                },
            );
        }
        Ok(())
    }

    fn reconcile_unknown_attempt(
        &mut self,
        attempt: Option<&kiln_impl_core::ImplementationAttempt>,
        session: &kiln_fleet_core::FleetSession,
    ) -> Result<(), String> {
        let Some(attempt) = attempt else {
            return Ok(());
        };
        if attempt.fence != session.fence
            || attempt.failure != Some(kiln_impl_core::FailureClass::Unknown)
        {
            return Ok(());
        }
        let termination = kiln_types::ExternalRef::new(
            super::super::helpers::constants::SESSION_REFERENCE_NAMESPACE,
            super::super::helpers::constants::WORKSPACE_CLOSED_KIND,
            session.identity.as_str(),
        )
        .map_err(|error| error.message)?;
        if let Err(error) =
            self.store
                .reconcile_unknown(&attempt.identity, attempt.fence, &termination)
        {
            crate::log::warn(
                "dispatch.reconcile_failed",
                serde_json::json!({ "attempt": attempt.identity, "error": error }),
            );
        }
        Ok(())
    }
}

fn is_explicit_unknown_attempt(
    attempt: &Option<kiln_impl_core::ImplementationAttempt>,
    session: &kiln_fleet_core::FleetSession,
) -> bool {
    attempt.as_ref().is_some_and(|attempt| {
        attempt.fence == session.fence
            && attempt.failure == Some(kiln_impl_core::FailureClass::Unknown)
            && attempt.dispatch_request_binding.is_some()
            && attempt.dispatch.as_ref().is_some_and(|reservation| {
                reservation.provider_profile.as_str()
                    == kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE
            })
    })
}

const fn target_outcome_for_session(
    state: &kiln_fleet_core::SessionState,
) -> kiln_fleet_core::finalizers::TargetOutcome {
    if matches!(state, kiln_fleet_core::SessionState::Cancelled { .. }) {
        kiln_fleet_core::finalizers::TargetOutcome::Cancelled
    } else if matches!(state, kiln_fleet_core::SessionState::Captured) {
        kiln_fleet_core::finalizers::TargetOutcome::Succeeded
    } else {
        kiln_fleet_core::finalizers::TargetOutcome::Failed
    }
}

fn tolerate_rejected(outcome: Result<(), kiln_adapter_herdr::HerdrFailure>) -> Result<(), String> {
    match outcome {
        Ok(()) => Ok(()),
        Err(failure) if failure.class == kiln_adapter_herdr::FailureClass::Rejected => Ok(()),
        Err(failure) => Err(failure.to_string()),
    }
}

fn verify_explicit_closure(
    herdr: &kiln_adapter_herdr::HerdrClient,
    session: &kiln_fleet_core::FleetSession,
    closure: Result<(), kiln_adapter_herdr::HerdrFailure>,
) -> Result<(), String> {
    closure.map_err(|failure| failure.to_string())?;
    let agents = herdr
        .list_agents(&session.machine)
        .map_err(|failure| failure.to_string())?;
    if agents
        .iter()
        .any(|agent| agent.name.as_deref() == session.agent_name.as_deref())
    {
        Err("agent from explicit placement still listed after workspace closure".into())
    } else {
        Ok(())
    }
}
