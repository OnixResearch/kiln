//! Session-scoped bulk claim renewal handler.

/// Leader-resolved bulk session renewal command committed to Raft: lease
/// bounds and coordinator identity are captured ONCE on the leader before
/// proposal so heterogeneous replicas compute identical expiry timestamps.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolvedRenewSessionPayload {
    session: String,
    tool: Option<String>,
    lease_minutes: Option<u64>,
    default_lease_ms: u64,
    max_lease_ms: u64,
    coordinator: String,
}

impl crate::gateway::core::Service {
    /// Validate and resolve `POST /v1/claims/renew-session` policy bounds ONCE
    /// on the leader before proposing to Raft.
    pub(in crate::gateway) fn prepare_replicated_renew_session(
        &self,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let req: kiln_fleet_core::wire_types::RenewSessionRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.validate_renew_session_request(&req)?;
        let payload = ResolvedRenewSessionPayload {
            session: req.session,
            tool: req.tool,
            lease_minutes: req.lease_minutes,
            default_lease_ms: self.config.policy.claim_lease_ms,
            max_lease_ms: self.config.policy.max_claim_lease_ms,
            coordinator: self.config.machine.clone(),
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved renew-session command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/claims/renew-session`
    /// entry using leader-captured lease bounds and coordinator identity.
    pub(in crate::gateway) fn apply_resolved_renew_session(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedRenewSessionPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_renew_session_claims(machine, payload, now_ms)
    }

    pub(in crate::gateway) fn renew_session_claims(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let req: kiln_fleet_core::wire_types::RenewSessionRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.validate_renew_session_request(&req)?;
        let payload = ResolvedRenewSessionPayload {
            session: req.session,
            tool: req.tool,
            lease_minutes: req.lease_minutes,
            default_lease_ms: self.config.policy.claim_lease_ms,
            max_lease_ms: self.config.policy.max_claim_lease_ms,
            coordinator: self.config.machine.clone(),
        };
        self.execute_renew_session_claims(machine, payload, now_ms)
    }

    fn execute_renew_session_claims(
        &self,
        machine: &str,
        payload: ResolvedRenewSessionPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let mut pool = self.open("POST /v1/claims/renew-session")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let all_claims: Vec<_> = state.claims.claims.values().cloned().collect();
        let targets = kiln_fleet_core::renewal::session_claims_to_renew(
            &all_claims,
            machine,
            &payload.session,
            payload.tool.as_deref(),
            now_ms,
        );
        let mut renewed = Vec::with_capacity(targets.len());
        let mut skipped = Vec::with_capacity(targets.len());
        let bounds = SessionRenewBounds {
            default_lease_ms: payload.default_lease_ms,
            max_lease_ms: payload.max_lease_ms,
            coordinator: &payload.coordinator,
        };
        for (id_hex, previous_fence) in targets {
            match self.renew_one_session_claim(
                implementer,
                &state.claims.claims,
                (&id_hex, previous_fence),
                (payload.lease_minutes, now_ms),
                &bounds,
            ) {
                Ok(summary) => renewed.push(summary),
                Err(reason) => skipped.push(reason),
            }
        }
        let response_payload = kiln_fleet_core::wire_types::RenewSessionResponse {
            session: payload.session,
            renewed,
            skipped,
        };
        Ok(crate::http::Response::new(
            200,
            serde_json::json!(response_payload),
        ))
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
        bounds: &SessionRenewBounds<'_>,
    ) -> Result<kiln_fleet_core::wire_types::RenewedClaimSummaryDto, String> {
        let (id_hex, previous_fence) = target;
        let (lease_minutes, now_ms) = timing;
        let Ok(identity) = kiln_types::ContentId::from_blake3_hex(id_hex) else {
            return Err(format!("{id_hex}: invalid claim identity"));
        };
        let Some(existing) = claims.get(&identity) else {
            return Err(format!("{id_hex}: claim no longer present"));
        };
        let scope_max = bounds
            .max_lease_ms
            .min(kiln_fleet_core::max_lease_for(&existing.scope));
        let lease_ms = match lease_minutes {
            Some(minutes) => minutes
                .saturating_mul(crate::gateway::core::MS_PER_MINUTE)
                .min(scope_max),
            None => bounds.default_lease_ms.min(scope_max),
        };
        let previous_expires_ms = existing.expires_ms;
        match implementer.fleet_claim(
            kiln_fleet_core::ClaimCommand::Renew {
                identity,
                fence: previous_fence,
                lease_ms,
            },
            now_ms,
            bounds.coordinator,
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

struct SessionRenewBounds<'a> {
    default_lease_ms: u64,
    max_lease_ms: u64,
    coordinator: &'a str,
}
