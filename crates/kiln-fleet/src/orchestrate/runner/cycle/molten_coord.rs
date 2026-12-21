//! Aspen/Molten consensus and coordination driver for [`super::Dispatcher`].
//!
//! Backs multi-host dispatcher leadership and monotonic fencing tokens with
//! real `molten-raft-core` voter quorum transitions and real
//! `molten-coordination-core` `CoordinationState` / `FencingToken` claims,
//! plus a Lattice workflow dispatch hook referencing
//! `workflows/kiln-distributed-aspen.ncl` and `workflows/kiln-factory-loop.ncl`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use molten_coordination_core::chronology::{
    CoordinationTimeSample, admit_time_sample, lease_expiry,
};
use molten_coordination_core::committed::{CoordinationState, CoordinationTokenClaim};
use molten_coordination_core::tokens::{FencingToken, bind_token_claim};
use molten_coordination_core::vocab::SERVICE_ELECTION;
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
use serde::{Deserialize, Serialize};

use super::concurrent::{CoordinatorLeaseGate, DispatcherLane, LeadershipLease};

/// Canonical Lattice workflow for multi-host Aspen/Molten elastic autoscaling
/// and placement orchestration.
pub(crate) const LATTICE_DISTRIBUTED_ASPEN_WORKFLOW: &str = "workflows/kiln-distributed-aspen.ncl";
/// Canonical Lattice workflow name for distributed Aspen autoscaling.
pub(crate) const LATTICE_DISTRIBUTED_ASPEN_NAME: &str = "kiln-distributed-aspen";
/// Canonical Lattice workflow for autonomous software-factory verification loops.
pub(crate) const LATTICE_FACTORY_LOOP_WORKFLOW: &str = "workflows/kiln-factory-loop.ncl";
/// Canonical Lattice workflow name for the software-factory loop.
pub(crate) const LATTICE_FACTORY_LOOP_NAME: &str = "kiln-factory-loop";

const DEFAULT_ELECTION_KEY: &str = "kiln-fleet-dispatcher-leader";
const DEFAULT_LEASE_TTL_MS: u64 = 30_000;
const RAFT_SERVICE_GENERATION: u64 = 1;
const RAFT_CONFIG_EPOCH: u64 = 1;
const RAFT_FENCING_EPOCH: u64 = 1;
const RAFT_HEARTBEAT_TICKS: u64 = 2;
const RAFT_ELECTION_MIN_TICKS: u64 = 4;
const RAFT_ELECTION_MAX_TICKS: u64 = 8;
const RAFT_EFFECT_LIMIT: usize = 32;
const RAFT_REQUEST_RETENTION: u64 = 2_048;

/// Canonical BLAKE3 packed-Preserves identity implementation for `molten-raft-core`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KilnRaftIdentity;

impl KilnRaftIdentity {
    fn entry_value(entry: &ReplicatedEntry) -> molten_preserves_core::model::PackedValue {
        record(
            "kiln-raft-entry-v1",
            vec![
                u64_value(entry.index),
                u64_value(entry.term),
                string(&entry.request_ref),
                string(&entry.command_ref),
                string(&entry.command_schema_ref),
            ],
        )
    }

    pub(crate) fn labeled_ref(domain: &str, label: &str) -> String {
        canonical_hash(&record(
            "kiln-raft-ref-v1",
            vec![string(domain), string(label)],
        ))
    }
}

impl ReplicaIdentity for KilnRaftIdentity {
    fn election_timer_ref(&self, timer: &ElectionTimer<'_>) -> Result<String, IdentityError> {
        Ok(canonical_hash(&record(
            "kiln-election-timer-v1",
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
            "kiln-raft-snapshot-v1",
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
            "kiln-recovery-barrier-v1",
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
            "kiln-recovery-corpus-v1",
            vec![
                u64_value(corpus.term),
                u64_value(corpus.commit_index),
                snapshot_ref,
                sequence(entries),
            ],
        )))
    }
}

/// Typed dispatch plan binding a fenced Aspen/Molten leader decision to one of
/// Kiln's typed Lattice workflows (`workflows/kiln-distributed-aspen.ncl` or
/// `workflows/kiln-factory-loop.ncl`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LatticeWorkflowDispatchPlan {
    pub(crate) workflow_name: String,
    pub(crate) workflow_path: String,
    pub(crate) reason: String,
    pub(crate) leader: String,
    pub(crate) raft_term: u64,
    pub(crate) raft_commit_index: u64,
    pub(crate) fencing_token: u64,
    pub(crate) token_ref: Option<String>,
    pub(crate) backlog_depth: usize,
    pub(crate) active_workers: usize,
}

#[derive(Debug)]
struct MoltenDriverState {
    replicas: BTreeMap<String, ReplicaState>,
    quorum_size: usize,
    partitioned_nodes: BTreeSet<String>,
    active_leader: Option<String>,
    coordination: CoordinationState,
    active_token: Option<FencingToken>,
    proposal_seq: u64,
}

// r[impl kiln.aspen_molten.consensus_coordination]
// r[impl kiln.fleet.dispatcher_concurrent_tasks]
/// Multi-host dispatcher coordination driver backed by real `molten-raft-core`
/// quorum replication and `molten-coordination-core` fencing tokens.
#[derive(Debug)]
pub(crate) struct MoltenCoordinationDriver {
    local_node: String,
    election_key: String,
    lease_ttl_ms: u64,
    state: Mutex<MoltenDriverState>,
    last_committed_fence: AtomicU64,
}

impl MoltenCoordinationDriver {
    /// Construct a validated static voter group (3 or 5 voters) using real
    /// `molten-raft-core` profile & membership admission plus an initialized
    /// `molten-coordination-core` `CoordinationState`.
    pub(crate) fn new_cluster(
        local_node: impl Into<String>,
        voters: Vec<String>,
        lease_ttl_ms: u64,
    ) -> Result<Self, String> {
        let local_node = local_node.into();
        let voter_count_u32 = u32::try_from(voters.len())
            .map_err(|_| "molten cluster voter count overflow".to_owned())?;
        let voter_count = StaticVoterCount::from_voters(voter_count_u32).ok_or_else(|| {
            format!(
                "molten-raft-core requires 3 or 5 static voters, got {}",
                voters.len()
            )
        })?;
        let profile = build_raft_profile(&local_node);
        validate_profile(&profile, voter_count)
            .map_err(|err| format!("molten-raft-core profile validation failed: {err}"))?;

        let membership_ref = KilnRaftIdentity::labeled_ref("membership", DEFAULT_ELECTION_KEY);
        let binding = MembershipBinding {
            membership_ref: &membership_ref,
            config_epoch: RAFT_CONFIG_EPOCH,
            voter_count,
        };
        let mut replicas = BTreeMap::new();
        for voter in &voters {
            let raw_membership = StaticMembership {
                membership_ref: membership_ref.clone(),
                config_epoch: RAFT_CONFIG_EPOCH,
                voters: voters.clone(),
            };
            let admitted = validate_membership(voter, raw_membership, &binding)
                .map_err(|err| format!("molten-raft-core membership admission failed: {err}"))?;
            let replica =
                initial_state(voter.clone(), admitted, profile.clone(), &KilnRaftIdentity)
                    .map_err(|err| format!("molten-raft-core initial_state failed: {err}"))?;
            replicas.insert(voter.clone(), replica);
        }
        if !replicas.contains_key(&local_node) {
            return Err(format!(
                "local coordinator {local_node} is not a voter in the Molten cluster"
            ));
        }
        let quorum_size = usize::try_from(voter_count.quorum())
            .map_err(|_| "molten quorum size conversion failed".to_owned())?;
        let time_basis_ref = KilnRaftIdentity::labeled_ref("time-basis", "kiln-fleet-monotonic-ms");
        let coordination = CoordinationState {
            next_fencing_token: 1,
            time_basis_ref,
            time_ticks: 0,
            ..CoordinationState::default()
        };
        Ok(Self {
            local_node,
            election_key: DEFAULT_ELECTION_KEY.to_owned(),
            lease_ttl_ms: if lease_ttl_ms == 0 {
                DEFAULT_LEASE_TTL_MS
            } else {
                lease_ttl_ms
            },
            state: Mutex::new(MoltenDriverState {
                replicas,
                quorum_size,
                partitioned_nodes: BTreeSet::new(),
                active_leader: None,
                coordination,
                active_token: None,
                proposal_seq: 0,
            }),
            last_committed_fence: AtomicU64::new(0),
        })
    }

    /// Convenience constructor for a 3-voter cluster with default lease TTL.
    #[cfg(test)]
    pub(crate) fn new_three_voter(
        local_node: impl Into<String>,
        voters: [String; 3],
    ) -> Result<Self, String> {
        Self::new_cluster(local_node, voters.to_vec(), DEFAULT_LEASE_TTL_MS)
    }

    /// Elect `candidate_id` via real `molten-raft-core` RequestVote / VoteResponse
    /// quorum transitions, commit a leadership entry to a majority of voters,
    /// and bind a strictly monotonic `molten-coordination-core` [`FencingToken`]
    /// to the committed Raft receipt.
    pub(crate) fn elect_leader(
        &self,
        candidate_id: &str,
        now_ms: u64,
    ) -> Result<FencingToken, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "molten coordination lock poisoned".to_owned())?;
        if !guard.replicas.contains_key(candidate_id) {
            return Err(format!(
                "candidate {candidate_id} is not a voter in this Molten Raft cluster"
            ));
        }
        if guard.partitioned_nodes.contains(candidate_id) {
            return Err(format!(
                "quorum_unavailable: candidate {candidate_id} is partitioned from the Raft cluster"
            ));
        }
        let reachable_count = guard
            .replicas
            .keys()
            .filter(|id| !guard.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable_count < guard.quorum_size {
            return Err(format!(
                "quorum_unavailable: only {reachable_count} reachable voters (need {})",
                guard.quorum_size
            ));
        }

        // Step 0: Mark prior leader contact as lapsed on reachable followers so Raft §9.6
        // Pre-Vote allows the failover election after an election timeout.
        let reachable_followers: Vec<String> = guard
            .replicas
            .iter()
            .filter(|(id, r)| {
                !guard.partitioned_nodes.contains(id.as_str())
                    && r.role == ReplicaRole::Follower
                    && r.is_leader_contact_fresh
            })
            .map(|(id, _)| id.clone())
            .collect();
        for follower_id in reachable_followers {
            if let Some(replica) = guard.replicas.get(&follower_id).cloned()
                && let Ok(lapsed) = apply_replica_event(
                    &replica,
                    ReplicaEvent::LeaderContactLapsed,
                    &KilnRaftIdentity,
                )
            {
                guard.replicas.insert(follower_id, lapsed.next);
            }
        }

        // Step 1: Candidate triggers ElectionTimeout -> PreVote -> RequestVote.
        let timer_ref = guard
            .replicas
            .get(candidate_id)
            .ok_or_else(|| format!("missing replica {candidate_id}"))?
            .active_election_timer_ref
            .clone();
        let election_step = {
            let replica = guard
                .replicas
                .get(candidate_id)
                .ok_or_else(|| format!("missing replica {candidate_id}"))?;
            apply_replica_event(
                replica,
                ReplicaEvent::ElectionTimeout { timer_ref },
                &KilnRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core election timeout failed: {err}"))?
        };
        guard
            .replicas
            .insert(candidate_id.to_owned(), election_step.next);
        deliver_envelopes(&mut guard, &election_step.effects)?;

        // Confirm candidate won Raft leadership in a higher term.
        let (elected_term, is_leader) = guard
            .replicas
            .get(candidate_id)
            .map(|r| (r.current_term, r.role == ReplicaRole::Leader))
            .ok_or_else(|| format!("missing replica {candidate_id}"))?;
        if !is_leader {
            return Err(format!(
                "raft_election_failed: {candidate_id} did not obtain majority votes in term {elected_term}"
            ));
        }

        // Step 2: Commit the leader no-op via HeartbeatTimeout -> AppendEntries -> AppendResponse.
        let hb_step = {
            let leader = guard
                .replicas
                .get(candidate_id)
                .ok_or_else(|| format!("missing leader {candidate_id}"))?;
            apply_replica_event(leader, ReplicaEvent::HeartbeatTimeout, &KilnRaftIdentity)
                .map_err(|err| format!("molten-raft-core heartbeat failed: {err}"))?
        };
        guard.replicas.insert(candidate_id.to_owned(), hb_step.next);
        deliver_envelopes(&mut guard, &hb_step.effects)?;

        // Step 3: Propose a committed coordination leadership entry through Raft.
        guard.proposal_seq = guard.proposal_seq.saturating_add(1);
        let seq = guard.proposal_seq;
        let request_ref =
            KilnRaftIdentity::labeled_ref("leader-req", &format!("{candidate_id}:{seq}:{now_ms}"));
        let command_ref = KilnRaftIdentity::labeled_ref(
            "leader-cmd",
            &format!("{}:{candidate_id}:{elected_term}:{seq}", self.election_key),
        );
        let command_schema_ref =
            KilnRaftIdentity::labeled_ref("schema", "kiln.fleet.coordination.leader.v1");

        let propose_step = {
            let leader = guard
                .replicas
                .get(candidate_id)
                .ok_or_else(|| format!("missing leader {candidate_id}"))?;
            apply_replica_event(
                leader,
                ReplicaEvent::Propose {
                    request_ref: request_ref.clone(),
                    command_ref: command_ref.clone(),
                    command_schema_ref,
                },
                &KilnRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core propose failed: {err}"))?
        };
        guard
            .replicas
            .insert(candidate_id.to_owned(), propose_step.next);
        deliver_envelopes(&mut guard, &propose_step.effects)?;

        // Propagate leader_commit to followers so all reachable replicas advance commit_index.
        let commit_hb = {
            let leader = guard
                .replicas
                .get(candidate_id)
                .ok_or_else(|| format!("missing leader {candidate_id}"))?;
            apply_replica_event(leader, ReplicaEvent::HeartbeatTimeout, &KilnRaftIdentity)
                .map_err(|err| format!("molten-raft-core commit heartbeat failed: {err}"))?
        };
        guard
            .replicas
            .insert(candidate_id.to_owned(), commit_hb.next);
        deliver_envelopes(&mut guard, &commit_hb.effects)?;

        let (commit_index, confirmed_term) = guard
            .replicas
            .get(candidate_id)
            .map(|r| (r.commit_index, r.quorum_confirmed_term))
            .ok_or_else(|| format!("missing leader {candidate_id}"))?;
        if confirmed_term != Some(elected_term) {
            return Err(format!(
                "raft_quorum_unconfirmed: leader {candidate_id} lacks quorum confirmation in term {elected_term}"
            ));
        }

        // Step 4: Bind a strictly monotonic `molten-coordination-core` FencingToken to the Raft commit receipt.
        let sample_ticks = now_ms.max(guard.coordination.time_ticks);
        let sample = CoordinationTimeSample {
            time_basis_ref: guard.coordination.time_basis_ref.clone(),
            ticks: sample_ticks,
        };
        let admitted_now = admit_time_sample(&guard.coordination, &sample)
            .map_err(|err| format!("molten-coordination-core clock admission failed: {err}"))?;
        let expires_at = lease_expiry(Some(self.lease_ttl_ms), admitted_now)
            .map_err(|err| format!("molten-coordination-core lease expiry failed: {err}"))?;

        let token_num = guard.coordination.next_fencing_token.max(
            self.last_committed_fence
                .load(Ordering::Acquire)
                .saturating_add(1),
        );
        guard.coordination.next_fencing_token = token_num
            .checked_add(1)
            .ok_or_else(|| "molten fencing token overflow".to_owned())?;
        guard.coordination.time_ticks = admitted_now;

        // Clean turnover: remove superseded leader entry so `bind_token_claim` / `install_token_claim`
        // installs the new leader without displacing an active holder.
        guard.coordination.elections.remove(&self.election_key);

        let claim = CoordinationTokenClaim {
            service: SERVICE_ELECTION.to_owned(),
            key: self.election_key.clone(),
            owner: candidate_id.to_owned(),
            token: token_num,
            lease_epoch: elected_term,
            lease_expires_at: expires_at,
        };
        let commit_receipt_ref = KilnRaftIdentity::labeled_ref(
            "raft-commit-receipt",
            &format!("{candidate_id}:{elected_term}:{commit_index}:{request_ref}:{command_ref}"),
        );
        let token = bind_token_claim(&mut guard.coordination, &claim, &commit_receipt_ref)
            .map_err(|err| format!("molten-coordination-core bind_token_claim failed: {err}"))?;

        guard.active_leader = Some(candidate_id.to_owned());
        guard.active_token = Some(token.clone());
        self.last_committed_fence
            .fetch_max(token.token, Ordering::AcqRel);
        Ok(token)
    }

    /// Renew the local leader's coordination lease via a real `molten-raft-core`
    /// heartbeat quorum round-trip when this node still holds confirmed Raft
    /// leadership and voter quorum.
    ///
    /// Preserves the current monotonic fencing token and term so concurrent
    /// dispatcher lanes stay healthy past `t + lease_ttl_ms`, while failing
    /// closed immediately if leadership or quorum has been lost.
    #[cfg(test)]
    pub(crate) fn renew_leader_lease(&self, now_ms: u64) -> Result<u64, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "molten coordination lock poisoned".to_owned())?;
        self.renew_leader_lease_locked(&mut guard, now_ms)
    }

    fn renew_leader_lease_locked(
        &self,
        guard: &mut MoltenDriverState,
        now_ms: u64,
    ) -> Result<u64, String> {
        if guard.partitioned_nodes.contains(&self.local_node) {
            return Err(format!(
                "quorum_lost: leader {} is partitioned from the Raft cluster",
                self.local_node
            ));
        }
        let reachable = guard
            .replicas
            .keys()
            .filter(|id| !guard.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable < guard.quorum_size {
            return Err(format!(
                "quorum_lost: reachable voters {reachable} below quorum {}",
                guard.quorum_size
            ));
        }
        if guard.active_leader.as_deref() != Some(self.local_node.as_str()) {
            return Err(format!(
                "stale_leader_fence: local node {} is not active leader {:?}",
                self.local_node, guard.active_leader
            ));
        }
        let hb_step = {
            let local_replica = guard.replicas.get(&self.local_node).ok_or_else(|| {
                format!("stale_leader_fence: missing replica {}", self.local_node)
            })?;
            if local_replica.role != ReplicaRole::Leader
                || local_replica.quorum_confirmed_term != Some(local_replica.current_term)
            {
                return Err(format!(
                    "stale_leader_fence: {} is no longer a quorum-confirmed Raft leader",
                    self.local_node
                ));
            }
            apply_replica_event(
                local_replica,
                ReplicaEvent::HeartbeatTimeout,
                &KilnRaftIdentity,
            )
            .map_err(|err| format!("molten-raft-core renewal heartbeat failed: {err}"))?
        };
        guard.replicas.insert(self.local_node.clone(), hb_step.next);
        deliver_envelopes(guard, &hb_step.effects)?;

        let is_still_leader = guard.replicas.get(&self.local_node).is_some_and(|r| {
            r.role == ReplicaRole::Leader && r.quorum_confirmed_term == Some(r.current_term)
        });
        if !is_still_leader {
            return Err(format!(
                "stale_leader_fence: {} lost Raft leadership during lease renewal",
                self.local_node
            ));
        }

        let sample_ticks = now_ms.max(guard.coordination.time_ticks);
        let sample = CoordinationTimeSample {
            time_basis_ref: guard.coordination.time_basis_ref.clone(),
            ticks: sample_ticks,
        };
        let admitted_now = admit_time_sample(&guard.coordination, &sample)
            .map_err(|err| format!("molten-coordination-core renewal clock failed: {err}"))?;
        let new_expires_at = lease_expiry(Some(self.lease_ttl_ms), admitted_now)
            .map_err(|err| format!("molten-coordination-core renewal expiry failed: {err}"))?;
        let election = guard
            .coordination
            .elections
            .get_mut(&self.election_key)
            .ok_or_else(|| "stale_coordination_token: no active election lease".to_owned())?;
        if election.leader != self.local_node {
            return Err(format!(
                "stale_leader_fence: coordination election owned by {}, not {}",
                election.leader, self.local_node
            ));
        }
        election.lease_expires_at = new_expires_at;
        guard.coordination.time_ticks = admitted_now;
        Ok(new_expires_at)
    }

    /// Mark a voter as partitioned or healed (for deterministic fault / split-brain testing).
    pub(crate) fn set_node_partitioned(&self, node_id: &str, partitioned: bool) {
        if let Ok(mut guard) = self.state.lock() {
            if partitioned {
                guard.partitioned_nodes.insert(node_id.to_owned());
            } else {
                guard.partitioned_nodes.remove(node_id);
            }
        }
    }

    fn active_replica_progress(&self) -> (u64, u64) {
        self.state.lock().map_or((0, 0), |guard| {
            guard
                .active_leader
                .as_ref()
                .and_then(|id| guard.replicas.get(id))
                .or_else(|| guard.replicas.get(&self.local_node))
                .map_or((0, 0), |replica| {
                    (replica.current_term, replica.commit_index)
                })
        })
    }

    #[must_use]
    pub(crate) fn current_raft_term(&self) -> u64 {
        self.active_replica_progress().0
    }

    #[must_use]
    pub(crate) fn current_commit_index(&self) -> u64 {
        self.active_replica_progress().1
    }

    #[must_use]
    pub(crate) fn active_leader(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|guard| guard.active_leader.clone())
    }

    #[must_use]
    pub(crate) fn active_fencing_token(&self) -> Option<FencingToken> {
        self.state
            .lock()
            .ok()
            .and_then(|guard| guard.active_token.clone())
    }

    #[must_use]
    pub(crate) fn last_committed_fence(&self) -> u64 {
        self.last_committed_fence.load(Ordering::Acquire)
    }

    /// Build a fenced Lattice workflow dispatch plan referencing
    /// `workflows/kiln-distributed-aspen.ncl` (under backlog pressure) or
    /// `workflows/kiln-factory-loop.ncl` (steady-state verification).
    /// Fails closed unless this coordinator currently holds a valid Raft +
    /// `molten-coordination-core` leadership lease.
    pub(crate) fn plan_lattice_dispatch(
        &self,
        backlog_depth: usize,
        active_workers: usize,
        now_ms: u64,
    ) -> Result<LatticeWorkflowDispatchPlan, String> {
        let lease = self
            .acquire_lease(DispatcherLane::AutonomousReconcile, now_ms)
            .ok_or_else(|| {
                format!(
                    "lattice_dispatch_denied: coordinator {} does not hold an active Molten leadership lease",
                    self.local_node
                )
            })?;
        self.validate_mutation_fence(&lease, DispatcherLane::AutonomousReconcile, now_ms)?;
        let (workflow_name, workflow_path, reason) = if backlog_depth > active_workers {
            (
                LATTICE_DISTRIBUTED_ASPEN_NAME.to_owned(),
                LATTICE_DISTRIBUTED_ASPEN_WORKFLOW.to_owned(),
                format!(
                    "backlog ({backlog_depth}) exceeds active workers ({active_workers}); dispatching Aspen elastic scale/placement DAG"
                ),
            )
        } else {
            (
                LATTICE_FACTORY_LOOP_NAME.to_owned(),
                LATTICE_FACTORY_LOOP_WORKFLOW.to_owned(),
                format!(
                    "backlog ({backlog_depth}) within active worker capacity ({active_workers}); dispatching factory verification DAG"
                ),
            )
        };
        Ok(LatticeWorkflowDispatchPlan {
            workflow_name,
            workflow_path,
            reason,
            leader: lease.leader,
            raft_term: self.current_raft_term(),
            raft_commit_index: self.current_commit_index(),
            fencing_token: lease.fencing_token,
            token_ref: self.active_fencing_token().map(|t| t.token_ref),
            backlog_depth,
            active_workers,
        })
    }

    /// Claim an Aspen Wave 3 durable scheduled tick (`cairn-intake`,
    /// `github-poll`, `spec-sync`, `status-reporter`) strictly behind this
    /// driver's `molten-raft-core` + `molten-coordination-core` leader fence.
    /// Fails closed on standbys, partitioned nodes, or deposed leaders.
    pub(crate) fn claim_fenced_schedule_tick(
        &self,
        kind: crate::orchestrate::plane::cluster::schedule::ScheduledTickKind,
        tick_seq: u64,
        now_ms: u64,
    ) -> Result<crate::orchestrate::plane::cluster::schedule::DurableScheduleClaim, String> {
        let lease = self
            .acquire_lease(DispatcherLane::AutonomousReconcile, now_ms)
            .ok_or_else(|| {
                format!(
                    "schedule_claim_denied: node {} is not the fenced Molten leader for `{kind}`",
                    self.local_node
                )
            })?;
        let fence =
            self.validate_mutation_fence(&lease, DispatcherLane::AutonomousReconcile, now_ms)?;
        let term = self.current_raft_term();
        let lease_until_ms = lease
            .expires_at_ms
            .unwrap_or_else(|| now_ms.saturating_add(self.lease_ttl_ms));
        let claim_digest =
            crate::orchestrate::plane::cluster::schedule::compute_schedule_claim_digest(
                kind,
                &lease.leader,
                term,
                fence,
                tick_seq,
                now_ms,
                lease_until_ms,
            );
        Ok(
            crate::orchestrate::plane::cluster::schedule::DurableScheduleClaim {
                kind,
                leader_node: lease.leader,
                term,
                fencing_token: fence,
                tick_seq,
                claimed_at_ms: now_ms,
                lease_until_ms,
                claim_digest,
            },
        )
    }
}

impl CoordinatorLeaseGate for MoltenCoordinationDriver {
    fn acquire_lease(&self, _lane: DispatcherLane, now_ms: u64) -> Option<LeadershipLease> {
        let mut guard = self.state.lock().ok()?;
        if guard.partitioned_nodes.contains(&self.local_node) {
            return None;
        }
        let reachable = guard
            .replicas
            .keys()
            .filter(|id| !guard.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable < guard.quorum_size {
            return None;
        }
        if guard.active_leader.as_deref() != Some(self.local_node.as_str()) {
            return None;
        }
        let (epoch, needs_renewal) = {
            let local_replica = guard.replicas.get(&self.local_node)?;
            if local_replica.role != ReplicaRole::Leader
                || local_replica.quorum_confirmed_term != Some(local_replica.current_term)
            {
                return None;
            }
            let election = guard.coordination.elections.get(&self.election_key)?;
            if election.leader != self.local_node {
                return None;
            }
            let renew_horizon = self.lease_ttl_ms / 2;
            (
                local_replica.current_term,
                now_ms.saturating_add(renew_horizon) >= election.lease_expires_at,
            )
        };
        if needs_renewal {
            self.renew_leader_lease_locked(&mut guard, now_ms).ok()?;
        }
        let election = guard.coordination.elections.get(&self.election_key)?;
        if election.leader != self.local_node || now_ms >= election.lease_expires_at {
            return None;
        }
        let floor = self.last_committed_fence.load(Ordering::Acquire);
        if election.token < floor {
            return None;
        }
        Some(LeadershipLease {
            leader: self.local_node.clone(),
            epoch,
            fencing_token: election.token,
            expires_at_ms: Some(election.lease_expires_at),
        })
    }

    fn validate_mutation_fence(
        &self,
        lease: &LeadershipLease,
        _lane: DispatcherLane,
        now_ms: u64,
    ) -> Result<u64, String> {
        if lease.fencing_token == 0 {
            return Err("stale_fencing_token: fencing token must be positive".to_owned());
        }
        let floor = self.last_committed_fence.load(Ordering::Acquire);
        if lease.fencing_token < floor {
            return Err(format!(
                "stale_fencing_token: presented token {} is below last committed fence {floor}",
                lease.fencing_token
            ));
        }
        let guard = self
            .state
            .lock()
            .map_err(|_| "molten coordination lock poisoned".to_owned())?;
        if guard.partitioned_nodes.contains(&lease.leader) {
            return Err(format!(
                "quorum_lost: leader {} is partitioned from the Raft cluster",
                lease.leader
            ));
        }
        let reachable = guard
            .replicas
            .keys()
            .filter(|id| !guard.partitioned_nodes.contains(id.as_str()))
            .count();
        if reachable < guard.quorum_size {
            return Err(format!(
                "quorum_lost: reachable voters {reachable} below quorum {}",
                guard.quorum_size
            ));
        }
        if guard.active_leader.as_deref() != Some(lease.leader.as_str()) {
            return Err(format!(
                "stale_leader_fence: lease leader {} superseded by {:?}",
                lease.leader, guard.active_leader
            ));
        }
        let replica = guard.replicas.get(&lease.leader).ok_or_else(|| {
            format!(
                "stale_leader_fence: leader {} absent from Raft group",
                lease.leader
            )
        })?;
        if replica.role != ReplicaRole::Leader
            || replica.quorum_confirmed_term != Some(replica.current_term)
        {
            return Err(format!(
                "stale_leader_fence: {} is no longer a quorum-confirmed Raft leader",
                lease.leader
            ));
        }
        if replica.current_term > lease.epoch {
            return Err(format!(
                "stale_raft_term: lease term {} superseded by committed Raft term {}",
                lease.epoch, replica.current_term
            ));
        }
        let election = guard
            .coordination
            .elections
            .get(&self.election_key)
            .ok_or_else(|| "stale_coordination_token: no active election lease".to_owned())?;
        if election.leader != lease.leader {
            return Err(format!(
                "stale_leader_fence: coordination election owned by {}, not {}",
                election.leader, lease.leader
            ));
        }
        if lease.fencing_token < election.token {
            return Err(format!(
                "stale_fencing_token: presented token {} is below active coordination token {}",
                lease.fencing_token, election.token
            ));
        }
        if now_ms >= election.lease_expires_at {
            return Err(format!(
                "expired_coordination_lease: lease expired at {} (now={now_ms})",
                election.lease_expires_at
            ));
        }
        self.last_committed_fence
            .fetch_max(lease.fencing_token, Ordering::AcqRel);
        Ok(lease.fencing_token)
    }
}

fn build_raft_profile(local_node: &str) -> ReplicaProfile {
    ReplicaProfile {
        profile_ref: KilnRaftIdentity::labeled_ref("profile", "kiln-fleet-raft-v1"),
        group_binding_ref: KilnRaftIdentity::labeled_ref("group", DEFAULT_ELECTION_KEY),
        service_generation: RAFT_SERVICE_GENERATION,
        protocol_ref: KilnRaftIdentity::labeled_ref("protocol", "molten-raft-core-v1"),
        durable_log_ref: KilnRaftIdentity::labeled_ref("log", local_node),
        snapshot_store_ref: KilnRaftIdentity::labeled_ref("snapshot", local_node),
        timer_profile_ref: KilnRaftIdentity::labeled_ref("timer", "kiln-fleet-timer"),
        entropy_profile_ref: KilnRaftIdentity::labeled_ref("entropy", "kiln-fleet-entropy"),
        placement_ref: KilnRaftIdentity::labeled_ref("placement", local_node),
        fencing_ref: KilnRaftIdentity::labeled_ref("fencing", DEFAULT_ELECTION_KEY),
        fencing_epoch: RAFT_FENCING_EPOCH,
        supervision_ref: KilnRaftIdentity::labeled_ref("supervision", "kiln-fleet-dispatcher"),
        resource_profile_ref: KilnRaftIdentity::labeled_ref("resources", "kiln-fleet-bounded"),
        heartbeat_ticks: RAFT_HEARTBEAT_TICKS,
        election_min_ticks: RAFT_ELECTION_MIN_TICKS,
        election_max_ticks: RAFT_ELECTION_MAX_TICKS,
        max_log_entries: MAX_REPLICA_LOG_ENTRIES,
        snapshot_threshold_entries: MAX_REPLICA_LOG_ENTRIES / 2,
        request_retention_entries: RAFT_REQUEST_RETENTION,
        max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
        max_effects_per_step: RAFT_EFFECT_LIMIT,
    }
}

/// Bounded synchronous delivery of `ReplicaEffect::Send` envelopes across all
/// non-partitioned voters in the Raft group until quiescence.
fn deliver_envelopes(
    state: &mut MoltenDriverState,
    initial_effects: &[ReplicaEffect],
) -> Result<(), String> {
    let mut queue: Vec<ReplicaMessageEnvelope> = initial_effects
        .iter()
        .filter_map(|effect| match effect {
            ReplicaEffect::Send { envelope } => Some(envelope.clone()),
            _ => None,
        })
        .collect();
    let max_deliveries = 256;
    let mut delivered = 0usize;
    while let Some(envelope) = queue.first().cloned() {
        queue.remove(0);
        delivered = delivered.saturating_add(1);
        if delivered > max_deliveries {
            return Err("molten-raft-core message delivery exceeded safety bound".to_owned());
        }
        if state.partitioned_nodes.contains(&envelope.from)
            || state.partitioned_nodes.contains(&envelope.to)
        {
            continue;
        }
        let Some(recipient) = state.replicas.get(&envelope.to).cloned() else {
            continue;
        };
        let step = apply_replica_event(
            &recipient,
            ReplicaEvent::Message {
                envelope: envelope.clone(),
            },
            &KilnRaftIdentity,
        )
        .map_err(|err| {
            format!(
                "molten-raft-core message step on {} failed: {err}",
                envelope.to
            )
        })?;
        state.replicas.insert(envelope.to, step.next);
        for effect in step.effects {
            if let ReplicaEffect::Send { envelope: next_env } = effect {
                queue.push(next_env);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.aspen_molten.consensus_coordination]
    // r[verify kiln.aspen_molten.consensus_coordination.scenario]
    #[test]
    fn three_voter_raft_election_issues_monotonic_fencing_tokens_and_rejects_stale_leader()
    -> Result<(), String> {
        let voters = [
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
            "aspen1".to_owned(),
        ];
        let driver = MoltenCoordinationDriver::new_three_voter("britton-desktop", voters)?;

        // Before election, local node fails closed (no lease).
        assert!(
            driver
                .acquire_lease(DispatcherLane::FastControl, 1_000)
                .is_none()
        );

        // Elect britton-desktop in Raft term 1 -> issues FencingToken #1.
        let tok1 = driver.elect_leader("britton-desktop", 1_000)?;
        assert_eq!(tok1.owner, "britton-desktop");
        assert_eq!(tok1.token, 1);
        assert_eq!(driver.current_raft_term(), 1);
        assert!(driver.current_commit_index() >= 2);

        let lease1 = driver
            .acquire_lease(DispatcherLane::FastControl, 1_500)
            .ok_or("expected active lease for elected leader")?;
        assert_eq!(lease1.fencing_token, 1);
        assert_eq!(
            driver.validate_mutation_fence(&lease1, DispatcherLane::FastControl, 1_500)?,
            1
        );

        // Lattice workflow hook routes backlog pressure to workflows/kiln-distributed-aspen.ncl.
        let scale_plan = driver.plan_lattice_dispatch(12, 4, 1_500)?;
        assert_eq!(scale_plan.workflow_path, LATTICE_DISTRIBUTED_ASPEN_WORKFLOW);
        assert_eq!(scale_plan.fencing_token, 1);
        assert_eq!(scale_plan.raft_term, 1);

        let steady_plan = driver.plan_lattice_dispatch(2, 4, 1_500)?;
        assert_eq!(steady_plan.workflow_path, LATTICE_FACTORY_LOOP_WORKFLOW);

        // Fail over Raft leadership to aspen3 in higher term -> issues strictly higher FencingToken #2.
        let tok2 = driver.elect_leader("aspen3", 2_000)?;
        assert_eq!(tok2.owner, "aspen3");
        assert!(tok2.token > tok1.token);
        assert!(driver.current_raft_term() > 1);

        // Former leader britton-desktop can no longer acquire a lease AND its stale lease1 is rejected fail-closed!
        assert!(
            driver
                .acquire_lease(DispatcherLane::FastControl, 2_500)
                .is_none()
        );
        let stale_err = driver
            .validate_mutation_fence(&lease1, DispatcherLane::FastControl, 2_500)
            .err()
            .ok_or("stale leader lease must be rejected fail-closed")?;
        assert!(
            stale_err.starts_with("stale_fencing_token:")
                || stale_err.starts_with("stale_leader_fence:"),
            "unexpected stale error: {stale_err}"
        );
        assert!(driver.plan_lattice_dispatch(12, 4, 2_500).is_err());

        // Re-elect britton-desktop in term 3 -> strictly higher token #3; stale token #2 still rejected!
        let tok3 = driver.elect_leader("britton-desktop", 3_000)?;
        assert!(tok3.token > tok2.token);
        let lease3 = driver
            .acquire_lease(DispatcherLane::FastControl, 3_500)
            .ok_or("expected lease after re-election")?;
        assert_eq!(lease3.fencing_token, tok3.token);
        assert_eq!(
            driver.validate_mutation_fence(&lease3, DispatcherLane::FastControl, 3_500)?,
            tok3.token
        );

        // Quorum loss (2 of 3 partitioned) fails closed immediately.
        driver.set_node_partitioned("aspen3", true);
        driver.set_node_partitioned("aspen1", true);
        assert!(
            driver
                .acquire_lease(DispatcherLane::FastControl, 3_600)
                .is_none()
        );
        assert!(
            driver
                .validate_mutation_fence(&lease3, DispatcherLane::FastControl, 3_600)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn leader_lease_renews_past_ttl_while_quorum_held_and_fences_deposed_leader()
    -> Result<(), String> {
        let voters = [
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
            "aspen1".to_owned(),
        ];
        let driver = MoltenCoordinationDriver::new_three_voter("britton-desktop", voters)?;
        let tok1 = driver.elect_leader("britton-desktop", 1_000)?;
        assert_eq!(tok1.token, 1);

        // Explicitly renew before TTL expiry and verify extended deadline.
        let renewed_exp = driver.renew_leader_lease(20_000)?;
        assert!(renewed_exp > 31_000);

        // Well past initial t + 30_000ms (e.g. t + 45_000ms and t + 95_000ms),
        // acquire_lease automatically renews via Raft heartbeat quorum while keeping
        // all 5 lanes healthy on the same monotonic fencing token.
        let lease_45s = driver
            .acquire_lease(DispatcherLane::FastControl, 45_000)
            .ok_or("leader with quorum must stay healthy past 30s TTL")?;
        assert_eq!(lease_45s.fencing_token, tok1.token);
        assert!(lease_45s.expires_at_ms.is_some_and(|exp| exp > 45_000));
        assert_eq!(
            driver.validate_mutation_fence(&lease_45s, DispatcherLane::FastControl, 45_000)?,
            tok1.token
        );

        let lease_95s = driver
            .acquire_lease(DispatcherLane::AutonomousReconcile, 95_000)
            .ok_or("leader with quorum must keep renewing past multiple TTLs")?;
        assert_eq!(lease_95s.fencing_token, tok1.token);
        assert_eq!(
            driver.validate_mutation_fence(
                &lease_95s,
                DispatcherLane::AutonomousReconcile,
                95_000
            )?,
            tok1.token
        );

        // Partition kills quorum -> renew_leader_lease and acquire_lease both fail closed!
        driver.set_node_partitioned("aspen3", true);
        driver.set_node_partitioned("aspen1", true);
        assert!(driver.renew_leader_lease(100_000).is_err());
        assert!(
            driver
                .acquire_lease(DispatcherLane::FastControl, 100_000)
                .is_none()
        );
        driver.set_node_partitioned("aspen3", false);
        driver.set_node_partitioned("aspen1", false);

        // Depose britton-desktop by electing aspen3 in a higher term -> renewal & prior lease fail closed!
        let tok2 = driver.elect_leader("aspen3", 105_000)?;
        assert!(tok2.token > tok1.token);
        assert!(driver.renew_leader_lease(106_000).is_err());
        assert!(
            driver
                .acquire_lease(DispatcherLane::FastControl, 106_000)
                .is_none()
        );
        assert!(
            driver
                .validate_mutation_fence(&lease_95s, DispatcherLane::FastControl, 106_000)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn molten_driver_fences_all_four_aspen_scheduled_ticks_and_refuses_standby_or_deposed()
    -> Result<(), String> {
        use crate::orchestrate::plane::cluster::schedule::ScheduledTickKind;

        let driver = MoltenCoordinationDriver::new_three_voter(
            "britton-desktop",
            [
                "britton-desktop".to_owned(),
                "aspen1".to_owned(),
                "aspen2".to_owned(),
            ],
        )?;

        // Before election, standby node refuses every scheduled tick.
        for kind in ScheduledTickKind::ALL {
            assert!(
                driver.claim_fenced_schedule_tick(kind, 1, 10_000).is_err(),
                "standby must refuse {kind}"
            );
        }

        // Elect britton-desktop -> all 4 scheduled ticks succeed with positive term & token.
        let tok1 = driver.elect_leader("britton-desktop", 10_000)?;
        for (idx, kind) in ScheduledTickKind::ALL.iter().enumerate() {
            let claim = driver.claim_fenced_schedule_tick(*kind, (idx as u64) + 1, 11_000)?;
            assert_eq!(claim.kind, *kind);
            assert_eq!(claim.leader_node, "britton-desktop");
            assert_eq!(claim.fencing_token, tok1.token);
            assert_eq!(claim.claim_digest.len(), 64);
        }

        // Fail over to aspen1 -> deposed britton-desktop immediately refuses every tick!
        let tok2 = driver.elect_leader("aspen1", 15_000)?;
        assert!(tok2.token > tok1.token);
        for kind in ScheduledTickKind::ALL {
            assert!(
                driver.claim_fenced_schedule_tick(kind, 9, 16_000).is_err(),
                "deposed leader must refuse {kind} after failover to aspen1"
            );
        }
        Ok(())
    }
}
