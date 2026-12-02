//! Claim duration policy, listing, and acquisition handlers.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn lease_ms_for(
        &self,
        scope: &kiln_fleet_core::FleetScope,
        minutes: Option<u64>,
    ) -> Result<u64, crate::gateway::core::ReplyErr> {
        let policy = &self.config.policy;
        let scope_max = policy
            .max_claim_lease_ms
            .min(kiln_fleet_core::max_lease_for(scope));
        let Some(minutes) = minutes else {
            return Ok(policy.claim_lease_ms.min(scope_max));
        };
        minutes
            .checked_mul(crate::gateway::core::MS_PER_MINUTE)
            .filter(|lease| *lease <= scope_max)
            .ok_or_else(|| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_claim_lease",
                    format!(
                        "lease_minutes exceeds {} minutes for scope {}",
                        scope_max / crate::gateway::core::MS_PER_MINUTE,
                        scope.text()
                    ),
                )
            })
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn list_claims(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let include = crate::controls::parse_claims_query(query)
            .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
        let mut pool = self.open("GET /v1/claims")?;
        let state = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let claims: Vec<_> = state.claims.live(now_ms).cloned().collect();
        let mut payload = serde_json::json!({ "claims": claims });
        if include.foreign {
            let (foreign_claims, foreign_mirror) = self.project_foreign_mirror(now_ms);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "foreign_claims".to_owned(),
                    serde_json::Value::Array(foreign_claims),
                );
                obj.insert("foreign_mirror".to_owned(), foreign_mirror);
            }
        }
        if include.expired {
            let (expired_claims, is_expired_truncated) = crate::controls::select_expired_claims(
                &state.claims.claims,
                now_ms,
                crate::controls::MAX_EXPIRED_CLAIMS,
            );
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "expired_claims".to_owned(),
                    serde_json::json!(expired_claims),
                );
                obj.insert(
                    "expired_truncated".to_owned(),
                    serde_json::json!(is_expired_truncated),
                );
            }
        }
        Ok(crate::http::Response::new(200, payload))
    }

    fn project_foreign_mirror(&self, now_ms: u64) -> (Vec<serde_json::Value>, serde_json::Value) {
        match &self.swarm {
            Some(swarm) => match swarm.foreign(now_ms) {
                Ok(rows) => (
                    rows.iter()
                        .map(|claim| crate::controls::project_foreign_claim(claim, now_ms))
                        .collect::<Vec<_>>(),
                    serde_json::json!({
                        "configured": true,
                        "status": "ok",
                        "error": null,
                    }),
                ),
                Err(error) => (
                    Vec::new(),
                    serde_json::json!({
                        "configured": true,
                        "status": "unavailable",
                        "error": error,
                    }),
                ),
            },
            None => (
                Vec::new(),
                serde_json::json!({
                    "configured": false,
                    "status": "unconfigured",
                    "error": null,
                }),
            ),
        }
    }

    // r[impl kiln.fleet.api.scenario.identity]
    pub(in crate::gateway) fn acquire(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let body: crate::gateway::leases::input::ClaimBody =
            crate::gateway::core::diag::parse_body(body)?;
        let _request_id = crate::controls::validate_request_id(body.request_id.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        if body.host.as_deref().is_some_and(|host| host != machine) {
            crate::log::info(
                "api.claim_host_replaced",
                serde_json::json!({ "declared": body.host, "machine": machine }),
            );
        }
        let scope = kiln_fleet_core::parse_scope_text(&body.scope)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let holder = kiln_fleet_core::FleetAgent {
            tool: body.tool,
            host: machine.to_owned(),
            session: body.session,
        };
        let lease_ms = self.lease_ms_for(&scope, body.lease_minutes)?;
        let foreign = self.foreign(now_ms)?;
        let mut pool = self.open("POST /v1/claims")?;
        let (outcome, _) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_claim(
                kiln_fleet_core::ClaimCommand::Acquire {
                    scope,
                    holder,
                    purpose: body.purpose,
                    lease_ms,
                    attempt: None,
                },
                now_ms,
                &self.config.machine,
                &foreign,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(self.acquire_outcome_response(outcome, lease_ms))
    }

    fn acquire_outcome_response(
        &self,
        outcome: kiln_fleet_core::ClaimOutcome,
        lease_ms: u64,
    ) -> crate::http::Response {
        let next_renew_after_ms = kiln_fleet_core::renewal::recommended_renew_after_ms(lease_ms);
        match outcome {
            kiln_fleet_core::ClaimOutcome::Granted(claim) => {
                if let Some(mirror) = &self.linear_mirror
                    && let Some(issue_identifier) =
                        kiln_adapter_linear::mirror::extract_linear_issue_identifier(
                            &claim.purpose,
                            &mirror.config().team_keys,
                        )
                {
                    self.mirror_linear_event(
                        kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Grant {
                            issue_identifier,
                            holder: format!(
                                "{}@{}/{}",
                                claim.holder.tool, claim.holder.host, claim.holder.session
                            ),
                            scope: claim.scope.text(),
                            fence: claim.fence,
                            expires_ms: claim.expires_ms,
                            purpose: claim.purpose.clone(),
                        },
                    );
                }
                crate::http::Response::new(
                    201,
                    serde_json::json!({
                        "outcome": "granted",
                        "claim": claim,
                        "next_renew_after_ms": next_renew_after_ms,
                    }),
                )
            }
            kiln_fleet_core::ClaimOutcome::Existing(claim) => crate::http::Response::new(
                200,
                serde_json::json!({
                    "outcome": "existing",
                    "claim": claim,
                    "next_renew_after_ms": next_renew_after_ms,
                }),
            ),
            kiln_fleet_core::ClaimOutcome::Conflict(conflict) => crate::http::Response::new(
                409,
                serde_json::json!({
                    "outcome": "conflict",
                    "code": "fleet_claim_conflict",
                    "error": "the scope overlaps an existing claim",
                    "conflict": conflict
                }),
            ),
            other => crate::http::Response::new(200, serde_json::json!({ "outcome": other })),
        }
    }
}
