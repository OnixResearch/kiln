//! Claim release, scope widening, and scope narrowing handlers.

impl crate::gateway::core::Service {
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
        let response = crate::gateway::core::diag::claim_response(outcome);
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
        let idemp = self.check_idempotent(
            "widen",
            identity.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({
                "fence": body.fence,
                "scope": new_scope.text(),
                "lease_minutes": body.lease_minutes
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let lease_ms = self.lease_ms_for(&new_scope, body.lease_minutes)?;
        let foreign = self.foreign(now_ms)?;
        let mut pool = self.open("POST /v1/claims/{id}/widen")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        self.holder_check(implementer, machine, &identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Widen {
                    identity,
                    fence: body.fence,
                    new_scope,
                    lease_ms,
                },
                now_ms,
                &self.config.machine,
                &foreign,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let response = crate::gateway::core::diag::claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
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
        let response = crate::gateway::core::diag::claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }
}
