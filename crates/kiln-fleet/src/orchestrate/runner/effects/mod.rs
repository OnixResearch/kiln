//! Fleet effect execution router and simple lifecycle effects (prompt, renew,
//! decision, cancel).

pub(crate) mod acquire;
pub(crate) mod boot;
pub(crate) mod export;
pub(crate) mod launch;
pub(crate) mod retire;

/// Shared context passed into effect execution handlers during one tick.
pub(crate) struct EffectContext<'a> {
    pub(crate) now_ms: u64,
    pub(crate) occupancy: &'a kiln_adapter_herdr::Occupancy,
    pub(crate) foreign: Option<&'a [kiln_fleet_core::ForeignClaim]>,
}

impl super::cycle::Dispatcher {
    pub(crate) fn step_finalizer(
        &mut self,
        attempt_key: &str,
        command: kiln_fleet_core::finalizers::FinalizerCommand,
        now_ms: u64,
    ) {
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::StepFinalizer {
            attempt_key: attempt_key.to_owned(),
            command: command.clone(),
        };
        let result = match self.service.replicate_dispatch_op::<bool>(&op, now_ms) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => self
                .store
                .fleet_step_finalizer(attempt_key, command, now_ms)
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            crate::log::warn(
                "dispatch.finalizer_step_failed",
                serde_json::json!({ "attempt": attempt_key, "error": error }),
            );
        }
    }

    pub(crate) fn perform(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        effect: &kiln_fleet_core::FleetEffect,
        context: &EffectContext<'_>,
        deferred: &mut super::cycle::DeferredQueue,
    ) -> bool {
        let now_ms = context.now_ms;
        let outcome = match effect {
            kiln_fleet_core::FleetEffect::ClaimNext => self.claim_next(herdr, context, deferred),
            kiln_fleet_core::FleetEffect::Place { attempt, fence } => self.place(
                herdr,
                &launch::PlaceTarget {
                    attempt,
                    fence: *fence,
                },
                context,
                deferred,
            ),
            kiln_fleet_core::FleetEffect::Prompt { session, text } => {
                self.prompt(herdr, session, text, now_ms)
            }
            kiln_fleet_core::FleetEffect::Renew { attempt, fence } => {
                self.renew(attempt, *fence, now_ms)
            }
            kiln_fleet_core::FleetEffect::Capture { session, commit } => {
                self.capture(herdr, session, commit, now_ms)
            }
            kiln_fleet_core::FleetEffect::RaiseDecision { session, question } => {
                self.raise_decision(session, question, now_ms)
            }
            kiln_fleet_core::FleetEffect::Cancel {
                attempt,
                fence,
                cause,
            } => self.cancel(attempt, *fence, cause, now_ms),
            kiln_fleet_core::FleetEffect::Stop { session } => self.stop(herdr, session, now_ms),
        };
        match outcome {
            Ok(is_performed) => is_performed,
            Err(error) => {
                crate::log::warn(
                    "dispatch.effect_failed",
                    serde_json::json!({ "effect": effect, "error": error }),
                );
                false
            }
        }
    }

    fn prompt(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        text: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let session = self.load_record(session_id)?;
        let agent = session
            .agent_name
            .as_deref()
            .ok_or("session has no agent")?;
        match herdr.prompt(&session.machine, agent, text) {
            Ok(()) => {
                self.record_observation(session_id, kiln_fleet_core::Observation::Prompted, now_ms);
                Ok(true)
            }
            // The prompt may have landed: record it as issued; the next known
            // status settles it.
            Err(failure) if failure.class == kiln_adapter_herdr::FailureClass::Unknown => Ok(true),
            Err(failure) => Err(failure.to_string()),
        }
    }

    fn renew(
        &mut self,
        attempt: &kiln_types::ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<bool, String> {
        let config = std::sync::Arc::clone(&self.service.config);
        let renew_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::RenewAttemptLease {
            attempt: attempt.clone(),
            fence,
            lease_ms: config.policy.attempt_lease_ms,
        };
        match self.service.replicate_dispatch_op::<bool>(&renew_op, now_ms)? {
            Some(_) => {}
            None => {
                self.store
                    .renew(attempt, fence, now_ms, config.policy.attempt_lease_ms)?;
            }
        }
        let state = self.store.fleet_state()?;
        let claims: Vec<_> = state
            .claims
            .live(now_ms)
            .filter(|claim| claim.attempt.as_ref() == Some(attempt))
            .map(|claim| (claim.identity.clone(), claim.fence, claim.expires_ms))
            .collect();
        for (identity, claim_fence, previous_expires_ms) in claims {
            self.renew_one_claim(&config, identity, claim_fence, previous_expires_ms, now_ms);
        }
        Ok(true)
    }

    fn renew_one_claim(
        &mut self,
        config: &crate::config::FleetConfig,
        identity: kiln_types::ContentId,
        claim_fence: u64,
        previous_expires_ms: u64,
        now_ms: u64,
    ) {
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
            command: crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::Renew {
                identity: identity.clone(),
                fence: claim_fence,
                lease_ms: config.policy.claim_lease_ms,
            },
            coordinator: config.machine.clone(),
            foreign: Vec::new(),
        };
        let result = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms)
        {
            Ok(Some(outcome)) => Ok(outcome),
            Ok(None) => self
                .store
                .fleet_claim(
                    kiln_fleet_core::ClaimCommand::Renew {
                        identity: identity.clone(),
                        fence: claim_fence,
                        lease_ms: config.policy.claim_lease_ms,
                    },
                    now_ms,
                    &config.machine,
                    &[],
                )
                .map(|(outcome, _)| outcome),
            Err(error) => Err(error),
        };
        match result {
            Ok(kiln_fleet_core::ClaimOutcome::Renewed(ref claim)) => {
                if let Some(issue_identifier) = self
                    .service
                    .resolve_linear_issue_for_claim(claim, &mut self.store)
                {
                    self.service.mirror_linear_event(
                        kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Renew {
                            issue_identifier,
                            holder: format!(
                                "{}@{}/{}",
                                claim.holder.tool, claim.holder.host, claim.holder.session
                            ),
                            scope: claim.scope.text(),
                            fence: claim.fence,
                            previous_expires_ms,
                            expires_ms: claim.expires_ms,
                        },
                    );
                }
            }
            Ok(_) => {}
            Err(error) => {
                crate::log::warn(
                    "dispatch.claim_renew_failed",
                    serde_json::json!({ "claim": identity, "error": error }),
                );
            }
        }
    }

    // r[impl kiln.fleet.decisions]
    fn raise_decision(
        &mut self,
        session_id: &kiln_types::ContentId,
        question: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::RaiseDecision {
            session_id: session_id.clone(),
            question: question.to_owned(),
        };
        let decision = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::Decision>(&op, now_ms)?
        {
            Some(decision) => decision,
            None => self
                .store
                .fleet_raise_decision(session_id, question.to_owned(), now_ms)?,
        };
        let config = std::sync::Arc::clone(&self.service.config);
        crate::log::info(
            "dispatch.decision",
            serde_json::json!({ "decision": decision.identity, "session": session_id }),
        );
        if let Some(swarm) = &self.service.swarm {
            let subject = format!(
                "{} {} attempt {}",
                super::helpers::constants::DECISION_SUBJECT_PREFIX,
                config.machine,
                super::helpers::format::short_identity(&decision.attempt)
            );
            let body = format!(
                "{}\n\nAnswer from an operator machine:\nkiln-fleet answer --decision {} --text 'ANSWER'\n\n— kiln on {}\n",
                decision.question,
                decision.identity.as_str(),
                config.machine
            );
            if let Err(error) = swarm.post_article(&config.decision_group, &subject, &body) {
                crate::log::warn(
                    "dispatch.decision_post_failed",
                    serde_json::json!({ "decision": decision.identity, "error": error }),
                );
            }
        }
        Ok(true)
    }

    fn cancel(
        &mut self,
        attempt: &kiln_types::ContentId,
        fence: u64,
        cause: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let bounded = super::helpers::format::bounded_reason(cause);
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::CancelAttempt {
            attempt: attempt.clone(),
            fence,
            reason: bounded.clone(),
        };
        match self.service.replicate_dispatch_op::<bool>(&op, now_ms)? {
            Some(_) => {}
            None => {
                self.store.cancel(attempt, fence, now_ms, &bounded)?;
            }
        }
        let state = self.store.fleet_state()?;
        let live: Vec<kiln_types::ContentId> = state
            .sessions
            .sessions
            .values()
            .filter(|session| {
                &session.attempt == attempt && session.fence == fence && !session.state.is_ended()
            })
            .map(|session| session.identity.clone())
            .collect();
        for session in live {
            self.record_observation(
                &session,
                kiln_fleet_core::Observation::Cancelled {
                    cause: bounded.clone(),
                },
                now_ms,
            );
        }
        Ok(true)
    }

    pub(super) fn abandon(
        &mut self,
        attempt: &kiln_impl_core::ImplementationAttempt,
        cause: &str,
        now_ms: u64,
    ) {
        let bounded = super::helpers::format::bounded_reason(cause);
        crate::log::warn(
            "dispatch.abandoned",
            serde_json::json!({ "attempt": attempt.identity, "cause": bounded }),
        );
        let cancel_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::CancelAttempt {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            reason: bounded.clone(),
        };
        let cancel_result = match self
            .service
            .replicate_dispatch_op::<bool>(&cancel_op, now_ms)
        {
            Ok(Some(_)) => Ok(()),
            Ok(None) => self
                .store
                .cancel(&attempt.identity, attempt.fence, now_ms, &bounded)
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = cancel_result {
            crate::log::warn(
                "dispatch.cancel_failed",
                serde_json::json!({ "attempt": attempt.identity, "error": error }),
            );
        }
    }
}
