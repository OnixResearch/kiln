use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::types::{ContentId, CoreResult};

use super::types::{
    BareMetalAgentWorkload, ClaimHostTransferPlan, ClaimHostTransferRequest, DrainPeer,
    HostDrainPlan, HostDrainRequest, HostDrainStepKind, HostDrainStepStatus, MovableGuestWorkload,
    PinnedWorkload, PlannedAgentMigration, PlannedDrainStep, PlannedGuestEvacuation,
    PlannedPinnedStop, PlannedRaftTransfer, RaftGroupView, RebalanceAction, ResumeRebalancePlan,
};

/// Strict majority quorum size for a Raft group with `total_voters` voters (`total_voters / 2 + 1`).
///
/// Returns `None` when `total_voters == 0` or on overflow.
#[must_use]
pub const fn raft_quorum_size(total_voters: usize) -> Option<usize> {
    if total_voters == 0 {
        return None;
    }
    (total_voters / 2).checked_add(1)
}

/// Plan an atomic Kiln claim `holder.host` transfer onto `destination_host` under
/// `next_fence = current_fence + 1`, preserving all claim scopes without releasing the fence.
pub fn plan_claim_host_transfer(
    request: &ClaimHostTransferRequest,
) -> CoreResult<ClaimHostTransferPlan> {
    request.claim.claim_id.validate()?;
    request.session.validate()?;
    if !crate::support::bounded_token(&request.source_host, super::MAX_HOST_DRAIN_TOKEN_BYTES)
        || !crate::support::bounded_token(
            &request.destination_host,
            super::MAX_HOST_DRAIN_TOKEN_BYTES,
        )
        || !crate::support::bounded_token(
            &request.claim.holder_host,
            super::MAX_HOST_DRAIN_TOKEN_BYTES,
        )
    {
        return Err(crate::support::refusal(
            "claim_transfer_host",
            "claim_transfer.host",
            "source, holder, and destination host names must be bounded tokens",
        ));
    }
    if request.claim.holder_host != request.source_host {
        return Err(crate::support::refusal(
            "claim_transfer_holder_mismatch",
            "claim_transfer.holder_host",
            "claim holder_host does not match the draining source host",
        ));
    }
    if request.destination_host == request.source_host {
        return Err(crate::support::refusal(
            "claim_transfer_same_host",
            "claim_transfer.destination_host",
            "claim destination host must differ from the source host",
        ));
    }
    if !request.destination_healthy || request.destination_draining {
        return Err(crate::support::refusal(
            "claim_transfer_destination_unhealthy",
            "claim_transfer.destination_host",
            "claim destination host must be healthy and not draining",
        ));
    }
    if request.claim.current_fence == 0 {
        return Err(crate::support::refusal(
            "claim_transfer_invalid_fence",
            "claim_transfer.current_fence",
            "claim transfer requires a non-zero active fencing token",
        ));
    }
    if request.claim.scopes.is_empty()
        || request.claim.scopes.len() > super::MAX_HOST_DRAIN_SCOPES_PER_CLAIM
    {
        return Err(crate::support::refusal(
            "claim_transfer_scopes",
            "claim_transfer.scopes",
            "claim transfer requires 1..=64 bounded non-empty scopes",
        ));
    }
    let mut normalized_scopes = BTreeSet::new();
    for scope in &request.claim.scopes {
        if !crate::support::bounded_line(scope, super::MAX_HOST_DRAIN_SCOPE_BYTES) {
            return Err(crate::support::refusal(
                "claim_transfer_scopes",
                "claim_transfer.scopes",
                "claim scope must be a bounded single-line token",
            ));
        }
        normalized_scopes.insert(scope.clone());
    }
    let preserved_scopes: Vec<String> = normalized_scopes.into_iter().collect();
    let next_fence = request.claim.current_fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "claim_transfer_fence_overflow",
            "claim_transfer.next_fence",
            "claim fencing token overflow",
        )
    })?;

    let mut bytes = Vec::new();
    for field in [
        super::CLAIM_HOST_TRANSFER_SCHEMA,
        request.claim.claim_id.as_str(),
        request.session.as_str(),
        &request.source_host,
        &request.destination_host,
    ] {
        crate::support::push_field(&mut bytes, field, "claim_transfer.identity")?;
    }
    bytes.extend_from_slice(&request.claim.current_fence.to_be_bytes());
    bytes.extend_from_slice(&next_fence.to_be_bytes());
    for scope in &preserved_scopes {
        crate::support::push_field(&mut bytes, scope, "claim_transfer.scopes")?;
    }
    let identity = crate::support::content_identity(&bytes)?;

    Ok(ClaimHostTransferPlan {
        schema: super::CLAIM_HOST_TRANSFER_SCHEMA.to_string(),
        identity,
        claim_id: request.claim.claim_id.clone(),
        session: request.session.clone(),
        source_host: request.source_host.clone(),
        destination_host: request.destination_host.clone(),
        previous_fence: request.claim.current_fence,
        next_fence,
        preserved_scopes,
    })
}

/// Plan a deterministic, fail-closed zero-downtime evacuation for `request.host`.
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.core]
pub fn plan_host_drain(request: &HostDrainRequest) -> CoreResult<HostDrainPlan> {
    validate_request_envelope(request)?;

    if let Err(violation) = crate::scheduling::admit_disruption(
        &request.disruption_budgets,
        &request.already_unavailable_hosts,
        &request.host,
    ) {
        return Err(crate::support::refusal(
            "host_drain_disruption_budget",
            "drain.disruption_budgets",
            &format!(
                "draining '{}' would breach disruption budget '{}' (max_unavailable={})",
                violation.candidate_host, violation.budget, violation.max_unavailable
            ),
        ));
    }

    let drain_deadline_ms = request
        .now_ms
        .checked_add(request.bounds.drain_timeout_ms)
        .ok_or_else(|| {
            crate::support::refusal(
                "host_drain_deadline_overflow",
                "drain.drain_deadline_ms",
                "drain deadline timestamp overflow",
            )
        })?;

    let raft_transfers = plan_raft_transfers(&request.host, &request.raft_groups)?;
    let pinned_stops = plan_pinned_workloads(&request.pinned_workloads, request.allow_pinned_stop)?;
    let sorted_peers = validate_and_sort_peers(&request.host, &request.peers)?;
    let guest_evacuations =
        plan_guest_evacuations(&request.host, &request.movable_guests, &sorted_peers)?;
    let agent_migrations =
        plan_agent_migrations(&request.host, &request.bare_metal_agents, &sorted_peers)?;

    let plan_identity = derive_drain_plan_identity(
        request,
        drain_deadline_ms,
        &raft_transfers,
        &guest_evacuations,
        &pinned_stops,
        &agent_migrations,
    )?;

    let mut steps = Vec::with_capacity(HostDrainStepKind::ORDERED.len());
    for kind in HostDrainStepKind::ORDERED {
        let mut step_bytes = Vec::new();
        crate::support::push_field(&mut step_bytes, super::HOST_DRAIN_STEP_SCHEMA, "drain.step")?;
        crate::support::push_field(&mut step_bytes, plan_identity.as_str(), "drain.step")?;
        step_bytes.extend_from_slice(&kind.index().to_be_bytes());
        crate::support::push_field(&mut step_bytes, kind.as_str(), "drain.step")?;
        steps.push(PlannedDrainStep {
            kind,
            identity: crate::support::content_identity(&step_bytes)?,
            status: HostDrainStepStatus::Pending,
            attempts: 0,
            started_at_ms: None,
            evidence: None,
            diagnostic: None,
        });
    }

    Ok(HostDrainPlan {
        schema: super::HOST_DRAIN_PLAN_SCHEMA.to_string(),
        identity: plan_identity,
        host: request.host.clone(),
        reason: request.reason.clone(),
        created_at_ms: request.now_ms,
        drain_deadline_ms,
        bounds: request.bounds,
        queued_reservations: request.queued_reservations,
        raft_transfers,
        guest_evacuations,
        pinned_stops,
        agent_migrations,
        steps,
    })
}

/// Build a deterministic post-maintenance resume & rebalance plan for a drained host.
pub fn plan_host_resume(
    plan: &HostDrainPlan,
    resumed_at_ms: u64,
    is_degraded: bool,
) -> CoreResult<ResumeRebalancePlan> {
    if let Err(code) = crate::scheduling::can_resume(is_degraded) {
        return Err(crate::support::refusal(
            code,
            "drain.resume.host",
            "cannot resume a degraded host back into active scheduling",
        ));
    }
    plan.identity.validate()?;

    let mut actions = Vec::with_capacity(
        1usize
            .saturating_add(plan.raft_transfers.len())
            .saturating_add(plan.guest_evacuations.len()),
    );
    actions.push(RebalanceAction::UncordonHost {
        host: plan.host.clone(),
    });
    for transfer in &plan.raft_transfers {
        actions.push(RebalanceAction::RestorePreferredRaftLeader {
            group_name: transfer.group_name.clone(),
            target_host: plan.host.clone(),
        });
    }
    for guest in &plan.guest_evacuations {
        actions.push(RebalanceAction::RebalanceGuest {
            attempt: guest.attempt.clone(),
            from_host: guest.destination_host.clone(),
            to_host: plan.host.clone(),
        });
    }

    let mut bytes = Vec::new();
    crate::support::push_field(&mut bytes, super::HOST_RESUME_PLAN_SCHEMA, "drain.resume")?;
    crate::support::push_field(&mut bytes, plan.identity.as_str(), "drain.resume")?;
    crate::support::push_field(&mut bytes, &plan.host, "drain.resume")?;
    bytes.extend_from_slice(&resumed_at_ms.to_be_bytes());
    for action in &actions {
        match action {
            RebalanceAction::UncordonHost { host } => {
                crate::support::push_field(&mut bytes, "uncordon", "drain.resume")?;
                crate::support::push_field(&mut bytes, host, "drain.resume")?;
            }
            RebalanceAction::RestorePreferredRaftLeader {
                group_name,
                target_host,
            } => {
                crate::support::push_field(&mut bytes, "raft_leader", "drain.resume")?;
                crate::support::push_field(&mut bytes, group_name, "drain.resume")?;
                crate::support::push_field(&mut bytes, target_host, "drain.resume")?;
            }
            RebalanceAction::RebalanceGuest {
                attempt,
                from_host,
                to_host,
            } => {
                crate::support::push_field(&mut bytes, "rebalance_guest", "drain.resume")?;
                crate::support::push_field(&mut bytes, attempt.as_str(), "drain.resume")?;
                crate::support::push_field(&mut bytes, from_host, "drain.resume")?;
                crate::support::push_field(&mut bytes, to_host, "drain.resume")?;
            }
        }
    }
    let identity = crate::support::content_identity(&bytes)?;

    Ok(ResumeRebalancePlan {
        schema: super::HOST_RESUME_PLAN_SCHEMA.to_string(),
        identity,
        drain_plan: plan.identity.clone(),
        host: plan.host.clone(),
        resumed_at_ms,
        actions,
    })
}

fn validate_request_envelope(request: &HostDrainRequest) -> CoreResult<()> {
    if !crate::support::bounded_token(&request.host, super::MAX_HOST_DRAIN_TOKEN_BYTES) {
        return Err(crate::support::refusal(
            "host_drain_host",
            "drain.host",
            "draining host name must be a bounded ASCII token",
        ));
    }
    if !crate::support::bounded_line(&request.reason, super::MAX_HOST_DRAIN_DIAGNOSTIC_BYTES) {
        return Err(crate::support::refusal(
            "host_drain_reason",
            "drain.reason",
            "drain reason must be a bounded non-empty single-line string",
        ));
    }
    request.bounds.validate()?;
    if request.raft_groups.len() > super::MAX_HOST_DRAIN_RAFT_GROUPS {
        return Err(crate::support::refusal(
            "host_drain_bounds",
            "drain.raft_groups",
            "raft_groups exceeds maximum allowed count",
        ));
    }
    if request.peers.len() > super::MAX_HOST_DRAIN_PEERS {
        return Err(crate::support::refusal(
            "host_drain_bounds",
            "drain.peers",
            "peers exceeds maximum allowed count",
        ));
    }
    let total_workloads = request
        .movable_guests
        .len()
        .saturating_add(request.pinned_workloads.len())
        .saturating_add(request.bare_metal_agents.len());
    if total_workloads > super::MAX_HOST_DRAIN_WORKLOADS {
        return Err(crate::support::refusal(
            "host_drain_bounds",
            "drain.workloads",
            "total workloads on draining host exceed maximum bound",
        ));
    }
    Ok(())
}

fn plan_raft_transfers(
    draining_host: &str,
    groups: &[RaftGroupView],
) -> CoreResult<Vec<PlannedRaftTransfer>> {
    let mut seen_groups = BTreeSet::new();
    let mut transfers = Vec::new();

    for group in groups {
        if !crate::support::bounded_token(&group.group_name, super::MAX_HOST_DRAIN_TOKEN_BYTES)
            || !seen_groups.insert(group.group_name.as_str())
        {
            return Err(crate::support::refusal(
                "host_drain_invalid_topology",
                "drain.raft_groups",
                "Raft group name must be a unique bounded token",
            ));
        }
        if group.voters.is_empty() || group.voters.len() > super::MAX_HOST_DRAIN_VOTERS {
            return Err(crate::support::refusal(
                "host_drain_invalid_topology",
                "drain.raft_groups.voters",
                "Raft group must contain 1..=32 voters",
            ));
        }

        let mut seen_voters = BTreeSet::new();
        let mut host_is_voter = false;
        let mut healthy_total: usize = 0;
        let mut remaining_healthy_voters: usize = 0;

        for voter in &group.voters {
            if !crate::support::bounded_token(&voter.host, super::MAX_HOST_DRAIN_TOKEN_BYTES)
                || !seen_voters.insert(voter.host.as_str())
            {
                return Err(crate::support::refusal(
                    "host_drain_invalid_topology",
                    "drain.raft_groups.voters",
                    "Raft voter host names must be unique bounded tokens",
                ));
            }
            if voter.healthy {
                healthy_total = healthy_total.saturating_add(1);
            }
            if voter.host == draining_host {
                host_is_voter = true;
            } else if voter.healthy {
                remaining_healthy_voters = remaining_healthy_voters.saturating_add(1);
            }
        }

        let quorum_size = raft_quorum_size(group.voters.len()).ok_or_else(|| {
            crate::support::refusal(
                "host_drain_invalid_topology",
                "drain.raft_groups.voters",
                "invalid Raft voter count",
            )
        })?;

        if host_is_voter {
            if remaining_healthy_voters < quorum_size {
                return Err(crate::support::refusal(
                    "host_drain_quorum_loss",
                    "drain.raft_groups",
                    &format!(
                        "draining voter '{}' would break Raft quorum for '{}' (remaining_voters={} < quorum_size={})",
                        draining_host, group.group_name, remaining_healthy_voters, quorum_size
                    ),
                ));
            }
        } else {
            if healthy_total < quorum_size {
                return Err(crate::support::refusal(
                    "host_drain_quorum_loss",
                    "drain.raft_groups",
                    &format!(
                        "Raft group '{}' already lacks healthy quorum (healthy={} < quorum_size={})",
                        group.group_name, healthy_total, quorum_size
                    ),
                ));
            }
            if group.current_leader.as_deref() == Some(draining_host) {
                return Err(crate::support::refusal(
                    "host_drain_invalid_topology",
                    "drain.raft_groups",
                    "draining host reported as Raft leader while absent from voter set",
                ));
            }
        }

        if group.current_leader.as_deref() == Some(draining_host) {
            let target_leader = select_raft_leader_target(draining_host, group)?;
            transfers.push(PlannedRaftTransfer {
                group_name: group.group_name.clone(),
                from_host: draining_host.to_string(),
                target_leader,
                quorum_size,
                remaining_healthy_voters,
            });
        } else if let Some(leader) = &group.current_leader {
            let leader_healthy = group
                .voters
                .iter()
                .any(|voter| voter.host == *leader && voter.healthy);
            if !leader_healthy {
                return Err(crate::support::refusal(
                    "host_drain_unhealthy_leader",
                    "drain.raft_groups",
                    &format!(
                        "Raft group '{}' current leader '{}' is not a healthy voter",
                        group.group_name, leader
                    ),
                ));
            }
        } else {
            return Err(crate::support::refusal(
                "host_drain_no_active_leader",
                "drain.raft_groups",
                &format!(
                    "Raft group '{}' has no confirmed active leader; refusing drain fail-closed",
                    group.group_name
                ),
            ));
        }
    }

    transfers.sort_by(|left, right| left.group_name.cmp(&right.group_name));
    Ok(transfers)
}

fn select_raft_leader_target(draining_host: &str, group: &RaftGroupView) -> CoreResult<String> {
    if let Some(preferred) = &group.preferred_leader {
        if !crate::support::bounded_token(preferred, super::MAX_HOST_DRAIN_TOKEN_BYTES)
            || preferred == draining_host
        {
            return Err(crate::support::refusal(
                "host_drain_no_eligible_leader",
                "drain.raft_groups.preferred_leader",
                "preferred Raft leader must be a distinct healthy eligible voter",
            ));
        }
        let valid = group
            .voters
            .iter()
            .any(|v| v.host == *preferred && v.healthy && v.eligible_leader);
        if !valid {
            return Err(crate::support::refusal(
                "host_drain_no_eligible_leader",
                "drain.raft_groups.preferred_leader",
                "requested preferred Raft leader is not healthy or not leader-eligible",
            ));
        }
        return Ok(preferred.clone());
    }

    group
        .voters
        .iter()
        .filter(|v| v.host != draining_host && v.healthy && v.eligible_leader)
        .min_by(|left, right| {
            left.lag_entries
                .cmp(&right.lag_entries)
                .then_with(|| left.host.cmp(&right.host))
        })
        .map(|voter| voter.host.clone())
        .ok_or_else(|| {
            crate::support::refusal(
                "host_drain_no_eligible_leader",
                "drain.raft_groups",
                &format!(
                    "no healthy leader-eligible peer voter available to assume '{}' leadership",
                    group.group_name
                ),
            )
        })
}

fn plan_pinned_workloads(
    pinned: &[PinnedWorkload],
    allow_pinned_stop: bool,
) -> CoreResult<Vec<PlannedPinnedStop>> {
    let mut seen = BTreeSet::new();
    let mut stops = Vec::with_capacity(pinned.len());
    for workload in pinned {
        workload.workload_id.validate()?;
        if !crate::support::bounded_token(&workload.label, super::MAX_HOST_DRAIN_TOKEN_BYTES)
            || !crate::support::bounded_token(
                &workload.accelerator,
                super::MAX_HOST_DRAIN_TOKEN_BYTES,
            )
            || !seen.insert(workload.workload_id.as_str())
        {
            return Err(crate::support::refusal(
                "host_drain_pinned_invalid",
                "drain.pinned_workloads",
                "pinned workload must have a unique id and bounded label/accelerator",
            ));
        }
        stops.push(PlannedPinnedStop {
            workload_id: workload.workload_id.clone(),
            label: workload.label.clone(),
            accelerator: workload.accelerator.clone(),
        });
    }
    stops.sort_by(|left, right| left.workload_id.as_str().cmp(right.workload_id.as_str()));
    if !stops.is_empty() && !allow_pinned_stop {
        let labels: Vec<&str> = stops.iter().map(|s| s.label.as_str()).collect();
        return Err(crate::support::refusal(
            "host_drain_pinned_workload",
            "drain.pinned_workloads",
            &format!(
                "hardware-pinned workloads cannot live-migrate without allow_pinned_stop: {}",
                labels.join(", ")
            ),
        ));
    }
    Ok(stops)
}

fn validate_and_sort_peers<'a>(
    draining_host: &str,
    peers: &'a [DrainPeer],
) -> CoreResult<Vec<&'a DrainPeer>> {
    let mut seen = BTreeSet::new();
    let mut sorted = Vec::with_capacity(peers.len());
    for peer in peers {
        if !crate::support::bounded_token(&peer.host, super::MAX_HOST_DRAIN_TOKEN_BYTES)
            || !seen.insert(peer.host.as_str())
        {
            return Err(crate::support::refusal(
                "host_drain_peer_invalid",
                "drain.peers",
                "peer host names must be unique bounded tokens",
            ));
        }
        for profile in &peer.supported_guest_profiles {
            profile.validate("drain.peers.supported_guest_profiles")?;
        }
        if peer.host != draining_host {
            sorted.push(peer);
        }
    }
    sorted.sort_by(|left, right| left.host.cmp(&right.host));
    Ok(sorted)
}

fn plan_guest_evacuations(
    draining_host: &str,
    guests: &[MovableGuestWorkload],
    sorted_peers: &[&DrainPeer],
) -> CoreResult<Vec<PlannedGuestEvacuation>> {
    let mut remaining_slots: BTreeMap<&str, u32> = sorted_peers
        .iter()
        .map(|peer| (peer.host.as_str(), peer.free_guest_slots))
        .collect();
    let mut seen_attempts = BTreeSet::new();
    let mut ordered_guests: Vec<&MovableGuestWorkload> = guests.iter().collect();
    ordered_guests.sort_by(|left, right| left.attempt.as_str().cmp(right.attempt.as_str()));

    let mut evacuations = Vec::with_capacity(ordered_guests.len());
    for guest in ordered_guests {
        guest.attempt.validate()?;
        guest.session.validate()?;
        guest.vm.validate()?;
        guest.profile.validate("drain.movable_guests.profile")?;
        if guest.fence == 0 || guest.placement_version == 0 {
            return Err(crate::support::refusal(
                "host_drain_guest_invalid",
                "drain.movable_guests",
                "movable guest requires non-zero fence and placement_version",
            ));
        }
        if !seen_attempts.insert(guest.attempt.as_str()) {
            return Err(crate::support::refusal(
                "host_drain_duplicate_guest",
                "drain.movable_guests",
                "duplicate guest attempt in drain request",
            ));
        }
        let target_placement_version = guest.placement_version.checked_add(1).ok_or_else(|| {
            crate::support::refusal(
                "host_drain_placement_overflow",
                "drain.movable_guests",
                "guest placement version overflow",
            )
        })?;

        let selected = sorted_peers
            .iter()
            .find(|peer| {
                peer.host != draining_host
                    && peer.healthy
                    && !peer.draining
                    && peer.disk_ready
                    && remaining_slots
                        .get(peer.host.as_str())
                        .copied()
                        .unwrap_or(0)
                        > 0
                    && peer
                        .supported_guest_profiles
                        .iter()
                        .any(|profile| profile == &guest.profile)
            })
            .ok_or_else(|| {
                crate::support::refusal(
                    "host_drain_no_compatible_peer",
                    "drain.movable_guests",
                    &format!(
                        "no healthy non-draining peer with matching profile and capacity for guest attempt '{}'",
                        crate::support::short(&guest.attempt, 12)
                    ),
                )
            })?;

        if let Some(slot_count) = remaining_slots.get_mut(selected.host.as_str()) {
            *slot_count = slot_count.saturating_sub(1);
        }

        evacuations.push(PlannedGuestEvacuation {
            attempt: guest.attempt.clone(),
            session: guest.session.clone(),
            vm: guest.vm.clone(),
            fence: guest.fence,
            source_placement_version: guest.placement_version,
            target_placement_version,
            destination_host: selected.host.clone(),
        });
    }
    Ok(evacuations)
}

fn plan_agent_migrations(
    draining_host: &str,
    agents: &[BareMetalAgentWorkload],
    sorted_peers: &[&DrainPeer],
) -> CoreResult<Vec<PlannedAgentMigration>> {
    let eligible_peers: Vec<&DrainPeer> = sorted_peers
        .iter()
        .copied()
        .filter(|peer| peer.host != draining_host && peer.healthy && !peer.draining && peer.accepts_agents)
        .collect();

    let mut seen_sessions = BTreeSet::new();
    let mut seen_claims = BTreeSet::new();
    let mut ordered_agents: Vec<&BareMetalAgentWorkload> = agents.iter().collect();
    ordered_agents.sort_by(|left, right| left.session.as_str().cmp(right.session.as_str()));

    let mut migrations = Vec::with_capacity(ordered_agents.len());
    for (idx, agent) in ordered_agents.into_iter().enumerate() {
        agent.session.validate()?;
        if !crate::support::bounded_token(&agent.agent_label, super::MAX_HOST_DRAIN_TOKEN_BYTES)
            || !seen_sessions.insert(agent.session.as_str())
        {
            return Err(crate::support::refusal(
                "host_drain_agent_invalid",
                "drain.bare_metal_agents",
                "bare-metal agent must have a unique session id and bounded label",
            ));
        }
        if agent.active_claims.len() > super::MAX_HOST_DRAIN_CLAIMS_PER_AGENT {
            return Err(crate::support::refusal(
                "host_drain_bounds",
                "drain.bare_metal_agents.active_claims",
                "agent active_claims exceeds maximum bound",
            ));
        }
        let target_peer = eligible_peers
            .get(idx.checked_rem(eligible_peers.len()).unwrap_or(0))
            .copied()
            .ok_or_else(|| {
                crate::support::refusal(
                    "host_drain_no_agent_peer",
                    "drain.bare_metal_agents",
                    "no healthy non-draining peer available to receive bare-metal agent sessions",
                )
            })?;

        let mut claim_transfers = Vec::with_capacity(agent.active_claims.len());
        let mut sorted_claims: Vec<_> = agent.active_claims.iter().collect();
        sorted_claims.sort_by(|left, right| left.claim_id.as_str().cmp(right.claim_id.as_str()));

        for claim in sorted_claims {
            if !seen_claims.insert(claim.claim_id.as_str()) {
                return Err(crate::support::refusal(
                    "host_drain_duplicate_claim",
                    "drain.bare_metal_agents.active_claims",
                    "duplicate claim_id across migrating agent sessions",
                ));
            }
            let transfer = plan_claim_host_transfer(&ClaimHostTransferRequest {
                claim: claim.clone(),
                session: agent.session.clone(),
                source_host: draining_host.to_string(),
                destination_host: target_peer.host.clone(),
                destination_healthy: target_peer.healthy,
                destination_draining: target_peer.draining,
            })?;
            claim_transfers.push(transfer);
        }

        migrations.push(PlannedAgentMigration {
            session: agent.session.clone(),
            agent_label: agent.agent_label.clone(),
            destination_host: target_peer.host.clone(),
            claim_transfers,
        });
    }
    Ok(migrations)
}

fn derive_drain_plan_identity(
    request: &HostDrainRequest,
    drain_deadline_ms: u64,
    raft_transfers: &[PlannedRaftTransfer],
    guest_evacuations: &[PlannedGuestEvacuation],
    pinned_stops: &[PlannedPinnedStop],
    agent_migrations: &[PlannedAgentMigration],
) -> CoreResult<ContentId> {
    let mut bytes = Vec::new();
    crate::support::push_field(&mut bytes, super::HOST_DRAIN_PLAN_SCHEMA, "drain.plan")?;
    crate::support::push_field(&mut bytes, &request.host, "drain.plan")?;
    crate::support::push_field(&mut bytes, &request.reason, "drain.plan")?;
    bytes.extend_from_slice(&request.now_ms.to_be_bytes());
    bytes.extend_from_slice(&drain_deadline_ms.to_be_bytes());
    bytes.extend_from_slice(&request.bounds.max_step_retries.to_be_bytes());
    bytes.extend_from_slice(&request.bounds.step_timeout_ms.to_be_bytes());
    bytes.extend_from_slice(&request.queued_reservations.to_be_bytes());
    bytes.push(u8::from(request.allow_pinned_stop));

    for transfer in raft_transfers {
        crate::support::push_field(&mut bytes, &transfer.group_name, "drain.plan")?;
        crate::support::push_field(&mut bytes, &transfer.target_leader, "drain.plan")?;
    }
    for guest in guest_evacuations {
        crate::support::push_field(&mut bytes, guest.attempt.as_str(), "drain.plan")?;
        crate::support::push_field(&mut bytes, &guest.destination_host, "drain.plan")?;
        bytes.extend_from_slice(&guest.target_placement_version.to_be_bytes());
    }
    for pinned in pinned_stops {
        crate::support::push_field(&mut bytes, pinned.workload_id.as_str(), "drain.plan")?;
    }
    for agent in agent_migrations {
        crate::support::push_field(&mut bytes, agent.session.as_str(), "drain.plan")?;
        crate::support::push_field(&mut bytes, &agent.destination_host, "drain.plan")?;
        for claim in &agent.claim_transfers {
            crate::support::push_field(&mut bytes, claim.identity.as_str(), "drain.plan")?;
        }
    }
    crate::support::content_identity(&bytes)
}
