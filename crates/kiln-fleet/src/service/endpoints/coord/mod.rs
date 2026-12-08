//! Swarm coordination, workload identity, API tokens, PR approvals,
//! self-healing remediation, live policy reload, compute autoscaling,
//! and merge-train endpoints.

mod creds;
mod feed;
mod heal;
mod pods;
mod rail;
mod review;

pub(in crate::gateway) fn plan_deploy_guard_remediation(
    host: &str,
    status: &kiln_fleet_core::drift::MachineObservedStatus,
    target_rev: Option<&str>,
    now_ms: u64,
) -> Option<serde_json::Value> {
    heal::ops::plan_deploy_guard_remediation(host, status, target_rev, now_ms)
}

pub(in crate::gateway::coord) fn require_operator(
    service: &crate::gateway::core::Service,
    machine: &str,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if service.is_effective_operator(machine) {
        Ok(())
    } else {
        Err(crate::gateway::core::err_reply(
            403,
            "fleet_operator",
            "only an operator machine may use this route",
        ))
    }
}

pub(in crate::gateway::coord) fn check_member_host(
    service: &crate::gateway::core::Service,
    implementer: &mut kiln_implementer::Implementer,
    machine: &str,
    swarm_id: &kiln_types::ContentId,
    member_name: &str,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if service.is_effective_operator(machine) {
        return Ok(());
    }
    let swarm = implementer
        .fleet_swarm(swarm_id)
        .map_err(|error| crate::gateway::core::diag::store_error(&error))?
        .ok_or_else(|| {
            crate::gateway::core::err_reply(404, "fleet_swarm_unknown", "no such swarm run")
        })?;
    let member = swarm.members.get(member_name).ok_or_else(|| {
        crate::gateway::core::err_reply(
            404,
            "fleet_swarm_member_unknown",
            "no such member in this swarm run",
        )
    })?;
    if member.host != machine {
        return Err(crate::gateway::core::err_reply(
            403,
            "fleet_swarm_host_mismatch",
            "only the member's authenticated host or an operator may act as this member",
        ));
    }
    Ok(())
}
