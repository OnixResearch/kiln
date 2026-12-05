//! Attempt handoff/cancellation and operator decision listing/answering handlers.

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.capture]
    pub(in crate::gateway) fn handoff(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let attempt = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::HandoffBody =
            crate::gateway::core::diag::parse_body(body)?;
        validate_handoff_commit(&body.commit)?;
        let mut pool = self.open("POST /v1/attempts/{id}/handoff")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let session = find_handoff_session(&state, &attempt, body.fence, machine)?;
        let verified_attestation = match body.fence_attestation.as_ref() {
            Some(attestation) => {
                let verified = crate::delivery::fence::verify_claim_registry_fence(
                    &state.claims,
                    attestation,
                    now_ms,
                )
                .map_err(|error| {
                    crate::gateway::core::err_reply(409, &error.code, error.message)
                })?;
                Some(verified)
            }
            None => None,
        };
        implementer
            .authorize_current(&attempt, body.fence, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let handoff_commit = body.commit.clone();
        let observed = implementer
            .fleet_observe(
                &session.identity,
                kiln_fleet_core::Observation::Handoff {
                    commit: body.commit,
                },
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let claim_summary =
            self.verify_and_release_handoff_claims(implementer, &attempt, &handoff_commit, now_ms);
        self.mirror_handoff_event(
            implementer,
            &state,
            (&attempt, body.fence, machine, handoff_commit),
            &observed,
        );
        crate::log::info(
            "api.handoff",
            serde_json::json!({
                "attempt": attempt,
                "fence": body.fence,
                "session": observed.identity,
                "machine": machine,
                "released_claims": claim_summary.released_claims,
                "after_fence": claim_summary.after_fence,
                "attestation_digest": verified_attestation
                    .as_ref()
                    .map(|verified| verified.attestation_digest.as_str()),
            }),
        );
        let mut reply = serde_json::json!({ "session": observed });
        if let Some(obj) = reply.as_object_mut() {
            if let Some(after_fence) = claim_summary.after_fence {
                obj.insert("after_fence".to_owned(), serde_json::json!(after_fence));
            }
            if claim_summary.released_claims > 0 {
                obj.insert(
                    "released_claims".to_owned(),
                    serde_json::json!(claim_summary.released_claims),
                );
            }
            if let Some(verified) = verified_attestation {
                obj.insert(
                    "attestation_digest".to_owned(),
                    serde_json::json!(verified.attestation_digest),
                );
            }
        }
        Ok(crate::http::Response::new(202, reply))
    }

    pub(in crate::gateway) fn cancel(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let attempt = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::CancelBody =
            crate::gateway::core::diag::parse_body(body)?;
        let idemp = self.check_idempotent(
            "cancel",
            attempt.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({ "reason": &body.reason }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/attempts/{id}/cancel")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let current = implementer
            .attempt(&attempt)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .ok_or_else(|| {
                crate::gateway::core::err_reply(
                    404,
                    "implementation_attempt_missing",
                    "no such attempt",
                )
            })?;
        implementer
            .cancel(&attempt, current.fence, now_ms, &body.reason)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let sessions = cancel_live_sessions(
            implementer,
            &state,
            (&attempt, current.fence),
            (&body.reason, now_ms),
        );
        crate::log::info(
            "api.cancel",
            serde_json::json!({ "attempt": attempt, "fence": current.fence, "machine": machine }),
        );
        let reply = serde_json::json!({
            "attempt": attempt,
            "fence": current.fence,
            "cancelled": true,
            "sessions": sessions,
        });
        self.record_idempotent(idemp, &reply)?;
        Ok(crate::http::Response::new(200, reply))
    }

    pub(in crate::gateway) fn decisions(&self) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/decisions")?;
        let state = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let mut decisions: Vec<_> = state.decisions.decisions.values().collect();
        decisions.sort_by_key(|decision| std::cmp::Reverse(decision.raised_ms));
        decisions.truncate(crate::gateway::core::MAX_LISTED_DECISIONS);
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "decisions": decisions }),
        ))
    }

    // r[impl kiln.fleet.decisions]
    pub(in crate::gateway) fn answer(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let decision = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::AnswerBody =
            crate::gateway::core::diag::parse_body(body)?;
        let idemp = self.check_idempotent(
            "answer",
            decision.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({ "text": &body.text }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/decisions/{id}/answer")?;
        let prompt = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_answer_decision(&decision, body.text, machine, true, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        crate::log::info(
            "api.answer",
            serde_json::json!({ "decision": decision, "machine": machine }),
        );
        let reply = serde_json::json!({ "decision": decision, "answered": true, "prompt": prompt });
        self.record_idempotent(idemp, &reply)?;
        Ok(crate::http::Response::new(200, reply))
    }

    fn mirror_handoff_event(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        state: &kiln_implementer::FleetState,
        context: (&kiln_types::ContentId, u64, &str, String),
        observed: &kiln_fleet_core::FleetSession,
    ) {
        let (attempt, fence, machine, commit) = context;
        let Some(issue_identifier) = self.resolve_linear_issue_for_attempt(attempt, implementer)
        else {
            return;
        };
        let claim_scope = state
            .claims
            .claims
            .values()
            .find(|claim| claim.attempt.as_ref() == Some(attempt))
            .map(|claim| claim.scope.text())
            .unwrap_or_else(|| format!("attempt {}", attempt.as_str()));
        self.mirror_linear_event(
            kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Handoff {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    observed.kind,
                    machine,
                    observed.identity.as_str()
                ),
                scope: claim_scope,
                fence,
                commit,
                attempt: attempt.as_str().to_owned(),
            },
        );
    }
}

fn validate_handoff_commit(commit: &str) -> Result<(), crate::gateway::core::ReplyErr> {
    if commit.len() != crate::gateway::core::HANDOFF_COMMIT_HEX
        || !commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_handoff_commit",
            "commit must be a full 40-character lowercase hexadecimal id",
        ));
    }
    Ok(())
}

fn find_handoff_session<'a>(
    state: &'a kiln_implementer::FleetState,
    attempt: &kiln_types::ContentId,
    fence: u64,
    machine: &str,
) -> Result<&'a kiln_fleet_core::FleetSession, crate::gateway::core::ReplyErr> {
    let session = state
        .sessions
        .sessions
        .values()
        .find(|session| {
            session.attempt == *attempt && session.fence == fence && !session.state.is_ended()
        })
        .ok_or_else(|| {
            crate::gateway::core::err_reply(
                404,
                "fleet_session_unknown",
                "no live session follows this attempt and fence",
            )
        })?;
    if session.machine != machine {
        return Err(crate::gateway::core::err_reply(
            403,
            "fleet_handoff_machine",
            "a handoff is accepted only from the machine hosting the session",
        ));
    }
    Ok(session)
}

fn cancel_live_sessions(
    implementer: &mut kiln_implementer::Implementer,
    state: &kiln_implementer::FleetState,
    target: (&kiln_types::ContentId, u64),
    detail: (&str, u64),
) -> Vec<kiln_fleet_core::FleetSession> {
    let (attempt, fence) = target;
    let (reason, now_ms) = detail;
    let live_ids: Vec<kiln_types::ContentId> = state
        .sessions
        .sessions
        .values()
        .filter(|session| {
            session.attempt == *attempt && session.fence == fence && !session.state.is_ended()
        })
        .map(|session| session.identity.clone())
        .collect();
    let mut sessions = Vec::with_capacity(live_ids.len());
    for session_id in &live_ids {
        match implementer.fleet_observe(
            session_id,
            kiln_fleet_core::Observation::Cancelled {
                cause: reason.to_owned(),
            },
            now_ms,
        ) {
            Ok(observed) => sessions.push(observed),
            Err(error) => crate::log::warn(
                "api.cancel_session",
                serde_json::json!({ "session": session_id, "error": error }),
            ),
        }
    }
    sessions
}
