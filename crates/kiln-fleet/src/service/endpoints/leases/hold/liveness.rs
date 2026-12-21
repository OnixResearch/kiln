//! Host claim-holder liveness reporting and orphan reaping (`POST /v1/claims/liveness`).

/// Leader-resolved claim liveness command committed to Raft (backward-compatible
/// with raw `LivenessReportBody` entries already present in an existing Raft log).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedLivenessPayload {
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    live_pids: Vec<u32>,
    #[serde(default)]
    live_rex_blocks: Vec<String>,
    #[serde(default)]
    grace_ms: Option<u64>,
    #[serde(default)]
    now_ms: Option<u64>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    coordinator: Option<String>,
}

impl crate::gateway::core::Service {
    /// Resolve `POST /v1/claims/liveness` on the leader before proposing to
    /// Raft so standby voters share the leader's coordinator identity.
    pub(in crate::gateway) fn prepare_replicated_liveness(
        &self,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let body: crate::gateway::leases::input::LivenessReportBody =
            crate::gateway::core::diag::parse_body(body)?;
        let payload = ResolvedLivenessPayload {
            host: body.host,
            live_pids: body.live_pids,
            live_rex_blocks: body.live_rex_blocks,
            grace_ms: body.grace_ms,
            now_ms: body.now_ms,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved liveness command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for `POST /v1/claims/liveness`.
    pub(in crate::gateway) fn apply_resolved_liveness(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedLivenessPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_report_claims_liveness(machine, payload, now_ms)
    }

    // r[impl kiln.fleet.claims]
    pub(in crate::gateway) fn report_claims_liveness(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let body: crate::gateway::leases::input::LivenessReportBody =
            crate::gateway::core::diag::parse_body(body)?;
        let payload = ResolvedLivenessPayload {
            host: body.host,
            live_pids: body.live_pids,
            live_rex_blocks: body.live_rex_blocks,
            grace_ms: body.grace_ms,
            now_ms: body.now_ms,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
        };
        self.execute_report_claims_liveness(machine, payload, now_ms)
    }

    fn execute_report_claims_liveness(
        &self,
        machine: &str,
        payload: ResolvedLivenessPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let is_operator = self.is_effective_operator(machine);
        let host = payload.host.unwrap_or_else(|| machine.to_owned());
        if host != machine && !is_operator {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_claim_machine",
                "only the host itself or an operator may report claim liveness for another host",
            ));
        }
        // Non-operators cannot spoof evaluation timestamps or bypass the minimum
        // orphan grace window.
        let eval_now_ms = if is_operator {
            payload.now_ms.unwrap_or(now_ms)
        } else {
            now_ms
        };
        let requested_grace_ms = payload
            .grace_ms
            .unwrap_or(kiln_fleet_core::DEFAULT_ORPHAN_GRACE_MS);
        let grace_ms = if is_operator {
            requested_grace_ms
        } else {
            requested_grace_ms.max(kiln_fleet_core::DEFAULT_ORPHAN_GRACE_MS)
        };
        let idemp = self.check_idempotent(
            "claims_liveness",
            &host,
            payload.request_id.as_deref(),
            &serde_json::json!({
                "host": &host,
                "live_pids": &payload.live_pids,
                "live_rex_blocks": &payload.live_rex_blocks,
                "grace_ms": grace_ms,
                "now_ms": eval_now_ms,
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let coordinator = payload
            .coordinator
            .as_deref()
            .unwrap_or(self.config.machine.as_str());

        let mut pool = self.open("POST /v1/claims/liveness")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (outcome, effects) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::ReportLiveness {
                    host: host.clone(),
                    live_pids: payload.live_pids,
                    live_rex_blocks: payload.live_rex_blocks,
                    grace_ms: Some(grace_ms),
                },
                eval_now_ms,
                coordinator,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        crate::gateway::leases::scoping::wait::log_claim_effects(&effects);

        let response = match outcome {
            kiln_fleet_core::ClaimOutcome::LivenessEvaluated(eval) => {
                if !eval.orphaned.is_empty() || !eval.reaped.is_empty() {
                    crate::log::info(
                        "api.claims_liveness",
                        serde_json::json!({
                            "host": &eval.host,
                            "alive_count": eval.alive.len(),
                            "orphaned": &eval.orphaned,
                            "reaped": &eval.reaped,
                        }),
                    );
                }
                crate::http::Response::new(
                    200,
                    serde_json::json!({
                        "outcome": "liveness_evaluated",
                        "host": eval.host,
                        "evaluated_at_ms": eval_now_ms,
                        "grace_ms": grace_ms,
                        "alive": eval.alive,
                        "orphaned": eval.orphaned,
                        "reaped": eval.reaped,
                    }),
                )
            }
            other => crate::gateway::core::diag::claim_response(other),
        };
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    fn test_service(root: &std::path::Path) -> Result<crate::gateway::core::Service, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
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

    fn post_json(path: &str, body: &serde_json::Value) -> crate::http::Request {
        crate::http::Request::new(
            "POST".into(),
            path.into(),
            None,
            body.to_string().into_bytes(),
        )
    }

    fn get_claims(query: Option<&str>) -> crate::http::Request {
        crate::http::Request::new(
            "GET".into(),
            "/v1/claims".into(),
            query.map(str::to_owned),
            Vec::new(),
        )
    }

    #[test]
    fn liveness_lifecycle_surfaces_orphan_status_in_list_and_conflict_and_reaps_past_grace()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        let t0 = 1_800_000_000_000_u64;

        // Acquire claim on aspen3 with holder_pid and rex_block_id.
        let granted = service.route(
            "aspen3",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "omp",
                    "session": "s-owner",
                    "purpose": "liveness e2e",
                    "holder_pid": 4242,
                    "rex_block_id": "rex-blk-42",
                }),
            ),
            t0,
        );
        assert_eq!(granted.status, 201, "{}", granted.body);
        let claim_id = granted
            .body
            .pointer("/claim/identity")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing claim identity")?
            .to_owned();
        assert_eq!(
            granted.body.pointer("/claim/holder_pid"),
            Some(&serde_json::json!(4242))
        );
        assert_eq!(
            granted.body.pointer("/claim/rex_block_id"),
            Some(&serde_json::json!("rex-blk-42"))
        );

        // GET /v1/claims reports orphaned: false initially.
        let list0 = service.route("aspen3", &get_claims(None), t0 + 100);
        assert_eq!(list0.status, 200, "{}", list0.body);
        assert_eq!(
            list0.body.pointer("/claims/0/orphaned"),
            Some(&serde_json::json!(false))
        );
        assert!(list0.body.pointer("/claims/0/orphaned_since_ms").is_none());

        // First missing liveness sighting stamps orphaned_since_ms = t1.
        let t1 = t0 + 10_000;
        let miss1 = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [100, 200],
                    "live_rex_blocks": ["rex-blk-other"],
                }),
            ),
            t1,
        );
        assert_eq!(miss1.status, 200, "{}", miss1.body);
        assert_eq!(
            miss1.body.get("orphaned"),
            Some(&serde_json::json!([claim_id]))
        );
        assert_eq!(miss1.body.get("reaped"), Some(&serde_json::json!([])));

        // GET /v1/claims surfaces orphaned: true and orphaned_since_ms: t1.
        let list1 = service.route("aspen3", &get_claims(None), t1 + 100);
        assert_eq!(list1.status, 200, "{}", list1.body);
        assert_eq!(
            list1.body.pointer("/claims/0/orphaned"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            list1.body.pointer("/claims/0/orphaned_since_ms"),
            Some(&serde_json::json!(t1))
        );

        // Contending caller gets 409 Conflict with orphaned: true and orphaned_since_ms: t1.
        let conflict = service.route(
            "britton-desktop",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "claude",
                    "session": "s-waiter",
                    "purpose": "waiting for orphaned scope",
                }),
            ),
            t1 + 500,
        );
        assert_eq!(conflict.status, 409, "{}", conflict.body);
        assert_eq!(
            conflict.body.get("orphaned"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            conflict.body.get("orphaned_since_ms"),
            Some(&serde_json::json!(t1))
        );
        assert_eq!(
            conflict.body.pointer("/open_neighbors/0/orphaned"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            conflict.body.pointer("/open_neighbors/0/orphaned_since_ms"),
            Some(&serde_json::json!(t1))
        );

        // Holder reappearing clears orphaned_since_ms.
        let t2 = t1 + 20_000;
        let alive = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [4242],
                    "live_rex_blocks": [],
                }),
            ),
            t2,
        );
        assert_eq!(alive.status, 200, "{}", alive.body);
        assert_eq!(
            alive.body.get("alive"),
            Some(&serde_json::json!([claim_id]))
        );
        let list2 = service.route("aspen3", &get_claims(None), t2 + 100);
        assert_eq!(
            list2.body.pointer("/claims/0/orphaned"),
            Some(&serde_json::json!(false))
        );
        assert!(list2.body.pointer("/claims/0/orphaned_since_ms").is_none());

        // Missing again at t3, then past 60s grace at t3 + 60_000 -> reaped with holder_orphaned.
        let t3 = t2 + 5_000;
        let miss2 = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                    "now_ms": t3,
                }),
            ),
            t3,
        );
        assert_eq!(miss2.status, 200, "{}", miss2.body);
        assert_eq!(
            miss2.body.get("orphaned"),
            Some(&serde_json::json!([claim_id]))
        );

        let t4 = t3 + kiln_fleet_core::DEFAULT_ORPHAN_GRACE_MS;
        let reaped = service.route(
            "britton-desktop",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                    "now_ms": t4,
                }),
            ),
            t4,
        );
        assert_eq!(reaped.status, 200, "{}", reaped.body);
        assert_eq!(
            reaped.body.get("reaped"),
            Some(&serde_json::json!([claim_id]))
        );

        // Claim is no longer live, persisted state is Released with reason "holder_orphaned",
        // and the contending caller can now acquire cleanly!
        let list_after = service.route("aspen3", &get_claims(None), t4 + 100);
        assert_eq!(list_after.status, 200, "{}", list_after.body);
        assert_eq!(list_after.body.get("claims"), Some(&serde_json::json!([])));
        let claim_content_id = kiln_types::ContentId::from_blake3_hex(&claim_id)
            .map_err(|err| format!("parse claim id: {err:?}"))?;
        let persisted = service
            .store
            .open_coordinator()?
            .fleet_state()?
            .claims
            .claims
            .get(&claim_content_id)
            .cloned()
            .ok_or("reaped claim missing from store")?;
        assert_eq!(
            persisted.state,
            kiln_fleet_core::ClaimState::Released {
                at_ms: t4,
                note: kiln_fleet_core::ORPHANED_RELEASE_REASON.to_owned(),
            }
        );
        assert_eq!(persisted.orphaned_since_ms, Some(t3));

        let acquired_after = service.route(
            "britton-desktop",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "claude",
                    "session": "s-waiter",
                    "purpose": "acquires after orphan reap",
                }),
            ),
            t4 + 200,
        );
        assert_eq!(acquired_after.status, 201, "{}", acquired_after.body);
        Ok(())
    }

    #[test]
    fn liveness_ignores_claims_without_pid_or_rex_block_and_enforces_host_auth()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        let t0 = 1_800_000_000_000_u64;

        let legacy = service.route(
            "aspen3",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet-core",
                    "tool": "omp",
                    "session": "s-legacy",
                    "purpose": "no liveness metadata",
                }),
            ),
            t0,
        );
        assert_eq!(legacy.status, 201, "{}", legacy.body);

        // Non-operator aspen3 cannot report liveness for britton-desktop.
        let forbidden = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "britton-desktop",
                    "live_pids": [],
                    "live_rex_blocks": [],
                }),
            ),
            t0 + 1_000,
        );
        assert_eq!(forbidden.status, 403, "{}", forbidden.body);

        // Empty liveness report on aspen3 with grace_ms = 0 leaves legacy claim untouched.
        let eval = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                    "grace_ms": 0,
                }),
            ),
            t0 + 10_000,
        );
        assert_eq!(eval.status, 200, "{}", eval.body);
        assert_eq!(eval.body.get("orphaned"), Some(&serde_json::json!([])));
        assert_eq!(eval.body.get("reaped"), Some(&serde_json::json!([])));

        let list = service.route("aspen3", &get_claims(None), t0 + 10_100);
        assert_eq!(
            list.body.pointer("/claims/0/orphaned"),
            Some(&serde_json::json!(false))
        );
        assert!(list.body.pointer("/claims/0/orphaned_since_ms").is_none());
        Ok(())
    }

    #[test]
    fn non_operator_cannot_spoof_liveness_clock_or_bypass_grace_floor() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        let t0 = 1_800_000_000_000_u64;

        let granted = service.route(
            "aspen3",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "omp",
                    "session": "s-clock",
                    "purpose": "clock floor test",
                    "holder_pid": 9001,
                }),
            ),
            t0,
        );
        assert_eq!(granted.status, 201, "{}", granted.body);
        let claim_id = granted
            .body
            .pointer("/claim/identity")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing claim identity")?
            .to_owned();

        // First missing sighting by non-operator with spoofed future now_ms and grace_ms=0.
        // Server must ignore spoofed now_ms and enforce DEFAULT_ORPHAN_GRACE_MS floor.
        let t1 = t0 + 5_000;
        let miss1 = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                    "now_ms": t1 + 99_999_999,
                    "grace_ms": 0,
                }),
            ),
            t1,
        );
        assert_eq!(miss1.status, 200, "{}", miss1.body);
        assert_eq!(
            miss1.body.get("evaluated_at_ms"),
            Some(&serde_json::json!(t1))
        );
        assert_eq!(
            miss1.body.get("grace_ms"),
            Some(&serde_json::json!(kiln_fleet_core::DEFAULT_ORPHAN_GRACE_MS))
        );
        assert_eq!(
            miss1.body.get("orphaned"),
            Some(&serde_json::json!([claim_id]))
        );
        assert_eq!(miss1.body.get("reaped"), Some(&serde_json::json!([])));

        // Second sighting 10s later with spoofed future now_ms and grace_ms=1 MUST still NOT reap!
        let t2 = t1 + 10_000;
        let miss2 = service.route(
            "aspen3",
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                    "now_ms": t1 + kiln_fleet_core::DEFAULT_ORPHAN_GRACE_MS + 10_000,
                    "grace_ms": 1,
                }),
            ),
            t2,
        );
        assert_eq!(miss2.status, 200, "{}", miss2.body);
        assert_eq!(
            miss2.body.get("evaluated_at_ms"),
            Some(&serde_json::json!(t2))
        );
        assert_eq!(miss2.body.get("reaped"), Some(&serde_json::json!([])));
        Ok(())
    }
}
