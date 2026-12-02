//! Claim touched-path reporting (`POST /v1/claims/{id}/touched`) and session-wide
//! claim release (`POST /v1/claims/release-session`).

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.claims]
    pub(in crate::gateway) fn touch_claim(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::TouchedBody =
            crate::gateway::core::diag::parse_body(body)?;
        let pinned = body.pinned.unwrap_or_default();
        let idemp = self.check_idempotent(
            "touched",
            identity.as_str(),
            body.request_id.as_deref(),
            &serde_json::json!({
                "fence": body.fence,
                "files": &body.files,
                "pinned": &pinned,
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/claims/{id}/touched")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        self.holder_check(implementer, machine, &identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::ReportTouched {
                    identity,
                    fence: body.fence,
                    files: body.files,
                    pinned,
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

    // r[impl kiln.fleet.claims]
    pub(in crate::gateway) fn release_session_claims(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let body: crate::gateway::leases::input::ReleaseSessionBody =
            crate::gateway::core::diag::parse_body(body)?;
        validate_release_session_body(&body)?;
        let idemp = self.check_idempotent(
            "release_session",
            &body.session,
            body.request_id.as_deref(),
            &serde_json::json!({
                "machine": machine,
                "tool": &body.tool,
                "note": &body.note,
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let note = body.note.unwrap_or_default();
        let mut pool = self.open("POST /v1/claims/release-session")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let targets: Vec<(kiln_types::ContentId, u64)> = state
            .claims
            .live(now_ms)
            .filter(|claim| {
                claim.holder.host == machine
                    && claim.holder.session == body.session
                    && body
                        .tool
                        .as_deref()
                        .is_none_or(|tool| claim.holder.tool == tool)
            })
            .map(|claim| (claim.identity.clone(), claim.fence))
            .collect();
        let mut released = Vec::with_capacity(targets.len());
        for (identity, fence) in targets {
            if let Some(claim) =
                self.release_one_session_claim(implementer, (identity, fence), &note, now_ms)?
            {
                released.push(claim);
            }
        }
        let count = released.len();
        let response = crate::http::Response::new(
            200,
            serde_json::json!({
                "outcome": "released",
                "session": body.session,
                "released": released,
                "count": count,
            }),
        );
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    fn release_one_session_claim(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        target: (kiln_types::ContentId, u64),
        note: &str,
        now_ms: u64,
    ) -> Result<Option<kiln_fleet_core::FleetClaim>, crate::gateway::core::ReplyErr> {
        let (identity, fence) = target;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Release {
                    identity,
                    fence,
                    note: note.to_owned(),
                },
                now_ms,
                &self.config.machine,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let kiln_fleet_core::ClaimOutcome::Released(claim) = outcome else {
            return Ok(None);
        };
        if let Some(issue_identifier) = self.resolve_linear_issue_for_claim(&claim, implementer) {
            self.mirror_linear_event(
                kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Release {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    reason: note.to_owned(),
                    expired: false,
                },
            );
        }
        Ok(Some(claim))
    }
}

fn validate_release_session_body(
    body: &crate::gateway::leases::input::ReleaseSessionBody,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if body.session.trim().is_empty()
        || body.session.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
        || body.session.chars().any(char::is_control)
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_body",
            "session must be non-empty, bounded, and free of control characters",
        ));
    }
    if let Some(tool) = &body.tool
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
    Ok(())
}
