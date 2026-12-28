//! `#![no_std]` + `alloc` zero-downtime host drain orchestrator.
//!
//! Composes the deterministic host-drain planner/state machine ([`crate::drain`])
//! with atomic Kiln claim `holder.host` migration ([`crate::claims::transfer`])
//! and `FleetDisruptionBudget` enforcement (`kiln_disruption_budgets`).
//!
//! Fail-closed invariants:
//! - Never breaches `FleetDisruptionBudget` or Raft quorum.
//! - Never advances past an `Uncertain` guest-move or Raft handoff step.
//! - Refuses hardware-pinned workloads unless `allow_pinned_stop` is explicitly set.
//! - Transfers live bare-metal agent claims atomically under strictly monotonic
//!   fencing tokens without releasing scope fences.
//! - Cross-checks `VerifyEvacuation` against live `FleetClaimRegistry` state so
//!   zero host-bound active claims remain before permitting deploy/reboot.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::types::{ContentId, CoreResult};
use crate::vault::leases::{
    ClaimHostTransferCommand, ClaimHostTransferOutcome, FleetClaimRegistry,
    transfer_claim_hosts_batch,
};

pub use crate::drain::{
    BareMetalAgentWorkload, CLAIM_HOST_TRANSFER_SCHEMA, ClaimHostTransferPlan,
    ClaimHostTransferRequest, DEFAULT_MAX_STEP_RETRIES, DEFAULT_STEP_TIMEOUT_MS, DrainPeer,
    DrainPolicyBounds, EvacuationVerification, HOST_DRAIN_PLAN_SCHEMA, HOST_DRAIN_STEP_SCHEMA,
    HOST_RESUME_PLAN_SCHEMA, HostClaimRef, HostDrainEffect, HostDrainOutcome, HostDrainPlan,
    HostDrainReconcileObservation, HostDrainRequest, HostDrainState, HostDrainStepKind,
    HostDrainStepObservation, HostDrainStepStatus, MAX_ALLOWED_STEP_RETRIES, MAX_DRAIN_TIMEOUT_MS,
    MAX_STEP_TIMEOUT_MS, MIN_STEP_TIMEOUT_MS, MovableGuestWorkload, PinnedWorkload,
    PlannedAgentMigration, PlannedDrainStep, PlannedGuestEvacuation, PlannedPinnedStop,
    PlannedRaftTransfer, RaftGroupTransferReceipt, RaftGroupView, RaftLeaderReceipt, RaftVoterView,
    RebalanceAction, ResumeRebalancePlan, plan_claim_host_transfer, plan_host_drain,
    plan_host_resume, raft_quorum_size,
};

/// Schema identifier for deterministic `--dry-run --json` host drain summaries.
pub const HOST_DRAIN_DRY_RUN_SCHEMA: &str = "kiln.host-drain-dry-run.v1";

/// Schema identifier for deterministic host drain orchestration receipts.
pub const HOST_DRAIN_ORCHESTRATION_RECEIPT_SCHEMA: &str =
    "kiln.host-drain-orchestration-receipt.v1";

/// Structured `--dry-run` summary emitted for a validated [`HostDrainPlan`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainDryRunSummary {
    pub schema: String,
    pub plan_identity: ContentId,
    pub host: String,
    pub reason: String,
    pub created_at_ms: u64,
    pub drain_deadline_ms: u64,
    pub queued_reservations: u32,
    pub raft_transfer_count: usize,
    pub guest_evacuation_count: usize,
    pub pinned_stop_count: usize,
    pub agent_migration_count: usize,
    pub claim_transfer_count: usize,
    pub ordered_stages: Vec<String>,
    pub raft_transfers: Vec<PlannedRaftTransfer>,
    pub guest_evacuations: Vec<PlannedGuestEvacuation>,
    pub pinned_stops: Vec<PlannedPinnedStop>,
    pub agent_migrations: Vec<PlannedAgentMigration>,
}

/// Summary of one stage's observed status inside a [`DrainOrchestrationReceipt`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainStageReceipt {
    pub stage: HostDrainStepKind,
    pub status: HostDrainStepStatus,
    pub attempts: u32,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub evidence: Option<ContentId>,
}

/// Summary of one applied atomic claim `holder.host` transfer inside a [`DrainOrchestrationReceipt`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedClaimHostTransfer {
    pub claim_identity: ContentId,
    pub previous_host: String,
    pub destination_host: String,
    pub previous_fence: u64,
    pub new_fence: u64,
}

/// Deterministic, content-addressed receipt capturing the full state of a
/// zero-downtime host drain orchestration.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainOrchestrationReceipt {
    pub schema: String,
    pub receipt_identity: ContentId,
    pub plan_identity: ContentId,
    pub host: String,
    pub outcome: HostDrainOutcome,
    pub ready_for_maintenance: bool,
    pub source_retire_permitted: bool,
    pub stages: Vec<DrainStageReceipt>,
    pub applied_claim_transfers: Vec<AppliedClaimHostTransfer>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub resume_plan_identity: Option<ContentId>,
}

/// Stateful pure orchestrator binding [`HostDrainState`] to atomic
/// [`FleetClaimRegistry`] host transfers and verification cross-checks.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainOrchestrator {
    pub state: HostDrainState,
    #[serde(default = "crate::support::vec")]
    pub applied_claim_transfers: Vec<AppliedClaimHostTransfer>,
}

/// Build a deterministic [`DrainDryRunSummary`] from a validated [`HostDrainPlan`].
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.core]
#[must_use]
pub fn summarize_drain_plan(plan: &HostDrainPlan) -> DrainDryRunSummary {
    let claim_transfer_count = plan.agent_migrations.iter().fold(0usize, |acc, mig| {
        acc.saturating_add(mig.claim_transfers.len())
    });
    let ordered_stages = plan
        .steps
        .iter()
        .map(|step| step.kind.as_str().to_string())
        .collect();
    DrainDryRunSummary {
        schema: HOST_DRAIN_DRY_RUN_SCHEMA.to_string(),
        plan_identity: plan.identity.clone(),
        host: plan.host.clone(),
        reason: plan.reason.clone(),
        created_at_ms: plan.created_at_ms,
        drain_deadline_ms: plan.drain_deadline_ms,
        queued_reservations: plan.queued_reservations,
        raft_transfer_count: plan.raft_transfers.len(),
        guest_evacuation_count: plan.guest_evacuations.len(),
        pinned_stop_count: plan.pinned_stops.len(),
        agent_migration_count: plan.agent_migrations.len(),
        claim_transfer_count,
        ordered_stages,
        raft_transfers: plan.raft_transfers.clone(),
        guest_evacuations: plan.guest_evacuations.clone(),
        pinned_stops: plan.pinned_stops.clone(),
        agent_migrations: plan.agent_migrations.clone(),
    }
}

/// Count live Kiln claims in `registry` currently bound to `holder.host == host`.
#[must_use]
pub fn count_host_bound_claims(registry: &FleetClaimRegistry, host: &str, now_ms: u64) -> u32 {
    registry
        .live(now_ms)
        .filter(|claim| claim.holder.host == host)
        .fold(0u32, |acc, _| acc.saturating_add(1))
}

impl DrainOrchestrator {
    /// Plan a zero-downtime host drain and initialize the orchestrator state machine.
    ///
    /// # Errors
    /// Fails closed on any planning refusal (disruption budget breach, Raft quorum loss,
    /// hardware-pinned workload without `allow_pinned_stop`, missing compatible peer, etc.).
    pub fn plan_and_start(request: &HostDrainRequest) -> CoreResult<Self> {
        let plan = plan_host_drain(request)?;
        let state = HostDrainState::new(plan)?;
        Ok(Self {
            state,
            applied_claim_transfers: Vec::new(),
        })
    }

    /// Wrap an existing validated [`HostDrainState`].
    #[must_use]
    pub const fn from_state(state: HostDrainState) -> Self {
        Self {
            state,
            applied_claim_transfers: Vec::new(),
        }
    }

    /// Execute all planned atomic Kiln claim `holder.host` transfers for migrating
    /// bare-metal agents against `registry`.
    ///
    /// Must only be called while [`HostDrainStepKind::MigrateAgents`] is in-flight
    /// (`Requested`), after prior stages (`CordonHost`, `TransferRaftLeader`,
    /// `DrainReservations`, `EvacuateGuests`) are cleanly `Observed` and zero steps
    /// are `Uncertain`.
    ///
    /// All-or-nothing: if any claim transfer fails (stale fence, revoked/expired claim,
    /// wrong holder host), returns an error and leaves both `registry` and `self`
    /// unmodified.
    ///
    /// # Errors
    /// Fails closed on invalid drain phase, uncertain prior step, duplicate transfer
    /// replay, or any refusal from [`transfer_claim_hosts_batch`].
    pub fn execute_agent_claim_transfers(
        &mut self,
        registry: &FleetClaimRegistry,
        now_ms: u64,
    ) -> CoreResult<(FleetClaimRegistry, Vec<ClaimHostTransferOutcome>)> {
        if self.state.has_uncertain_step() || self.state.outcome == HostDrainOutcome::Uncertain {
            return Err(crate::support::refusal(
                "host_drain_uncertain",
                "drain.migrate_agents",
                "cannot transfer claim hosts while any drain step is uncertain",
            ));
        }
        if matches!(
            self.state.outcome,
            HostDrainOutcome::ReadyForMaintenance
                | HostDrainOutcome::Resumed
                | HostDrainOutcome::Aborted
                | HostDrainOutcome::TimedOut
        ) {
            return Err(crate::support::refusal(
                "host_drain_halted",
                "drain.migrate_agents",
                "cannot transfer claim hosts on a halted or completed drain",
            ));
        }
        let migrate_status = self
            .state
            .step(HostDrainStepKind::MigrateAgents)
            .map(|step| step.status);
        if migrate_status != Some(HostDrainStepStatus::Requested) {
            return Err(crate::support::refusal(
                "host_drain_step_phase",
                "drain.migrate_agents",
                "MigrateAgents step must be Requested before executing atomic claim host transfers",
            ));
        }
        if !self.applied_claim_transfers.is_empty() {
            return Err(crate::support::refusal(
                "host_drain_claim_transfer_replay",
                "drain.migrate_agents",
                "agent claim host transfers have already been applied for this drain plan",
            ));
        }

        let mut commands = Vec::new();
        for migration in &self.state.plan.agent_migrations {
            for planned in &migration.claim_transfers {
                commands.push(ClaimHostTransferCommand {
                    identity: planned.claim_id.clone(),
                    fence: planned.previous_fence,
                    source_host: planned.source_host.clone(),
                    destination_host: planned.destination_host.clone(),
                    new_holder_pid: None,
                    new_rex_block_id: None,
                });
            }
        }

        let (next_registry, outcomes) = transfer_claim_hosts_batch(registry, &commands, now_ms)?;
        for outcome in &outcomes {
            self.applied_claim_transfers.push(AppliedClaimHostTransfer {
                claim_identity: outcome.claim.identity.clone(),
                previous_host: outcome.previous_host.clone(),
                destination_host: outcome.destination_host.clone(),
                previous_fence: outcome.previous_fence,
                new_fence: outcome.new_fence,
            });
        }
        Ok((next_registry, outcomes))
    }

    /// Cross-check a `kiln doctor host` [`EvacuationVerification`] against the
    /// authoritative [`FleetClaimRegistry`] before admitting [`HostDrainOutcome::ReadyForMaintenance`].
    ///
    /// Fails closed if live claims remain bound to `self.state.plan.host`, even if
    /// the caller's verification report optimistically claimed `host_bound_claims == 0`.
    ///
    /// # Errors
    /// Returns any refusal from [`HostDrainState::observe_evacuation_verification`]
    /// (including `host_drain_not_empty` when residual host-bound claims exist).
    pub fn verify_evacuation_with_registry(
        &mut self,
        registry: &FleetClaimRegistry,
        now_ms: u64,
        mut verification: EvacuationVerification,
    ) -> CoreResult<()> {
        let authoritative_claims = count_host_bound_claims(registry, &self.state.plan.host, now_ms);
        verification.host_bound_claims = verification.host_bound_claims.max(authoritative_claims);
        self.state.observe_evacuation_verification(verification)
    }

    /// Derive a deterministic, content-addressed [`DrainOrchestrationReceipt`].
    ///
    /// # Errors
    /// Refuses if canonical identity hashing fails.
    pub fn orchestration_receipt(&self) -> CoreResult<DrainOrchestrationReceipt> {
        let stages: Vec<DrainStageReceipt> = self
            .state
            .plan
            .steps
            .iter()
            .map(|step| DrainStageReceipt {
                stage: step.kind,
                status: step.status,
                attempts: step.attempts,
                evidence: step.evidence.clone(),
            })
            .collect();
        let ready = self.state.is_ready_for_maintenance();
        let retire = self.state.source_retire_permitted();
        let resume_plan_identity = self.state.resume_plan.as_ref().map(|r| r.identity.clone());

        let mut bytes = Vec::new();
        crate::support::push_field(
            &mut bytes,
            HOST_DRAIN_ORCHESTRATION_RECEIPT_SCHEMA,
            "drain.receipt",
        )?;
        crate::support::push_field(
            &mut bytes,
            self.state.plan.identity.as_str(),
            "drain.receipt",
        )?;
        crate::support::push_field(&mut bytes, &self.state.plan.host, "drain.receipt")?;
        bytes.push(u8::from(ready));
        bytes.push(u8::from(retire));
        for stage in &stages {
            crate::support::push_field(&mut bytes, stage.stage.as_str(), "drain.receipt")?;
            bytes.extend_from_slice(&stage.attempts.to_be_bytes());
            if let Some(ev) = &stage.evidence {
                crate::support::push_field(&mut bytes, ev.as_str(), "drain.receipt")?;
            }
        }
        for xfer in &self.applied_claim_transfers {
            crate::support::push_field(&mut bytes, xfer.claim_identity.as_str(), "drain.receipt")?;
            crate::support::push_field(&mut bytes, &xfer.previous_host, "drain.receipt")?;
            crate::support::push_field(&mut bytes, &xfer.destination_host, "drain.receipt")?;
            bytes.extend_from_slice(&xfer.previous_fence.to_be_bytes());
            bytes.extend_from_slice(&xfer.new_fence.to_be_bytes());
        }
        if let Some(ref resume_id) = resume_plan_identity {
            crate::support::push_field(&mut bytes, resume_id.as_str(), "drain.receipt")?;
        }
        let receipt_identity = crate::support::content_identity(&bytes)?;

        Ok(DrainOrchestrationReceipt {
            schema: HOST_DRAIN_ORCHESTRATION_RECEIPT_SCHEMA.to_string(),
            receipt_identity,
            plan_identity: self.state.plan.identity.clone(),
            host: self.state.plan.host.clone(),
            outcome: self.state.outcome,
            ready_for_maintenance: ready,
            source_retire_permitted: retire,
            stages,
            applied_claim_transfers: self.applied_claim_transfers.clone(),
            resume_plan_identity,
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeSet;
    use alloc::string::String;
    use alloc::vec;

    use crate::guest_move::GuestCompatibilityProfile;
    use crate::scheduling::FleetDisruptionBudget;
    use crate::vault::leases::{
        ClaimCommand, ClaimContext, ClaimOutcome, DEFAULT_CLAIM_LEASE_MS, FleetAgent, decide,
    };

    use super::*;

    fn cid(seed: &str) -> ContentId {
        crate::support::content_identity(seed.as_bytes()).unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    fn profile() -> GuestCompatibilityProfile {
        GuestCompatibilityProfile {
            vmm_version: String::from("41.0"),
            vmm_binary: cid("orch-vmm"),
            kernel: cid("orch-kernel"),
            initrd: cid("orch-initrd"),
            cpu_profile: cid("orch-cpu"),
            memory_backing: cid("orch-mem"),
            devices: cid("orch-dev"),
            vcpus: 4,
            memory_mib: 4096,
        }
    }

    fn seed_registry(now_ms: u64) -> (FleetClaimRegistry, crate::vault::leases::FleetClaim) {
        let scope = crate::scope::parse_scope_text("OnixResearch/kiln crates/kiln-fleet-core")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let ctx = ClaimContext {
            now_ms,
            attempts: &[],
            foreign: &[],
            coordinator: "britton-desktop",
        };
        let (reg, out, _) = decide(
            &FleetClaimRegistry::default(),
            ClaimCommand::Acquire {
                scope,
                holder: FleetAgent {
                    tool: String::from("rex"),
                    host: String::from("aspen1"),
                    session: String::from("rex-sess-1"),
                },
                purpose: String::from("active coding work"),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            &ctx,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        let ClaimOutcome::Granted(claim) = out else {
            unreachable!("expected Granted");
        };
        (reg, claim)
    }

    fn request_for_claim(
        claim: &crate::vault::leases::FleetClaim,
        now_ms: u64,
    ) -> HostDrainRequest {
        HostDrainRequest {
            host: String::from("aspen1"),
            reason: String::from("scheduled-nixos-deploy"),
            now_ms,
            bounds: DrainPolicyBounds::default(),
            raft_groups: vec![RaftGroupView {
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
                        lag_entries: 2,
                    },
                    RaftVoterView {
                        host: String::from("aspen3"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                ],
                current_leader: Some(String::from("aspen1")),
                preferred_leader: None,
            }],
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
            queued_reservations: 1,
            movable_guests: vec![MovableGuestWorkload {
                attempt: cid("orch-attempt-1"),
                session: cid("orch-sess-1"),
                vm: cid("orch-vm-1"),
                fence: 9,
                placement_version: 2,
                profile: profile(),
            }],
            pinned_workloads: Vec::new(),
            bare_metal_agents: vec![BareMetalAgentWorkload {
                session: cid("orch-rex-1"),
                agent_label: String::from("rex-agent-1"),
                active_claims: vec![HostClaimRef {
                    claim_id: claim.identity.clone(),
                    holder_host: claim.holder.host.clone(),
                    current_fence: claim.fence,
                    scopes: vec![claim.scope.text()],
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
                    supported_guest_profiles: vec![profile()],
                },
                DrainPeer {
                    host: String::from("aspen3"),
                    healthy: true,
                    draining: false,
                    accepts_agents: true,
                    disk_ready: true,
                    free_guest_slots: 2,
                    supported_guest_profiles: vec![profile()],
                },
            ],
            allow_pinned_stop: false,
        }
    }

    // r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.core.evaluate]
    // r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.verification.run]
    #[test]
    fn end_to_end_orchestration_transfers_live_claims_and_verifies_empty_host() {
        let now = 1_800_000_000_000u64;
        let (registry, claim) = seed_registry(now);
        let req = request_for_claim(&claim, now);

        let mut orch =
            DrainOrchestrator::plan_and_start(&req).unwrap_or_else(|e| unreachable!("{e:?}"));
        let dry_run = summarize_drain_plan(&orch.state.plan);
        assert_eq!(dry_run.schema, HOST_DRAIN_DRY_RUN_SCHEMA);
        assert_eq!(dry_run.raft_transfer_count, 1);
        assert_eq!(dry_run.guest_evacuation_count, 1);
        assert_eq!(dry_run.agent_migration_count, 1);
        assert_eq!(dry_run.claim_transfer_count, 1);

        // Premature claim transfer before MigrateAgents must fail closed.
        let premature = orch
            .execute_agent_claim_transfers(&registry, now.saturating_add(500))
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(premature.code, "host_drain_step_phase");

        // Stage 1: CordonHost
        orch.state
            .begin_step(HostDrainStepKind::CordonHost, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_step(
                HostDrainStepKind::CordonHost,
                HostDrainStepObservation::Confirmed {
                    evidence: cid("ev-cordon"),
                },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Stage 2: TransferRaftLeader
        orch.state
            .begin_step(
                HostDrainStepKind::TransferRaftLeader,
                now.saturating_add(1_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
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

        // Stage 3: DrainReservations + EvacuateGuests
        for (stage, tag, offset) in [
            (HostDrainStepKind::DrainReservations, "ev-res", 2_000u64),
            (HostDrainStepKind::EvacuateGuests, "ev-guests", 3_000u64),
        ] {
            orch.state
                .begin_step(stage, now.saturating_add(offset))
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            orch.state
                .observe_step(
                    stage,
                    HostDrainStepObservation::Confirmed { evidence: cid(tag) },
                )
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        }

        // Stage 4: MigrateAgents + atomic claim holder.host transfer
        orch.state
            .begin_step(HostDrainStepKind::MigrateAgents, now.saturating_add(4_000))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            count_host_bound_claims(&registry, "aspen1", now.saturating_add(4_000)),
            1
        );
        let (migrated_registry, outcomes) = orch
            .execute_agent_claim_transfers(&registry, now.saturating_add(4_100))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            count_host_bound_claims(&migrated_registry, "aspen1", now.saturating_add(4_200)),
            0
        );
        assert_eq!(
            count_host_bound_claims(&migrated_registry, "aspen2", now.saturating_add(4_200)),
            1
        );

        // Replaying claim transfers for the same plan refuses fail-closed.
        let replay_err = orch
            .execute_agent_claim_transfers(&migrated_registry, now.saturating_add(4_300))
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(replay_err.code, "host_drain_claim_transfer_replay");

        orch.state
            .observe_step(
                HostDrainStepKind::MigrateAgents,
                HostDrainStepObservation::Confirmed {
                    evidence: cid("ev-agents"),
                },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Stage 5: VerifyEvacuation cross-checked against authoritative registry!
        orch.state
            .begin_step(
                HostDrainStepKind::VerifyEvacuation,
                now.saturating_add(5_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.verify_evacuation_with_registry(
            &migrated_registry,
            now.saturating_add(5_100),
            EvacuationVerification {
                evidence: cid("ev-doctor"),
                host_cordoned: true,
                active_raft_leaders: 0,
                queued_reservations: 0,
                running_guests: 0,
                active_agents: 0,
                host_bound_claims: 0,
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));

        let receipt = orch
            .orchestration_receipt()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(receipt.ready_for_maintenance);
        assert!(receipt.source_retire_permitted);
        assert_eq!(receipt.applied_claim_transfers.len(), 1);
        assert_eq!(
            receipt.receipt_identity,
            orch.orchestration_receipt()
                .unwrap_or_else(|e| unreachable!("{e:?}"))
                .receipt_identity
        );
    }

    #[test]
    fn verify_evacuation_fails_closed_when_registry_still_has_host_bound_claim() {
        let now = 1_800_000_000_000u64;
        let (registry, claim) = seed_registry(now);
        let req = request_for_claim(&claim, now);
        let mut orch =
            DrainOrchestrator::plan_and_start(&req).unwrap_or_else(|e| unreachable!("{e:?}"));

        orch.state
            .begin_step(HostDrainStepKind::CordonHost, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_step(
                HostDrainStepKind::CordonHost,
                HostDrainStepObservation::Confirmed { evidence: cid("c") },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .begin_step(
                HostDrainStepKind::TransferRaftLeader,
                now.saturating_add(1_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_raft_transfer(RaftLeaderReceipt {
                evidence: cid("r"),
                groups: vec![RaftGroupTransferReceipt {
                    group_name: String::from("kiln-fleet"),
                    observed_leader: String::from("aspen3"),
                    leader_healthy: true,
                    quorum_size: 2,
                    remaining_healthy_voters: 2,
                }],
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        for (stage, offset) in [
            (HostDrainStepKind::DrainReservations, 2_000u64),
            (HostDrainStepKind::EvacuateGuests, 3_000u64),
            (HostDrainStepKind::MigrateAgents, 4_000u64),
        ] {
            orch.state
                .begin_step(stage, now.saturating_add(offset))
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            orch.state
                .observe_step(
                    stage,
                    HostDrainStepObservation::Confirmed {
                        evidence: cid("ok"),
                    },
                )
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        }
        orch.state
            .begin_step(
                HostDrainStepKind::VerifyEvacuation,
                now.saturating_add(5_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Caller reports host_bound_claims == 0, but authoritative registry STILL holds claim on aspen1!
        let err = orch
            .verify_evacuation_with_registry(
                &registry,
                now.saturating_add(5_100),
                EvacuationVerification {
                    evidence: cid("stale-doctor"),
                    host_cordoned: true,
                    active_raft_leaders: 0,
                    queued_reservations: 0,
                    running_guests: 0,
                    active_agents: 0,
                    host_bound_claims: 0,
                },
            )
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "host_drain_not_empty");
        assert_eq!(orch.state.outcome, HostDrainOutcome::Aborted);
        assert!(!orch.state.source_retire_permitted());
    }

    #[test]
    fn uncertain_guest_move_blocks_claim_transfer_and_pinned_and_quorum_refusals_fail_closed() {
        let now = 1_800_000_000_000u64;
        let (registry, claim) = seed_registry(now);

        // 1. Hardware-pinned workload refusal without allow_pinned_stop.
        let mut pinned_req = request_for_claim(&claim, now);
        pinned_req.pinned_workloads.push(PinnedWorkload {
            workload_id: cid("rocm-job"),
            label: String::from("rocm-train"),
            accelerator: String::from("amd-rocm-gfx1100"),
        });
        assert_eq!(
            DrainOrchestrator::plan_and_start(&pinned_req)
                .err()
                .unwrap_or_else(|| unreachable!())
                .code,
            "host_drain_pinned_workload"
        );

        // 2. Quorum refusal when a peer voter is unhealthy.
        let mut quorum_req = request_for_claim(&claim, now);
        if let Some(group) = quorum_req.raft_groups.first_mut()
            && let Some(voter) = group.voters.get_mut(1)
        {
            voter.healthy = false;
        }
        assert_eq!(
            DrainOrchestrator::plan_and_start(&quorum_req)
                .err()
                .unwrap_or_else(|| unreachable!())
                .code,
            "host_drain_quorum_loss"
        );

        // 3. Uncertain guest-move halts orchestrator and blocks claim transfer.
        let mut orch = DrainOrchestrator::plan_and_start(&request_for_claim(&claim, now))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .begin_step(HostDrainStepKind::CordonHost, now)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_step(
                HostDrainStepKind::CordonHost,
                HostDrainStepObservation::Confirmed { evidence: cid("c") },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .begin_step(
                HostDrainStepKind::TransferRaftLeader,
                now.saturating_add(1_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_raft_transfer(RaftLeaderReceipt {
                evidence: cid("r"),
                groups: vec![RaftGroupTransferReceipt {
                    group_name: String::from("kiln-fleet"),
                    observed_leader: String::from("aspen3"),
                    leader_healthy: true,
                    quorum_size: 2,
                    remaining_healthy_voters: 2,
                }],
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .begin_step(
                HostDrainStepKind::DrainReservations,
                now.saturating_add(2_000),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_step(
                HostDrainStepKind::DrainReservations,
                HostDrainStepObservation::Confirmed { evidence: cid("d") },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .begin_step(HostDrainStepKind::EvacuateGuests, now.saturating_add(3_000))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        orch.state
            .observe_step(
                HostDrainStepKind::EvacuateGuests,
                HostDrainStepObservation::LostReply {
                    cause: String::from("guest checkpoint transfer ack lost"),
                },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let err = orch
            .execute_agent_claim_transfers(&registry, now.saturating_add(3_500))
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "host_drain_uncertain");
        assert!(!orch.state.source_retire_permitted());
    }
}
