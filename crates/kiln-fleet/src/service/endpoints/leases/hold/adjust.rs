//! Claim release, scope widening, and scope narrowing handlers.

use super::extend::ReconcileClaimTarget;

/// Leader-resolved claim widen command committed to Raft: foreign claims and
/// lease bounds are captured ONCE on the leader before proposal.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedWidenPayload {
    fence: u64,
    scope: String,
    lease_ms: u64,
    request_id: Option<String>,
    coordinator: String,
    foreign: Vec<super::grant::WireForeignClaim>,
    #[serde(default)]
    reconcile_target: Option<ReconcileClaimTarget>,
    #[serde(default)]
    leader_min_next_fence: Option<u64>,
}

/// Leader-resolved claim release command committed to Raft (backward-compatible
/// with raw `ReleaseBody` entries already present in an existing Raft log).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedReleasePayload {
    fence: u64,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    coordinator: Option<String>,
    #[serde(default)]
    reconcile_target: Option<ReconcileClaimTarget>,
}

/// Leader-resolved claim narrow command committed to Raft (backward-compatible
/// with raw `NarrowBody` entries already present in an existing Raft log).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedNarrowPayload {
    fence: u64,
    scope: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    coordinator: Option<String>,
    #[serde(default)]
    reconcile_target: Option<ReconcileClaimTarget>,
    #[serde(default)]
    leader_min_next_fence: Option<u64>,
}

struct WidenExec<'a> {
    machine: &'a str,
    identity: kiln_types::ContentId,
    fence: u64,
    new_scope: kiln_fleet_core::FleetScope,
    request_id: Option<&'a str>,
    idemp_payload: &'a serde_json::Value,
    reconcile_target: Option<&'a ReconcileClaimTarget>,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    /// Resolve `POST /v1/claims/{id}/widen` on the leader (capturing live
    /// foreign claims and lease policy ONCE) before proposing to Raft.
    pub(in crate::gateway) fn prepare_replicated_widen(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::WidenBody =
            crate::gateway::core::diag::parse_body(body)?;
        let new_scope = kiln_fleet_core::parse_scope_text(&body.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let lease_ms = self.lease_ms_for(&new_scope, body.lease_minutes)?;
        let foreign: Vec<super::grant::WireForeignClaim> = self
            .foreign(now_ms)?
            .iter()
            .map(super::grant::WireForeignClaim::from_core)
            .collect();
        let reconcile_target = self.capture_claim_reconcile_target(machine, &identity, body.fence);
        let leader_min_next_fence = reconcile_target
            .as_ref()
            .and_then(|target| target.leader_next_fence)
            .or_else(|| self.current_claim_next_fence());
        let payload = ResolvedWidenPayload {
            fence: body.fence,
            scope: new_scope.text(),
            lease_ms,
            request_id: body.request_id,
            coordinator: self.config.machine.clone(),
            foreign,
            reconcile_target,
            leader_min_next_fence,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved widen command: {error}"),
            )
        })
    }

    /// Resolve `POST /v1/claims/{id}/release` on the leader before proposing to
    /// Raft so standby voters receive the leader coordinator identity and
    /// reconciliation metadata for any pre-existing divergent row.
    pub(in crate::gateway) fn prepare_replicated_release(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::ReleaseBody =
            crate::gateway::core::diag::parse_body(body)?;
        let reconcile_target = self.capture_claim_reconcile_target(machine, &identity, body.fence);
        let payload = ResolvedReleasePayload {
            fence: body.fence,
            note: body.note,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved release command: {error}"),
            )
        })
    }

    /// Resolve `POST /v1/claims/{id}/narrow` on the leader before proposing to
    /// Raft so standby voters share the leader's coordinator identity and
    /// monotonic fence floor.
    pub(in crate::gateway) fn prepare_replicated_narrow(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::NarrowBody =
            crate::gateway::core::diag::parse_body(body)?;
        let new_scope = kiln_fleet_core::parse_scope_text(&body.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let reconcile_target = self.capture_claim_reconcile_target(machine, &identity, body.fence);
        let leader_min_next_fence = reconcile_target
            .as_ref()
            .and_then(|target| target.leader_next_fence)
            .or_else(|| self.current_claim_next_fence());
        let payload = ResolvedNarrowPayload {
            fence: body.fence,
            scope: new_scope.text(),
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target,
            leader_min_next_fence,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved narrow command: {error}"),
            )
        })
    }

    fn execute_widen(
        &self,
        exec: WidenExec<'_>,
        resolve: impl FnOnce(
            &kiln_fleet_core::FleetScope,
        ) -> Result<
            (u64, String, Vec<kiln_fleet_core::ForeignClaim>),
            crate::gateway::core::ReplyErr,
        >,
    ) -> crate::gateway::core::Handled {
        let idemp = self.check_idempotent(
            "widen",
            exec.identity.as_str(),
            exec.request_id,
            exec.idemp_payload,
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let (lease_ms, coordinator, foreign) = resolve(&exec.new_scope)?;
        let mut pool = self.open("POST /v1/claims/{id}/widen")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (target_identity, target_fence) = self.resolve_reconciled_claim_target(
            implementer,
            "widen",
            exec.identity,
            exec.fence,
            exec.reconcile_target,
            exec.now_ms,
        )?;
        self.holder_check(implementer, exec.machine, &target_identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Widen {
                    identity: target_identity,
                    fence: target_fence,
                    new_scope: exec.new_scope,
                    lease_ms,
                },
                exec.now_ms,
                &coordinator,
                &foreign,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let response = enrich_conflict_response(
            crate::gateway::core::diag::claim_response(outcome),
            implementer,
            exec.now_ms,
        );
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/claims/{id}/widen`
    /// entry: zero network reads.
    pub(in crate::gateway) fn apply_resolved_widen(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: ResolvedWidenPayload = crate::gateway::core::diag::parse_body(body)?;
        let new_scope = kiln_fleet_core::parse_scope_text(&payload.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let mut foreign = Vec::with_capacity(payload.foreign.len());
        for item in payload.foreign {
            foreign.push(item.into_core()?);
        }
        self.reconcile_next_fence_if_lagging(payload.leader_min_next_fence);
        let idemp_payload = serde_json::json!({
            "fence": payload.fence,
            "scope": new_scope.text(),
            "lease_ms": payload.lease_ms
        });
        let lease_ms = payload.lease_ms;
        let coordinator = payload.coordinator;
        let reconcile_target = payload.reconcile_target;
        self.execute_widen(
            WidenExec {
                machine,
                identity,
                fence: payload.fence,
                new_scope,
                request_id: payload.request_id.as_deref(),
                idemp_payload: &idemp_payload,
                reconcile_target: reconcile_target.as_ref(),
                now_ms,
            },
            |_| Ok((lease_ms, coordinator, foreign)),
        )
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/claims/{id}/release`
    /// entry, self-healing any pre-existing divergent standby claim row.
    pub(in crate::gateway) fn apply_resolved_release(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: ResolvedReleasePayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_release(machine, identity, payload, now_ms)
    }

    pub(in crate::gateway) fn release(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::ReleaseBody =
            crate::gateway::core::diag::parse_body(body)?;
        let payload = ResolvedReleasePayload {
            fence: body.fence,
            note: body.note,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target: None,
        };
        self.execute_release(machine, identity, payload, now_ms)
    }

    fn execute_release(
        &self,
        machine: &str,
        identity: kiln_types::ContentId,
        payload: ResolvedReleasePayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let idemp = self.check_idempotent(
            "release",
            identity.as_str(),
            payload.request_id.as_deref(),
            &serde_json::json!({ "fence": payload.fence, "note": &payload.note }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let leader_next_fence = payload
            .reconcile_target
            .as_ref()
            .and_then(|target| target.leader_next_fence);
        self.reconcile_next_fence_if_lagging(leader_next_fence);
        let coordinator = payload
            .coordinator
            .as_deref()
            .unwrap_or(self.config.machine.as_str());
        let mut pool = self.open("POST /v1/claims/{id}/release")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (target_identity, target_fence) = self.resolve_reconciled_claim_target(
            implementer,
            "release",
            identity,
            payload.fence,
            payload.reconcile_target.as_ref(),
            now_ms,
        )?;
        self.holder_check(implementer, machine, &target_identity)?;
        let release_note = payload.note.unwrap_or_default();
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Release {
                    identity: target_identity,
                    fence: target_fence,
                    note: release_note.clone(),
                },
                now_ms,
                coordinator,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        if let kiln_fleet_core::ClaimOutcome::Released(ref claim) = outcome
            && let Some(issue_identifier) = self.resolve_linear_issue_for_claim(claim, implementer)
        {
            self.mirror_linear_event(
                kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Release {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    reason: release_note,
                    expired: false,
                },
            );
        }
        let response = enrich_conflict_response(
            crate::gateway::core::diag::claim_response(outcome),
            implementer,
            now_ms,
        );
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    pub(in crate::gateway) fn widen(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::WidenBody =
            crate::gateway::core::diag::parse_body(body)?;
        let new_scope = kiln_fleet_core::parse_scope_text(&body.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let idemp_payload = serde_json::json!({
            "fence": body.fence,
            "scope": new_scope.text(),
            "lease_minutes": body.lease_minutes
        });
        let lease_minutes = body.lease_minutes;
        self.execute_widen(
            WidenExec {
                machine,
                identity,
                fence: body.fence,
                new_scope,
                request_id: body.request_id.as_deref(),
                idemp_payload: &idemp_payload,
                reconcile_target: None,
                now_ms,
            },
            |scope| {
                Ok((
                    self.lease_ms_for(scope, lease_minutes)?,
                    self.config.machine.clone(),
                    self.foreign(now_ms)?,
                ))
            },
        )
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/claims/{id}/narrow`
    /// entry.
    pub(in crate::gateway) fn apply_resolved_narrow(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: ResolvedNarrowPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_narrow(machine, identity, payload, now_ms)
    }

    pub(in crate::gateway) fn narrow(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::NarrowBody =
            crate::gateway::core::diag::parse_body(body)?;
        let payload = ResolvedNarrowPayload {
            fence: body.fence,
            scope: body.scope,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target: None,
            leader_min_next_fence: None,
        };
        self.execute_narrow(machine, identity, payload, now_ms)
    }

    fn execute_narrow(
        &self,
        machine: &str,
        identity: kiln_types::ContentId,
        payload: ResolvedNarrowPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let new_scope = kiln_fleet_core::parse_scope_text(&payload.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let idemp = self.check_idempotent(
            "narrow",
            identity.as_str(),
            payload.request_id.as_deref(),
            &serde_json::json!({
                "fence": payload.fence,
                "scope": new_scope.text(),
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        self.reconcile_next_fence_if_lagging(payload.leader_min_next_fence);
        let coordinator = payload
            .coordinator
            .as_deref()
            .unwrap_or(self.config.machine.as_str());
        let mut pool = self.open("POST /v1/claims/{id}/narrow")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (target_identity, target_fence) = self.resolve_reconciled_claim_target(
            implementer,
            "narrow",
            identity,
            payload.fence,
            payload.reconcile_target.as_ref(),
            now_ms,
        )?;
        self.holder_check(implementer, machine, &target_identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Narrow {
                    identity: target_identity,
                    fence: target_fence,
                    new_scope,
                },
                now_ms,
                coordinator,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let response = enrich_conflict_response(
            crate::gateway::core::diag::claim_response(outcome),
            implementer,
            now_ms,
        );
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }
}

fn enrich_conflict_response(
    mut response: crate::http::Response,
    implementer: &mut kiln_implementer::Implementer,
    now_ms: u64,
) -> crate::http::Response {
    if response.status != 409 {
        return response;
    }
    let Some(conflict_id) = response
        .body
        .pointer("/conflict/claim/identity")
        .and_then(serde_json::Value::as_str)
        .and_then(|hex| kiln_types::ContentId::from_blake3_hex(hex).ok())
    else {
        return response;
    };
    let held = implementer
        .fleet_state()
        .ok()
        .and_then(|state| state.claims.claims.get(&conflict_id).cloned())
        .filter(|claim| claim.is_live(now_ms));
    let orphaned = held
        .as_ref()
        .is_some_and(kiln_fleet_core::FleetClaim::is_orphaned);
    let orphaned_since_ms = held.and_then(|claim| claim.orphaned_since_ms);
    if let Some(obj) = response.body.as_object_mut() {
        obj.insert("orphaned".to_owned(), serde_json::json!(orphaned));
        obj.insert(
            "orphaned_since_ms".to_owned(),
            serde_json::json!(orphaned_since_ms),
        );
    }
    response
}
