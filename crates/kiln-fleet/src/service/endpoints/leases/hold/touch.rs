//! Claim touched-path reporting (`POST /v1/claims/{id}/touched`) and session-wide
//! claim release (`POST /v1/claims/release-session`).

use super::extend::ReconcileClaimTarget;

/// Leader-resolved touched-path command committed to Raft (backward-compatible
/// with raw `TouchedBody` entries already present in an existing Raft log).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedTouchedPayload {
    fence: u64,
    files: Vec<String>,
    #[serde(default)]
    pinned: Option<Vec<String>>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    coordinator: Option<String>,
    #[serde(default)]
    reconcile_target: Option<ReconcileClaimTarget>,
}

/// Leader-resolved session release command committed to Raft (backward-compatible
/// with raw `ReleaseSessionBody` entries already present in an existing Raft log).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedReleaseSessionPayload {
    session: String,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    coordinator: Option<String>,
}

impl crate::gateway::core::Service {
    /// Resolve `POST /v1/claims/{id}/touched` on the leader before proposing to
    /// Raft so standby voters share the leader coordinator identity and can
    /// self-heal any pre-existing divergent row.
    pub(in crate::gateway) fn prepare_replicated_touched(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::TouchedBody =
            crate::gateway::core::diag::parse_body(body)?;
        let reconcile_target = self.capture_claim_reconcile_target(machine, &identity, body.fence);
        let payload = ResolvedTouchedPayload {
            fence: body.fence,
            files: body.files,
            pinned: body.pinned,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved touched command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for `POST /v1/claims/{id}/touched`.
    pub(in crate::gateway) fn apply_resolved_touched(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: ResolvedTouchedPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_touch_claim(machine, identity, payload, now_ms)
    }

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
        let payload = ResolvedTouchedPayload {
            fence: body.fence,
            files: body.files,
            pinned: body.pinned,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
            reconcile_target: None,
        };
        self.execute_touch_claim(machine, identity, payload, now_ms)
    }

    fn execute_touch_claim(
        &self,
        machine: &str,
        identity: kiln_types::ContentId,
        payload: ResolvedTouchedPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let pinned = payload.pinned.unwrap_or_default();
        let idemp = self.check_idempotent(
            "touched",
            identity.as_str(),
            payload.request_id.as_deref(),
            &serde_json::json!({
                "fence": payload.fence,
                "files": &payload.files,
                "pinned": &pinned,
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let coordinator = payload
            .coordinator
            .as_deref()
            .unwrap_or(self.config.machine.as_str());
        let mut pool = self.open("POST /v1/claims/{id}/touched")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (target_identity, target_fence) = self.resolve_reconciled_claim_target(
            implementer,
            "touched",
            identity,
            payload.fence,
            payload.reconcile_target.as_ref(),
            now_ms,
        )?;
        self.holder_check(implementer, machine, &target_identity)?;
        let (outcome, _) = implementer
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::ReportTouched {
                    identity: target_identity,
                    fence: target_fence,
                    files: payload.files,
                    pinned,
                },
                now_ms,
                coordinator,
                &[],
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let response = crate::gateway::core::diag::claim_response(outcome);
        self.record_idempotent(idemp, &response.body)?;
        Ok(response)
    }

    /// Resolve `POST /v1/claims/release-session` on the leader before proposing
    /// to Raft so standby voters use the leader's coordinator identity.
    pub(in crate::gateway) fn prepare_replicated_release_session(
        &self,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let body: crate::gateway::leases::input::ReleaseSessionBody =
            crate::gateway::core::diag::parse_body(body)?;
        validate_release_session_fields(&body.session, body.tool.as_deref())?;
        let payload = ResolvedReleaseSessionPayload {
            session: body.session,
            tool: body.tool,
            note: body.note,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved release-session command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for `POST /v1/claims/release-session`.
    pub(in crate::gateway) fn apply_resolved_release_session(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedReleaseSessionPayload = crate::gateway::core::diag::parse_body(body)?;
        self.execute_release_session_claims(machine, payload, now_ms)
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
        let payload = ResolvedReleaseSessionPayload {
            session: body.session,
            tool: body.tool,
            note: body.note,
            request_id: body.request_id,
            coordinator: Some(self.config.machine.clone()),
        };
        self.execute_release_session_claims(machine, payload, now_ms)
    }

    fn execute_release_session_claims(
        &self,
        machine: &str,
        payload: ResolvedReleaseSessionPayload,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        validate_release_session_fields(&payload.session, payload.tool.as_deref())?;
        let idemp = self.check_idempotent(
            "release_session",
            &payload.session,
            payload.request_id.as_deref(),
            &serde_json::json!({
                "machine": machine,
                "tool": &payload.tool,
                "note": &payload.note,
            }),
        )?;
        if let Some((_, _, Some(cached))) = idemp {
            return Ok(cached);
        }
        let coordinator = payload
            .coordinator
            .as_deref()
            .unwrap_or(self.config.machine.as_str());
        let note = payload.note.unwrap_or_default();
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
                    && claim.holder.session == payload.session
                    && payload
                        .tool
                        .as_deref()
                        .is_none_or(|tool| claim.holder.tool == tool)
            })
            .map(|claim| (claim.identity.clone(), claim.fence))
            .collect();
        let mut released = Vec::with_capacity(targets.len());
        for (identity, fence) in targets {
            if let Some(claim) = self.release_one_session_claim(
                implementer,
                (identity, fence),
                &note,
                coordinator,
                now_ms,
            )? {
                released.push(claim);
            }
        }
        let count = released.len();
        let response = crate::http::Response::new(
            200,
            serde_json::json!({
                "outcome": "released",
                "session": payload.session,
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
        coordinator: &str,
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
                coordinator,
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

fn validate_release_session_fields(
    session: &str,
    tool: Option<&str>,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if session.trim().is_empty()
        || session.len() > kiln_fleet_core::MAX_AGENT_FIELD_BYTES
        || session.chars().any(char::is_control)
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_body",
            "session must be non-empty, bounded, and free of control characters",
        ));
    }
    if let Some(tool) = tool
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
