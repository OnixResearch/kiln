use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::guest_move::GuestCompatibilityProfile;
use crate::scheduling::FleetDisruptionBudget;
use crate::types::ContentId;

use super::{
    BareMetalAgentWorkload, ClaimHostTransferRequest, DrainPeer, DrainPolicyBounds,
    EvacuationVerification, HostClaimRef, HostDrainOutcome, HostDrainReconcileObservation,
    HostDrainRequest, HostDrainState, HostDrainStepKind, HostDrainStepObservation,
    HostDrainStepStatus, MovableGuestWorkload, PinnedWorkload, RaftGroupTransferReceipt,
    RaftGroupView, RaftLeaderReceipt, RaftVoterView, RebalanceAction, plan_claim_host_transfer,
    plan_host_drain, raft_quorum_size,
};

fn cid(seed: &str) -> ContentId {
    crate::support::content_identity(seed.as_bytes()).unwrap_or_else(|_| unreachable!())
}

fn guest_profile() -> GuestCompatibilityProfile {
    GuestCompatibilityProfile {
        vmm_version: String::from("41.0"),
        vmm_binary: cid("vmm-bin"),
        kernel: cid("kernel"),
        initrd: cid("initrd"),
        cpu_profile: cid("cpu"),
        memory_backing: cid("mem"),
        devices: cid("dev"),
        vcpus: 4,
        memory_mib: 4096,
    }
}

fn base_request() -> HostDrainRequest {
    HostDrainRequest {
        host: String::from("aspen1"),
        reason: String::from("nixos-kernel-upgrade"),
        now_ms: 10_000,
        bounds: DrainPolicyBounds::default(),
        raft_groups: vec![
            RaftGroupView {
                group_name: String::from("kiln-fleet"),
                voters: vec![
                    RaftVoterView {
                        host: String::from("aspen1"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                    RaftVoterView {
                        host: String::from("aspen2"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 4,
                    },
                    RaftVoterView {
                        host: String::from("aspen3"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 1,
                    },
                ],
                current_leader: Some(String::from("aspen1")),
                preferred_leader: None,
            },
            RaftGroupView {
                group_name: String::from("celld"),
                voters: vec![
                    RaftVoterView {
                        host: String::from("aspen1"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                    RaftVoterView {
                        host: String::from("aspen2"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                    RaftVoterView {
                        host: String::from("aspen3"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 2,
                    },
                ],
                current_leader: Some(String::from("aspen2")),
                preferred_leader: None,
            },
        ],
        disruption_budgets: vec![FleetDisruptionBudget {
            name: String::from("aspen-quorum"),
            hosts: vec![
                String::from("aspen1"),
                String::from("aspen2"),
                String::from("aspen3"),
            ],
            max_unavailable: 1,
        }],
        already_unavailable_hosts: BTreeSet::new(),
        queued_reservations: 2,
        movable_guests: vec![MovableGuestWorkload {
            attempt: cid("attempt-1"),
            session: cid("session-1"),
            vm: cid("vm-1"),
            fence: 7,
            placement_version: 3,
            profile: guest_profile(),
        }],
        pinned_workloads: Vec::new(),
        bare_metal_agents: vec![BareMetalAgentWorkload {
            session: cid("rex-session-1"),
            agent_label: String::from("rex-coder-1"),
            active_claims: vec![HostClaimRef {
                claim_id: cid("claim-1"),
                holder_host: String::from("aspen1"),
                current_fence: 42,
                scopes: vec![String::from("crates/kiln-fleet-core")],
            }],
        }],
        peers: vec![
            DrainPeer {
                host: String::from("aspen2"),
                healthy: true,
                draining: false,
                accepts_agents: true,
                disk_ready: true,
                free_guest_slots: 2,
                supported_guest_profiles: vec![guest_profile()],
            },
            DrainPeer {
                host: String::from("aspen3"),
                healthy: true,
                draining: false,
                accepts_agents: true,
                disk_ready: true,
                free_guest_slots: 1,
                supported_guest_profiles: vec![guest_profile()],
            },
        ],
        allow_pinned_stop: false,
    }
}

fn drive_to_ready(state: &mut HostDrainState) {
    let mut now = state.plan.created_at_ms;
    assert_eq!(state.next_step(), Some(HostDrainStepKind::CordonHost));
    let effect = state
        .begin_step(HostDrainStepKind::CordonHost, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(effect.attempt_number, 1);
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed {
                evidence: cid("ev-cordon"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    now = now.saturating_add(1_000);
    assert_eq!(
        state.next_step(),
        Some(HostDrainStepKind::TransferRaftLeader)
    );
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("ev-raft"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    for (kind, tag) in [
        (HostDrainStepKind::DrainReservations, "ev-reservations"),
        (HostDrainStepKind::EvacuateGuests, "ev-guests"),
        (HostDrainStepKind::MigrateAgents, "ev-agents"),
    ] {
        now = now.saturating_add(1_000);
        assert_eq!(state.next_step(), Some(kind));
        state
            .begin_step(kind, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        state
            .observe_step(
                kind,
                HostDrainStepObservation::Confirmed { evidence: cid(tag) },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
    }

    now = now.saturating_add(1_000);
    assert_eq!(state.next_step(), Some(HostDrainStepKind::VerifyEvacuation));
    state
        .begin_step(HostDrainStepKind::VerifyEvacuation, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_evacuation_verification(EvacuationVerification {
            evidence: cid("ev-doctor"),
            host_cordoned: true,
            active_raft_leaders: 0,
            queued_reservations: 0,
            running_guests: 0,
            active_agents: 0,
            host_bound_claims: 0,
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
}

// r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.core.evaluate]
// r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.verification.run]
#[test]
fn full_evacuation_ready_for_maintenance_and_resume_rebalance() {
    let req = base_request();
    let plan = plan_host_drain(&req).unwrap_or_else(|e| unreachable!("{e:?}"));
    // Deterministic identity for equivalent inputs.
    assert_eq!(
        plan.identity,
        plan_host_drain(&req)
            .unwrap_or_else(|e| unreachable!("{e:?}"))
            .identity
    );

    // Preferred leader picks lowest-lag healthy voter (`aspen3`, lag 1 < `aspen2`, lag 4).
    assert_eq!(plan.raft_transfers.len(), 1);
    let raft_transfer = plan.raft_transfers.first().unwrap_or_else(|| unreachable!());
    assert_eq!(raft_transfer.group_name, "kiln-fleet");
    assert_eq!(raft_transfer.target_leader, "aspen3");
    assert_eq!(raft_transfer.quorum_size, 2);
    assert_eq!(raft_transfer.remaining_healthy_voters, 2);

    // Movable guest placed on first compatible peer (`aspen2`), placement bumped 3 -> 4.
    assert_eq!(plan.guest_evacuations.len(), 1);
    let guest_evac = plan
        .guest_evacuations
        .first()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(guest_evac.destination_host, "aspen2");
    assert_eq!(guest_evac.target_placement_version, 4);

    // Bare-metal agent migrated with atomic claim host transfer under fence 42 -> 43.
    assert_eq!(plan.agent_migrations.len(), 1);
    let agent_mig = plan
        .agent_migrations
        .first()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(agent_mig.destination_host, "aspen2");
    assert_eq!(agent_mig.claim_transfers.len(), 1);
    let transfer = agent_mig
        .claim_transfers
        .first()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(transfer.source_host, "aspen1");
    assert_eq!(transfer.destination_host, "aspen2");
    assert_eq!(transfer.previous_fence, 42);
    assert_eq!(transfer.next_fence, 43);
    assert_eq!(
        transfer.preserved_scopes,
        vec![String::from("crates/kiln-fleet-core")]
    );

    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    assert!(!state.is_ready_for_maintenance());
    assert!(!state.source_retire_permitted());

    drive_to_ready(&mut state);
    assert_eq!(state.outcome, HostDrainOutcome::ReadyForMaintenance);
    assert!(state.is_ready_for_maintenance());
    assert!(state.source_retire_permitted());
    assert_eq!(state.next_step(), None);

    // Degraded host refuses resume.
    let err = state
        .resume_and_rebalance(50_000, true)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "machine_degraded");
    assert_eq!(state.outcome, HostDrainOutcome::ReadyForMaintenance);

    // Healthy host resumes and emits uncordon + Raft restore + guest rebalance actions.
    let resume = state
        .resume_and_rebalance(55_000, false)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::Resumed);
    assert_eq!(
        resume.actions,
        vec![
            RebalanceAction::UncordonHost {
                host: String::from("aspen1"),
            },
            RebalanceAction::RestorePreferredRaftLeader {
                group_name: String::from("kiln-fleet"),
                target_host: String::from("aspen1"),
            },
            RebalanceAction::RebalanceGuest {
                attempt: cid("attempt-1"),
                from_host: String::from("aspen2"),
                to_host: String::from("aspen1"),
            },
        ]
    );

    // JSON round-trip preserves state cleanly.
    let serialized = serde_json::to_string(&state).unwrap_or_else(|e| unreachable!("{e:?}"));
    let round_tripped: HostDrainState =
        serde_json::from_str(&serialized).unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(round_tripped, state);
}

#[test]
fn quorum_loss_refuses_drain_fail_closed() {
    assert_eq!(raft_quorum_size(0), None);
    assert_eq!(raft_quorum_size(1), Some(1));
    assert_eq!(raft_quorum_size(2), Some(2));
    assert_eq!(raft_quorum_size(3), Some(2));
    assert_eq!(raft_quorum_size(5), Some(3));

    // 3-voter cluster with aspen2 already unhealthy: removing aspen1 leaves 1 < 2 -> refused.
    let mut req = base_request();
    if let Some(group) = req.raft_groups.first_mut()
        && let Some(voter) = group.voters.get_mut(1)
    {
        voter.healthy = false;
    }
    let err = plan_host_drain(&req).err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_quorum_loss");

    // Single-voter cluster: removing the sole voter leaves 0 < 1 -> refused.
    let mut single = base_request();
    single.raft_groups = vec![RaftGroupView {
        group_name: String::from("solo"),
        voters: vec![RaftVoterView {
            host: String::from("aspen1"),
            healthy: true,
            eligible_leader: true,
            lag_entries: 0,
        }],
        current_leader: Some(String::from("aspen1")),
        preferred_leader: None,
    }];
    let err = plan_host_drain(&single)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_quorum_loss");
}

#[test]
fn disruption_budget_violation_refuses_drain() {
    let mut req = base_request();
    req.already_unavailable_hosts.insert(String::from("aspen2"));
    let err = plan_host_drain(&req).err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_disruption_budget");
}

#[test]
fn preferred_leader_transfer_preconditions_fail_closed() {
    // Leader host with no eligible healthy peer cannot plan drain.
    let mut no_leader_peer = base_request();
    if let Some(group) = no_leader_peer.raft_groups.first_mut() {
        for voter in group.voters.iter_mut().skip(1) {
            voter.eligible_leader = false;
        }
    }
    let err = plan_host_drain(&no_leader_peer)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_no_eligible_leader");

    // Explicit preferred leader pointing back at draining host is refused.
    let mut self_pref = base_request();
    if let Some(group) = self_pref.raft_groups.first_mut() {
        group.preferred_leader = Some(String::from("aspen1"));
    }
    let err = plan_host_drain(&self_pref)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_no_eligible_leader");

    // Cannot bypass observe_raft_transfer with generic Confirmed observation.
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed {
                evidence: cid("cordon"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, 11_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    let err = state
        .observe_step(
            HostDrainStepKind::TransferRaftLeader,
            HostDrainStepObservation::Confirmed {
                evidence: cid("fake-raft"),
            },
        )
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_missing_raft_receipt");

    // Receipt still naming draining host as leader fails closed.
    let err = state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("still-leader"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen1"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_leader_still_on_host");

    // Receipt with unhealthy peer leader or lost quorum fails closed.
    let err = state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("bad-quorum"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 1,
            }],
        })
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_quorum_loss");
}

#[test]
fn uncertain_guest_move_blocks_advancement_and_never_permits_source_retirement() {
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));

    state
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed {
                evidence: cid("cordon"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, 11_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("raft"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::DrainReservations, 12_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::DrainReservations,
            HostDrainStepObservation::Confirmed {
                evidence: cid("res"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    // EvacuateGuests loses reply -> Uncertain!
    state
        .begin_step(HostDrainStepKind::EvacuateGuests, 13_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::EvacuateGuests,
            HostDrainStepObservation::LostReply {
                cause: String::from("checkpoint transfer ack lost"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    assert_eq!(state.outcome, HostDrainOutcome::Uncertain);
    assert!(state.has_uncertain_step());
    assert!(!state.is_ready_for_maintenance());
    assert!(!state.source_retire_permitted());
    assert_eq!(state.next_step(), None);

    // Downstream steps and resume are strictly blocked while Uncertain.
    let err = state
        .begin_step(HostDrainStepKind::MigrateAgents, 14_000)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_uncertain");
    let err = state
        .resume_and_rebalance(15_000, false)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_not_ready_for_resume");

    // Reconciling as Failed aborts fail-closed and never permits source retirement.
    state
        .reconcile_step(
            HostDrainStepKind::EvacuateGuests,
            HostDrainReconcileObservation::Failed {
                cause: String::from("guest still paused on source; destination restore absent"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::Aborted);
    assert!(!state.source_retire_permitted());
    assert_eq!(state.next_step(), None);
}

#[test]
fn uncertain_raft_transfer_can_reconcile_only_via_verified_receipt() {
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed {
                evidence: cid("cordon"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, 11_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::TransferRaftLeader,
            HostDrainStepObservation::LostReply {
                cause: String::from("raft stepdown rpc timed out"),
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::Uncertain);

    // Generic reconcile_step cannot mark TransferRaftLeader Observed without a RaftLeaderReceipt.
    let err = state
        .reconcile_step(
            HostDrainStepKind::TransferRaftLeader,
            HostDrainReconcileObservation::Observed {
                evidence: cid("bypass"),
            },
        )
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_missing_raft_receipt");

    // Verified RaftLeaderReceipt reconciles the uncertain step and unlocks DrainReservations.
    state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("raft-reconciled"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::InProgress);
    assert_eq!(state.next_step(), Some(HostDrainStepKind::DrainReservations));
}

#[test]
fn pinned_workloads_refuse_unless_allow_pinned_stop_is_set() {
    let mut req = base_request();
    req.pinned_workloads.push(PinnedWorkload {
        workload_id: cid("tt-job-1"),
        label: String::from("tt-inference-0"),
        accelerator: String::from("tenstorrent-p150x2"),
    });

    let err = plan_host_drain(&req).err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_pinned_workload");

    req.allow_pinned_stop = true;
    let plan = plan_host_drain(&req).unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(plan.pinned_stops.len(), 1);
    assert_eq!(
        plan.pinned_stops.first().map(|p| p.accelerator.as_str()),
        Some("tenstorrent-p150x2")
    );
}

#[test]
fn claim_host_transfer_enforces_atomic_fence_bump_and_rejects_invalid_targets() {
    let valid = ClaimHostTransferRequest {
        claim: HostClaimRef {
            claim_id: cid("claim-a"),
            holder_host: String::from("aspen1"),
            current_fence: 10,
            scopes: vec![
                String::from("crates/kiln-microvm"),
                String::from("crates/kiln-fleet-core"),
            ],
        },
        session: cid("sess-a"),
        source_host: String::from("aspen1"),
        destination_host: String::from("aspen2"),
        destination_healthy: true,
        destination_draining: false,
    };
    let plan = plan_claim_host_transfer(&valid).unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(plan.previous_fence, 10);
    assert_eq!(plan.next_fence, 11);
    // Scopes are preserved and canonically sorted.
    assert_eq!(
        plan.preserved_scopes,
        vec![
            String::from("crates/kiln-fleet-core"),
            String::from("crates/kiln-microvm"),
        ]
    );

    // Same host refused.
    let mut same = valid.clone();
    same.destination_host = String::from("aspen1");
    assert_eq!(
        plan_claim_host_transfer(&same)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "claim_transfer_same_host"
    );

    // Draining destination refused.
    let mut draining = valid.clone();
    draining.destination_draining = true;
    assert_eq!(
        plan_claim_host_transfer(&draining)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "claim_transfer_destination_unhealthy"
    );

    // Holder mismatch refused.
    let mut mismatch = valid.clone();
    mismatch.claim.holder_host = String::from("aspen3");
    assert_eq!(
        plan_claim_host_transfer(&mismatch)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "claim_transfer_holder_mismatch"
    );

    // Zero fence and empty scopes refused.
    let mut zero_fence = valid.clone();
    zero_fence.claim.current_fence = 0;
    assert_eq!(
        plan_claim_host_transfer(&zero_fence)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "claim_transfer_invalid_fence"
    );

    let mut empty_scopes = valid;
    empty_scopes.claim.scopes.clear();
    assert_eq!(
        plan_claim_host_transfer(&empty_scopes)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "claim_transfer_scopes"
    );
}

#[test]
fn bounded_retries_and_timeouts_fail_closed() {
    let mut req = base_request();
    req.bounds = DrainPolicyBounds {
        max_step_retries: 2,
        step_timeout_ms: 5_000,
        drain_timeout_ms: 20_000,
    };
    let plan = plan_host_drain(&req).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan.clone()).unwrap_or_else(|e| unreachable!("{e:?}"));

    // Attempt 1 fails retryably -> returns to Pending.
    state
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Failed {
                cause: String::from("transient rpc timeout"),
                retryable: true,
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(
        state.step(HostDrainStepKind::CordonHost).map(|s| s.status),
        Some(HostDrainStepStatus::Pending)
    );

    // Attempt 2 fails retryably -> hits max_step_retries (2) -> Failed & Aborted!
    state
        .begin_step(HostDrainStepKind::CordonHost, 11_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Failed {
                cause: String::from("still failing"),
                retryable: true,
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::Aborted);
    assert_eq!(
        state.step(HostDrainStepKind::CordonHost).map(|s| s.status),
        Some(HostDrainStepStatus::Failed)
    );

    // Step timeout transitions in-flight step to Uncertain; drain deadline transitions to TimedOut.
    let mut timed = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    timed
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(timed.check_timeouts(15_000), HostDrainOutcome::Uncertain);
    assert_eq!(
        timed.step(HostDrainStepKind::CordonHost).map(|s| s.status),
        Some(HostDrainStepStatus::Uncertain)
    );
    assert_eq!(timed.check_timeouts(30_000), HostDrainOutcome::TimedOut);
    assert!(!timed.source_retire_permitted());
}

#[test]
fn non_empty_evacuation_verification_aborts_fail_closed() {
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));

    let mut now = 10_000;
    state
        .begin_step(HostDrainStepKind::CordonHost, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed { evidence: cid("1") },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    now = now.saturating_add(1_000);
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("2"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    for kind in [
        HostDrainStepKind::DrainReservations,
        HostDrainStepKind::EvacuateGuests,
        HostDrainStepKind::MigrateAgents,
    ] {
        now = now.saturating_add(1_000);
        state
            .begin_step(kind, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        state
            .observe_step(
                kind,
                HostDrainStepObservation::Confirmed { evidence: cid("3") },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
    }
    now = now.saturating_add(1_000);
    state
        .begin_step(HostDrainStepKind::VerifyEvacuation, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    let err = state
        .observe_evacuation_verification(EvacuationVerification {
            evidence: cid("doctor-dirty"),
            host_cordoned: true,
            active_raft_leaders: 0,
            queued_reservations: 0,
            running_guests: 0,
            active_agents: 0,
            host_bound_claims: 1,
        })
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_not_empty");
    assert_eq!(state.outcome, HostDrainOutcome::Aborted);
    assert!(!state.is_ready_for_maintenance());
    assert!(!state.source_retire_permitted());
}

#[test]
fn spoofed_smaller_raft_quorum_receipt_is_rejected_against_planned_quorum() {
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::CordonHost, 10_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed { evidence: cid("1") },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, 11_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    // Planned quorum_size is 2 (3 voters); spoofed receipt claiming quorum_size: 1 with 1 healthy voter MUST fail closed.
    let err = state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("spoof-quorum"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 1,
                remaining_healthy_voters: 1,
            }],
        })
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "host_drain_quorum_loss");
}

#[test]
fn verify_evacuation_uncertain_reconciles_to_ready_for_maintenance_and_bounds_utf8_diagnostic() {
    let plan = plan_host_drain(&base_request()).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut state = HostDrainState::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut now = 10_000u64;
    state
        .begin_step(HostDrainStepKind::CordonHost, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_step(
            HostDrainStepKind::CordonHost,
            HostDrainStepObservation::Confirmed { evidence: cid("1") },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    now = now.saturating_add(1_000);
    state
        .begin_step(HostDrainStepKind::TransferRaftLeader, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    state
        .observe_raft_transfer(RaftLeaderReceipt {
            evidence: cid("2"),
            groups: vec![RaftGroupTransferReceipt {
                group_name: String::from("kiln-fleet"),
                observed_leader: String::from("aspen3"),
                leader_healthy: true,
                quorum_size: 2,
                remaining_healthy_voters: 2,
            }],
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    for kind in [
        HostDrainStepKind::DrainReservations,
        HostDrainStepKind::EvacuateGuests,
        HostDrainStepKind::MigrateAgents,
    ] {
        now = now.saturating_add(1_000);
        state
            .begin_step(kind, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        state
            .observe_step(
                kind,
                HostDrainStepObservation::Confirmed { evidence: cid("3") },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
    }
    now = now.saturating_add(1_000);
    state
        .begin_step(HostDrainStepKind::VerifyEvacuation, now)
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    // Lost reply with multibyte UTF-8 cause transitions VerifyEvacuation to Uncertain and bounds diagnostic bytes.
    let multibyte = "é".repeat(super::MAX_HOST_DRAIN_DIAGNOSTIC_BYTES);
    state
        .observe_step(
            HostDrainStepKind::VerifyEvacuation,
            HostDrainStepObservation::LostReply { cause: multibyte },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::Uncertain);
    let diag = state
        .step(HostDrainStepKind::VerifyEvacuation)
        .and_then(|s| s.diagnostic.as_deref())
        .unwrap_or_else(|| unreachable!());
    assert!(diag.len() <= super::MAX_HOST_DRAIN_DIAGNOSTIC_BYTES);

    // Reconciling via observe_evacuation_verification succeeds cleanly when clean evidence arrives.
    state
        .observe_evacuation_verification(EvacuationVerification {
            evidence: cid("doctor-clean-reconciled"),
            host_cordoned: true,
            active_raft_leaders: 0,
            queued_reservations: 0,
            running_guests: 0,
            active_agents: 0,
            host_bound_claims: 0,
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(state.outcome, HostDrainOutcome::ReadyForMaintenance);
    assert!(state.is_ready_for_maintenance());
}
