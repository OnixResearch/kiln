//! Raft-fenced monotonic `(epoch, placement_fence)` ownership transfer for
//! live Cloud Hypervisor guest moves in `kiln-fleet`.
//!
//! Backed by real `molten-raft-core` quorum consensus and
//! `molten-coordination-core` fencing tokens so split-brain dual-execution and
//! stale `(epoch, placement_fence)` commits are rejected fail-closed.

use std::collections::{BTreeMap, BTreeSet};

use molten_coordination_core::chronology::{
    CoordinationTimeSample, admit_time_sample, lease_expiry,
};
use molten_coordination_core::committed::{CoordinationState, CoordinationTokenClaim};
use molten_coordination_core::tokens::{FencingToken, bind_token_claim};
use molten_coordination_core::vocab::SERVICE_LOCK;
use molten_preserves_core::build::{canonical_hash, record, sequence, string, u64_value};
use molten_raft_core::admission::{
    MembershipBinding, initial_state, validate_membership, validate_profile,
};
use molten_raft_core::denial::IdentityError;
use molten_raft_core::identity::{ElectionTimer, RecoveryCorpus, ReplicaIdentity};
use molten_raft_core::model::{
    MAX_REPLICA_LOG_ENTRIES, MAX_REPLICA_MESSAGE_ENTRIES, ReplicaEffect, ReplicaEvent,
    ReplicaMessageEnvelope, ReplicaProfile, ReplicaRole, ReplicaSnapshot, ReplicaState,
    ReplicatedEntry, StaticMembership, StaticVoterCount,
};
use molten_raft_core::transition::apply_replica_event;

const FLEET_MOVE_RAFT_GROUP: &str = "kiln-fleet-guest-move-raft";
const FLEET_MOVE_LEASE_TTL_TICKS: u64 = 60_000;
const FLEET_MOVE_CONFIG_EPOCH: u64 = 1;
const FLEET_MOVE_FENCING_EPOCH: u64 = 1;
const FLEET_MOVE_EFFECT_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Default)]
struct FleetMoveRaftIdentity;

impl FleetMoveRaftIdentity {
    fn entry_value(entry: &ReplicatedEntry) -> molten_preserves_core::model::PackedValue {
        record(
            "kiln-fleet-move-raft-entry-v1",
            vec![
                u64_value(entry.index),
                u64_value(entry.term),
                string(&entry.request_ref),
                string(&entry.command_ref),
                string(&entry.command_schema_ref),
            ],
        )
    }

    fn labeled_ref(domain: &str, label: &str) -> String {
        canonical_hash(&record(
            "kiln-fleet-move-ref-v1",
            vec![string(domain), string(label)],
        ))
    }
}

impl ReplicaIdentity for FleetMoveRaftIdentity {
    fn election_timer_ref(&self, timer: &ElectionTimer<'_>) -> Result<String, IdentityError> {
        Ok(canonical_hash(&record(
            "kiln-fleet-move-timer-v1",
            vec![
                string(timer.group_binding_ref),
                string(timer.node_id),
                u64_value(timer.service_generation),
                u64_value(timer.term),
                u64_value(timer.sequence),
            ],
        )))
    }

    fn snapshot_ref(&self, snapshot: &ReplicaSnapshot) -> Result<String, IdentityError> {
        let completed = snapshot
            .completed_requests
            .iter()
            .map(|(req, idx)| record("completed", vec![string(req), u64_value(*idx)]))
            .collect();
        Ok(canonical_hash(&record(
            "kiln-fleet-move-snapshot-v1",
            vec![
                string(&snapshot.group_binding_ref),
                string(&snapshot.membership_ref),
                u64_value(snapshot.config_epoch),
                u64_value(snapshot.fencing_epoch),
                u64_value(snapshot.last_included_index),
                u64_value(snapshot.last_included_term),
                string(&snapshot.application_state_ref),
                sequence(completed),
            ],
        )))
    }

    fn recovery_barrier_ref(&self, timer_ref: &str, term: u64) -> Result<String, IdentityError> {
        Ok(canonical_hash(&record(
            "kiln-fleet-move-barrier-v1",
            vec![string(timer_ref), u64_value(term)],
        )))
    }

    fn entry_ref(&self, entry: &ReplicatedEntry) -> Result<String, IdentityError> {
        Ok(canonical_hash(&Self::entry_value(entry)))
    }

    fn recovery_corpus_ref(&self, corpus: &RecoveryCorpus<'_>) -> Result<String, IdentityError> {
        let snapshot_ref = corpus
            .snapshot
            .map_or_else(|| string("none"), |snap| string(&snap.snapshot_ref));
        let entries = corpus.log.iter().map(Self::entry_value).collect();
        Ok(canonical_hash(&record(
            "kiln-fleet-move-corpus-v1",
            vec![
                u64_value(corpus.term),
                u64_value(corpus.commit_index),
                snapshot_ref,
                sequence(entries),
            ],
        )))
    }
}

fn lock_key(attempt: &kiln_types::ContentId, session: &kiln_types::ContentId) -> String {
    format!("guest-placement:{}:{}", attempt.as_str(), session.as_str())
}

fn content_id_from_blake3_ref(reference: &str) -> Result<kiln_types::ContentId, String> {
    let hex = reference
        .strip_prefix("blake3:")
        .ok_or_else(|| format!("expected blake3: content ref, got {reference}"))?;
    kiln_types::ContentId::from_blake3_hex(hex.to_owned()).map_err(|err| format!("{err:?}"))
}

/// Real `molten-raft-core` + `molten-coordination-core` placement fence enforcing
/// monotonic `(epoch, placement_fence)` ownership transfer across guest moves.
#[derive(Clone, Debug)]
pub struct MoltenRaftPlacementFence {
    replicas: BTreeMap<String, ReplicaState>,
    quorum_size: usize,
    partitioned_nodes: BTreeSet<String>,
    active_leader: Option<String>,
    coordination: CoordinationState,
    grants: BTreeMap<String, kiln_fleet_core::guest_move::DestinationPlacementGrant>,
    /// Committed `(epoch, placement_fence)` watermark keyed by `lock_key`.
    committed_tuples: BTreeMap<String, (u64, u64)>,
    proposal_seq: u64,
    clock_ticks: u64,
    min_admitted_fence: u64,
}

impl MoltenRaftPlacementFence {
    /// Initialize a validated 3- or 5-voter static Raft group and elect `initial_leader`.
    pub fn new(voters: Vec<String>, initial_leader: &str) -> Result<Self, String> {
        let voter_count_u32 = u32::try_from(voters.len())
            .map_err(|_| "molten guest-move voter count overflow".to_owned())?;
        let voter_count = StaticVoterCount::from_voters(voter_count_u32).ok_or_else(|| {
            format!(
                "molten-raft-core requires 3 or 5 static voters, got {}",
                voters.len()
            )
        })?;
        let profile = ReplicaProfile {
            profile_ref: FleetMoveRaftIdentity::labeled_ref("profile", FLEET_MOVE_RAFT_GROUP),
            group_binding_ref: FleetMoveRaftIdentity::labeled_ref("group", FLEET_MOVE_RAFT_GROUP),
            service_generation: 1,
            protocol_ref: FleetMoveRaftIdentity::labeled_ref("protocol", "molten-raft-core-v1"),
            durable_log_ref: FleetMoveRaftIdentity::labeled_ref("log", FLEET_MOVE_RAFT_GROUP),
            snapshot_store_ref: FleetMoveRaftIdentity::labeled_ref(
                "snapshot",
                FLEET_MOVE_RAFT_GROUP,
            ),
            timer_profile_ref: FleetMoveRaftIdentity::labeled_ref("timer", FLEET_MOVE_RAFT_GROUP),
            entropy_profile_ref: FleetMoveRaftIdentity::labeled_ref(
                "entropy",
                FLEET_MOVE_RAFT_GROUP,
            ),
            placement_ref: FleetMoveRaftIdentity::labeled_ref("placement", FLEET_MOVE_RAFT_GROUP),
            fencing_ref: FleetMoveRaftIdentity::labeled_ref("fencing", FLEET_MOVE_RAFT_GROUP),
            fencing_epoch: FLEET_MOVE_FENCING_EPOCH,
            supervision_ref: FleetMoveRaftIdentity::labeled_ref(
                "supervision",
                FLEET_MOVE_RAFT_GROUP,
            ),
            resource_profile_ref: FleetMoveRaftIdentity::labeled_ref(
                "resources",
                FLEET_MOVE_RAFT_GROUP,
            ),
            heartbeat_ticks: 2,
            election_min_ticks: 4,
            election_max_ticks: 8,
            max_log_entries: MAX_REPLICA_LOG_ENTRIES,
            snapshot_threshold_entries: MAX_REPLICA_LOG_ENTRIES / 2,
            request_retention_entries: 2_048,
            max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
            max_effects_per_step: FLEET_MOVE_EFFECT_LIMIT,
        };
        validate_profile(&profile, voter_count)
            .map_err(|err| format!("molten-raft-core profile validation failed: {err}"))?;

        let membership_ref =
            FleetMoveRaftIdentity::labeled_ref("membership", FLEET_MOVE_RAFT_GROUP);
        let binding = MembershipBinding {
            membership_ref: &membership_ref,
            config_epoch: FLEET_MOVE_CONFIG_EPOCH,
            voter_count,
        };
        let mut replicas = BTreeMap::new();
        for voter in &voters {
            let membership = StaticMembership {
                membership_ref: membership_ref.clone(),
                config_epoch: FLEET_MOVE_CONFIG_EPOCH,
                voters: voters.clone(),
            };
            let admitted = validate_membership(voter, membership, &binding)
                .map_err(|err| format!("molten-raft-core membership admission failed: {err}"))?;
            let state = initial_state(
                voter.clone(),
                admitted,
                profile.clone(),
                &FleetMoveRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core initial_state failed: {err}"))?;
            replicas.insert(voter.clone(), state);
        }
        let quorum_size = usize::try_from(voter_count.quorum())
            .map_err(|_| "molten quorum size conversion failed".to_owned())?;
        let coordination = CoordinationState {
            next_fencing_token: 1,
            time_basis_ref: FleetMoveRaftIdentity::labeled_ref(
                "time-basis",
                "kiln-fleet-guest-move-monotonic",
            ),
            time_ticks: 0,
            ..CoordinationState::default()
        };
        let mut fence = Self {
            replicas,
            quorum_size,
            partitioned_nodes: BTreeSet::new(),
            active_leader: None,
            coordination,
            grants: BTreeMap::new(),
            committed_tuples: BTreeMap::new(),
            proposal_seq: 0,
            clock_ticks: 1_000,
            min_admitted_fence: 1,
        };
        fence.elect_leader(initial_leader)?;
        Ok(fence)
    }

    /// Derive a valid 3- or 5-voter static Raft group from configured machine names.
    pub fn for_machines(machines: &[String]) -> Result<Self, String> {
        let mut unique = Vec::new();
        for m in machines {
            if !m.trim().is_empty() && !unique.contains(m) {
                unique.push(m.clone());
            }
        }
        let voters = if unique.len() >= 5 {
            unique.into_iter().take(5).collect::<Vec<_>>()
        } else {
            let mut v = unique.into_iter().take(3).collect::<Vec<_>>();
            let mut idx: u32 = 1;
            while v.len() < 3 {
                let candidate = format!("aspen-arbiter-{idx}");
                if !v.contains(&candidate) {
                    v.push(candidate);
                }
                idx = idx.saturating_add(1);
            }
            v
        };
        let leader = voters
            .first()
            .cloned()
            .ok_or_else(|| "molten-raft-core requires at least one voter".to_owned())?;
        Self::new(voters, &leader)
    }

    pub fn elect_leader(&mut self, candidate_id: &str) -> Result<u64, String> {
        if self.partitioned_nodes.contains(candidate_id) {
            return Err(format!(
                "guest_move_quorum_unavailable: candidate {candidate_id} is partitioned"
            ));
        }
        let reachable = self
            .replicas
            .keys()
            .filter(|id| !self.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable < self.quorum_size {
            return Err(format!(
                "guest_move_quorum_unavailable: {reachable} reachable voters < quorum {}",
                self.quorum_size
            ));
        }
        let candidate = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| format!("candidate {candidate_id} not in Raft voter group"))?
            .clone();
        let election = apply_replica_event(
            &candidate,
            ReplicaEvent::ElectionTimeout {
                timer_ref: candidate.active_election_timer_ref.clone(),
            },
            &FleetMoveRaftIdentity,
        )
        .map_err(|err| format!("molten-raft-core election failed: {err}"))?;
        self.replicas.insert(candidate_id.to_owned(), election.next);
        self.deliver_envelopes(&election.effects)?;

        let leader = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| format!("missing replica {candidate_id}"))?
            .clone();
        if leader.role != ReplicaRole::Leader {
            return Err(format!(
                "guest_move_quorum_unavailable: {candidate_id} did not win Raft election"
            ));
        }
        let hb = apply_replica_event(
            &leader,
            ReplicaEvent::HeartbeatTimeout,
            &FleetMoveRaftIdentity,
        )
        .map_err(|err| format!("molten-raft-core heartbeat failed: {err}"))?;
        self.replicas.insert(candidate_id.to_owned(), hb.next);
        self.deliver_envelopes(&hb.effects)?;

        let confirmed = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| format!("missing replica {candidate_id}"))?;
        if confirmed.quorum_confirmed_term != Some(confirmed.current_term) {
            return Err(format!(
                "guest_move_quorum_unavailable: leader {candidate_id} lacks quorum confirmation"
            ));
        }
        self.active_leader = Some(candidate_id.to_owned());
        Ok(confirmed.current_term)
    }

    pub fn set_node_partitioned(&mut self, node_id: &str, partitioned: bool) {
        if partitioned {
            self.partitioned_nodes.insert(node_id.to_owned());
        } else {
            self.partitioned_nodes.remove(node_id);
        }
    }

    /// Commit a contending placement ownership record at `(epoch, placement_fence)`
    /// so any stale move attempting to commit at or below that tuple fails closed.
    pub fn commit_contending_placement(
        &mut self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
        owner: &str,
        epoch: u64,
        placement_fence: u64,
    ) -> Result<FencingToken, String> {
        self.check_quorum()?;
        let key = lock_key(attempt, session);
        let receipt = self.commit_raft_command(
            "contending-placement",
            &format!("{key}:{owner}:{epoch}:{placement_fence}"),
        )?;
        let floor = placement_fence.max(self.min_admitted_fence.saturating_add(1));
        let token = self.bind_lock(&key, owner, floor, &receipt)?;
        self.committed_tuples
            .insert(key, (epoch, token.token.max(placement_fence)));
        Ok(token)
    }

    pub fn check_quorum(&self) -> Result<(), String> {
        let leader_id = self.active_leader.as_deref().ok_or_else(|| {
            "guest_move_quorum_unavailable: no active Molten Raft leader elected".to_owned()
        })?;
        if self.partitioned_nodes.contains(leader_id) {
            return Err(format!(
                "guest_move_quorum_unavailable: Raft leader {leader_id} is partitioned (split-brain protection)"
            ));
        }
        let reachable = self
            .replicas
            .keys()
            .filter(|id| !self.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable < self.quorum_size {
            return Err(format!(
                "guest_move_quorum_unavailable: reachable voters {reachable} < quorum {}",
                self.quorum_size
            ));
        }
        let replica = self
            .replicas
            .get(leader_id)
            .ok_or_else(|| format!("guest_move_quorum_unavailable: missing leader {leader_id}"))?;
        if replica.role != ReplicaRole::Leader
            || replica.quorum_confirmed_term != Some(replica.current_term)
        {
            return Err(format!(
                "guest_move_quorum_unavailable: leader {leader_id} lacks quorum-confirmed term"
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn current_raft_term(&self) -> u64 {
        self.active_leader
            .as_ref()
            .and_then(|id| self.replicas.get(id))
            .map_or(0, |r| r.current_term)
    }

    #[must_use]
    pub fn current_commit_index(&self) -> u64 {
        self.active_leader
            .as_ref()
            .and_then(|id| self.replicas.get(id))
            .map_or(0, |r| r.commit_index)
    }

    /// Latest committed `(epoch, placement_fence)` watermark for `(attempt, session)`.
    #[must_use]
    pub fn committed_watermark(
        &self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
    ) -> Option<(u64, u64)> {
        let key = lock_key(attempt, session);
        self.committed_tuples.get(&key).copied()
    }

    /// Current committed Raft placement lock owner host for `(attempt, session)`, if any.
    #[must_use]
    pub fn lock_owner(
        &self,
        attempt: &kiln_types::ContentId,
        session: &kiln_types::ContentId,
    ) -> Option<&str> {
        let key = lock_key(attempt, session);
        self.coordination
            .locks
            .get(&key)
            .map(|lock| lock.owner.as_str())
    }

    /// Commit destination placement ownership through Raft with strict monotonic
    /// `(epoch, placement_fence)` validation.
    pub fn grant_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<
        super::wire::ProviderStepReply<kiln_fleet_core::guest_move::DestinationPlacementGrant>,
        String,
    > {
        if let Err(cause) = self.check_quorum() {
            return Ok(super::wire::ProviderStepReply::Failed { cause });
        }
        if plan.target_placement_version <= plan.request.placement_version {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: target epoch {} must strictly exceed source epoch {}",
                    plan.target_placement_version, plan.request.placement_version
                ),
            });
        }
        let key = lock_key(&plan.request.attempt, &plan.request.session);
        let proposed = (plan.target_placement_version, plan.request.fence);
        if let Some(&(committed_epoch, committed_fence)) = self.committed_tuples.get(&key)
            && proposed <= (committed_epoch, committed_fence)
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: proposed (epoch={}, fence={}) does not strictly advance past committed (epoch={committed_epoch}, fence={committed_fence})",
                    proposed.0, proposed.1
                ),
            });
        }
        if plan.request.fence < self.min_admitted_fence {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: request fence {} is below committed Raft fence {}",
                    plan.request.fence, self.min_admitted_fence
                ),
            });
        }
        if let Some(existing) = self.coordination.locks.get(&key)
            && (plan.request.fence < existing.token || existing.owner != plan.source_host)
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: lock {key} held by {} at token {}, not source {} (request fence {})",
                    existing.owner, existing.token, plan.source_host, plan.request.fence
                ),
            });
        }

        let commit_receipt_ref = match self.commit_raft_command(
            "grant-destination-placement",
            &format!(
                "{}:{}:{}:{}:{}",
                plan.identity.as_str(),
                plan.source_host,
                plan.request.destination,
                plan.target_placement_version,
                plan.request.fence
            ),
        ) {
            Ok(receipt) => receipt,
            Err(cause) => return Ok(super::wire::ProviderStepReply::Failed { cause }),
        };

        let token = self.bind_lock(
            &key,
            &plan.request.destination,
            plan.request.fence,
            &commit_receipt_ref,
        )?;
        let grant_id = content_id_from_blake3_ref(&token.token_ref)?;
        let source_fence_ref = FleetMoveRaftIdentity::labeled_ref(
            "source-resources-fenced",
            &format!(
                "{}:{}:{}",
                commit_receipt_ref, token.token_ref, plan.source_host
            ),
        );
        let source_resources_fenced = content_id_from_blake3_ref(&source_fence_ref)?;
        let grant = kiln_fleet_core::guest_move::DestinationPlacementGrant {
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            fence: plan.request.fence,
            source_host: plan.source_host.clone(),
            source_placement_version: plan.request.placement_version,
            destination_host: plan.request.destination.clone(),
            destination_placement_version: plan.target_placement_version,
            grant_id,
            source_resources_fenced,
        };
        self.grants.insert(key.clone(), grant.clone());
        self.committed_tuples.insert(key, proposed);
        Ok(super::wire::ProviderStepReply::Confirmed(grant))
    }

    pub fn fence_source_resources(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        if let Err(cause) = self.check_quorum() {
            return Ok(super::wire::ProviderStepReply::Failed { cause });
        }
        if grant.plan != plan.identity {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: "placement grant identity does not match active move plan".into(),
            });
        }
        let key = lock_key(&plan.request.attempt, &plan.request.session);
        let expected_ref = format!("blake3:{}", grant.grant_id.as_str());
        let Some(active_lock) = self.coordination.locks.get(&key) else {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!("guest_move_stale_fence: missing Raft lock {key}"),
            });
        };
        if active_lock.owner != grant.destination_host
            || active_lock.token_ref != expected_ref
            || active_lock.token < self.min_admitted_fence
        {
            return Ok(super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: Raft lock {key} superseded (owner={}, token={})",
                    active_lock.owner, active_lock.token
                ),
            });
        }
        if let Err(cause) = self.commit_raft_command(
            "fence-source-resources",
            &format!(
                "{}:{}:{}",
                plan.identity.as_str(),
                plan.source_host,
                grant.grant_id.as_str()
            ),
        ) {
            return Ok(super::wire::ProviderStepReply::Failed { cause });
        }
        Ok(super::wire::ProviderStepReply::Confirmed(
            grant.source_resources_fenced.clone(),
        ))
    }

    pub fn revoke_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        if let Err(cause) = self.check_quorum() {
            return Ok(super::wire::ProviderStepReply::Failed { cause });
        }
        let key = lock_key(&plan.request.attempt, &plan.request.session);
        let Some(grant) = self
            .grants
            .get(&key)
            .filter(|grant| grant.plan == plan.identity)
            .cloned()
        else {
            return Ok(super::wire::ProviderStepReply::Confirmed(
                super::vmm::blake3_content_id(
                    "kiln.fleet.raft-no-grant.v1",
                    &[plan.identity.as_str()],
                )?,
            ));
        };
        let commit_receipt_ref = match self.commit_raft_command(
            "revoke-destination-placement",
            &format!(
                "{}:{}:{}",
                plan.identity.as_str(),
                plan.source_host,
                grant.grant_id.as_str()
            ),
        ) {
            Ok(receipt) => receipt,
            Err(cause) => return Ok(super::wire::ProviderStepReply::Failed { cause }),
        };
        let floor = self.min_admitted_fence.saturating_add(1);
        let token = self.bind_lock(&key, &plan.source_host, floor, &commit_receipt_ref)?;
        self.grants.remove(&key);
        Ok(super::wire::ProviderStepReply::Confirmed(
            content_id_from_blake3_ref(&token.token_ref)?,
        ))
    }

    fn bind_lock(
        &mut self,
        key: &str,
        owner: &str,
        token_floor: u64,
        commit_receipt_ref: &str,
    ) -> Result<FencingToken, String> {
        self.clock_ticks = self.clock_ticks.saturating_add(10);
        let sample = CoordinationTimeSample {
            time_basis_ref: self.coordination.time_basis_ref.clone(),
            ticks: self.clock_ticks,
        };
        let admitted_now = admit_time_sample(&self.coordination, &sample)
            .map_err(|err| format!("molten-coordination-core clock admission failed: {err}"))?;
        let expires_at = lease_expiry(Some(FLEET_MOVE_LEASE_TTL_TICKS), admitted_now)
            .map_err(|err| format!("molten-coordination-core lease expiry failed: {err}"))?;
        let issued_token = token_floor.max(self.coordination.next_fencing_token);
        if let Some(held) = self.coordination.locks.get(key)
            && issued_token <= held.token
        {
            return Err(format!(
                "guest_move_fence_regression: token {issued_token} <= held token {} on {key}",
                held.token
            ));
        }
        self.coordination.next_fencing_token = issued_token
            .checked_add(1)
            .ok_or_else(|| "molten fencing token overflow".to_owned())?;
        self.coordination.time_ticks = admitted_now;
        self.coordination.locks.remove(key);
        let claim = CoordinationTokenClaim {
            service: SERVICE_LOCK.to_owned(),
            key: key.to_owned(),
            owner: owner.to_owned(),
            token: issued_token,
            lease_epoch: self.current_raft_term(),
            lease_expires_at: expires_at,
        };
        let token = bind_token_claim(&mut self.coordination, &claim, commit_receipt_ref)
            .map_err(|err| format!("molten-coordination-core bind_token_claim failed: {err}"))?;
        self.min_admitted_fence = self.min_admitted_fence.max(token.token);
        Ok(token)
    }

    fn commit_raft_command(&mut self, domain: &str, payload: &str) -> Result<String, String> {
        let leader_id = self
            .active_leader
            .clone()
            .ok_or_else(|| "guest_move_quorum_unavailable: no active Raft leader".to_owned())?;
        self.proposal_seq = self.proposal_seq.saturating_add(1);
        let seq = self.proposal_seq;
        let request_ref = FleetMoveRaftIdentity::labeled_ref("req", &format!("{domain}:{seq}"));
        let command_ref =
            FleetMoveRaftIdentity::labeled_ref("cmd", &format!("{domain}:{seq}:{payload}"));
        let schema_ref =
            FleetMoveRaftIdentity::labeled_ref("schema", "kiln.fleet.guest_move.placement.v1");

        let leader = self
            .replicas
            .get(&leader_id)
            .ok_or_else(|| format!("missing Raft leader {leader_id}"))?
            .clone();
        let before_commit = leader.commit_index;
        let step = apply_replica_event(
            &leader,
            ReplicaEvent::Propose {
                request_ref: request_ref.clone(),
                command_ref: command_ref.clone(),
                command_schema_ref: schema_ref,
            },
            &FleetMoveRaftIdentity,
        )
        .map_err(|err| format!("molten-raft-core propose failed: {err}"))?;
        self.replicas.insert(leader_id.clone(), step.next);
        self.deliver_envelopes(&step.effects)?;

        let hb_leader = self
            .replicas
            .get(&leader_id)
            .ok_or_else(|| format!("missing Raft leader {leader_id}"))?
            .clone();
        let hb = apply_replica_event(
            &hb_leader,
            ReplicaEvent::HeartbeatTimeout,
            &FleetMoveRaftIdentity,
        )
        .map_err(|err| format!("molten-raft-core commit heartbeat failed: {err}"))?;
        self.replicas.insert(leader_id.clone(), hb.next);
        self.deliver_envelopes(&hb.effects)?;

        let committed = self
            .replicas
            .get(&leader_id)
            .ok_or_else(|| format!("missing Raft leader {leader_id}"))?;
        if committed.commit_index <= before_commit {
            return Err(
                "guest_move_quorum_unavailable: Raft proposal did not reach majority commit"
                    .to_owned(),
            );
        }
        Ok(FleetMoveRaftIdentity::labeled_ref(
            "raft-commit-receipt",
            &format!(
                "{leader_id}:{}:{}:{request_ref}:{command_ref}",
                committed.current_term, committed.commit_index
            ),
        ))
    }

    fn deliver_envelopes(&mut self, initial_effects: &[ReplicaEffect]) -> Result<(), String> {
        let mut queue: Vec<ReplicaMessageEnvelope> = initial_effects
            .iter()
            .filter_map(|effect| match effect {
                ReplicaEffect::Send { envelope } => Some(envelope.clone()),
                _ => None,
            })
            .collect();
        let mut delivered: usize = 0;
        while let Some(envelope) = queue.first().cloned() {
            queue.remove(0);
            delivered = delivered.saturating_add(1);
            if delivered > 256 {
                return Err("molten-raft-core delivery exceeded safety bound".to_owned());
            }
            if self.partitioned_nodes.contains(&envelope.from)
                || self.partitioned_nodes.contains(&envelope.to)
            {
                continue;
            }
            let Some(recipient) = self.replicas.get(&envelope.to).cloned() else {
                continue;
            };
            let step = apply_replica_event(
                &recipient,
                ReplicaEvent::Message {
                    envelope: envelope.clone(),
                },
                &FleetMoveRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core message delivery failed: {err}"))?;
            self.replicas.insert(envelope.to, step.next);
            for effect in step.effects {
                if let ReplicaEffect::Send { envelope: next_env } = effect {
                    queue.push(next_env);
                }
            }
        }
        Ok(())
    }
}
