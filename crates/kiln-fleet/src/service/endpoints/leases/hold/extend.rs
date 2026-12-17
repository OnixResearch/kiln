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
        if claim.holder.host != machine && !self.config.is_operator(machine) {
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
    /// its local fence counter lags the leader's floor.
    pub(in crate::gateway::leases) fn reconcile_next_fence_if_lagging(
        &self,
        min_next_fence: Option<u64>,
    ) {
        let Some(min_fence) = min_next_fence.filter(|value| *value > 1) else {
            return;
        };
        if !self.is_in_replicated_apply() {
            return;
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
            }
            Ok(None) => {}
            Err(error) => {
                crate::log::warn(
                    "cluster.claim_next_fence_reconcile_failed",
                    serde_json::json!({
                        "min_next_fence": min_fence,
                        "error": error,
                    }),
                );
            }
        }
    }

    /// Resolve the local `(identity, fence)` to mutate for a single-claim
    /// command. On in-sync replicas `identity` is found immediately; on a
    /// pre-existing divergent standby during replicated apply, if `identity` is
    /// absent (or stale) and the leader attached a confirmed
    /// [`ReconcileClaimTarget`], match the corresponding local open claim by
    /// `(holder, scope, granted_ms)` so the standby self-heals instead of
    /// silently leaving a ghost open claim behind on `404`.
    pub(in crate::gateway::leases) fn resolve_reconciled_claim_target(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        op: &str,
        identity: kiln_types::ContentId,
        fence: u64,
        reconcile_target: Option<&ReconcileClaimTarget>,
        now_ms: u64,
    ) -> Result<(kiln_types::ContentId, u64), crate::gateway::core::ReplyErr> {
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        if let Some(exact) = state.claims.claims.get(&identity)
            && exact.state == kiln_fleet_core::ClaimState::Open
            && exact.fence == fence
        {
            return Ok((identity, fence));
        }
        if !self.is_in_replicated_apply() {
            return Ok((identity, fence));
        }
        let Some(target) = reconcile_target else {
            return Ok((identity, fence));
        };
        let matched = state
            .claims
            .claims
            .values()
            .find(|claim| {
                claim.state == kiln_fleet_core::ClaimState::Open
                    && claim.holder == target.holder
                    && claim.scope.text() == target.scope
                    && claim.granted_ms == target.granted_ms
            })
            .or_else(|| {
                state
                    .claims
                    .claims
                    .values()
                    .filter(|claim| {
                        claim.state == kiln_fleet_core::ClaimState::Open
                            && claim.holder == target.holder
                            && claim.scope.text() == target.scope
                            && claim.granted_ms <= now_ms
                    })
                    .max_by_key(|claim| (claim.granted_ms, claim.fence))
            });
        let Some(local_claim) = matched else {
            return Ok((identity, fence));
        };
        crate::log::warn(
            "cluster.claim_mutation_reconciled",
            serde_json::json!({
                "op": op,
                "leader_identity": identity.as_str(),
                "leader_fence": fence,
                "local_identity": local_claim.identity.as_str(),
                "local_fence": local_claim.fence,
                "scope": target.scope,
                "holder": target.holder.label(),
            }),
        );
        Ok((local_claim.identity.clone(), local_claim.fence))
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
        let (target_identity, target_fence) = self.resolve_reconciled_claim_target(
            implementer,
            "renew",
            identity,
            payload.fence,
            payload.reconcile_target.as_ref(),
            now_ms,
        )?;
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
