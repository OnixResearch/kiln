//! Claim holder verification, idempotency helpers, standby divergence
//! reconciliation helpers, and single-claim renewal.

/// Leader-captured identity metadata for a single-claim mutation (`release`,
/// `renew`, `widen`, `narrow`, `touched`), allowing a pre-existing divergent
/// standby voter whose local fence/identity drifted to self-heal and converge
/// onto the leader's state during replicated apply.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::gateway::leases) struct ReconcileClaimTarget {
    pub(in crate::gateway::leases) holder: kiln_fleet_core::FleetAgent,
    pub(in crate::gateway::leases) scope: String,
    pub(in crate::gateway::leases) granted_ms: u64,
    #[serde(default)]
    pub(in crate::gateway::leases) leader_next_fence: Option<u64>,
}

/// Leader-resolved claim renew command committed to Raft: lease bounds and
/// coordinator identity are captured ONCE on the leader before proposal so
/// heterogeneous replicas compute identical expiry timestamps.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedRenewPayload {
    fence: u64,
    lease_minutes: Option<u64>,
    request_id: Option<String>,
    default_lease_ms: u64,
    max_lease_ms: u64,
    coordinator: String,
    #[serde(default)]
    reconcile_target: Option<ReconcileClaimTarget>,
}

impl crate::gateway::core::Service {
    /// Best-effort read of the leader's current `claims.next_fence` during
    /// `prepare_replicated_*` so lagging standbys converge monotonically to
    /// the exact same fence and claim identity hash.
    pub(in crate::gateway::leases) fn current_claim_next_fence(&self) -> Option<u64> {
        let mut pool = self.open("GET /v1/claims").ok()?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool).ok()?;
        let state = implementer.fleet_state().ok()?;
        Some(state.claims.next_fence)
    }

    /// Capture leader-confirmed target claim metadata during
    /// `prepare_replicated_*` ONLY when the claim is open on the leader with
    /// matching `fence` and an authorized caller (`machine`). Invalid or
    /// unauthorized requests return `None` and fail identically across replicas.
    pub(in crate::gateway::leases) fn capture_claim_reconcile_target(
        &self,
        machine: &str,
        identity: &kiln_types::ContentId,
        fence: u64,
    ) -> Option<ReconcileClaimTarget> {
        let mut pool = self.open("GET /v1/claims").ok()?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool).ok()?;
        let state = implementer.fleet_state().ok()?;
        let claim = state.claims.claims.get(identity)?;
        if claim.state != kiln_fleet_core::ClaimState::Open || claim.fence != fence {
            return None;
        }
        if claim.holder.host != machine && !self.is_effective_operator(machine) {
            return None;
        }
        Some(ReconcileClaimTarget {
            holder: claim.holder.clone(),
            scope: claim.scope.text(),
            granted_ms: claim.granted_ms,
            leader_next_fence: Some(state.claims.next_fence),
        })
    }

    /// Monotonically advance local `fleet_meta.next_fence` to at least
    /// `min_next_fence` when this replica is applying a replicated command and
    /// its local fence counter lags the leader's floor. Fails closed if the
    /// SQLite update fails instead of silently swallowing the error.
    pub(in crate::gateway::leases) fn reconcile_next_fence_if_lagging(
        &self,
        min_next_fence: Option<u64>,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let Some(min_fence) = min_next_fence.filter(|value| *value > 1) else {
            return Ok(());
        };
        if !self.is_in_replicated_apply() {
            return Ok(());
        }
        match self.store.reconcile_claim_next_fence_at_least(min_fence) {
            Ok(Some((previous_next_fence, reconciled_next_fence))) => {
                crate::log::warn(
                    "cluster.claim_next_fence_reconciled",
                    serde_json::json!({
                        "previous_next_fence": previous_next_fence,
                        "reconciled_next_fence": reconciled_next_fence,
                    }),
                );
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                crate::log::warn(
                    "cluster.claim_next_fence_reconcile_failed",
                    serde_json::json!({
                        "min_next_fence": min_fence,
                        "error": &error,
                    }),
                );
                Err(crate::gateway::core::diag::store_error(&error).into())
            }
        }
    }

    pub(in crate::gateway) fn holder_check(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        machine: &str,
        identity: &kiln_types::ContentId,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let claim = state.claims.claims.get(identity).ok_or_else(|| {
            crate::gateway::core::err_reply(404, "fleet_claim_unknown", "no such fleet claim")
        })?;
        if claim.holder.host != machine && !self.is_effective_operator(machine) {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_claim_machine",
                "only the holder's machine or an operator may change this claim",
            ));
        }
        Ok(())
    }

    pub(in crate::gateway) fn check_idempotent(
        &self,
        namespace: &str,
        target: &str,
        request_id: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<
        Option<(String, String, Option<crate::http::Response>)>,
        crate::gateway::core::ReplyErr,
    > {
        let Some(request_id) = crate::controls::validate_request_id(request_id)
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?
        else {
            return Ok(None);
        };
        let key = format!("{namespace}:{target}:{request_id}");
        let hash = crate::controls::payload_hash(payload);
        match self.controls.snapshot().lookup_request(&key, &hash) {
            Ok(Some(cached)) => Ok(Some((
                key,
                hash,
                Some(crate::http::Response::new(200, cached.clone())),
            ))),
            Ok(None) => Ok(Some((key, hash, None))),
            Err(crate::controls::RequestIdConflict) => Err(crate::gateway::core::err_reply(
                409,
                "fleet_request_id_conflict",
                "request_id already used with a different payload",
            )),
        }
    }

    pub(in crate::gateway) fn record_idempotent(
        &self,
        token: Option<(String, String, Option<crate::http::Response>)>,
        reply: &serde_json::Value,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if let Some((key, hash, None)) = token {
            self.controls
                .mutate(|controls| {
                    controls.record_request(key, hash, reply.clone());
                    Ok(())
                })
                .map_err(|error| {
                    crate::gateway::core::err_reply(500, "fleet_controls_persist", error)
                })?;
        }
        Ok(())
    }

    /// Resolve `POST /v1/claims/{id}/renew` policy bounds ONCE on the leader
    /// before proposing to Raft.
    pub(in crate::gateway) fn prepare_replicated_renew(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::RenewBody =
            crate::gateway::core::diag::parse_body(body)?;
        let reconcile_target = self.capture_claim_reconcile_target(machine, &identity, body.fence);
        let payload = ResolvedRenewPayload {
            fence: body.fence,
            lease_minutes: body.lease_minutes,
            request_id: body.request_id,
            default_lease_ms: self.config.policy.claim_lease_ms,
            max_lease_ms: self.config.policy.max_claim_lease_ms,
            coordinator: self.config.machine.clone(),
            reconcile_target,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved renew command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/claims/{id}/renew`
    /// entry using leader-captured lease bounds and coordinator identity.
    pub(in crate::gateway) fn apply_resolved_renew(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: ResolvedRenewPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_renew_claim(machine, identity, payload, now_ms)
    }

    pub(in crate::gateway) fn renew_claim(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::RenewBody =
            crate::gateway::core::diag::parse_body(body)?;
        let payload = ResolvedRenewPayload {
            fence: body.fence,
            lease_minutes: body.lease_minutes,
            request_id: body.request_id,
            default_lease_ms: self.config.policy.claim_lease_ms,
            max_lease_ms: self.config.policy.max_claim_lease_ms,
            coordinator: self.config.machine.clone(),
            reconcile_target: None,
        };
        self.execute_renew_claim(machine, identity, payload, now_ms)
    }

    fn execute_renew_claim(
        &self,
        machine: &str,
        identity: kiln_types::ContentId,
        payload: ResolvedRenewPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let idemp = self.check_idempotent(
            "renew",
            identity.as_str(),
            payload.request_id.as_deref(),
            &serde_json::json!({ "fence": payload.fence, "lease_minutes": payload.lease_minutes }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/claims/{id}/renew")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (target_identity, target_fence) = (identity, payload.fence);
        self.holder_check(implementer, machine, &target_identity)?;
        let (claim_scope, previous_expires_ms) = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .claims
            .claims
            .get(&target_identity)
            .map(|claim| (claim.scope.clone(), claim.expires_ms))
            .ok_or_else(|| {
                crate::gateway::core::err_reply(404, "fleet_claim_unknown", "no such fleet claim")
            })?;
        let lease_ms = super::grant::lease_ms_for_bounds(
            payload.default_lease_ms,
            payload.max_lease_ms,
            &claim_scope,
            payload.lease_minutes,
        )?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Renew {
                    identity: target_identity,
                    fence: target_fence,
                    lease_ms,
                },
                now_ms,
                &payload.coordinator,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        if let kiln_fleet_core::ClaimOutcome::Renewed(ref claim)
        | kiln_fleet_core::ClaimOutcome::Narrowed(ref claim) = outcome
        {
            self.mirror_renewed_claim(claim, previous_expires_ms, implementer);
        }
        let response = decorate_renew_response(outcome, lease_ms);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    pub(in crate::gateway::leases) fn mirror_renewed_claim(
        &self,
        claim: &kiln_fleet_core::FleetClaim,
        previous_expires_ms: u64,
        implementer: &mut kiln_implementer::Implementer,
    ) {
        if let Some(issue_identifier) = self.resolve_linear_issue_for_claim(claim, implementer) {
            self.mirror_linear_event(kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Renew {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    claim.holder.tool, claim.holder.host, claim.holder.session
                ),
                scope: claim.scope.text(),
                fence: claim.fence,
                previous_expires_ms,
                expires_ms: claim.expires_ms,
            });
        }
    }
}

fn decorate_renew_response(
    outcome: kiln_fleet_core::ClaimOutcome,
    lease_ms: u64,
) -> crate::http::Response {
    let mut response = crate::gateway::core::diag::claim_response(outcome);
    if response.status == 200
        && matches!(
            response
                .body
                .get("outcome")
                .and_then(serde_json::Value::as_str),
            Some("renewed" | "narrowed")
        )
        && let Some(object) = response.body.as_object_mut()
    {
        object.insert(
            "next_renew_after_ms".to_owned(),
            serde_json::json!(kiln_fleet_core::renewal::recommended_renew_after_ms(
                lease_ms
            )),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    #[test]
    fn replicated_claim_mutation_fails_closed_on_fence_or_identity_mismatch_without_rewriting()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = dir.path().join("enrollment.json");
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
            "tailscale": dir.path().join("tailscale"),
            "implementer": {
                "database": dir.path().join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": dir.path().join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        let service = crate::gateway::core::Service::new(config)?;
        let now_ms = 1_800_000_000_000_u64;

        let req = crate::http::Request::new(
            "POST".into(),
            "/v1/claims".into(),
            None,
            serde_json::json!({
                "scope": "onixresearch/kiln crates/kiln-fleet",
                "tool": "omp",
                "session": "s-exact",
                "purpose": "exact fence check",
            })
            .to_string()
            .into_bytes(),
        );
        let created = service.route("aspen3", &req, now_ms);
        assert_eq!(created.status, 201, "{}", created.body);
        let claim_id = created
            .body
            .pointer("/claim/identity")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing claim id")?
            .to_owned();
        let fence = created
            .body
            .pointer("/claim/fence")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing fence")?;

        // Even during replicated apply with a matching ReconcileClaimTarget attached,
        // a mismatched identity or fence MUST fail closed (404 / 409) and NEVER rewrite
        // to the local open claim!
        let _apply_guard =
            crate::gateway::core::auth::ReplicatedApplyAuthGuard::enter(false, false);
        let bogus_id = "0".repeat(64);
        let payload = serde_json::json!({
            "fence": fence + 5,
            "note": "must not rewrite",
            "coordinator": "britton-desktop",
            "reconcile_target": {
                "holder": { "tool": "omp", "host": "aspen3", "session": "s-exact" },
                "scope": "onixresearch/kiln crates/kiln-fleet",
                "granted_ms": now_ms,
                "leader_next_fence": fence + 6,
            }
        })
        .to_string()
        .into_bytes();

        let bad_id_res =
            service.apply_resolved_release("aspen3", &bogus_id, &payload, now_ms + 500);
        let bad_id_status = match bad_id_res {
            Ok(resp) => resp.status,
            Err(reply) => reply.into_response().status,
        };
        assert_eq!(
            bad_id_status, 404,
            "mismatched claim identity must fail closed 404, never rewrite"
        );

        let bad_fence_res =
            service.apply_resolved_release("aspen3", &claim_id, &payload, now_ms + 500);
        let bad_fence_status = match bad_fence_res {
            Ok(resp) => resp.status,
            Err(reply) => reply.into_response().status,
        };
        assert_eq!(
            bad_fence_status, 409,
            "mismatched claim fence must fail closed 409, never rewrite"
        );
        Ok(())
    }
}
