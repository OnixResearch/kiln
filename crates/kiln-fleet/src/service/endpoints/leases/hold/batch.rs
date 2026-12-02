//! Session-scoped bulk claim renewal handler.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn renew_session_claims(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let req: kiln_fleet_core::wire_types::RenewSessionRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.validate_renew_session_request(&req)?;
        let mut pool = self.open("POST /v1/claims/renew-session")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let all_claims: Vec<_> = state.claims.claims.values().cloned().collect();
        let targets = kiln_fleet_core::renewal::session_claims_to_renew(
            &all_claims,
            machine,
            &req.session,
            req.tool.as_deref(),
            now_ms,
        );
        let mut renewed = Vec::with_capacity(targets.len());
        let mut skipped = Vec::with_capacity(targets.len());
        for (id_hex, previous_fence) in targets {
            match self.renew_one_session_claim(
                implementer,
                &state.claims.claims,
                (&id_hex, previous_fence),
                (req.lease_minutes, now_ms),
            ) {
                Ok(summary) => renewed.push(summary),
                Err(reason) => skipped.push(reason),
            }
        }
        let payload = kiln_fleet_core::wire_types::RenewSessionResponse {
            session: req.session,
            renewed,
            skipped,
        };
        Ok(crate::http::Response::new(200, serde_json::json!(payload)))
    }

    fn validate_renew_session_request(
        &self,
        req: &kiln_fleet_core::wire_types::RenewSessionRequest,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if req.session.trim().is_empty()
            || req.session.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
            || req.session.chars().any(char::is_control)
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                "session must be non-empty, bounded, and free of control characters",
            ));
        }
        if let Some(tool) = &req.tool
            && (tool.trim().is_empty()
                || tool.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
                || tool.chars().any(char::is_control))
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                "tool must be non-empty, bounded, and free of control characters",
            ));
        }
        if let Some(minutes) = req.lease_minutes {
            let max_ms = self.config.policy.max_claim_lease_ms;
            let is_valid = minutes > 0
                && minutes
                    .checked_mul(crate::gateway::core::MS_PER_MINUTE)
                    .is_some_and(|ms| ms <= max_ms);
            if !is_valid {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_claim_lease",
                    format!(
                        "lease_minutes must lie within 1..={}",
                        max_ms / crate::gateway::core::MS_PER_MINUTE
                    ),
                ));
            }
        }
        Ok(())
    }

    fn renew_one_session_claim(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        claims: &std::collections::BTreeMap<kiln_types::ContentId, kiln_fleet_core::FleetClaim>,
        target: (&str, u64),
        timing: (Option<u64>, u64),
    ) -> Result<kiln_fleet_core::wire_types::RenewedClaimSummaryDto, String> {
        let (id_hex, previous_fence) = target;
        let (lease_minutes, now_ms) = timing;
        let Ok(identity) = kiln_types::ContentId::from_blake3_hex(id_hex) else {
            return Err(format!("{id_hex}: invalid claim identity"));
        };
        let Some(existing) = claims.get(&identity) else {
            return Err(format!("{id_hex}: claim no longer present"));
        };
        let scope_max = self
            .config
            .policy
            .max_claim_lease_ms
            .min(kiln_fleet_core::max_lease_for(&existing.scope));
        let lease_ms = match lease_minutes {
            Some(minutes) => minutes
                .saturating_mul(crate::gateway::core::MS_PER_MINUTE)
                .min(scope_max),
            None => self.config.policy.claim_lease_ms.min(scope_max),
        };
        let previous_expires_ms = existing.expires_ms;
        match implementer.fleet_claim(
            kiln_fleet_core::ClaimCommand::Renew {
                identity,
                fence: previous_fence,
                lease_ms,
            },
            now_ms,
            &self.config.machine,
            &[],
        ) {
            Ok((
                kiln_fleet_core::ClaimOutcome::Renewed(claim)
                | kiln_fleet_core::ClaimOutcome::Narrowed(claim),
                _,
            )) => {
                self.mirror_renewed_claim(&claim, previous_expires_ms, implementer);
                kiln_fleet_core::wire_types::HexIdentity::parse(claim.identity.as_str())
                    .map(
                        |hex_id| kiln_fleet_core::wire_types::RenewedClaimSummaryDto {
                            identity: hex_id,
                            scope: claim.scope.text(),
                            previous_fence,
                            fence: claim.fence,
                            expires_ms: claim.expires_ms,
                            next_renew_after_ms:
                                kiln_fleet_core::renewal::recommended_renew_after_ms(lease_ms),
                        },
                    )
                    .map_err(|_| format!("{id_hex}: non-canonical identity"))
            }
            Ok((other, _)) => Err(format!("{id_hex}: unexpected outcome {other:?}")),
            Err(error) => Err(format!("{id_hex}: {error}")),
        }
    }
}
