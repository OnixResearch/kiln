//! Swarm verdict, watchdog sweep, quota failover, and dependency graph endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmVerdictBody {
    verifier: String,
    author: String,
    commit: String,
    verdict: String,
    #[serde(default = "crate::runtime::default_empty_vec")]
    findings: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    reason: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmWatchdogBody {
    #[serde(default = "crate::runtime::default_true", rename = "apply")]
    should_apply: bool,
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.verdict]
    pub(in crate::gateway) fn swarm_verdict(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: SwarmVerdictBody = crate::gateway::core::diag::parse_body(body)?;
        let decision = match body.verdict.as_str() {
            "approve" => kiln_fleet_core::VerdictDecision::Approve,
            "request_changes" => kiln_fleet_core::VerdictDecision::RequestChanges {
                findings: body.findings,
            },
            "blocked" => kiln_fleet_core::VerdictDecision::Blocked {
                reason: body.reason.unwrap_or_default(),
            },
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_swarm_verdict",
                    "verdict must be approve, request_changes, or blocked",
                ));
            }
        };
        let mut pool = self.open("POST /v1/swarms/{id}/verdicts")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        crate::gateway::coord::check_member_host(
            self,
            implementer,
            machine,
            &identity,
            &body.verifier,
        )?;
        let (verdict, outcome, post) = implementer
            .fleet_swarm_verdict(
                &identity,
                &body.verifier,
                &body.author,
                body.commit,
                decision,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({ "verdict": verdict, "outcome": outcome, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    pub(in crate::gateway) fn swarm_watchdog(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let should_apply = if body.is_empty() {
            true
        } else {
            let parsed: SwarmWatchdogBody = crate::gateway::core::diag::parse_body(body)?;
            parsed.should_apply
        };
        if should_apply {
            crate::gateway::coord::require_operator(self, machine)?;
        }
        let mut pool = self.open("POST /v1/swarms/{id}/watchdog")?;
        let (actions, post) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm_watchdog(&identity, should_apply, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "actions": actions, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    pub(in crate::gateway) fn swarm_failover(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        crate::gateway::coord::require_operator(self, machine)?;
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let request: kiln_fleet_core::QuotaFailoverRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/swarms/{id}/failover")?;
        let (member, post) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm_failover(&identity, request, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "member": member, "post": post }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface]
    pub(in crate::gateway) fn swarm_graph(
        &self,
        id: &str,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let mut up_to_seq: Option<u64> = None;
        if let Some(raw) = query
            && !raw.is_empty()
        {
            let (key, value) = raw.split_once('=').ok_or_else(|| {
                crate::gateway::core::err_reply(400, "fleet_query", "malformed query parameter")
            })?;
            if key != "up_to_seq" || value.contains('&') {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "only optional up_to_seq=<u64> is accepted on graph route",
                ));
            }
            up_to_seq = Some(value.parse::<u64>().map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "up_to_seq must be a non-negative integer",
                )
            })?);
        }
        let mut pool = self.open("GET /v1/swarms/{id}/graph")?;
        let graph = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm_graph(&identity, up_to_seq)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "graph": graph }),
        ))
    }
}
