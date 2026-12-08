//! Claim holder verification, idempotency helpers, and single-claim renewal.

impl crate::gateway::core::Service {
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
        if claim.holder.host != machine && !self.config.is_operator(machine) {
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
        let idemp = self.check_idempotent(
            "renew",
            identity.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({ "fence": body.fence, "lease_minutes": body.lease_minutes }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/claims/{id}/renew")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        self.holder_check(implementer, machine, &identity)?;
        let (claim_scope, previous_expires_ms) = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .claims
            .claims
            .get(&identity)
            .map(|claim| (claim.scope.clone(), claim.expires_ms))
            .ok_or_else(|| {
                crate::gateway::core::err_reply(404, "fleet_claim_unknown", "no such fleet claim")
            })?;
        let lease_ms = self.lease_ms_for(&claim_scope, body.lease_minutes)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Renew {
                    identity,
                    fence: body.fence,
                    lease_ms,
                },
                now_ms,
                &self.config.machine,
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
