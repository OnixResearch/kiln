//! Access-tier enforcement and API token action classification for `/v1/*` routes.

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.rpc_registry.surface_parity]
    pub(super) fn enforce_rpc_access_tier(
        &self,
        spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        match spec.access {
            kiln_fleet_core::rpc_registry::AccessTier::PublicRead
            | kiln_fleet_core::rpc_registry::AccessTier::PeerWrite => Ok(()),
            kiln_fleet_core::rpc_registry::AccessTier::OperatorWrite => {
                self.enforce_operator_write(spec, principal)
            }
        }
    }

    fn enforce_operator_write(
        &self,
        spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let machine = principal.machine.as_str();
        let is_token_admitted = is_token_admitted_rpc(spec.id);
        let is_allowed = if is_token_admitted {
            principal.is_admin()
                || (principal.token_id.is_some()
                    && kiln_fleet_core::tokens::role_permits(
                        principal.role,
                        required_token_action(spec.method.as_str(), spec.path),
                    ))
        } else {
            self.config.is_operator(machine) && principal.token_id.is_none()
        };
        if is_allowed {
            return Ok(());
        }
        crate::log::warn(
            "api.rpc_access_denied",
            serde_json::json!({
                "rpc_id": spec.id,
                "route": spec.authority_route,
                "actor": principal.display_name(),
            }),
        );
        if spec.id == "fleet.approvals.approve" {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_pr_approval_forbidden",
                "approver role must be admin or repo_writer",
            ));
        }
        if principal.token_id.is_some() {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_token",
                "api token role does not permit this route",
            ));
        }
        if is_token_admitted {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator",
                "only an operator machine or authorized token may use this route",
            ));
        }
        Err(crate::gateway::core::err_reply(
            403,
            "fleet_operator",
            "only an operator machine may use this route",
        ))
    }
}

fn is_token_admitted_rpc(spec_id: &str) -> bool {
    matches!(
        spec_id,
        "fleet.machines.windows.send"
            | "fleet.machines.windows.keys"
            | "fleet.machines.windows.interrupt"
            | "fleet.machines.windows.control.acquire"
            | "fleet.machines.windows.control.release"
            | "fleet.work.admit"
            | "fleet.work.priority"
            | "fleet.work.reset_budget"
            | "fleet.work.promote_fleet"
            | "fleet.work.cancel"
            | "fleet.tokens.create"
            | "fleet.tokens.revoke"
            | "fleet.approvals.approve"
            | "fleet.config.reload"
            | "fleet.remediate.apply"
            | "fleet.compute.scale_apply"
            | "fleet.merge_train.enqueue"
            | "fleet.merge_train.dequeue"
            | "fleet.merge_train.pause"
            | "fleet.merge_train.resume"
            | "fleet.merge_train.reorder"
            | "fleet.merge_train.flush"
            | "fleet.projects.enroll"
            | "fleet.projects.remove"
            | "fleet.projects.sync_cairns"
            | "fleet.cairn.create"
            | "fleet.cairn.artifact"
            | "fleet.cairn.validate"
            | "fleet.cairn.depend"
            | "fleet.cairn.promote"
            | "fleet.cairn.archive"
            | "fleet.slurm.submit"
            | "fleet.slurm.jobs.cancel"
            | "fleet.slurm.cairn_dag_launch"
    )
}

pub(super) fn required_token_action(
    method: &str,
    path: &str,
) -> kiln_fleet_core::tokens::ApiTokenAction {
    let trimmed = path.trim_end_matches('/');
    if method == "GET" {
        if trimmed == "/v1/windows"
            || (trimmed.starts_with("/v1/machines/") && trimmed.contains("/windows"))
        {
            return kiln_fleet_core::tokens::ApiTokenAction::PaneObserve;
        }
        return kiln_fleet_core::tokens::ApiTokenAction::ReadFleet;
    }
    required_post_token_action(trimmed)
}

fn required_post_token_action(trimmed: &str) -> kiln_fleet_core::tokens::ApiTokenAction {
    if matches!(
        trimmed,
        "/v1/presence"
            | "/v1/remediate/plan"
            | "/v1/compute/scale/plan"
            | "/v1/fleet/speculative-plan"
            | "/v1/fleet/canary-plan"
    ) {
        return kiln_fleet_core::tokens::ApiTokenAction::ReadFleet;
    }
    if trimmed == "/v1/tokens" || trimmed.starts_with("/v1/tokens/") {
        return kiln_fleet_core::tokens::ApiTokenAction::ManageTokens;
    }
    if trimmed.starts_with("/v1/approvals/") {
        return kiln_fleet_core::tokens::ApiTokenAction::ApprovePr;
    }
    if trimmed == "/v1/claims"
        || trimmed.starts_with("/v1/claims/")
        || trimmed == "/v1/hc/connections/register"
        || trimmed == "/v1/hc/connections/remove"
    {
        return kiln_fleet_core::tokens::ApiTokenAction::ManageClaims;
    }
    if trimmed == "/v1/work/admit"
        || trimmed.starts_with("/v1/work/")
        || trimmed == "/v1/cairn/promote"
    {
        return kiln_fleet_core::tokens::ApiTokenAction::WorkMutate;
    }
    if matches!(
        trimmed,
        "/v1/projects/enroll" | "/v1/projects/remove" | "/v1/projects/sync-cairns"
    ) {
        return kiln_fleet_core::tokens::ApiTokenAction::ProjectManage;
    }
    if trimmed.starts_with("/v1/cairn/") {
        return kiln_fleet_core::tokens::ApiTokenAction::CairnWrite;
    }
    if is_pane_control_post(trimmed) {
        return kiln_fleet_core::tokens::ApiTokenAction::PaneControl;
    }
    if matches!(
        trimmed,
        "/v1/workload-identity/token" | "/v1/remediate/apply"
    ) {
        return kiln_fleet_core::tokens::ApiTokenAction::ManageEffects;
    }
    if matches!(trimmed, "/v1/slurm/submit" | "/v1/slurm/cairn-dag/launch")
        || matches!(
            trimmed,
            "/v1/triggers/webhook" | "/v1/triggers/force" | "/v1/triggers/parent-result"
        )
    {
        return kiln_fleet_core::tokens::ApiTokenAction::TriggerBuild;
    }
    // Live `onix-watchdog` probe ingestion (`POST /v1/fleet/watchdog-probe`)
    // follows the same peer-write + AdminControl token tier as
    // `POST /v1/machines/{name}/status` (`report-status`).
    if trimmed == "/v1/fleet/watchdog-probe" {
        return kiln_fleet_core::tokens::ApiTokenAction::AdminControl;
    }
    kiln_fleet_core::tokens::ApiTokenAction::AdminControl
}

fn is_pane_control_post(trimmed: &str) -> bool {
    trimmed.starts_with("/v1/machines/")
        && (trimmed.ends_with("/send")
            || trimmed.ends_with("/keys")
            || trimmed.ends_with("/interrupt")
            || trimmed.ends_with("/control/acquire")
            || trimmed.ends_with("/control/release"))
}
