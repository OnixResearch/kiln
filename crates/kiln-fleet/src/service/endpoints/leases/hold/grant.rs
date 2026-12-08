//! Claim duration policy and acquisition handlers (`POST /v1/claims`).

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

    // r[impl kiln.fleet.api.scenario.identity]
    /// Acquire a claim. `allow_wait` honours the body's `wait_secs`; a
    /// replicated cluster command passes `false` because every replica must
    /// apply it immediately and identically.
    pub(in crate::gateway) fn acquire(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
        allow_wait: bool,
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
        let set = match self.plan_claim(&body)? {
            crate::gateway::leases::scoping::plan::ClaimTarget::SharedOnly {
                repo,
                shared_paths,
                generated_paths,
            } => {
                return Ok(crate::http::Response::new(
                    200,
                    serde_json::json!({
                        "outcome": "shared_only",
                        "repo": repo,
                        "shared_paths": shared_paths,
                        "generated_paths": generated_paths,
                    }),
                ));
            }
            crate::gateway::leases::scoping::plan::ClaimTarget::Scopes(set) => set,
        };
        let holder = kiln_fleet_core::FleetAgent {
            tool: body.tool,
            host: machine.to_owned(),
            session: body.session,
        };
        let lease_ms = self.lease_ms_for_set(&set.scopes, body.lease_minutes)?;
        let spec = crate::gateway::leases::scoping::wait::AcquireSpec {
            set: &set,
            holder: &holder,
            purpose: &body.purpose,
            lease_ms,
            force_whole: body.force_whole,
            whole_reason: body.reason.as_deref(),
            pinned: &body.pinned,
        };
        let wait_secs = body.wait_secs.filter(|_| allow_wait);
        self.execute_acquire(&spec, wait_secs, now_ms)
    }

    fn execute_acquire(
        &self,
        spec: &crate::gateway::leases::scoping::wait::AcquireSpec<'_>,
        wait_secs: Option<u64>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let foreign = self.foreign(now_ms)?;
        let cmd = crate::gateway::leases::scoping::wait::build_acquire_set(spec);
        let mut pool = self.open("POST /v1/claims")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (outcome, effects) =
            match implementer.fleet_claim(cmd, now_ms, &self.config.machine, &foreign) {
                Ok(result) => result,
                Err(error) => {
                    return self.map_acquire_error(implementer, error, spec, now_ms);
                }
            };
        crate::gateway::leases::scoping::wait::log_claim_effects(&effects);
        let kiln_fleet_core::ClaimOutcome::Conflict(conflict) = outcome else {
            return Ok(self.acquire_outcome_response(outcome, spec.lease_ms, spec.set));
        };
        if let Some(secs) = wait_secs.filter(|secs| *secs > 0) {
            let initial_waiter = self.register_conflict_waiter(
                implementer,
                &conflict,
                spec.holder,
                &spec.set.scopes,
                now_ms,
            );
            drop(pool);
            return self.finish_waited_acquire(spec, (secs, now_ms), conflict, initial_waiter);
        }
        let claims = implementer
            .fleet_state()
            .map(|state| state.claims)
            .unwrap_or_default();
        Ok(conflict_reply(spec, &claims, Some(&conflict), None, now_ms))
    }

    fn map_acquire_error(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        error: String,
        spec: &crate::gateway::leases::scoping::wait::AcquireSpec<'_>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let whole_code = crate::store::error_code(&error)
            .filter(|code| {
                matches!(
                    *code,
                    "fleet_claim_whole_refused" | "fleet_claim_whole_reason"
                )
            })
            .map(str::to_owned);
        if let Some(code) = whole_code {
            let claims = implementer
                .fleet_state()
                .map(|state| state.claims)
                .unwrap_or_default();
            return Ok(crate::gateway::leases::scoping::teach::conflict_response(
                &crate::gateway::leases::scoping::teach::ConflictDetail {
                    code: &code,
                    error,
                    conflict: None,
                    claims: &claims,
                    holder: spec.holder,
                    set: spec.set,
                    waiter: None,
                    now_ms,
                },
            ));
        }
        Err(crate::gateway::core::diag::store_error(&error).into())
    }

    fn finish_waited_acquire(
        &self,
        spec: &crate::gateway::leases::scoping::wait::AcquireSpec<'_>,
        window: (u64, u64),
        conflict: kiln_fleet_core::ClaimConflict,
        initial_waiter: Option<kiln_fleet_core::ClaimWaiter>,
    ) -> crate::gateway::core::Handled {
        match self.poll_claim_wait(spec, window, conflict, initial_waiter)? {
            crate::gateway::leases::scoping::wait::PollOutcome::Acquired(outcome) => {
                Ok(self.acquire_outcome_response(outcome, spec.lease_ms, spec.set))
            }
            crate::gateway::leases::scoping::wait::PollOutcome::StillConflicting {
                conflict,
                waiter,
                now_ms: end_ms,
            } => {
                let mut final_pool = self.open("POST /v1/claims")?;
                let claims = crate::gateway::core::checked_out_mut(&mut final_pool)?
                    .fleet_state()
                    .map(|state| state.claims)
                    .unwrap_or_default();
                Ok(conflict_reply(
                    spec,
                    &claims,
                    Some(&conflict),
                    waiter.as_ref(),
                    end_ms,
                ))
            }
        }
    }

    fn acquire_outcome_response(
        &self,
        outcome: kiln_fleet_core::ClaimOutcome,
        lease_ms: u64,
        set: &crate::gateway::leases::scoping::plan::ScopeSet,
    ) -> crate::http::Response {
        let next_renew_after_ms = kiln_fleet_core::renewal::recommended_renew_after_ms(lease_ms);
        let mut response = match outcome {
            kiln_fleet_core::ClaimOutcome::Granted(claim) => {
                self.mirror_granted_claim_linear(&claim);
                crate::http::Response::new(
                    201,
                    serde_json::json!({
                        "outcome": "granted",
                        "claim": claim,
                        "next_renew_after_ms": next_renew_after_ms,
                    }),
                )
            }
            kiln_fleet_core::ClaimOutcome::Widened(claim) => crate::http::Response::new(
                200,
                serde_json::json!({
                    "outcome": "widened",
                    "claim": claim,
                    "next_renew_after_ms": next_renew_after_ms,
                }),
            ),
            kiln_fleet_core::ClaimOutcome::Existing(claim) => crate::http::Response::new(
                200,
                serde_json::json!({
                    "outcome": "existing",
                    "claim": claim,
                    "next_renew_after_ms": next_renew_after_ms,
                }),
            ),
            other => crate::http::Response::new(200, serde_json::json!({ "outcome": other })),
        };
        if let Some(obj) = response.body.as_object_mut() {
            if !set.shared_paths.is_empty() {
                obj.insert(
                    "shared_paths".to_owned(),
                    serde_json::json!(set.shared_paths),
                );
            }
            if !set.generated_paths.is_empty() {
                obj.insert(
                    "generated_paths".to_owned(),
                    serde_json::json!(set.generated_paths),
                );
            }
        }
        response
    }

    fn mirror_granted_claim_linear(&self, claim: &kiln_fleet_core::FleetClaim) {
        if let Some(mirror) = &self.linear_mirror
            && let Some(issue_identifier) =
                kiln_adapter_linear::mirror::extract_linear_issue_identifier(
                    &claim.purpose,
                    &mirror.config().team_keys,
                )
        {
            self.mirror_linear_event(kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Grant {
                issue_identifier,
                holder: format!(
                    "{}@{}/{}",
                    claim.holder.tool, claim.holder.host, claim.holder.session
                ),
                scope: claim.scope.text(),
                fence: claim.fence,
                expires_ms: claim.expires_ms,
                purpose: claim.purpose.clone(),
            });
        }
    }
}

fn conflict_reply(
    spec: &crate::gateway::leases::scoping::wait::AcquireSpec<'_>,
    claims: &kiln_fleet_core::FleetClaimRegistry,
    conflict: Option<&kiln_fleet_core::ClaimConflict>,
    waiter: Option<&kiln_fleet_core::ClaimWaiter>,
    now_ms: u64,
) -> crate::http::Response {
    crate::gateway::leases::scoping::teach::conflict_response(
        &crate::gateway::leases::scoping::teach::ConflictDetail {
            code: "fleet_claim_conflict",
            error: "the scope overlaps an existing claim".to_owned(),
            conflict,
            claims,
            holder: spec.holder,
            set: spec.set,
            waiter,
            now_ms,
        },
    )
}
