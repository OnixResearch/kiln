//! Claim release, scope widening, and scope narrowing handlers.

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
}

struct WidenExec<'a> {
    machine: &'a str,
    identity: kiln_types::ContentId,
    fence: u64,
    new_scope: kiln_fleet_core::FleetScope,
    request_id: Option<&'a str>,
    idemp_payload: &'a serde_json::Value,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    /// Resolve `POST /v1/claims/{id}/widen` on the leader (capturing live
    /// foreign claims and lease policy ONCE) before proposing to Raft.
    pub(in crate::gateway) fn prepare_replicated_widen(
        &self,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let _identity = crate::gateway::core::diag::path_identity(id)?;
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
        let payload = ResolvedWidenPayload {
            fence: body.fence,
            scope: new_scope.text(),
            lease_ms,
            request_id: body.request_id,
            coordinator: self.config.machine.clone(),
            foreign,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved widen command: {error}"),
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
        self.holder_check(implementer, exec.machine, &exec.identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Widen {
                    identity: exec.identity,
                    fence: exec.fence,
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
        let idemp_payload = serde_json::json!({
            "fence": payload.fence,
            "scope": new_scope.text(),
            "lease_ms": payload.lease_ms
        });
        let lease_ms = payload.lease_ms;
        let coordinator = payload.coordinator;
        self.execute_widen(
            WidenExec {
                machine,
                identity,
                fence: payload.fence,
                new_scope,
                request_id: payload.request_id.as_deref(),
                idemp_payload: &idemp_payload,
                now_ms,
            },
            |_| Ok((lease_ms, coordinator, foreign)),
        )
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
        let idemp = self.check_idempotent(
            "release",
            identity.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({ "fence": body.fence, "note": &body.note }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/claims/{id}/release")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        self.holder_check(implementer, machine, &identity)?;
        let release_note = body.note.unwrap_or_default();
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Release {
                    identity,
                    fence: body.fence,
                    note: release_note.clone(),
                },
                now_ms,
                &self.config.machine,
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
        let new_scope = kiln_fleet_core::parse_scope_text(&body.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let idemp = self.check_idempotent(
            "narrow",
            identity.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({
                "fence": body.fence,
                "scope": new_scope.text(),
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/claims/{id}/narrow")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        self.holder_check(implementer, machine, &identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Narrow {
                    identity,
                    fence: body.fence,
                    new_scope,
                },
                now_ms,
                &self.config.machine,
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
