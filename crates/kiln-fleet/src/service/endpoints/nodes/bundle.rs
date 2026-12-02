//! Single-transaction fleet snapshot endpoint and payload builders.

use std::borrow::ToOwned;

impl crate::gateway::core::Service {
    /// Single-transaction consistent snapshot replacing 7 sequential HTTP polls.
    pub(in crate::gateway) fn snapshot(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let machine = principal.machine.as_str();
        let mut pool = self.open("GET /v1/snapshot")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let snap = implementer
            .fleet_snapshot(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let (merge_train_status, merge_train_updated_ms) =
            match self.merge_train.status_with_updated_ms(now_ms) {
                Ok((status, updated_ms)) => (Some(status), updated_ms),
                Err(_) => (None, 0),
            };
        let etag =
            compute_snapshot_etag(&snap, merge_train_status.as_ref(), merge_train_updated_ms);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        let health = serde_json::json!({
            "machine": self.config.machine,
            "version": env!("CARGO_PKG_VERSION"),
            "api": crate::gateway::core::API_VERSION,
            "peer": machine,
        });
        let claims_payload = self.build_claims_payload(&snap.fleet, now_ms);
        let work_payload =
            self.build_work_payload(&snap.work, &snap.attempts, snap.ready_work, now_ms);
        let attempts_payload = self.build_attempts_payload(implementer, &snap, now_ms);
        let decisions_payload = build_decisions_payload(&snap.fleet);
        let machines_resp = self.machines(now_ms)?;
        let drift = self.build_drift_map(&snap.fleet, now_ms);
        let pauses = self.build_pause_map(&snap.fleet);

        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "version": snap.observation_version,
                "head_rv": snap.head_rv,
                "observed_ms": now_ms,
                "health": health,
                "claims": claims_payload,
                "work": work_payload,
                "attempts": attempts_payload,
                "decisions": decisions_payload,
                "machines": machines_resp.body,
                "drift": drift,
                "scheduling": {
                    "pauses": pauses,
                    "taints": snap.fleet.machine_taints,
                    "disruption_budgets": snap.fleet.disruption_budgets,
                },
                "finalizers": snap.fleet.finalizers,
                "merge_train": merge_train_status,
            }),
        )
        .with_etag(etag))
    }

    fn build_claims_payload(
        &self,
        state: &kiln_implementer::FleetState,
        now_ms: u64,
    ) -> serde_json::Value {
        let live_claims: Vec<_> = state.claims.live(now_ms).cloned().collect();
        let (foreign_claims, foreign_mirror) = match &self.swarm {
            Some(swarm) => match swarm.foreign(now_ms) {
                Ok(rows) => (
                    rows.iter()
                        .map(|claim| crate::controls::project_foreign_claim(claim, now_ms))
                        .collect::<Vec<_>>(),
                    serde_json::json!({ "configured": true, "status": "ok", "error": null }),
                ),
                Err(error) => (
                    Vec::new(),
                    serde_json::json!({
                        "configured": true,
                        "status": "unavailable",
                        "error": error,
                    }),
                ),
            },
            None => (
                Vec::new(),
                serde_json::json!({
                    "configured": false,
                    "status": "unconfigured",
                    "error": null,
                }),
            ),
        };
        let (expired_claims, is_expired_truncated) = crate::controls::select_expired_claims(
            &state.claims.claims,
            now_ms,
            crate::controls::MAX_EXPIRED_CLAIMS,
        );
        serde_json::json!({
            "claims": live_claims,
            "foreign_claims": foreign_claims,
            "foreign_mirror": foreign_mirror,
            "expired_claims": expired_claims,
            "expired_truncated": is_expired_truncated,
        })
    }

    fn build_attempts_payload(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        snap: &kiln_implementer::FleetSnapshot,
        now_ms: u64,
    ) -> serde_json::Value {
        let policy = self.config.policy.fleet();
        let listed_attempts: Vec<serde_json::Value> = snap
            .attempt_views
            .iter()
            .take(crate::gateway::core::MAX_LISTED_ATTEMPTS)
            .map(|view| project_attempt_row(implementer, snap, view, &policy, now_ms))
            .collect();
        serde_json::json!({
            "attempts": listed_attempts,
            "truncated": snap.attempt_views.len() > crate::gateway::core::MAX_LISTED_ATTEMPTS,
        })
    }

    fn build_drift_map(
        &self,
        state: &kiln_implementer::FleetState,
        now_ms: u64,
    ) -> std::collections::BTreeMap<String, serde_json::Value> {
        self.config
            .machines()
            .into_iter()
            .map(|name| {
                let spec = state.machine_specs.get(name);
                let status = state.machine_statuses.get(name);
                let classification = kiln_fleet_core::drift::classify_machine_drift(
                    spec,
                    status,
                    kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                    now_ms,
                );
                (
                    name.to_owned(),
                    serde_json::json!({
                        "machine": name,
                        "spec": spec,
                        "status": status,
                        "drift": classification,
                    }),
                )
            })
            .collect()
    }

    fn build_pause_map(
        &self,
        state: &kiln_implementer::FleetState,
    ) -> std::collections::BTreeMap<String, kiln_fleet_core::scheduling::PauseState> {
        let mut pauses = state.machine_pauses.clone();
        for name in self.config.machines() {
            pauses
                .entry(name.to_owned())
                .or_insert(kiln_fleet_core::scheduling::PauseState::Active);
        }
        pauses
    }
}

fn compute_snapshot_etag(
    snap: &kiln_implementer::FleetSnapshot,
    merge_train_status: Option<&kiln_review_core::merge_train::MergeTrainStatus>,
    merge_train_updated_ms: u64,
) -> String {
    let mt_digest = match merge_train_status.and_then(|status| serde_json::to_vec(status).ok()) {
        Some(bytes) => blake3::hash(&bytes).to_hex().to_string(),
        None => String::new(),
    };
    format!(
        "\"rv-{}-{}-mt-{}-{}\"",
        snap.head_rv,
        crate::gateway::core::diag::short_hex(&snap.observation_version),
        merge_train_updated_ms,
        crate::gateway::core::diag::short_hex(&mt_digest),
    )
}

fn project_attempt_row(
    implementer: &mut kiln_implementer::Implementer,
    snap: &kiln_implementer::FleetSnapshot,
    view: &kiln_fleet_core::AttemptView,
    policy: &kiln_fleet_core::FleetPolicy,
    now_ms: u64,
) -> serde_json::Value {
    let attempt = snap.attempts.get(&view.attempt);
    let work = attempt.and_then(|attempt| {
        snap.work
            .current()
            .chain(snap.work.superseded())
            .find(|work| work.identity().is_ok_and(|id| id == attempt.work_identity))
    });
    let session = snap
        .fleet
        .sessions
        .sessions
        .values()
        .filter(|session| session.attempt == view.attempt && session.fence == view.fence)
        .max_by_key(|session| session.created_ms);
    let observation_age_ms = session.map(|session| session.observation_age_ms(now_ms));
    let is_observation_stale =
        session.is_some_and(|session| session.is_observation_stale(now_ms, policy));
    let reservation = attempt
        .and_then(|attempt| attempt.dispatch.as_ref())
        .filter(|reserved| {
            reserved.provider_profile.as_str() == kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE
        });
    let is_queued_move_eligible = if reservation.is_some() && session.is_none() {
        match implementer.fleet_queued_move_eligible(&view.attempt, view.fence, now_ms) {
            Ok(is_eligible) => is_eligible,
            Err(error) => {
                crate::log::warn(
                    "api.snapshot_queued_move_check_failed",
                    serde_json::json!({ "attempt": view.attempt, "error": error }),
                );
                false
            }
        }
    } else {
        false
    };
    serde_json::json!({
        "attempt": view.attempt,
        "fence": view.fence,
        "state": view.state,
        "lease_expires_ms": view.lease_expires_ms,
        "held_by_fleet": view.held_by_fleet,
        "phase": attempt.map(|attempt| attempt.phase),
        "reservation": reservation.map(|reserved| &reserved.effect_id),
        "queued_move_eligible": is_queued_move_eligible,
        "work": attempt.map(|attempt| &attempt.work_identity),
        "repository": work.map(|work| &work.repository),
        "title": work.map(|work| &work.title),
        "observation_age_ms": observation_age_ms,
        "observation_stale": is_observation_stale,
        "sources": work.map(|work| &work.aliases),
        "session": session,
        "finalizers": snap.fleet.finalizers.get(view.attempt.as_str()),
    })
}

fn build_decisions_payload(state: &kiln_implementer::FleetState) -> serde_json::Value {
    let mut decisions: Vec<_> = state.decisions.decisions.values().collect();
    decisions.sort_by_key(|decision| std::cmp::Reverse(decision.raised_ms));
    decisions.truncate(crate::gateway::core::MAX_LISTED_DECISIONS);
    serde_json::json!({ "decisions": decisions })
}
