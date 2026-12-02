//! Swarm run lifecycle and member spawn/state endpoints.

const fn default_swarm_concurrency() -> u32 {
    4
}

const fn default_swarm_repair_rounds() -> u32 {
    3
}

const fn default_swarm_budget() -> u64 {
    10_000
}

const fn default_swarm_stale_after_ms() -> u64 {
    kiln_fleet_core::DEFAULT_STALE_AFTER_MS
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmCreateBody {
    title: String,
    allowed_scopes: Vec<String>,
    #[serde(default = "default_swarm_concurrency")]
    max_concurrency: u32,
    #[serde(default = "default_swarm_repair_rounds")]
    max_repair_rounds: u32,
    #[serde(default = "default_swarm_budget")]
    budget_ceiling_units: u64,
    #[serde(default = "default_swarm_stale_after_ms")]
    stale_after_ms: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmSpawnBody {
    name: String,
    role: kiln_fleet_core::SwarmRole,
    #[serde(default = "crate::runtime::default_none")]
    host: Option<String>,
    harness: String,
    model: String,
    #[serde(default = "crate::runtime::default_none")]
    scope: Option<String>,
    brief: String,
    #[serde(default = "crate::runtime::default_none")]
    requester: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    attempt: Option<kiln_types::ContentId>,
    #[serde(default = "crate::runtime::default_none")]
    claim_identity: Option<kiln_types::ContentId>,
    #[serde(default = "crate::runtime::default_none")]
    claim_fence: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmMemberStateUpdateBody {
    #[serde(default = "crate::runtime::default_none")]
    action: Option<String>,
    member: String,
    state: kiln_fleet_core::SwarmMemberState,
    #[serde(default = "crate::runtime::default_zero_u64")]
    budget_draw_delta: u64,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum SwarmMemberBody {
    UpdateState(SwarmMemberStateUpdateBody),
    Spawn(SwarmSpawnBody),
}

struct SwarmMemberContext<'a> {
    machine: &'a str,
    identity: &'a kiln_types::ContentId,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.swarm.surface]
    pub(in crate::gateway) fn list_swarms(&self) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/swarms")?;
        let swarms = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarms()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "swarms": swarms }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface]
    pub(in crate::gateway) fn create_swarm(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        super::require_operator(self, machine)?;
        let body: SwarmCreateBody = crate::gateway::core::diag::parse_body(body)?;
        let mut allowed_scopes = Vec::with_capacity(body.allowed_scopes.len());
        for raw in &body.allowed_scopes {
            let scope = kiln_fleet_core::parse_scope_text(raw).map_err(|error| {
                crate::gateway::core::err_reply(400, &error.code, error.message)
            })?;
            allowed_scopes.push(scope);
        }
        let config = kiln_fleet_core::SwarmRunConfig {
            title: body.title,
            envelope: kiln_fleet_core::SwarmEnvelope { allowed_scopes },
            max_concurrency: body.max_concurrency,
            max_repair_rounds: body.max_repair_rounds,
            budget_ceiling_units: body.budget_ceiling_units,
            stale_after_ms: body.stale_after_ms,
        };
        let mut pool = self.open("POST /v1/swarms")?;
        let swarm = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm_create(config, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({ "swarm": swarm }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface]
    pub(in crate::gateway) fn get_swarm(&self, id: &str) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let mut pool = self.open("GET /v1/swarms/{id}")?;
        let swarm = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm(&identity)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .ok_or_else(|| {
                crate::gateway::core::err_reply(404, "fleet_swarm_unknown", "no such swarm run")
            })?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "swarm": swarm }),
        ))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.delegation]
    pub(in crate::gateway) fn swarm_member(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let payload: SwarmMemberBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/swarms/{id}/members")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let ctx = SwarmMemberContext {
            machine,
            identity: &identity,
            now_ms,
        };
        match payload {
            SwarmMemberBody::UpdateState(update) => {
                self.update_swarm_member(implementer, &ctx, update)
            }
            SwarmMemberBody::Spawn(spawn) => self.spawn_swarm_member(implementer, &ctx, spawn),
        }
    }

    fn update_swarm_member(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        ctx: &SwarmMemberContext<'_>,
        update: SwarmMemberStateUpdateBody,
    ) -> crate::gateway::core::Handled {
        if let Some(action) = update.action.as_deref()
            && action != "update_state"
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                "unknown member action; expected update_state",
            ));
        }
        super::check_member_host(self, implementer, ctx.machine, ctx.identity, &update.member)?;
        let member = implementer
            .fleet_swarm_update_member(
                ctx.identity,
                &update.member,
                update.state,
                update.budget_draw_delta,
                ctx.now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "member": member }),
        ))
    }

    fn spawn_swarm_member(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        ctx: &SwarmMemberContext<'_>,
        spawn: SwarmSpawnBody,
    ) -> crate::gateway::core::Handled {
        match spawn.requester.as_deref() {
            None => super::require_operator(self, ctx.machine)?,
            Some(requester) => {
                super::check_member_host(self, implementer, ctx.machine, ctx.identity, requester)?;
            }
        }
        if spawn
            .host
            .as_deref()
            .is_some_and(|host| host != ctx.machine)
        {
            super::require_operator(self, ctx.machine)?;
        }
        let scope = match spawn.scope.as_deref() {
            Some(text) => Some(kiln_fleet_core::parse_scope_text(text).map_err(|error| {
                crate::gateway::core::err_reply(400, &error.code, error.message)
            })?),
            None => None,
        };
        let request = kiln_fleet_core::SpawnMemberRequest {
            name: spawn.name,
            role: spawn.role,
            host: spawn.host.unwrap_or_else(|| ctx.machine.to_owned()),
            harness: spawn.harness,
            model: spawn.model,
            scope,
            brief: spawn.brief,
            attempt: spawn.attempt,
            claim_identity: spawn.claim_identity,
            claim_fence: spawn.claim_fence,
        };
        let (member, post) = implementer
            .fleet_swarm_spawn(
                ctx.identity,
                spawn.requester.as_deref(),
                request,
                ctx.now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({ "member": member, "post": post }),
        ))
    }
}
