//! Attempt list projection and active session resolution.

struct AttemptSnapshot<'a> {
    state: &'a kiln_implementer::FleetState,
    attempts: &'a kiln_impl_core::AttemptLedger,
    ledger: &'a kiln_impl_core::WorkLedger,
    policy: &'a kiln_fleet_core::FleetPolicy,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn attempts(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/attempts")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let attempts = implementer
            .attempts()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let policy = self.config.policy.fleet();
        let snapshot = AttemptSnapshot {
            state: &state,
            attempts: &attempts,
            ledger: &ledger,
            policy: &policy,
            now_ms,
        };
        let listed: Vec<serde_json::Value> = views
            .iter()
            .take(crate::gateway::core::MAX_LISTED_ATTEMPTS)
            .map(|view| project_attempt_row(implementer, &snapshot, view))
            .collect();
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "attempts": listed,
                "truncated": views.len() > crate::gateway::core::MAX_LISTED_ATTEMPTS,
            }),
        ))
    }

    pub(in crate::gateway) fn live_attempt_session(
        implementer: &mut kiln_implementer::Implementer,
        attempt_id: &kiln_types::ContentId,
    ) -> Result<(u64, kiln_fleet_core::FleetSession, String), crate::gateway::core::ReplyErr> {
        let attempt = implementer
            .attempt(attempt_id)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .ok_or_else(|| {
                crate::gateway::core::err_reply(
                    404,
                    "implementation_attempt_missing",
                    "no such attempt",
                )
            })?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let session = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.attempt == *attempt_id && session.fence == attempt.fence)
            .max_by_key(|session| session.created_ms)
            .cloned()
            .ok_or_else(|| {
                crate::gateway::core::err_reply(
                    404,
                    "fleet_session_unknown",
                    "no herdr session exists for this attempt and fence",
                )
            })?;
        if session.state.is_ended() {
            return Err(crate::gateway::core::err_reply(
                409,
                "fleet_session_ended",
                "the attempt session has already ended",
            ));
        }
        let agent = session.agent_name.clone().ok_or_else(|| {
            crate::gateway::core::err_reply(
                409,
                "fleet_session_not_started",
                "the attempt session has not started an agent yet",
            )
        })?;
        Ok((attempt.fence, session, agent))
    }
}

fn project_attempt_row(
    implementer: &mut kiln_implementer::Implementer,
    snapshot: &AttemptSnapshot<'_>,
    view: &kiln_fleet_core::AttemptView,
) -> serde_json::Value {
    let attempt = snapshot.attempts.get(&view.attempt);
    let work = attempt.and_then(|item| {
        snapshot
            .ledger
            .current()
            .chain(snapshot.ledger.superseded())
            .find(|work| work.identity().is_ok_and(|id| id == item.work_identity))
    });
    let session = snapshot
        .state
        .sessions
        .sessions
        .values()
        .filter(|session| session.attempt == view.attempt && session.fence == view.fence)
        .max_by_key(|session| session.created_ms);
    let observation_age_ms = session.map(|item| item.observation_age_ms(snapshot.now_ms));
    let is_observation_stale =
        session.is_some_and(|item| item.is_observation_stale(snapshot.now_ms, snapshot.policy));
    let reservation = attempt
        .and_then(|item| item.dispatch.as_ref())
        .filter(|reserved| {
            reserved.provider_profile.as_str() == kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE
        });
    let is_queued_move_eligible = reservation.is_some()
        && session.is_none()
        && implementer
            .fleet_queued_move_eligible(&view.attempt, view.fence, snapshot.now_ms)
            .unwrap_or(false);
    serde_json::json!({
        "attempt": view.attempt,
        "fence": view.fence,
        "state": view.state,
        "lease_expires_ms": view.lease_expires_ms,
        "held_by_fleet": view.held_by_fleet,
        "phase": attempt.map(|item| item.phase),
        "reservation": reservation.map(|reserved| &reserved.effect_id),
        "queued_move_eligible": is_queued_move_eligible,
        "work": attempt.map(|item| &item.work_identity),
        "repository": work.map(|item| &item.repository),
        "title": work.map(|item| &item.title),
        "observation_age_ms": observation_age_ms,
        "observation_stale": is_observation_stale,
        "sources": work.map(|item| &item.aliases),
        "session": session,
    })
}
