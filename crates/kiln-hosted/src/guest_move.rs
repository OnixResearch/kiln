//! Hosted retained-mobility shell for moving a running guest workload.
//!
//! Defines versioned ports for Aspen exclusive placement fencing
//! (`fence-guest-placement-ownership`) and Lattice epoch-scoped guest reconnect
//! (`reconnect-restored-guest-sessions`), plus durable step-by-step journaling.
//! By default, missing Aspen or Lattice prerequisites fail closed before any
//! durable write or external effect.

use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet_core::guest_move::{
    DestinationAdmission, DestinationPlacementGrant, GuestCompatibilityProfile, GuestMoveEffect,
    GuestMoveOutcome, GuestMovePlan, GuestMoveReconcileObservation, GuestMoveRequest,
    GuestMoveSource, GuestMoveState, GuestMoveStepKind, GuestMoveStepObservation,
    GuestMoveStepStatus, ReconnectConfirmation, plan_guest_move,
};
use kiln_types::ContentId;
use molten_coordination_core::state::{CoordinationState, CoordinationTokenClaim, LockState};
use molten_coordination_core::time::{CoordinationTimeSample, admit_time_sample, lease_expiry};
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
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::microvm::retained::SELECTED_MOLTEN_REVISION;

pub const ASPEN_PLACEMENT_FENCE_PORT: &str = "aspen.fence-guest-placement-ownership.v1";
pub const LATTICE_GUEST_RECONNECT_PORT: &str = "lattice.reconnect-restored-guest-sessions.v1";
pub const GUEST_RUNTIME_PORT: &str = "kiln.retained-guest-mobility.v1";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepReply<T> {
    Confirmed(T),
    LostReply { cause: String },
    Failed { cause: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativePlacementObservation {
    DestinationOwned(DestinationPlacementGrant),
    SourceOwned,
    StillUnknown { cause: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeReconnectObservation {
    Reconnected(ReconnectConfirmation),
    NotConnected { cause: String },
    StillUnknown { cause: String },
}

/// Versioned port for Aspen exclusive guest placement and resource fencing
/// (`fence-guest-placement-ownership`).
pub trait AspenPlacementFencePort {
    fn port_version(&self) -> &'static str {
        ASPEN_PLACEMENT_FENCE_PORT
    }

    fn check_available(&self) -> Result<(), String>;

    fn admit_destination(
        &self,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String>;

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<DestinationPlacementGrant>, String>;

    fn fence_source_resources(
        &mut self,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String>;

    fn read_native_placement(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativePlacementObservation, String>;
}

/// Versioned port for Lattice epoch-scoped restored guest reconnect
/// (`reconnect-restored-guest-sessions`).
pub trait LatticeGuestReconnectPort {
    fn port_version(&self) -> &'static str {
        LATTICE_GUEST_RECONNECT_PORT
    }

    fn check_available(&self) -> Result<(), String>;

    fn reconnect_restored_guest(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ReconnectConfirmation>, String>;

    fn read_native_reconnect(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativeReconnectObservation, String>;
}

/// Versioned port for retained Cloud Hypervisor + Iroh guest mobility effects.
pub trait GuestRuntimePort {
    fn port_version(&self) -> &'static str {
        GUEST_RUNTIME_PORT
    }

    fn pause_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String>;

    fn capture_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String>;

    fn transfer_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        checkpoint: &ContentId,
    ) -> Result<StepReply<ContentId>, String>;

    fn restore_destination(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String>;

    fn retire_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
        reconnect: &ReconnectConfirmation,
    ) -> Result<StepReply<ContentId>, String>;

    fn read_native_step(
        &self,
        plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String>;
}

/// Default Aspen port until `fence-guest-placement-ownership` (Aspen #15) lands.
/// Always fails closed before any journal write or host/network effect.
#[derive(Clone, Debug, Default)]
pub struct UnavailableAspenPlacementFence;

impl AspenPlacementFencePort for UnavailableAspenPlacementFence {
    fn check_available(&self) -> Result<(), String> {
        Err(format!(
            "guest_move_unsupported: Aspen {SELECTED_MOLTEN_REVISION} lacks fence-guest-placement-ownership (Aspen #15); refusing running guest move before any effect"
        ))
    }

    fn admit_destination(
        &self,
        _destination: &str,
        _profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }

    fn grant_destination_placement(
        &mut self,
        _plan: &GuestMovePlan,
    ) -> Result<StepReply<DestinationPlacementGrant>, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }

    fn fence_source_resources(
        &mut self,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }

    fn read_native_placement(
        &self,
        _plan: &GuestMovePlan,
    ) -> Result<NativePlacementObservation, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }
}

/// Default Lattice port until `reconnect-restored-guest-sessions` lands.
/// Always fails closed before any journal write or host/network effect.
#[derive(Clone, Debug, Default)]
pub struct UnavailableLatticeGuestReconnect;

impl LatticeGuestReconnectPort for UnavailableLatticeGuestReconnect {
    fn check_available(&self) -> Result<(), String> {
        Err(
            "guest_move_unsupported: Lattice lacks reconnect-restored-guest-sessions; refusing running guest move before any effect"
                .into(),
        )
    }

    fn reconnect_restored_guest(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ReconnectConfirmation>, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }

    fn read_native_reconnect(
        &self,
        _plan: &GuestMovePlan,
    ) -> Result<NativeReconnectObservation, String> {
        self.check_available()?;
        unreachable!("check_available always fails closed")
    }
}

const GUEST_MOVE_RAFT_GROUP: &str = "kiln-guest-move-placement-raft";
const GUEST_MOVE_LEASE_TTL_TICKS: u64 = 60_000;
const GUEST_MOVE_RAFT_CONFIG_EPOCH: u64 = 1;
const GUEST_MOVE_RAFT_FENCING_EPOCH: u64 = 1;
const GUEST_MOVE_RAFT_EFFECT_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Default)]
struct GuestMoveRaftIdentity;

impl GuestMoveRaftIdentity {
    fn entry_value(entry: &ReplicatedEntry) -> molten_preserves_core::model::PackedValue {
        record(
            "kiln-guest-move-raft-entry-v1",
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
            "kiln-guest-move-ref-v1",
            vec![string(domain), string(label)],
        ))
    }
}

impl ReplicaIdentity for GuestMoveRaftIdentity {
    fn election_timer_ref(&self, timer: &ElectionTimer<'_>) -> Result<String, IdentityError> {
        Ok(canonical_hash(&record(
            "kiln-guest-move-timer-v1",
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
            "kiln-guest-move-snapshot-v1",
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
            "kiln-guest-move-barrier-v1",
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
            "kiln-guest-move-corpus-v1",
            vec![
                u64_value(corpus.term),
                u64_value(corpus.commit_index),
                snapshot_ref,
                sequence(entries),
            ],
        )))
    }
}

fn guest_placement_lock_key(attempt: &ContentId, session: &ContentId) -> String {
    format!("guest-placement:{}:{}", attempt.as_str(), session.as_str())
}

fn content_id_from_blake3_ref(reference: &str) -> Result<ContentId, String> {
    let hex = reference
        .strip_prefix("blake3:")
        .ok_or_else(|| format!("expected blake3: content ref, got {reference}"))?;
    ContentId::from_blake3_hex(hex.to_owned()).map_err(|err| format!("{err:?}"))
}

// r[impl kiln.aspen_molten.consensus_coordination]
/// Real Aspen/Molten implementation of [`AspenPlacementFencePort`] backed by a
/// static `molten-raft-core` voter quorum and `molten-coordination-core`
/// [`CoordinationState`] / [`LockState`] / [`FencingToken`] placement locks.
///
/// Rejects split-brain (quorum loss) and stale-fence guest move admission
/// fail-closed before restoring destination guests or retiring source guests.
#[derive(Clone, Debug)]
pub struct MoltenAspenPlacementFence {
    replicas: BTreeMap<String, ReplicaState>,
    quorum_size: usize,
    partitioned_nodes: BTreeSet<String>,
    active_leader: Option<String>,
    coordination: CoordinationState,
    grants: BTreeMap<String, DestinationPlacementGrant>,
    admitted_hosts: BTreeSet<String>,
    proposal_seq: u64,
    clock_ticks: u64,
    min_admitted_fence: u64,
}

impl MoltenAspenPlacementFence {
    /// Initialize a validated static voter group (3 or 5 voters) and elect
    /// `initial_leader` through `molten-raft-core` consensus.
    pub fn new(
        voters: Vec<String>,
        initial_leader: &str,
        admitted_hosts: Vec<String>,
    ) -> Result<Self, String> {
        let voter_count_u32 = u32::try_from(voters.len())
            .map_err(|_| "molten guest-move voter count overflow".to_owned())?;
        let voter_count = StaticVoterCount::from_voters(voter_count_u32).ok_or_else(|| {
            format!(
                "molten-raft-core requires 3 or 5 static voters, got {}",
                voters.len()
            )
        })?;
        let profile = ReplicaProfile {
            profile_ref: GuestMoveRaftIdentity::labeled_ref("profile", GUEST_MOVE_RAFT_GROUP),
            group_binding_ref: GuestMoveRaftIdentity::labeled_ref("group", GUEST_MOVE_RAFT_GROUP),
            service_generation: 1,
            protocol_ref: GuestMoveRaftIdentity::labeled_ref("protocol", "molten-raft-core-v1"),
            durable_log_ref: GuestMoveRaftIdentity::labeled_ref("log", GUEST_MOVE_RAFT_GROUP),
            snapshot_store_ref: GuestMoveRaftIdentity::labeled_ref(
                "snapshot",
                GUEST_MOVE_RAFT_GROUP,
            ),
            timer_profile_ref: GuestMoveRaftIdentity::labeled_ref("timer", GUEST_MOVE_RAFT_GROUP),
            entropy_profile_ref: GuestMoveRaftIdentity::labeled_ref(
                "entropy",
                GUEST_MOVE_RAFT_GROUP,
            ),
            placement_ref: GuestMoveRaftIdentity::labeled_ref("placement", GUEST_MOVE_RAFT_GROUP),
            fencing_ref: GuestMoveRaftIdentity::labeled_ref("fencing", GUEST_MOVE_RAFT_GROUP),
            fencing_epoch: GUEST_MOVE_RAFT_FENCING_EPOCH,
            supervision_ref: GuestMoveRaftIdentity::labeled_ref(
                "supervision",
                GUEST_MOVE_RAFT_GROUP,
            ),
            resource_profile_ref: GuestMoveRaftIdentity::labeled_ref(
                "resources",
                GUEST_MOVE_RAFT_GROUP,
            ),
            heartbeat_ticks: 2,
            election_min_ticks: 4,
            election_max_ticks: 8,
            max_log_entries: MAX_REPLICA_LOG_ENTRIES,
            snapshot_threshold_entries: MAX_REPLICA_LOG_ENTRIES / 2,
            request_retention_entries: 2_048,
            max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
            max_effects_per_step: GUEST_MOVE_RAFT_EFFECT_LIMIT,
        };
        validate_profile(&profile, voter_count)
            .map_err(|err| format!("molten-raft-core profile validation failed: {err}"))?;

        let membership_ref =
            GuestMoveRaftIdentity::labeled_ref("membership", GUEST_MOVE_RAFT_GROUP);
        let binding = MembershipBinding {
            membership_ref: &membership_ref,
            config_epoch: GUEST_MOVE_RAFT_CONFIG_EPOCH,
            voter_count,
        };
        let mut replicas = BTreeMap::new();
        for voter in &voters {
            let membership = StaticMembership {
                membership_ref: membership_ref.clone(),
                config_epoch: GUEST_MOVE_RAFT_CONFIG_EPOCH,
                voters: voters.clone(),
            };
            let admitted = validate_membership(voter, membership, &binding)
                .map_err(|err| format!("molten-raft-core membership admission failed: {err}"))?;
            let state = initial_state(
                voter.clone(),
                admitted,
                profile.clone(),
                &GuestMoveRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core initial_state failed: {err}"))?;
            replicas.insert(voter.clone(), state);
        }
        let quorum_size = usize::try_from(voter_count.quorum())
            .map_err(|_| "molten quorum size conversion failed".to_owned())?;
        let coordination = CoordinationState {
            next_fencing_token: 1,
            time_basis_ref: GuestMoveRaftIdentity::labeled_ref(
                "time-basis",
                "kiln-guest-move-monotonic",
            ),
            time_ticks: 0,
            ..CoordinationState::default()
        };
        let mut host_set: BTreeSet<String> = voters.into_iter().collect();
        host_set.extend(admitted_hosts);
        let mut fence = Self {
            replicas,
            quorum_size,
            partitioned_nodes: BTreeSet::new(),
            active_leader: None,
            coordination,
            grants: BTreeMap::new(),
            admitted_hosts: host_set,
            proposal_seq: 0,
            clock_ticks: 1_000,
            min_admitted_fence: 1,
        };
        fence.elect_leader(initial_leader)?;
        Ok(fence)
    }

    /// Elect `candidate_id` via real `molten-raft-core` transitions and confirm
    /// quorum with a committed leader no-op heartbeat round.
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
            &GuestMoveRaftIdentity,
        )
        .map_err(|err| format!("molten-raft-core election failed: {err}"))?;
        self.replicas.insert(candidate_id.to_owned(), election.next);
        self.deliver_envelopes(&election.effects)?;

        let leader_after_vote = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| format!("missing replica {candidate_id}"))?
            .clone();
        if leader_after_vote.role != ReplicaRole::Leader {
            return Err(format!(
                "guest_move_quorum_unavailable: {candidate_id} did not win Raft election"
            ));
        }
        let hb = apply_replica_event(
            &leader_after_vote,
            ReplicaEvent::HeartbeatTimeout,
            &GuestMoveRaftIdentity,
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
                "guest_move_quorum_unavailable: leader {candidate_id} failed to confirm quorum"
            ));
        }
        self.active_leader = Some(candidate_id.to_owned());
        Ok(confirmed.current_term)
    }

    /// Partition or heal a Raft voter to verify fail-closed split-brain rejection.
    pub fn set_node_partitioned(&mut self, node_id: &str, partitioned: bool) {
        if partitioned {
            self.partitioned_nodes.insert(node_id.to_owned());
        } else {
            self.partitioned_nodes.remove(node_id);
        }
    }

    /// Commit a contending placement lock at a strictly higher fencing token
    /// through Raft + `molten-coordination-core` `bind_token_claim` (modeling a
    /// concurrent host claiming ownership and invalidating any older fence).
    pub fn commit_contending_placement_lock(
        &mut self,
        attempt: &ContentId,
        session: &ContentId,
        owner: &str,
        fence_token: u64,
    ) -> Result<FencingToken, String> {
        self.check_available()?;
        let lock_key = guest_placement_lock_key(attempt, session);
        let commit_receipt_ref = self.commit_raft_command(
            "contending-placement",
            &format!("{lock_key}:{owner}:{fence_token}"),
        )?;
        self.clock_ticks = self.clock_ticks.saturating_add(10);
        let sample = CoordinationTimeSample {
            time_basis_ref: self.coordination.time_basis_ref.clone(),
            ticks: self.clock_ticks,
        };
        let admitted_now = admit_time_sample(&self.coordination, &sample)
            .map_err(|err| format!("molten-coordination-core clock admission failed: {err}"))?;
        let expires_at = lease_expiry(Some(GUEST_MOVE_LEASE_TTL_TICKS), admitted_now)
            .map_err(|err| format!("molten-coordination-core lease expiry failed: {err}"))?;

        let issued_token = fence_token
            .max(self.coordination.next_fencing_token)
            .max(self.min_admitted_fence.saturating_add(1));
        self.coordination.next_fencing_token = issued_token
            .checked_add(1)
            .ok_or_else(|| "molten fencing token overflow".to_owned())?;
        self.coordination.time_ticks = admitted_now;
        self.coordination.locks.remove(&lock_key);
        let term = self.current_raft_term();
        let claim = CoordinationTokenClaim {
            service: SERVICE_LOCK.to_owned(),
            key: lock_key,
            owner: owner.to_owned(),
            token: issued_token,
            lease_epoch: term,
            lease_expires_at: expires_at,
        };
        let token = bind_token_claim(&mut self.coordination, &claim, &commit_receipt_ref)
            .map_err(|err| format!("molten-coordination-core bind_token_claim failed: {err}"))?;
        self.min_admitted_fence = self.min_admitted_fence.max(token.token);
        Ok(token)
    }

    #[must_use]
    pub fn current_raft_term(&self) -> u64 {
        self.active_leader
            .as_ref()
            .and_then(|id| self.replicas.get(id))
            .map_or(0, |replica| replica.current_term)
    }

    #[must_use]
    pub fn current_commit_index(&self) -> u64 {
        self.active_leader
            .as_ref()
            .and_then(|id| self.replicas.get(id))
            .map_or(0, |replica| replica.commit_index)
    }

    #[must_use]
    pub fn active_lock(&self, attempt: &ContentId, session: &ContentId) -> Option<&LockState> {
        let key = guest_placement_lock_key(attempt, session);
        self.coordination.locks.get(&key)
    }

    fn commit_raft_command(&mut self, domain: &str, payload: &str) -> Result<String, String> {
        let leader_id = self
            .active_leader
            .clone()
            .ok_or_else(|| "guest_move_quorum_unavailable: no active Raft leader".to_owned())?;
        self.proposal_seq = self.proposal_seq.saturating_add(1);
        let seq = self.proposal_seq;
        let request_ref = GuestMoveRaftIdentity::labeled_ref("req", &format!("{domain}:{seq}"));
        let command_ref =
            GuestMoveRaftIdentity::labeled_ref("cmd", &format!("{domain}:{seq}:{payload}"));
        let schema_ref =
            GuestMoveRaftIdentity::labeled_ref("schema", "kiln.hosted.guest_move.placement.v1");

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
            &GuestMoveRaftIdentity,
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
            &GuestMoveRaftIdentity,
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
        Ok(GuestMoveRaftIdentity::labeled_ref(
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
        let mut delivered = 0usize;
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
                &GuestMoveRaftIdentity,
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

impl AspenPlacementFencePort for MoltenAspenPlacementFence {
    fn check_available(&self) -> Result<(), String> {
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
                "guest_move_quorum_unavailable: reachable voters {reachable} below Raft quorum {} (split-brain protection)",
                self.quorum_size
            ));
        }
        let replica = self.replicas.get(leader_id).ok_or_else(|| {
            format!("guest_move_quorum_unavailable: leader {leader_id} missing from voter group")
        })?;
        if replica.role != ReplicaRole::Leader
            || replica.quorum_confirmed_term != Some(replica.current_term)
        {
            return Err(format!(
                "guest_move_quorum_unavailable: {leader_id} lacks quorum-confirmed Raft leadership"
            ));
        }
        Ok(())
    }

    fn admit_destination(
        &self,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        self.check_available()?;
        if !self.admitted_hosts.contains(destination) {
            return Err(format!(
                "guest_move_unknown_destination: {destination} is not in the admitted Molten cluster"
            ));
        }
        if self.partitioned_nodes.contains(destination) {
            return Err(format!(
                "guest_move_destination_partitioned: {destination} is partitioned from the Molten cluster"
            ));
        }
        Ok(DestinationAdmission {
            host: destination.to_owned(),
            profile: profile.clone(),
            disk_ready: true,
            has_free_capacity: true,
            draining: false,
        })
    }

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<DestinationPlacementGrant>, String> {
        if let Err(cause) = self.check_available() {
            return Ok(StepReply::Failed { cause });
        }
        let lock_key = guest_placement_lock_key(&plan.request.attempt, &plan.request.session);
        if plan.request.fence < self.min_admitted_fence {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: request fence {} is below committed Molten fence {}",
                    plan.request.fence, self.min_admitted_fence
                ),
            });
        }
        if let Some(existing) = self.coordination.locks.get(&lock_key)
            && (plan.request.fence < existing.token
                || (existing.owner != plan.source_host
                    && existing.owner != plan.request.destination))
        {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: placement lock {lock_key} already held by {} at token {} (request fence {})",
                    existing.owner, existing.token, plan.request.fence
                ),
            });
        }
        let commit_receipt_ref = match self.commit_raft_command(
            "grant-destination-placement",
            &format!(
                "{}:{}:{}:{}",
                plan.identity.as_str(),
                plan.source_host,
                plan.request.destination,
                plan.request.fence
            ),
        ) {
            Ok(receipt) => receipt,
            Err(cause) => return Ok(StepReply::Failed { cause }),
        };

        self.clock_ticks = self.clock_ticks.saturating_add(10);
        let sample = CoordinationTimeSample {
            time_basis_ref: self.coordination.time_basis_ref.clone(),
            ticks: self.clock_ticks,
        };
        let admitted_now = admit_time_sample(&self.coordination, &sample)
            .map_err(|err| format!("molten-coordination-core clock admission failed: {err}"))?;
        let expires_at = lease_expiry(Some(GUEST_MOVE_LEASE_TTL_TICKS), admitted_now)
            .map_err(|err| format!("molten-coordination-core lease expiry failed: {err}"))?;

        let issued_token = plan
            .request
            .fence
            .max(self.coordination.next_fencing_token);
        self.coordination.next_fencing_token = issued_token
            .checked_add(1)
            .ok_or_else(|| "molten fencing token overflow".to_owned())?;
        self.coordination.time_ticks = admitted_now;
        self.coordination.locks.remove(&lock_key);

        let term = self.current_raft_term();
        let claim = CoordinationTokenClaim {
            service: SERVICE_LOCK.to_owned(),
            key: lock_key.clone(),
            owner: plan.request.destination.clone(),
            token: issued_token,
            lease_epoch: term,
            lease_expires_at: expires_at,
        };
        let fencing_token = bind_token_claim(&mut self.coordination, &claim, &commit_receipt_ref)
            .map_err(|err| format!("molten-coordination-core bind_token_claim failed: {err}"))?;
        self.min_admitted_fence = self.min_admitted_fence.max(fencing_token.token);

        let grant_id = content_id_from_blake3_ref(&fencing_token.token_ref)?;
        let source_fence_ref = GuestMoveRaftIdentity::labeled_ref(
            "source-resources-fenced",
            &format!(
                "{}:{}:{}",
                commit_receipt_ref, fencing_token.token_ref, plan.source_host
            ),
        );
        let source_resources_fenced = content_id_from_blake3_ref(&source_fence_ref)?;
        let grant = DestinationPlacementGrant {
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
        self.grants.insert(lock_key, grant.clone());
        Ok(StepReply::Confirmed(grant))
    }

    fn fence_source_resources(
        &mut self,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        if let Err(cause) = self.check_available() {
            return Ok(StepReply::Failed { cause });
        }
        let lock_key = guest_placement_lock_key(&plan.request.attempt, &plan.request.session);
        let expected_token_ref = format!("blake3:{}", grant.grant_id.as_str());
        let Some(active_lock) = self.coordination.locks.get(&lock_key) else {
            return Ok(StepReply::Failed {
                cause: format!("guest_move_stale_fence: missing coordination lock {lock_key}"),
            });
        };
        if active_lock.owner != grant.destination_host
            || active_lock.token_ref != expected_token_ref
            || active_lock.token < self.min_admitted_fence
        {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_stale_fence: coordination lock {lock_key} superseded (owner={}, token={})",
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
            return Ok(StepReply::Failed { cause });
        }
        Ok(StepReply::Confirmed(grant.source_resources_fenced.clone()))
    }

    fn read_native_placement(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativePlacementObservation, String> {
        self.check_available()?;
        let lock_key = guest_placement_lock_key(&plan.request.attempt, &plan.request.session);
        if let (Some(lock), Some(grant)) =
            (self.coordination.locks.get(&lock_key), self.grants.get(&lock_key))
            && lock.owner == plan.request.destination
            && lock.token_ref == format!("blake3:{}", grant.grant_id.as_str())
        {
            return Ok(NativePlacementObservation::DestinationOwned(grant.clone()));
        }
        Ok(NativePlacementObservation::SourceOwned)
    }
}

fn durable_database(db: &Connection) -> Result<(), String> {
    let synchronous: u32 = db
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .map_err(|e| e.to_string())?;
    let journal: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if synchronous < 2 || matches!(journal.as_str(), "off" | "memory") {
        return Err(
            "guest move journal requires a file-backed SQLite journal with synchronous FULL or EXTRA"
                .into(),
        );
    }
    Ok(())
}

pub fn init(db: &Connection) -> Result<(), String> {
    durable_database(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS hosted_guest_move(
            plan TEXT PRIMARY KEY,
            attempt TEXT NOT NULL,
            session TEXT NOT NULL,
            source_host TEXT NOT NULL,
            destination_host TEXT NOT NULL,
            outcome TEXT NOT NULL,
            state_json TEXT NOT NULL,
            updated_ms INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS hosted_guest_move_active_attempt
            ON hosted_guest_move(attempt) WHERE outcome IN ('planned','in_progress','uncertain');
        CREATE UNIQUE INDEX IF NOT EXISTS hosted_guest_move_active_session
            ON hosted_guest_move(session) WHERE outcome IN ('planned','in_progress','uncertain');
        CREATE TABLE IF NOT EXISTS hosted_guest_move_step(
            plan TEXT NOT NULL,
            step_order INTEGER NOT NULL,
            step_kind TEXT NOT NULL,
            step_identity TEXT NOT NULL,
            status TEXT NOT NULL,
            evidence TEXT,
            diagnostic TEXT,
            PRIMARY KEY(plan, step_kind),
            FOREIGN KEY(plan) REFERENCES hosted_guest_move(plan)
        );",
    )
    .map_err(|e| e.to_string())
}

fn outcome_label(outcome: GuestMoveOutcome) -> &'static str {
    match outcome {
        GuestMoveOutcome::Planned => "planned",
        GuestMoveOutcome::InProgress => "in_progress",
        GuestMoveOutcome::Completed => "completed",
        GuestMoveOutcome::Uncertain => "uncertain",
        GuestMoveOutcome::RestoreFailedPaused => "restore_failed_paused",
        GuestMoveOutcome::Aborted => "aborted",
    }
}

fn status_label(status: GuestMoveStepStatus) -> &'static str {
    match status {
        GuestMoveStepStatus::Pending => "pending",
        GuestMoveStepStatus::Requested => "requested",
        GuestMoveStepStatus::Observed => "observed",
        GuestMoveStepStatus::Uncertain => "uncertain",
        GuestMoveStepStatus::Failed => "failed",
    }
}

fn persist_state(db: &mut Connection, state: &GuestMoveState, now_ms: u64) -> Result<(), String> {
    let encoded = serde_json::to_string(state).map_err(|e| e.to_string())?;
    let updated = crate::sqlite_integer(now_ms)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO hosted_guest_move(plan,attempt,session,source_host,destination_host,outcome,state_json,updated_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(plan) DO UPDATE SET outcome=excluded.outcome,state_json=excluded.state_json,updated_ms=excluded.updated_ms",
        params![
            state.plan.identity.as_str(),
            state.plan.request.attempt.as_str(),
            state.plan.request.session.as_str(),
            state.plan.source_host,
            state.plan.request.destination,
            outcome_label(state.outcome),
            encoded,
            updated,
        ],
    )
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("UNIQUE constraint failed") {
            "guest_move_duplicate_source: source attempt or session already has an active or unresolved guest move".to_string()
        } else {
            msg
        }
    })?;
    for (order, step) in state.plan.steps.iter().enumerate() {
        tx.execute(
            "INSERT INTO hosted_guest_move_step(plan,step_order,step_kind,step_identity,status,evidence,diagnostic)
             VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(plan,step_kind) DO UPDATE SET status=excluded.status,evidence=excluded.evidence,diagnostic=excluded.diagnostic",
            params![
                state.plan.identity.as_str(),
                order as i64,
                step.kind.as_str(),
                step.identity.as_str(),
                status_label(step.status),
                step.evidence.as_ref().map(ContentId::as_str),
                step.diagnostic.as_deref(),
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub fn load_move(db: &Connection, plan: &ContentId) -> Result<Option<GuestMoveState>, String> {
    plan.validate().map_err(|e| format!("{e:?}"))?;
    let row: Option<String> = db
        .query_row(
            "SELECT state_json FROM hosted_guest_move WHERE plan=?1",
            [plan.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    row.map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
        .transpose()
}

fn active_source_moves(db: &Connection) -> Result<Vec<ContentId>, String> {
    let mut stmt = db
        .prepare("SELECT attempt,session FROM hosted_guest_move WHERE outcome IN ('planned','in_progress','uncertain')")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut active = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let attempt: String = row.get(0).map_err(|e| e.to_string())?;
        let session: String = row.get(1).map_err(|e| e.to_string())?;
        active.push(ContentId::from_blake3_hex(attempt).map_err(|e| format!("{e:?}"))?);
        active.push(ContentId::from_blake3_hex(session).map_err(|e| format!("{e:?}"))?);
    }
    Ok(active)
}

/// Plan and execute a running guest move through ordered durable steps.
/// Fails closed before any durable write or external effect if Aspen placement
/// fencing, Lattice reconnect, or destination admission is unavailable.
// r[impl kiln.sdlc.guest_move]
// r[impl kiln.sdlc.guest_move.scenario.restored]
// r[impl kiln.sdlc.guest_move.scenario.uncertain]
pub fn execute_move<A, L, R>(
    db: &mut Connection,
    aspen: &mut A,
    lattice: &mut L,
    runtime: &mut R,
    source: &GuestMoveSource,
    request: &GuestMoveRequest,
    now_ms: u64,
) -> Result<GuestMoveState, String>
where
    A: AspenPlacementFencePort,
    L: LatticeGuestReconnectPort,
    R: GuestRuntimePort,
{
    durable_database(db)?;
    aspen.check_available()?;
    lattice.check_available()?;
    let admission = aspen.admit_destination(&request.destination, &source.profile)?;
    let active = active_source_moves(db)?;
    let plan = plan_guest_move(source, request, &admission, &active)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let mut state = GuestMoveState::new(plan).map_err(|e| format!("{}: {}", e.code, e.message))?;
    persist_state(db, &state, now_ms)?;

    let mut checkpoint_evidence: Option<ContentId> = None;

    for kind in GuestMoveStepKind::ORDERED {
        if kind == GuestMoveStepKind::Restore {
            match aspen.grant_destination_placement(&state.plan)? {
                StepReply::Confirmed(grant) => {
                    state
                        .record_aspen_grant(grant)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                }
                StepReply::LostReply { cause } => {
                    state
                        .mark_step_uncertain(GuestMoveStepKind::Restore, &cause)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
                StepReply::Failed { cause } => {
                    state
                        .begin_step(
                            GuestMoveStepKind::Restore,
                            request.fence,
                            request.placement_version,
                        )
                        .ok();
                    let _ = state.mark_step_uncertain(GuestMoveStepKind::Restore, &cause);
                    // Placement grant rejected before restore: abort cleanly without retiring source.
                    if let Ok(restore_idx) = usize::try_from(GuestMoveStepKind::Restore.index())
                        && let Some(step) = state.plan.steps.get_mut(restore_idx)
                    {
                        step.status = GuestMoveStepStatus::Failed;
                        step.diagnostic = Some(cause);
                    }
                    state.outcome = GuestMoveOutcome::Aborted;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
            }
        }

        if kind == GuestMoveStepKind::RetireSource {
            let grant = state
                .aspen_grant
                .clone()
                .ok_or("guest_move_missing_grant: destination placement grant missing")?;
            match aspen.fence_source_resources(&state.plan, &grant)? {
                StepReply::Confirmed(fence_receipt) => {
                    state
                        .record_source_fence(fence_receipt)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                }
                StepReply::LostReply { cause } => {
                    state
                        .mark_step_uncertain(GuestMoveStepKind::RetireSource, &cause)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
                StepReply::Failed { cause } => {
                    state
                        .mark_step_uncertain(GuestMoveStepKind::RetireSource, &cause)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
            }
        }

        // Persist Requested status BEFORE executing any external effect.
        let effect = state
            .begin_step(kind, request.fence, request.placement_version)
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
        persist_state(db, &state, now_ms)?;

        match kind {
            GuestMoveStepKind::Pause => match runtime.pause_source(&effect, &state.plan)? {
                StepReply::Confirmed(evidence) => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                }
                StepReply::LostReply { cause } => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
                StepReply::Failed { cause } => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    persist_state(db, &state, now_ms)?;
                    return Ok(state);
                }
            },
            GuestMoveStepKind::Checkpoint => {
                match runtime.capture_checkpoint(&effect, &state.plan)? {
                    StepReply::Confirmed(evidence) => {
                        checkpoint_evidence = Some(evidence.clone());
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    }
                    StepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                    StepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                }
            }
            GuestMoveStepKind::Transfer => {
                let ckpt = checkpoint_evidence
                    .as_ref()
                    .ok_or("guest_move_missing_checkpoint: checkpoint evidence missing")?;
                match runtime.transfer_checkpoint(&effect, &state.plan, ckpt)? {
                    StepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    }
                    StepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                    StepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                }
            }
            GuestMoveStepKind::Restore => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("guest_move_missing_grant: Aspen placement grant missing")?;
                match runtime.restore_destination(&effect, &state.plan, grant)? {
                    StepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    }
                    StepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                    StepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                }
            }
            GuestMoveStepKind::Reconnect => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("guest_move_missing_grant: Aspen placement grant missing")?;
                match lattice.reconnect_restored_guest(&effect, &state.plan, grant)? {
                    StepReply::Confirmed(confirmation) => {
                        state
                            .record_reconnect(confirmation)
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    }
                    StepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                    StepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                }
            }
            GuestMoveStepKind::RetireSource => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("guest_move_missing_grant: Aspen placement grant missing")?;
                let reconnect = state
                    .reconnect
                    .as_ref()
                    .ok_or("guest_move_missing_reconnect: Lattice reconnect missing")?;
                match runtime.retire_source(&effect, &state.plan, grant, reconnect)? {
                    StepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    }
                    StepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                    StepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        persist_state(db, &state, now_ms)?;
                        return Ok(state);
                    }
                }
            }
        }
        persist_state(db, &state, now_ms)?;
    }
    Ok(state)
}

/// Reconcile an uncertain guest move by reading native Aspen, Lattice, and
/// guest state without repeating any effect.
// r[impl kiln.sdlc.guest_move.scenario.uncertain]
pub fn reconcile_move<A, L, R>(
    db: &mut Connection,
    aspen: &A,
    lattice: &L,
    runtime: &R,
    plan: &ContentId,
    now_ms: u64,
) -> Result<GuestMoveState, String>
where
    A: AspenPlacementFencePort,
    L: LatticeGuestReconnectPort,
    R: GuestRuntimePort,
{
    durable_database(db)?;
    aspen.check_available()?;
    lattice.check_available()?;
    let mut state = load_move(db, plan)?
        .ok_or_else(|| "guest_move_unknown: no durable guest move for this plan".to_string())?;
    let Some(uncertain_kind) = state
        .plan
        .steps
        .iter()
        .find(|step| {
            matches!(
                step.status,
                GuestMoveStepStatus::Uncertain | GuestMoveStepStatus::Requested
            )
        })
        .map(|step| step.kind)
    else {
        return Ok(state);
    };

    match uncertain_kind {
        GuestMoveStepKind::Reconnect => match lattice.read_native_reconnect(&state.plan)? {
            NativeReconnectObservation::Reconnected(conf) => {
                state
                    .record_reconnect(conf)
                    .map_err(|e| format!("{}: {}", e.code, e.message))?;
            }
            NativeReconnectObservation::NotConnected { cause } => {
                state
                    .reconcile_step(
                        uncertain_kind,
                        GuestMoveReconcileObservation::Failed { cause },
                    )
                    .map_err(|e| format!("{}: {}", e.code, e.message))?;
            }
            NativeReconnectObservation::StillUnknown { cause } => {
                state
                    .reconcile_step(
                        uncertain_kind,
                        GuestMoveReconcileObservation::StillUnknown { cause },
                    )
                    .map_err(|e| format!("{}: {}", e.code, e.message))?;
            }
        },
        GuestMoveStepKind::Restore if state.aspen_grant.is_none() => {
            match aspen.read_native_placement(&state.plan)? {
                NativePlacementObservation::DestinationOwned(grant) => {
                    state
                        .record_aspen_grant(grant)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                    let obs = runtime.read_native_step(&state.plan, GuestMoveStepKind::Restore)?;
                    state
                        .reconcile_step(GuestMoveStepKind::Restore, obs)
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                }
                NativePlacementObservation::SourceOwned => {
                    state
                        .reconcile_step(
                            GuestMoveStepKind::Restore,
                            GuestMoveReconcileObservation::Failed {
                                cause: "Aspen still reports source ownership".into(),
                            },
                        )
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                }
                NativePlacementObservation::StillUnknown { cause } => {
                    state
                        .reconcile_step(
                            GuestMoveStepKind::Restore,
                            GuestMoveReconcileObservation::StillUnknown { cause },
                        )
                        .map_err(|e| format!("{}: {}", e.code, e.message))?;
                }
            }
        }
        other => {
            let obs = runtime.read_native_step(&state.plan, other)?;
            state
                .reconcile_step(other, obs)
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
        }
    }
    persist_state(db, &state, now_ms)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_fleet_core::guest_move::{GuestRunState, GuestSourceKind};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    fn id(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64))
            .unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    fn durable_db() -> Result<(tempfile::TempDir, Connection), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let db =
            Connection::open(dir.path().join("guest_move.sqlite")).map_err(|e| e.to_string())?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
            .map_err(|e| e.to_string())?;
        init(&db)?;
        Ok((dir, db))
    }

    fn profile() -> GuestCompatibilityProfile {
        GuestCompatibilityProfile {
            vmm_version: "v54.0".into(),
            vmm_binary: id('1'),
            kernel: id('2'),
            initrd: id('3'),
            cpu_profile: id('4'),
            memory_backing: id('5'),
            devices: id('6'),
            vcpus: 2,
            memory_mib: 1024,
        }
    }

    fn source() -> GuestMoveSource {
        GuestMoveSource {
            attempt: id('a'),
            session: id('b'),
            vm: id('c'),
            work: id('d'),
            work_revision: 1,
            fence: 5,
            placement_version: 1,
            source_host: "host-a".into(),
            kind: GuestSourceKind::Guest,
            state: GuestRunState::Running,
            unresolved_prior_move: false,
            profile: profile(),
        }
    }

    fn request(src: &GuestMoveSource) -> GuestMoveRequest {
        GuestMoveRequest {
            attempt: src.attempt.clone(),
            session: src.session.clone(),
            fence: src.fence,
            placement_version: src.placement_version,
            destination: "host-b".into(),
        }
    }

    #[derive(Clone, Default)]
    struct MockPorts {
        calls: Rc<RefCell<Vec<String>>>,
        lost_on_step: Option<GuestMoveStepKind>,
        fail_restore: bool,
        incompatible_dst: bool,
        native_reconcile: BTreeMap<GuestMoveStepKind, GuestMoveReconcileObservation>,
    }

    impl AspenPlacementFencePort for MockPorts {
        fn check_available(&self) -> Result<(), String> {
            Ok(())
        }

        fn admit_destination(
            &self,
            destination: &str,
            profile: &GuestCompatibilityProfile,
        ) -> Result<DestinationAdmission, String> {
            let mut prof = profile.clone();
            if self.incompatible_dst {
                prof.vmm_version = "v53.0".into();
            }
            Ok(DestinationAdmission {
                host: destination.into(),
                profile: prof,
                disk_ready: true,
                has_free_capacity: true,
                draining: false,
            })
        }

        fn grant_destination_placement(
            &mut self,
            plan: &GuestMovePlan,
        ) -> Result<StepReply<DestinationPlacementGrant>, String> {
            self.calls.borrow_mut().push("aspen_grant".into());
            Ok(StepReply::Confirmed(DestinationPlacementGrant {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                fence: plan.request.fence,
                source_host: plan.source_host.clone(),
                source_placement_version: plan.request.placement_version,
                destination_host: plan.request.destination.clone(),
                destination_placement_version: plan.target_placement_version,
                grant_id: id('8'),
                source_resources_fenced: id('9'),
            }))
        }

        fn fence_source_resources(
            &mut self,
            _plan: &GuestMovePlan,
            grant: &DestinationPlacementGrant,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("aspen_fence".into());
            Ok(StepReply::Confirmed(grant.source_resources_fenced.clone()))
        }

        fn read_native_placement(
            &self,
            plan: &GuestMovePlan,
        ) -> Result<NativePlacementObservation, String> {
            Ok(NativePlacementObservation::DestinationOwned(
                DestinationPlacementGrant {
                    plan: plan.identity.clone(),
                    attempt: plan.request.attempt.clone(),
                    session: plan.request.session.clone(),
                    fence: plan.request.fence,
                    source_host: plan.source_host.clone(),
                    source_placement_version: plan.request.placement_version,
                    destination_host: plan.request.destination.clone(),
                    destination_placement_version: plan.target_placement_version,
                    grant_id: id('8'),
                    source_resources_fenced: id('9'),
                },
            ))
        }
    }

    impl LatticeGuestReconnectPort for MockPorts {
        fn check_available(&self) -> Result<(), String> {
            Ok(())
        }

        fn reconnect_restored_guest(
            &mut self,
            _effect: &GuestMoveEffect,
            plan: &GuestMovePlan,
            grant: &DestinationPlacementGrant,
        ) -> Result<StepReply<ReconnectConfirmation>, String> {
            self.calls.borrow_mut().push("reconnect".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Reconnect) {
                return Ok(StepReply::LostReply {
                    cause: "lattice reconnect reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(ReconnectConfirmation {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                epoch: grant.destination_placement_version,
                reconnect_id: id('7'),
            }))
        }

        fn read_native_reconnect(
            &self,
            plan: &GuestMovePlan,
        ) -> Result<NativeReconnectObservation, String> {
            Ok(NativeReconnectObservation::Reconnected(
                ReconnectConfirmation {
                    plan: plan.identity.clone(),
                    attempt: plan.request.attempt.clone(),
                    session: plan.request.session.clone(),
                    epoch: plan.target_placement_version,
                    reconnect_id: id('7'),
                },
            ))
        }
    }

    impl GuestRuntimePort for MockPorts {
        fn pause_source(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("pause".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Pause) {
                return Ok(StepReply::LostReply {
                    cause: "pause reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(id('1')))
        }

        fn capture_checkpoint(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("checkpoint".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Checkpoint) {
                return Ok(StepReply::LostReply {
                    cause: "checkpoint reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(id('2')))
        }

        fn transfer_checkpoint(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _checkpoint: &ContentId,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("transfer".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Transfer) {
                return Ok(StepReply::LostReply {
                    cause: "transfer reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(id('3')))
        }

        fn restore_destination(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _grant: &DestinationPlacementGrant,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("restore".into());
            if self.fail_restore {
                return Ok(StepReply::Failed {
                    cause: "destination restore failed".into(),
                });
            }
            if self.lost_on_step == Some(GuestMoveStepKind::Restore) {
                return Ok(StepReply::LostReply {
                    cause: "restore reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(id('4')))
        }

        fn retire_source(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _grant: &DestinationPlacementGrant,
            _reconnect: &ReconnectConfirmation,
        ) -> Result<StepReply<ContentId>, String> {
            self.calls.borrow_mut().push("retire_source".into());
            if self.lost_on_step == Some(GuestMoveStepKind::RetireSource) {
                return Ok(StepReply::LostReply {
                    cause: "retire reply lost".into(),
                });
            }
            Ok(StepReply::Confirmed(id('5')))
        }

        fn read_native_step(
            &self,
            _plan: &GuestMovePlan,
            step: GuestMoveStepKind,
        ) -> Result<GuestMoveReconcileObservation, String> {
            Ok(self
                .native_reconcile
                .get(&step)
                .cloned()
                .unwrap_or(GuestMoveReconcileObservation::Observed { evidence: id('f') }))
        }
    }

    // r[verify kiln.sdlc.guest_move]
    #[test]
    fn fails_closed_by_default_before_journal_write_or_external_effect() -> Result<(), String> {
        let (_dir, mut db) = durable_db()?;
        let mut aspen = UnavailableAspenPlacementFence;
        let mut lattice = UnavailableLatticeGuestReconnect;
        let mut runtime = MockPorts::default();
        let src = source();
        let req = request(&src);

        let err = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut runtime,
            &src,
            &req,
            100,
        )
        .err()
        .ok_or("default ports must fail closed")?;
        assert!(err.starts_with("guest_move_unsupported:"));
        assert!(runtime.calls.borrow().is_empty());
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM hosted_guest_move", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(rows, 0);
        Ok(())
    }

    // r[verify kiln.sdlc.guest_move.scenario.restored]
    #[test]
    fn executes_full_ordered_move_and_rejects_duplicate_source() -> Result<(), String> {
        let (_dir, mut db) = durable_db()?;
        let mut ports = MockPorts::default();
        let mut aspen = ports.clone();
        let mut lattice = ports.clone();
        let src = source();
        let req = request(&src);

        let result = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut ports,
            &src,
            &req,
            1_000,
        )?;
        assert_eq!(result.outcome, GuestMoveOutcome::Completed);
        assert!(result.source_retired());
        assert_eq!(
            *ports.calls.borrow(),
            vec![
                "pause",
                "checkpoint",
                "transfer",
                "aspen_grant",
                "restore",
                "reconnect",
                "aspen_fence",
                "retire_source"
            ]
        );
        Ok(())
    }

    // r[verify kiln.sdlc.guest_move.scenario.uncertain]
    #[test]
    fn lost_reply_at_each_step_marks_uncertain_never_retries_or_retires_source()
    -> Result<(), String> {
        for step in GuestMoveStepKind::ORDERED {
            let (_dir, mut db) = durable_db()?;
            let mut ports = MockPorts {
                lost_on_step: Some(step),
                ..Default::default()
            };
            let mut aspen = ports.clone();
            let mut lattice = ports.clone();
            let src = source();
            let req = request(&src);

            let state = execute_move(
                &mut db,
                &mut aspen,
                &mut lattice,
                &mut ports,
                &src,
                &req,
                1_000,
            )?;
            assert_eq!(state.outcome, GuestMoveOutcome::Uncertain, "step={step:?}");
            assert_eq!(
                state.step(step).map(|s| s.status),
                Some(GuestMoveStepStatus::Uncertain),
                "step={step:?}"
            );
            assert!(!state.source_retired(), "step={step:?}");
            // Duplicate source attempt is refused while Uncertain!
            let dup = execute_move(
                &mut db,
                &mut aspen,
                &mut lattice,
                &mut ports,
                &src,
                &req,
                1_001,
            );
            assert!(
                dup.err()
                    .is_some_and(|e| e.starts_with("guest_move_duplicate_source:")),
                "step={step:?}"
            );

            // Reconcile reads native state without repeating the effect.
            let calls_before = ports.calls.borrow().len();
            let reconciled = reconcile_move(
                &mut db,
                &aspen,
                &lattice,
                &ports,
                &state.plan.identity,
                1_002,
            )?;
            assert_eq!(ports.calls.borrow().len(), calls_before);
            assert_eq!(
                reconciled.step(step).map(|s| s.status),
                Some(GuestMoveStepStatus::Observed),
                "step={step:?}"
            );
        }
        Ok(())
    }

    // r[verify kiln.sdlc.guest_move.scenario.uncertain]
    #[test]
    fn failed_restore_and_incompatible_destination_never_retire_source() -> Result<(), String> {
        let (_dir, mut db) = durable_db()?;
        let mut ports = MockPorts {
            incompatible_dst: true,
            ..Default::default()
        };
        let mut aspen = ports.clone();
        let mut lattice = ports.clone();
        let src = source();
        let req = request(&src);
        let incompatible = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut ports,
            &src,
            &req,
            10,
        );
        assert!(
            incompatible
                .err()
                .is_some_and(|e| e.starts_with("guest_move_incompatible_destination:"))
        );
        assert!(ports.calls.borrow().is_empty());

        let mut ports = MockPorts {
            fail_restore: true,
            ..Default::default()
        };
        let mut aspen = ports.clone();
        let mut lattice = ports.clone();
        let state = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut ports,
            &src,
            &req,
            20,
        )?;
        assert_eq!(state.outcome, GuestMoveOutcome::RestoreFailedPaused);
        assert!(!state.source_retired());
        assert!(
            !ports
                .calls
                .borrow()
                .iter()
                .any(|call| call == "retire_source")
        );
        Ok(())
    }

    // r[verify kiln.aspen_molten.consensus_coordination]
    // r[verify kiln.aspen_molten.consensus_coordination.scenario]
    #[test]
    fn molten_raft_and_coordination_fencing_admits_move_and_rejects_stale_and_split_brain()
    -> Result<(), String> {
        let voters = vec![
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
            "aspen1".to_owned(),
        ];

        // 1. Happy path: 3-voter Raft quorum + molten-coordination-core FencingToken admits full move.
        {
            let (_dir, mut db) = durable_db()?;
            let mut aspen = MoltenAspenPlacementFence::new(
                voters.clone(),
                "britton-desktop",
                vec!["host-a".to_owned(), "host-b".to_owned()],
            )?;
            assert_eq!(aspen.current_raft_term(), 1);
            let commit_before = aspen.current_commit_index();
            let mut runtime = MockPorts::default();
            let mut lattice = runtime.clone();
            let mut src = source();
            src.source_host = "britton-desktop".to_owned();
            let mut req = request(&src);
            req.destination = "aspen3".to_owned();

            let state = execute_move(
                &mut db,
                &mut aspen,
                &mut lattice,
                &mut runtime,
                &src,
                &req,
                5_000,
            )?;
            assert_eq!(state.outcome, GuestMoveOutcome::Completed);
            assert!(state.source_retired());
            assert!(aspen.current_commit_index() > commit_before);

            let lock = aspen
                .active_lock(&src.attempt, &src.session)
                .ok_or("expected committed molten-coordination-core LockState")?;
            assert_eq!(lock.owner, "aspen3");
            assert_eq!(lock.token, req.fence);
            let grant = state
                .aspen_grant
                .as_ref()
                .ok_or("expected recorded DestinationPlacementGrant")?;
            assert_eq!(lock.token_ref, format!("blake3:{}", grant.grant_id.as_str()));
            assert_eq!(
                aspen.read_native_placement(&state.plan)?,
                NativePlacementObservation::DestinationOwned(grant.clone())
            );
        }

        // 2. Stale-fence rejection: a contending host commits a higher FencingToken -> stale move aborts fail-closed!
        {
            let (_dir, mut db) = durable_db()?;
            let mut aspen = MoltenAspenPlacementFence::new(
                voters.clone(),
                "britton-desktop",
                vec!["aspen3".to_owned(), "aspen1".to_owned()],
            )?;
            let mut runtime = MockPorts::default();
            let mut lattice = runtime.clone();
            let mut src = source();
            src.source_host = "britton-desktop".to_owned();
            src.fence = 5;
            let mut req = request(&src);
            req.destination = "aspen3".to_owned();

            let higher_tok = aspen.commit_contending_placement_lock(
                &src.attempt,
                &src.session,
                "aspen1",
                9,
            )?;
            assert_eq!(higher_tok.token, 9);

            let state = execute_move(
                &mut db,
                &mut aspen,
                &mut lattice,
                &mut runtime,
                &src,
                &req,
                6_000,
            )?;
            assert_eq!(state.outcome, GuestMoveOutcome::Aborted);
            assert!(!state.source_retired());
            assert!(
                !runtime
                    .calls
                    .borrow()
                    .iter()
                    .any(|c| c == "restore" || c == "retire_source"),
                "stale-fence move must never restore destination or retire source"
            );
            let diag = state
                .step(GuestMoveStepKind::Restore)
                .and_then(|s| s.diagnostic.as_deref())
                .unwrap_or("");
            assert!(
                diag.starts_with("guest_move_stale_fence:"),
                "expected guest_move_stale_fence diagnostic, got: {diag}"
            );
        }

        // 3. Split-brain / quorum loss: partitioning 2 of 3 Raft voters fails closed before any write or effect!
        {
            let (_dir, mut db) = durable_db()?;
            let mut aspen = MoltenAspenPlacementFence::new(
                voters,
                "britton-desktop",
                vec!["aspen3".to_owned()],
            )?;
            aspen.set_node_partitioned("aspen3", true);
            aspen.set_node_partitioned("aspen1", true);

            let mut runtime = MockPorts::default();
            let mut lattice = runtime.clone();
            let mut src = source();
            src.source_host = "britton-desktop".to_owned();
            let mut req = request(&src);
            req.destination = "aspen3".to_owned();

            let err = execute_move(
                &mut db,
                &mut aspen,
                &mut lattice,
                &mut runtime,
                &src,
                &req,
                7_000,
            )
            .err()
            .ok_or("quorum loss must fail closed")?;
            assert!(
                err.starts_with("guest_move_quorum_unavailable:"),
                "expected quorum_unavailable error, got: {err}"
            );
            assert!(runtime.calls.borrow().is_empty());
            let rows: i64 = db
                .query_row("SELECT COUNT(*) FROM hosted_guest_move", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(rows, 0, "split-brain refusal must write zero journal rows");
        }
        Ok(())
    }
}
