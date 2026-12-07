//! Single-transaction fleet snapshot endpoint and payload builders.

use std::borrow::ToOwned;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SnapshotQueryOptions {
    include_expired: bool,
    work_limit: Option<usize>,
    slim: bool,
}

impl Default for SnapshotQueryOptions {
    fn default() -> Self {
        Self {
            include_expired: false,
            work_limit: None,
            slim: true,
        }
    }
}

impl crate::gateway::core::Service {
    /// Single-transaction consistent snapshot replacing 7 sequential HTTP polls.
    // r[impl kiln.storage.snapshot_slim_pagination]
    pub(in crate::gateway) fn snapshot(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let query_opts = parse_snapshot_query(request.query.as_deref())?;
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
        let etag = compute_snapshot_etag(
            &snap,
            merge_train_status.as_ref(),
            merge_train_updated_ms,
            query_opts,
        );
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        let health = serde_json::json!({
            "machine": self.config.machine,
            "version": env!("CARGO_PKG_VERSION"),
            "api": crate::gateway::core::API_VERSION,
            "peer": machine,
        });
        let claims_payload =
            self.build_claims_payload(&snap.fleet, now_ms, query_opts.include_expired);
        let work_payload = self.build_work_payload_with_options(
            &snap.work,
            &snap.attempts,
            snap.ready_work,
            now_ms,
            None,
            crate::gateway::core::WorkPayloadOptions {
                limit: query_opts.work_limit,
                cursor: None,
                include_cursor: false,
                slim: query_opts.slim,
            },
        );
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
        include_expired: bool,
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
        let expired_count = count_expired_claims(&state.claims.claims, now_ms);
        let mut payload = serde_json::json!({
            "claims": live_claims,
            "foreign_claims": foreign_claims,
            "foreign_mirror": foreign_mirror,
            "expired_count": expired_count,
            "expired_truncated": expired_count > 0,
        });
        if include_expired {
            let (expired_claims, is_expired_truncated) = crate::controls::select_expired_claims(
                &state.claims.claims,
                now_ms,
                crate::controls::MAX_EXPIRED_CLAIMS,
            );
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "expired_claims".to_owned(),
                    serde_json::json!(expired_claims),
                );
                obj.insert(
                    "expired_truncated".to_owned(),
                    serde_json::json!(is_expired_truncated),
                );
            }
        }
        payload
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

fn parse_snapshot_bool(key: &str, raw: &str) -> Result<bool, crate::gateway::core::ReplyErr> {
    match raw {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{key} must be true or false"),
        )),
    }
}

fn parse_snapshot_query(
    query: Option<&str>,
) -> Result<SnapshotQueryOptions, crate::gateway::core::ReplyErr> {
    let mut opts = SnapshotQueryOptions::default();
    let Some(raw) = query else {
        return Ok(opts);
    };
    let mut seen_include_expired = false;
    let mut seen_work_limit = false;
    let mut seen_slim = false;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "include_expired" if !seen_include_expired => {
                seen_include_expired = true;
                opts.include_expired = parse_snapshot_bool(key, value)?;
            }
            "slim" if !seen_slim => {
                seen_slim = true;
                opts.slim = parse_snapshot_bool(key, value)?;
            }
            "work_limit" if !seen_work_limit => {
                seen_work_limit = true;
                let parsed = value.parse::<usize>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "work_limit must be an unsigned integer",
                    )
                })?;
                if parsed > crate::gateway::core::MAX_LISTED_WORK {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        format!(
                            "work_limit must be at most {}",
                            crate::gateway::core::MAX_LISTED_WORK
                        ),
                    ));
                }
                opts.work_limit = Some(parsed);
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown snapshot query parameter `{key}`"),
                ));
            }
        }
    }
    Ok(opts)
}

fn count_expired_claims(
    claims: &std::collections::BTreeMap<kiln_types::ContentId, kiln_fleet_core::FleetClaim>,
    now_ms: u64,
) -> usize {
    claims
        .values()
        .filter(|claim| match claim.state {
            kiln_fleet_core::ClaimState::Expired { .. } => true,
            kiln_fleet_core::ClaimState::Open if claim.expires_ms <= now_ms => true,
            kiln_fleet_core::ClaimState::Open | kiln_fleet_core::ClaimState::Released { .. } => {
                false
            }
        })
        .count()
}

fn compute_snapshot_etag(
    snap: &kiln_implementer::FleetSnapshot,
    merge_train_status: Option<&kiln_review_core::merge_train::MergeTrainStatus>,
    merge_train_updated_ms: u64,
    query_opts: SnapshotQueryOptions,
) -> String {
    let mt_digest = match merge_train_status.and_then(|status| serde_json::to_vec(status).ok()) {
        Some(bytes) => blake3::hash(&bytes).to_hex().to_string(),
        None => String::new(),
    };
    let limit_label = query_opts
        .work_limit
        .map_or_else(|| "default".to_owned(), |limit| limit.to_string());
    format!(
        "\"v2-rv-{}-{}-mt-{}-{}-ie{}-wl{}-sl{}\"",
        snap.head_rv,
        crate::gateway::core::diag::short_hex(&snap.observation_version),
        merge_train_updated_ms,
        crate::gateway::core::diag::short_hex(&mt_digest),
        u8::from(query_opts.include_expired),
        limit_label,
        u8::from(query_opts.slim),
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

#[cfg(test)]
mod tests {
    fn content(ch: char) -> Result<kiln_types::ContentId, String> {
        kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
            .map_err(|err| err.message)
    }

    fn work_item(
        title: &str,
        priority: u8,
        dependency: Option<kiln_types::ContentId>,
        source_seed: char,
    ) -> Result<kiln_impl_core::ImplementationWork, String> {
        Ok(kiln_impl_core::ImplementationWork {
            schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor: "operator".to_owned(),
            repository: "onix/kiln".to_owned(),
            project: "kiln".to_owned(),
            base: Some(
                kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                    .map_err(|err| err.message)?,
            ),
            title: title.to_owned(),
            requested_outcome: format!("{title} outcome"),
            acceptance: vec![kiln_impl_core::AcceptanceObligation {
                id: "case".to_owned(),
                statement: format!("{title} passes"),
            }],
            dependencies: dependency.into_iter().collect(),
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            permitted_effects: std::collections::BTreeSet::from([
                kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
            ]),
            verification_profile: content('b')?,
            budget: kiln_impl_core::WorkBudget {
                attempts: 2,
                minutes_per_attempt: 15,
            },
            terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![kiln_impl_core::SourceRef {
                kind: kiln_impl_core::WorkSourceKind::CairnTask,
                source: kiln_types::ExternalRef::new("cairn", "task", title)
                    .map_err(|err| err.message)?,
                native_id: title.to_owned(),
                version: content(source_seed)?,
            }],
        })
    }

    fn test_service(root: &std::path::Path) -> Result<crate::gateway::core::Service, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        crate::gateway::core::Service::new(config)
    }

    fn seed_snapshot_fixture(service: &crate::gateway::core::Service) -> Result<(), String> {
        let mut store = service.store.open_coordinator()?;
        for (title, priority, seed) in [("w-1", 30, '1'), ("w-2", 20, '2'), ("w-3", 10, '3')] {
            store.admit(&work_item(title, priority, None, seed)?, None)?;
        }
        for (title, priority, seed) in [("b-1", 15, '4'), ("b-2", 5, '5')] {
            store.admit(&work_item(title, priority, Some(content('d')?), seed)?, None)?;
        }
        drop(store);

        // Grant 3 claims with 1-minute lease at t=1_000, then query snapshot after expiry at t=120_000.
        for path in ["crates/a", "crates/b", "crates/c"] {
            let body = serde_json::json!({
                "scope": format!("onix/kiln {path}"),
                "tool": "omp",
                "session": format!("s-{path}"),
                "purpose": "test expired claim pagination",
                "lease_minutes": 1,
            })
            .to_string()
            .into_bytes();
            let req = crate::http::Request::new("POST".into(), "/v1/claims".into(), None, body);
            let resp = service.route("britton-desktop", &req, 1_000);
            assert_eq!(resp.status, 201, "{}", resp.body);
        }
        Ok(())
    }

    #[test]
    // r[verify kiln.storage.snapshot_slim_pagination]
    fn snapshot_omits_expired_by_default_and_honors_include_expired_work_limit_and_slim()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        seed_snapshot_fixture(&service)?;

        // 1. Default GET /v1/snapshot defaults to slim=true: omits BOTH expired_claims AND inline work arrays.
        let default_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            None,
            Vec::new(),
        );
        let default_resp = service.route("britton-desktop", &default_req, 120_000);
        assert_eq!(default_resp.status, 200, "{}", default_resp.body);
        assert!(default_resp.body.pointer("/claims/expired_claims").is_none());
        assert!(default_resp.body.pointer("/work/ranked").is_none());
        assert!(default_resp.body.pointer("/work/blocked").is_none());
        assert_eq!(
            default_resp.body.pointer("/work/slim"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            default_resp.body.pointer("/claims/expired_count"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            default_resp.body.pointer("/claims/expired_truncated"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            default_resp.body.pointer("/work/total_ranked"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            default_resp.body.pointer("/work/total_blocked"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            default_resp.body.pointer("/work/work_total"),
            Some(&serde_json::json!(5))
        );
        assert_eq!(
            default_resp.body.pointer("/work/truncated"),
            Some(&serde_json::json!(true))
        );
        let slim_etag = default_resp.etag.clone().ok_or("missing snapshot etag")?;
        assert!(slim_etag.starts_with("\"v2-"), "{slim_etag}");

        // 2. ?slim=false returns full work arrays, and If-None-Match with slim ETag returns 200 (not 304).
        let mut full_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            Some("slim=false".into()),
            Vec::new(),
        );
        full_req.if_none_match = Some(slim_etag.clone());
        let full_resp = service.route("britton-desktop", &full_req, 120_000);
        assert_eq!(full_resp.status, 200, "{}", full_resp.body);
        assert_ne!(full_resp.etag.as_deref(), Some(slim_etag.as_str()));
        assert_eq!(
            full_resp
                .body
                .pointer("/work/ranked")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(3)
        );
        assert_eq!(
            full_resp
                .body
                .pointer("/work/blocked")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            full_resp.body.pointer("/work/truncated"),
            Some(&serde_json::json!(false))
        );

        // Matching ETag for the same representation returns 304.
        let mut same_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            None,
            Vec::new(),
        );
        same_req.if_none_match = Some(slim_etag);
        assert_eq!(service.route("britton-desktop", &same_req, 120_000).status, 304);

        // 3. ?include_expired=true restores expired_claims and alters ETag.
        let exp_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            Some("include_expired=true".into()),
            Vec::new(),
        );
        let exp_resp = service.route("britton-desktop", &exp_req, 120_000);
        assert_eq!(exp_resp.status, 200, "{}", exp_resp.body);
        assert_eq!(
            exp_resp
                .body
                .pointer("/claims/expired_claims")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(3)
        );
        assert_eq!(
            exp_resp.body.pointer("/claims/expired_truncated"),
            Some(&serde_json::json!(false))
        );
        assert_ne!(default_resp.etag, exp_resp.etag);

        // 4. ?slim=false&work_limit=1 caps ranked & blocked while preserving exact totals and work_total.
        let limited_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            Some("slim=false&work_limit=1".into()),
            Vec::new(),
        );
        let limited_resp = service.route("britton-desktop", &limited_req, 120_000);
        assert_eq!(limited_resp.status, 200, "{}", limited_resp.body);
        assert_eq!(
            limited_resp
                .body
                .pointer("/work/ranked")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            limited_resp
                .body
                .pointer("/work/blocked")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            limited_resp.body.pointer("/work/total_ranked"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            limited_resp.body.pointer("/work/total_blocked"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            limited_resp.body.pointer("/work/work_total"),
            Some(&serde_json::json!(5))
        );
        assert_eq!(
            limited_resp.body.pointer("/work/truncated"),
            Some(&serde_json::json!(true))
        );

        // 5. Negative query validation rejects unknown / out-of-range params.
        let bad_req = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            Some("unknown=1".into()),
            Vec::new(),
        );
        assert_eq!(
            service.route("britton-desktop", &bad_req, 120_000).status,
            400
        );

        let bad_limit = crate::http::Request::new(
            "GET".into(),
            "/v1/snapshot".into(),
            Some("work_limit=99999".into()),
            Vec::new(),
        );
        assert_eq!(
            service.route("britton-desktop", &bad_limit, 120_000).status,
            400
        );
        Ok(())
    }
}
