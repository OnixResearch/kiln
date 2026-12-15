//! Normalized fleet row-delta replication over Aspen/Molten.
//!
//! Replicates targeted normalized fleet entity row deltas and causal `head_rv`
//! watermarks across participating hosts through `molten-raft-core` quorum log
//! replication and `molten-dataspace-core` turn-committed canonical Preserves
//! assertions—never serializing or shipping monolithic `FleetState` JSON blobs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use molten_dataspace_core::dataspace::RuntimeState;
use molten_dataspace_core::predicates::PredicateDecision;
use molten_dataspace_core::datum::RuntimeValue;
use molten_dataspace_core::journal::{RuntimeEvent, RuntimeStep, RuntimeTurnCause};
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

/// Canonical schema identifier for replicated fleet row-delta batches.
pub const FLEET_ROW_DELTA_SCHEMA: &str = "kiln.aspen.fleet-row-delta.v1";
/// Typed Lattice workflow orchestrating Aspen/Molten cluster scaling & verification.
pub const FLEET_REPLICATION_LATTICE_WORKFLOW: &str = "workflows/kiln-distributed-aspen.ncl";
/// Maximum number of targeted entity row deltas allowed in one replicated batch.
pub const MAX_DELTAS_PER_BATCH: usize = 256;
/// Maximum byte length of a single normalized entity row payload (prevents monolithic blobs).
pub const MAX_ROW_DELTA_BYTES: usize = 16 * 1024;

const FLEET_REPL_GROUP: &str = "kiln-fleet-storage-replication";
const FLEET_REPL_CONFIG_EPOCH: u64 = 1;
const FLEET_REPL_FENCING_EPOCH: u64 = 1;
const FLEET_REPL_EFFECT_LIMIT: usize = 32;

/// Normalized SQLite entity table targeted by a replicated row delta.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetEntityTable {
    Claim,
    Session,
    Decision,
    Swarm,
    SwarmMember,
    SwarmPost,
    DisruptionBudget,
    MachineSpec,
    MachineStatus,
    WatchLog,
}

impl FleetEntityTable {
    #[must_use]
    pub const fn table_name(self) -> &'static str {
        match self {
            Self::Claim => "fleet_claims",
            Self::Session => "fleet_sessions",
            Self::Decision => "fleet_decisions",
            Self::Swarm => "fleet_swarms",
            Self::SwarmMember => "fleet_swarm_members",
            Self::SwarmPost => "fleet_swarm_posts",
            Self::DisruptionBudget => "fleet_disruption_budgets",
            Self::MachineSpec => "fleet_machine_specs",
            Self::MachineStatus => "fleet_machine_statuses",
            Self::WatchLog => "fleet_watch_log",
        }
    }
}

/// Row-level SQL mutation kind replicated across hosts.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowMutationKind {
    Upsert,
    Delete,
}

impl RowMutationKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "upsert",
            Self::Delete => "delete",
        }
    }
}

/// One targeted row mutation against a normalized `fleet_*` table.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetRowDelta {
    pub table: FleetEntityTable,
    pub primary_key: String,
    pub mutation: RowMutationKind,
    pub payload_json: Option<String>,
}

impl FleetRowDelta {
    /// Construct a targeted row upsert delta.
    #[must_use]
    pub fn upsert(
        table: FleetEntityTable,
        primary_key: impl Into<String>,
        payload_json: impl Into<String>,
    ) -> Self {
        Self {
            table,
            primary_key: primary_key.into(),
            mutation: RowMutationKind::Upsert,
            payload_json: Some(payload_json.into()),
        }
    }

    /// Construct a targeted row delete delta.
    #[must_use]
    pub fn delete(table: FleetEntityTable, primary_key: impl Into<String>) -> Self {
        Self {
            table,
            primary_key: primary_key.into(),
            mutation: RowMutationKind::Delete,
            payload_json: None,
        }
    }

    fn to_packed_value(&self) -> molten_preserves_core::model::PackedValue {
        let payload = self
            .payload_json
            .as_deref()
            .map_or_else(|| record("none", vec![]), |text| record("some", vec![string(text)]));
        record(
            "fleet-row-delta-v1",
            vec![
                string(self.table.table_name()),
                string(&self.primary_key),
                string(self.mutation.as_str()),
                payload,
            ],
        )
    }
}

/// Causal batch of normalized fleet row deltas advancing `prev_head_rv -> head_rv`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetDeltaBatch {
    pub prev_head_rv: u64,
    pub head_rv: u64,
    pub prev_batch_ref: String,
    pub leader_node: String,
    pub fencing_token: u64,
    pub observed_ms: u64,
    pub deltas: Vec<FleetRowDelta>,
}

impl FleetDeltaBatch {
    /// Encode this causal row-delta batch into a canonical packed Preserves
    /// [`RuntimeValue`] carrying deterministic bytes and `blake3:<64 hex>` ref.
    #[must_use]
    pub fn to_runtime_value(&self) -> RuntimeValue {
        let delta_values = self
            .deltas
            .iter()
            .map(FleetRowDelta::to_packed_value)
            .collect();
        RuntimeValue::new(record(
            "kiln-fleet-delta-batch-v1",
            vec![
                string(FLEET_ROW_DELTA_SCHEMA),
                u64_value(self.prev_head_rv),
                u64_value(self.head_rv),
                string(&self.prev_batch_ref),
                string(&self.leader_node),
                u64_value(self.fencing_token),
                u64_value(self.observed_ms),
                sequence(delta_values),
            ],
        ))
    }

    /// Canonical `blake3:<64 hex>` content reference of this delta batch.
    #[must_use]
    pub fn batch_ref(&self) -> String {
        self.to_runtime_value().value_ref().to_owned()
    }
}

/// Typed fail-closed error returned when row-delta validation, Raft replication,
/// or Molten dataspace turn commit rejects a mutation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FleetReplicationError {
    InvalidCluster(String),
    NoActiveLeader,
    QuorumUnavailable {
        reachable: usize,
        required: usize,
    },
    EmptyDeltaBatch,
    BatchTooLarge {
        count: usize,
        max: usize,
    },
    MonolithicBlobRejected {
        primary_key: String,
        reason: String,
    },
    InvalidDelta {
        reason: String,
    },
    StaleOrDuplicateRv {
        current_rv: u64,
        received_rv: u64,
    },
    CausalRvGap {
        expected_prev_rv: u64,
        received_prev_rv: u64,
        received_rv: u64,
    },
    CausalForkDetected {
        expected_prev_ref: String,
        received_prev_ref: String,
    },
    StaleFencingToken {
        min_token: u64,
        received_token: u64,
    },
    RaftFailure(String),
    DataspaceTurnDenied(String),
    UnknownReplica(String),
}

impl fmt::Display for FleetReplicationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCluster(msg) => write!(f, "invalid replication cluster: {msg}"),
            Self::NoActiveLeader => write!(f, "no active Raft leader elected"),
            Self::QuorumUnavailable {
                reachable,
                required,
            } => write!(
                f,
                "quorum unavailable: {reachable} reachable voters < required {required}"
            ),
            Self::EmptyDeltaBatch => write!(f, "delta batch must contain at least one row delta"),
            Self::BatchTooLarge { count, max } => {
                write!(f, "delta batch size {count} exceeds maximum {max}")
            }
            Self::MonolithicBlobRejected {
                primary_key,
                reason,
            } => write!(
                f,
                "monolithic FleetState blob rejected for key {primary_key}: {reason}"
            ),
            Self::InvalidDelta { reason } => write!(f, "invalid row delta: {reason}"),
            Self::StaleOrDuplicateRv {
                current_rv,
                received_rv,
            } => write!(
                f,
                "stale or duplicate head_rv {received_rv} (replica is already at head_rv {current_rv})"
            ),
            Self::CausalRvGap {
                expected_prev_rv,
                received_prev_rv,
                received_rv,
            } => write!(
                f,
                "causal head_rv gap: expected prev_head_rv={expected_prev_rv} -> head_rv={}, got prev_head_rv={received_prev_rv} -> head_rv={received_rv}",
                expected_prev_rv.saturating_add(1)
            ),
            Self::CausalForkDetected {
                expected_prev_ref,
                received_prev_ref,
            } => write!(
                f,
                "causal fork detected: expected prev_batch_ref {expected_prev_ref}, got {received_prev_ref}"
            ),
            Self::StaleFencingToken {
                min_token,
                received_token,
            } => write!(
                f,
                "stale fencing token {received_token} (minimum admitted token is {min_token})"
            ),
            Self::RaftFailure(msg) => write!(f, "molten-raft-core failure: {msg}"),
            Self::DataspaceTurnDenied(msg) => write!(f, "molten-dataspace-core failure: {msg}"),
            Self::UnknownReplica(node) => write!(f, "unknown replication node: {node}"),
        }
    }
}

impl std::error::Error for FleetReplicationError {}

/// Proof receipt emitted when one replica commits a replicated delta batch into
/// its `molten-dataspace-core` turn state and normalized entity table map.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommittedDeltaReceipt {
    pub node_id: String,
    pub head_rv: u64,
    pub raft_term: u64,
    pub raft_commit_index: u64,
    pub batch_ref: String,
    pub dataspace_snapshot_ref: String,
    pub turn_event_ref: String,
    pub replicated_delta_count: usize,
    pub lattice_workflow: String,
}

/// Cluster-wide replication receipt after Raft quorum commit and dataspace
/// convergence across all reachable replicas.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterReplicationReceipt {
    pub leader_node: String,
    pub head_rv: u64,
    pub raft_term: u64,
    pub raft_commit_index: u64,
    pub batch_ref: String,
    pub converged_replicas: Vec<String>,
    pub per_replica_receipts: Vec<CommittedDeltaReceipt>,
    pub lattice_workflow: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FleetReplRaftIdentity;

impl FleetReplRaftIdentity {
    fn entry_value(entry: &ReplicatedEntry) -> molten_preserves_core::model::PackedValue {
        record(
            "kiln-fleet-repl-raft-entry-v1",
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
            "kiln-fleet-repl-ref-v1",
            vec![string(domain), string(label)],
        ))
    }
}

impl ReplicaIdentity for FleetReplRaftIdentity {
    fn election_timer_ref(&self, timer: &ElectionTimer<'_>) -> Result<String, IdentityError> {
        Ok(canonical_hash(&record(
            "kiln-fleet-repl-timer-v1",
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
            "kiln-fleet-repl-snapshot-v1",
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
            "kiln-fleet-repl-barrier-v1",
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
            "kiln-fleet-repl-corpus-v1",
            vec![
                u64_value(corpus.term),
                u64_value(corpus.commit_index),
                snapshot_ref,
                sequence(entries),
            ],
        )))
    }
}

/// Canonical genesis causal batch reference for a cluster initialized at `initial_head_rv`.
#[must_use]
pub fn genesis_batch_ref(initial_head_rv: u64) -> String {
    FleetReplRaftIdentity::labeled_ref("genesis-rv", &initial_head_rv.to_string())
}

/// Single Aspen/Molten replication node holding its `molten-raft-core` replica,
/// its `molten-dataspace-core` turn-committed dataspace, its causal `head_rv`
/// watermark, and its materialized normalized fleet entity rows.
#[derive(Clone, Debug)]
pub struct FleetReplicationReplica {
    pub node_id: String,
    raft_state: ReplicaState,
    dataspace: RuntimeState,
    head_rv: u64,
    last_batch_ref: String,
    last_fencing_token: u64,
    rows: BTreeMap<(FleetEntityTable, String), String>,
    applied_receipts: Vec<CommittedDeltaReceipt>,
}

impl FleetReplicationReplica {
    #[must_use]
    pub fn head_rv(&self) -> u64 {
        self.head_rv
    }

    #[must_use]
    pub fn last_batch_ref(&self) -> &str {
        &self.last_batch_ref
    }

    #[must_use]
    pub fn last_fencing_token(&self) -> u64 {
        self.last_fencing_token
    }

    #[must_use]
    pub fn raft_term(&self) -> u64 {
        self.raft_state.current_term
    }

    #[must_use]
    pub fn raft_commit_index(&self) -> u64 {
        self.raft_state.commit_index
    }

    #[must_use]
    pub fn raft_role(&self) -> ReplicaRole {
        self.raft_state.role
    }

    #[must_use]
    pub fn row(&self, table: FleetEntityTable, primary_key: &str) -> Option<&str> {
        self.rows
            .get(&(table, primary_key.to_owned()))
            .map(String::as_str)
    }

    #[must_use]
    pub fn rows(&self) -> &BTreeMap<(FleetEntityTable, String), String> {
        &self.rows
    }

    #[must_use]
    pub fn dataspace(&self) -> &RuntimeState {
        &self.dataspace
    }

    #[must_use]
    pub fn applied_receipts(&self) -> &[CommittedDeltaReceipt] {
        &self.applied_receipts
    }

    /// Node-independent canonical digest of the replicated dataspace state: the
    /// causal `head_rv` watermark, hash-chain tip, applied fencing watermark, the
    /// content refs of every committed `molten-dataspace-core` assertion, and the
    /// materialized normalized rows. Replicas that committed the same Raft log
    /// prefix report the same digest regardless of their local actor identity.
    #[must_use]
    pub fn state_digest(&self) -> String {
        let assertion_refs: BTreeSet<&str> = self
            .dataspace
            .live_assertions()
            .iter()
            .map(|assertion| assertion.value.value_ref())
            .collect();
        let rows = self
            .rows
            .iter()
            .map(|((table, primary_key), payload)| {
                record(
                    "row",
                    vec![
                        string(table.table_name()),
                        string(primary_key),
                        string(payload),
                    ],
                )
            })
            .collect();
        canonical_hash(&record(
            "kiln-fleet-dataspace-digest-v1",
            vec![
                u64_value(self.head_rv),
                string(&self.last_batch_ref),
                u64_value(self.last_fencing_token),
                sequence(assertion_refs.into_iter().map(string).collect()),
                sequence(rows),
            ],
        ))
    }

    pub(crate) fn raft_state(&self) -> &ReplicaState {
        &self.raft_state
    }

    pub(crate) fn replace_raft_state(&mut self, next: ReplicaState) {
        self.raft_state = next;
    }

    /// Validate a candidate [`FleetDeltaBatch`] against this replica's causal
    /// `head_rv`, hash chain, fencing watermark, and normalized-row bounds
    /// without mutating state.
    pub fn validate_delta_batch(
        &self,
        batch: &FleetDeltaBatch,
    ) -> Result<(), FleetReplicationError> {
        validate_batch_shape(batch)?;
        if batch.head_rv <= self.head_rv {
            return Err(FleetReplicationError::StaleOrDuplicateRv {
                current_rv: self.head_rv,
                received_rv: batch.head_rv,
            });
        }
        if batch.prev_head_rv != self.head_rv
            || batch.head_rv != self.head_rv.saturating_add(1)
        {
            return Err(FleetReplicationError::CausalRvGap {
                expected_prev_rv: self.head_rv,
                received_prev_rv: batch.prev_head_rv,
                received_rv: batch.head_rv,
            });
        }
        if batch.prev_batch_ref != self.last_batch_ref {
            return Err(FleetReplicationError::CausalForkDetected {
                expected_prev_ref: self.last_batch_ref.clone(),
                received_prev_ref: batch.prev_batch_ref.clone(),
            });
        }
        if batch.fencing_token == 0 || batch.fencing_token < self.last_fencing_token {
            return Err(FleetReplicationError::StaleFencingToken {
                min_token: self.last_fencing_token.max(1),
                received_token: batch.fencing_token,
            });
        }
        Ok(())
    }

    /// Apply a Raft-committed [`FleetDeltaBatch`] to this replica via a real
    /// `molten-dataspace-core` turn commit (`RuntimeStep::Assert`) and targeted
    /// normalized row updates. Fails closed on any causal, fork, or fence violation.
    // r[impl kiln.storage.aspen_replication]
    pub fn apply_committed_delta(
        &mut self,
        batch: &FleetDeltaBatch,
    ) -> Result<CommittedDeltaReceipt, FleetReplicationError> {
        self.validate_delta_batch(batch)?;

        let runtime_value = batch.to_runtime_value();
        let batch_ref = runtime_value.value_ref().to_owned();
        let step = RuntimeStep::Assert {
            actor: format!("kiln-fleet-repl:{}", self.node_id),
            value: runtime_value,
        };
        let cause_label = format!("fleet-delta-rv-{}", batch.head_rv);
        let cause = RuntimeTurnCause::external(&cause_label);
        let (events, receipt_opt) = self
            .dataspace
            .apply_step_with_cause(&step, &cause)
            .map_err(|err| FleetReplicationError::DataspaceTurnDenied(err.shell_display()))?;
        let predicate_receipt = receipt_opt.ok_or_else(|| {
            FleetReplicationError::DataspaceTurnDenied(
                "missing dataspace predicate receipt on Assert turn".to_owned(),
            )
        })?;
        if predicate_receipt.decision != PredicateDecision::Pass {
            return Err(FleetReplicationError::DataspaceTurnDenied(
                "dataspace turn predicate denied fleet delta assertion".to_owned(),
            ));
        }
        let turn_event_ref = events
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::TurnCommitted { .. } => Some(event.event_ref()),
                _ => None,
            })
            .ok_or_else(|| {
                FleetReplicationError::DataspaceTurnDenied(
                    "dataspace turn rolled back without TurnCommitted event".to_owned(),
                )
            })?;

        for delta in &batch.deltas {
            let key = (delta.table, delta.primary_key.clone());
            match delta.mutation {
                RowMutationKind::Upsert => {
                    if let Some(payload) = &delta.payload_json {
                        self.rows.insert(key, payload.clone());
                    }
                }
                RowMutationKind::Delete => {
                    self.rows.remove(&key);
                }
            }
        }
        self.head_rv = batch.head_rv;
        self.last_batch_ref = batch_ref.clone();
        self.last_fencing_token = batch.fencing_token;

        let receipt = CommittedDeltaReceipt {
            node_id: self.node_id.clone(),
            head_rv: self.head_rv,
            raft_term: self.raft_state.current_term,
            raft_commit_index: self.raft_state.commit_index,
            batch_ref,
            dataspace_snapshot_ref: self.dataspace.snapshot().snapshot_ref(),
            turn_event_ref,
            replicated_delta_count: batch.deltas.len(),
            lattice_workflow: FLEET_REPLICATION_LATTICE_WORKFLOW.to_owned(),
        };
        self.applied_receipts.push(receipt.clone());
        Ok(receipt)
    }
}

// r[impl kiln.storage.aspen_replication]
// r[impl kiln.storage.aspen_replication.scenario]
/// Multi-host Aspen/Molten normalized fleet row-delta replication cluster
/// backed by real `molten-raft-core` quorum log replication and
/// `molten-dataspace-core` turn-committed dataspace assertions.
#[derive(Clone, Debug)]
pub struct AspenFleetReplicationCluster {
    replicas: BTreeMap<String, FleetReplicationReplica>,
    quorum_size: usize,
    partitioned_nodes: BTreeSet<String>,
    active_leader: Option<String>,
    proposal_seq: u64,
}

impl AspenFleetReplicationCluster {
    /// Construct a validated static voter group (3 or 5 voters) initialized at
    /// `initial_head_rv` with matching genesis causal chain refs.
    pub fn new(voters: Vec<String>, initial_head_rv: u64) -> Result<Self, FleetReplicationError> {
        let (replicas, quorum_size) = bootstrap_static_voters(&voters, initial_head_rv)?;
        Ok(Self {
            replicas,
            quorum_size,
            partitioned_nodes: BTreeSet::new(),
            active_leader: None,
            proposal_seq: 0,
        })
    }

    /// Elect `candidate_id` via real `molten-raft-core` consensus and confirm
    /// majority quorum with a committed leader no-op round.
    pub fn elect_leader(&mut self, candidate_id: &str) -> Result<u64, FleetReplicationError> {
        if !self.replicas.contains_key(candidate_id) {
            return Err(FleetReplicationError::UnknownReplica(
                candidate_id.to_owned(),
            ));
        }
        let reachable = self.reachable_count();
        if self.partitioned_nodes.contains(candidate_id) || reachable < self.quorum_size {
            return Err(FleetReplicationError::QuorumUnavailable {
                reachable,
                required: self.quorum_size,
            });
        }
        let candidate_state = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| FleetReplicationError::UnknownReplica(candidate_id.to_owned()))?
            .raft_state
            .clone();
        let election = apply_replica_event(
            &candidate_state,
            ReplicaEvent::ElectionTimeout {
                timer_ref: candidate_state.active_election_timer_ref.clone(),
            },
            &FleetReplRaftIdentity,
        )
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        if let Some(replica) = self.replicas.get_mut(candidate_id) {
            replica.raft_state = election.next;
        }
        self.deliver_envelopes(&election.effects)?;

        let after_vote = self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| FleetReplicationError::UnknownReplica(candidate_id.to_owned()))?
            .raft_state
            .clone();
        if after_vote.role != ReplicaRole::Leader {
            return Err(FleetReplicationError::RaftFailure(format!(
                "candidate {candidate_id} did not attain majority votes"
            )));
        }
        let hb = apply_replica_event(
            &after_vote,
            ReplicaEvent::HeartbeatTimeout,
            &FleetReplRaftIdentity,
        )
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        if let Some(replica) = self.replicas.get_mut(candidate_id) {
            replica.raft_state = hb.next;
        }
        self.deliver_envelopes(&hb.effects)?;

        let confirmed = &self
            .replicas
            .get(candidate_id)
            .ok_or_else(|| FleetReplicationError::UnknownReplica(candidate_id.to_owned()))?
            .raft_state;
        if confirmed.quorum_confirmed_term != Some(confirmed.current_term) {
            return Err(FleetReplicationError::QuorumUnavailable {
                reachable: self.reachable_count(),
                required: self.quorum_size,
            });
        }
        self.active_leader = Some(candidate_id.to_owned());
        Ok(confirmed.current_term)
    }

    /// Partition or heal a cluster voter to test quorum enforcement.
    pub fn set_node_partitioned(&mut self, node_id: &str, partitioned: bool) {
        if partitioned {
            self.partitioned_nodes.insert(node_id.to_owned());
        } else {
            self.partitioned_nodes.remove(node_id);
        }
    }

    #[must_use]
    pub fn active_leader(&self) -> Option<&str> {
        self.active_leader.as_deref()
    }

    #[must_use]
    pub fn replica(&self, node_id: &str) -> Option<&FleetReplicationReplica> {
        self.replicas.get(node_id)
    }

    #[must_use]
    pub fn replica_mut(&mut self, node_id: &str) -> Option<&mut FleetReplicationReplica> {
        self.replicas.get_mut(node_id)
    }

    /// Replicate a causal normalized row-delta batch through `molten-raft-core`
    /// log replication and commit canonical Preserves assertions into every
    /// converged replica's `molten-dataspace-core` [`RuntimeState`].
    // r[impl kiln.storage.aspen_replication]
    // r[impl kiln.storage.aspen_replication.scenario]
    pub fn replicate_delta_batch(
        &mut self,
        batch: FleetDeltaBatch,
    ) -> Result<ClusterReplicationReceipt, FleetReplicationError> {
        let leader_id = self
            .active_leader
            .clone()
            .ok_or(FleetReplicationError::NoActiveLeader)?;
        if batch.leader_node != leader_id {
            return Err(FleetReplicationError::InvalidDelta {
                reason: format!(
                    "delta batch leader {} does not match active Raft leader {leader_id}",
                    batch.leader_node
                ),
            });
        }
        let reachable = self.reachable_count();
        if self.partitioned_nodes.contains(&leader_id) || reachable < self.quorum_size {
            return Err(FleetReplicationError::QuorumUnavailable {
                reachable,
                required: self.quorum_size,
            });
        }

        // Fail closed on leader validation BEFORE proposing to Raft!
        {
            let leader = self
                .replicas
                .get(&leader_id)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(leader_id.clone()))?;
            leader.validate_delta_batch(&batch)?;
        }

        let batch_ref = batch.batch_ref();
        self.proposal_seq = self.proposal_seq.saturating_add(1);
        let request_ref = FleetReplRaftIdentity::labeled_ref(
            "delta-req",
            &format!("{leader_id}:{}:{}", batch.head_rv, self.proposal_seq),
        );
        let schema_ref = FleetReplRaftIdentity::labeled_ref("schema", FLEET_ROW_DELTA_SCHEMA);

        // Step 1: Propose on Raft leader and deliver AppendEntries / AppendResponse to quorum.
        let leader_state = self
            .replicas
            .get(&leader_id)
            .ok_or_else(|| FleetReplicationError::UnknownReplica(leader_id.clone()))?
            .raft_state
            .clone();
        let commit_before = leader_state.commit_index;
        let propose = apply_replica_event(
            &leader_state,
            ReplicaEvent::Propose {
                request_ref,
                command_ref: batch_ref.clone(),
                command_schema_ref: schema_ref,
            },
            &FleetReplRaftIdentity,
        )
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        if let Some(replica) = self.replicas.get_mut(&leader_id) {
            replica.raft_state = propose.next;
        }
        self.deliver_envelopes(&propose.effects)?;

        // Step 2: Propagate leader_commit to all reachable followers.
        let hb_state = self
            .replicas
            .get(&leader_id)
            .ok_or_else(|| FleetReplicationError::UnknownReplica(leader_id.clone()))?
            .raft_state
            .clone();
        let hb = apply_replica_event(
            &hb_state,
            ReplicaEvent::HeartbeatTimeout,
            &FleetReplRaftIdentity,
        )
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        if let Some(replica) = self.replicas.get_mut(&leader_id) {
            replica.raft_state = hb.next;
        }
        self.deliver_envelopes(&hb.effects)?;

        let (raft_term, committed_index) = {
            let leader = self
                .replicas
                .get(&leader_id)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(leader_id.clone()))?;
            (leader.raft_state.current_term, leader.raft_state.commit_index)
        };
        if committed_index <= commit_before {
            return Err(FleetReplicationError::QuorumUnavailable {
                reachable: self.reachable_count(),
                required: self.quorum_size,
            });
        }

        // Step 3: Commit the turn-scoped dataspace assertion and targeted row updates on every
        // replica whose Raft commit_index reached `committed_index`.
        let node_ids: Vec<String> = self.replicas.keys().cloned().collect();
        let mut converged_replicas = Vec::new();
        let mut per_replica_receipts = Vec::new();
        for node_id in node_ids {
            if self.partitioned_nodes.contains(&node_id) {
                continue;
            }
            let should_apply = self
                .replicas
                .get(&node_id)
                .is_some_and(|r| r.raft_state.commit_index >= committed_index);
            if !should_apply {
                continue;
            }
            let replica = self
                .replicas
                .get_mut(&node_id)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(node_id.clone()))?;
            let receipt = replica.apply_committed_delta(&batch)?;
            converged_replicas.push(node_id);
            per_replica_receipts.push(receipt);
        }

        Ok(ClusterReplicationReceipt {
            leader_node: leader_id,
            head_rv: batch.head_rv,
            raft_term,
            raft_commit_index: committed_index,
            batch_ref,
            converged_replicas,
            per_replica_receipts,
            lattice_workflow: FLEET_REPLICATION_LATTICE_WORKFLOW.to_owned(),
        })
    }

    fn reachable_count(&self) -> usize {
        self.replicas
            .keys()
            .filter(|id| !self.partitioned_nodes.contains(id.as_str()))
            .count()
    }

    fn deliver_envelopes(
        &mut self,
        initial_effects: &[ReplicaEffect],
    ) -> Result<(), FleetReplicationError> {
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
                return Err(FleetReplicationError::RaftFailure(
                    "message delivery exceeded safety bound".to_owned(),
                ));
            }
            if self.partitioned_nodes.contains(&envelope.from)
                || self.partitioned_nodes.contains(&envelope.to)
            {
                continue;
            }
            let Some(recipient_state) = self
                .replicas
                .get(&envelope.to)
                .map(|r| r.raft_state.clone())
            else {
                continue;
            };
            let step = apply_replica_event(
                &recipient_state,
                ReplicaEvent::Message {
                    envelope: envelope.clone(),
                },
                &FleetReplRaftIdentity,
            )
            .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
            if let Some(recipient) = self.replicas.get_mut(&envelope.to) {
                recipient.raft_state = step.next;
            }
            for effect in step.effects {
                if let ReplicaEffect::Send { envelope: next_env } = effect {
                    queue.push(next_env);
                }
            }
        }
        Ok(())
    }
}

/// Admit a static `molten-raft-core` voter group (3 or 5 voters) and build one
/// genesis replica per voter, returning the replicas and the majority quorum
/// size. Every voter must receive the same `voters` order so all replicas bind
/// identical membership.
pub(crate) fn bootstrap_static_voters(
    voters: &[String],
    initial_head_rv: u64,
) -> Result<(BTreeMap<String, FleetReplicationReplica>, usize), FleetReplicationError> {
    let voter_count_u32 = u32::try_from(voters.len())
        .map_err(|_| FleetReplicationError::InvalidCluster("voter count overflow".to_owned()))?;
    let voter_count = StaticVoterCount::from_voters(voter_count_u32).ok_or_else(|| {
        FleetReplicationError::InvalidCluster(format!(
            "molten-raft-core requires 3 or 5 static voters, got {}",
            voters.len()
        ))
    })?;
    let profile = ReplicaProfile {
        profile_ref: FleetReplRaftIdentity::labeled_ref("profile", FLEET_REPL_GROUP),
        group_binding_ref: FleetReplRaftIdentity::labeled_ref("group", FLEET_REPL_GROUP),
        service_generation: 1,
        protocol_ref: FleetReplRaftIdentity::labeled_ref("protocol", "molten-raft-core-v1"),
        durable_log_ref: FleetReplRaftIdentity::labeled_ref("log", FLEET_REPL_GROUP),
        snapshot_store_ref: FleetReplRaftIdentity::labeled_ref("snapshot", FLEET_REPL_GROUP),
        timer_profile_ref: FleetReplRaftIdentity::labeled_ref("timer", FLEET_REPL_GROUP),
        entropy_profile_ref: FleetReplRaftIdentity::labeled_ref("entropy", FLEET_REPL_GROUP),
        placement_ref: FleetReplRaftIdentity::labeled_ref("placement", FLEET_REPL_GROUP),
        fencing_ref: FleetReplRaftIdentity::labeled_ref("fencing", FLEET_REPL_GROUP),
        fencing_epoch: FLEET_REPL_FENCING_EPOCH,
        supervision_ref: FleetReplRaftIdentity::labeled_ref("supervision", FLEET_REPL_GROUP),
        resource_profile_ref: FleetReplRaftIdentity::labeled_ref("resources", FLEET_REPL_GROUP),
        heartbeat_ticks: 2,
        election_min_ticks: 4,
        election_max_ticks: 8,
        max_log_entries: MAX_REPLICA_LOG_ENTRIES,
        snapshot_threshold_entries: MAX_REPLICA_LOG_ENTRIES / 2,
        request_retention_entries: 2_048,
        max_message_entries: MAX_REPLICA_MESSAGE_ENTRIES,
        max_effects_per_step: FLEET_REPL_EFFECT_LIMIT,
    };
    validate_profile(&profile, voter_count)
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;

    let membership_ref = FleetReplRaftIdentity::labeled_ref("membership", FLEET_REPL_GROUP);
    let binding = MembershipBinding {
        membership_ref: &membership_ref,
        config_epoch: FLEET_REPL_CONFIG_EPOCH,
        voter_count,
    };
    let genesis_ref = genesis_batch_ref(initial_head_rv);
    let mut replicas = BTreeMap::new();
    for (idx, voter) in voters.iter().enumerate() {
        let membership = StaticMembership {
            membership_ref: membership_ref.clone(),
            config_epoch: FLEET_REPL_CONFIG_EPOCH,
            voters: voters.to_vec(),
        };
        let admitted = validate_membership(voter, membership, &binding)
            .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        let raft_state = initial_state(
            voter.clone(),
            admitted,
            profile.clone(),
            &FleetReplRaftIdentity,
        )
        .map_err(|err| FleetReplicationError::RaftFailure(err.to_string()))?;
        let seed = u64::try_from(idx).unwrap_or(0).saturating_add(1);
        replicas.insert(
            voter.clone(),
            FleetReplicationReplica {
                node_id: voter.clone(),
                raft_state,
                dataspace: RuntimeState::new(seed),
                head_rv: initial_head_rv,
                last_batch_ref: genesis_ref.clone(),
                last_fencing_token: 0,
                rows: BTreeMap::new(),
                applied_receipts: Vec::new(),
            },
        );
    }
    let quorum_size = usize::try_from(voter_count.quorum()).map_err(|_| {
        FleetReplicationError::InvalidCluster("quorum size conversion failed".to_owned())
    })?;
    Ok((replicas, quorum_size))
}

fn validate_batch_shape(batch: &FleetDeltaBatch) -> Result<(), FleetReplicationError> {
    if batch.deltas.is_empty() {
        return Err(FleetReplicationError::EmptyDeltaBatch);
    }
    if batch.deltas.len() > MAX_DELTAS_PER_BATCH {
        return Err(FleetReplicationError::BatchTooLarge {
            count: batch.deltas.len(),
            max: MAX_DELTAS_PER_BATCH,
        });
    }
    for delta in &batch.deltas {
        if delta.primary_key.is_empty() {
            return Err(FleetReplicationError::InvalidDelta {
                reason: "primary_key must not be empty".to_owned(),
            });
        }
        if delta.primary_key == "fleet" || delta.primary_key.contains("implementation_state") {
            return Err(FleetReplicationError::MonolithicBlobRejected {
                primary_key: delta.primary_key.clone(),
                reason: "monolithic implementation_state/fleet blob replication is forbidden"
                    .to_owned(),
            });
        }
        match (delta.mutation, &delta.payload_json) {
            (RowMutationKind::Upsert, Some(payload)) => {
                if payload.len() > MAX_ROW_DELTA_BYTES {
                    return Err(FleetReplicationError::MonolithicBlobRejected {
                        primary_key: delta.primary_key.clone(),
                        reason: format!(
                            "row payload {} bytes exceeds normalized row limit {MAX_ROW_DELTA_BYTES}",
                            payload.len()
                        ),
                    });
                }
                if payload.contains("\"watch_ring\"") && payload.contains("\"claims\"") {
                    return Err(FleetReplicationError::MonolithicBlobRejected {
                        primary_key: delta.primary_key.clone(),
                        reason: "payload looks like a monolithic FleetState JSON snapshot"
                            .to_owned(),
                    });
                }
            }
            (RowMutationKind::Upsert, None) => {
                return Err(FleetReplicationError::InvalidDelta {
                    reason: format!("upsert delta for {} requires payload_json", delta.primary_key),
                });
            }
            (RowMutationKind::Delete, Some(_)) => {
                return Err(FleetReplicationError::InvalidDelta {
                    reason: format!(
                        "delete delta for {} must not carry payload_json",
                        delta.primary_key
                    ),
                });
            }
            (RowMutationKind::Delete, None) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.storage.aspen_replication]
    // r[verify kiln.storage.aspen_replication.scenario]
    #[test]
    fn normalized_row_deltas_replicate_via_raft_and_dataspace_and_converge_head_rv()
    -> Result<(), FleetReplicationError> {
        // GIVEN a multi-host Aspen/Molten cluster (`britton-desktop`, `aspen3`, `aspen1`)
        // replicating normalized fleet state starting at `head_rv = 42`.
        let voters = vec![
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
            "aspen1".to_owned(),
        ];
        let mut cluster = AspenFleetReplicationCluster::new(voters, 42)?;
        let term = cluster.elect_leader("britton-desktop")?;
        assert_eq!(term, 1);

        // WHEN a claim renewal and session update commit on the leader at `head_rv = 43`
        let batch_43 = FleetDeltaBatch {
            prev_head_rv: 42,
            head_rv: 43,
            prev_batch_ref: genesis_batch_ref(42),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 1,
            observed_ms: 1_700_000_043_000,
            deltas: vec![
                FleetRowDelta::upsert(
                    FleetEntityTable::Claim,
                    "claim-4452",
                    r#"{"fence":4452,"expires_ms":1700003643000,"holder":"antigravity@britton-desktop"}"#,
                ),
                FleetRowDelta::upsert(
                    FleetEntityTable::Session,
                    "sess-w5c",
                    r#"{"machine":"aspen3","state":"running","heartbeat_ms":1700000043000}"#,
                ),
            ],
        };
        let expected_ref_43 = batch_43.batch_ref();
        let receipt_43 = cluster.replicate_delta_batch(batch_43.clone())?;

        // THEN only the causal row deltas for rv = 43 replicate through Molten Raft + Dataspace
        // and all participating replicas converge to exact head_rv = 43 and identical rows.
        assert_eq!(receipt_43.head_rv, 43);
        assert_eq!(receipt_43.batch_ref, expected_ref_43);
        assert_eq!(receipt_43.converged_replicas.len(), 3);
        assert_eq!(
            receipt_43.lattice_workflow,
            FLEET_REPLICATION_LATTICE_WORKFLOW
        );
        for node in ["britton-desktop", "aspen3", "aspen1"] {
            let replica = cluster
                .replica(node)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(node.to_owned()))?;
            assert_eq!(replica.head_rv(), 43);
            assert_eq!(replica.last_batch_ref(), expected_ref_43);
            assert_eq!(replica.rows().len(), 2);
            assert!(replica.row(FleetEntityTable::Claim, "claim-4452").is_some());
            assert!(replica.row(FleetEntityTable::Session, "sess-w5c").is_some());
            // Verify the canonical packed Preserves assertion is committed in molten-dataspace-core!
            let has_assertion = replica
                .dataspace()
                .live_assertions()
                .iter()
                .any(|assertion| assertion.value.value_ref() == expected_ref_43);
            assert!(
                has_assertion,
                "replica {node} dataspace must contain committed assertion for rv=43"
            );
        }

        // Apply a second causal batch at head_rv = 44 deleting the session row -> converges cleanly.
        let batch_44 = FleetDeltaBatch {
            prev_head_rv: 43,
            head_rv: 44,
            prev_batch_ref: expected_ref_43,
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 2,
            observed_ms: 1_700_000_044_000,
            deltas: vec![FleetRowDelta::delete(FleetEntityTable::Session, "sess-w5c")],
        };
        let receipt_44 = cluster.replicate_delta_batch(batch_44)?;
        assert_eq!(receipt_44.head_rv, 44);
        for node in ["britton-desktop", "aspen3", "aspen1"] {
            let replica = cluster
                .replica(node)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(node.to_owned()))?;
            assert_eq!(replica.head_rv(), 44);
            assert!(replica.row(FleetEntityTable::Session, "sess-w5c").is_none());
            assert!(replica.row(FleetEntityTable::Claim, "claim-4452").is_some());
        }
        Ok(())
    }

    // r[verify kiln.storage.aspen_replication]
    // r[verify kiln.storage.aspen_replication.scenario]
    #[test]
    fn rejects_stale_duplicate_gap_forked_stale_fence_and_monolithic_blob_deltas_fail_closed()
    -> Result<(), FleetReplicationError> {
        let voters = vec![
            "britton-desktop".to_owned(),
            "aspen3".to_owned(),
            "aspen1".to_owned(),
        ];
        let mut cluster = AspenFleetReplicationCluster::new(voters, 42)?;
        cluster.elect_leader("britton-desktop")?;

        let batch_43 = FleetDeltaBatch {
            prev_head_rv: 42,
            head_rv: 43,
            prev_batch_ref: genesis_batch_ref(42),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 5,
            observed_ms: 10_000,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "claim-1",
                r#"{"fence":1}"#,
            )],
        };
        let receipt_43 = cluster.replicate_delta_batch(batch_43.clone())?;

        // 1. Duplicate head_rv = 43 rejected fail-closed.
        let dup = cluster.replicate_delta_batch(batch_43);
        assert!(matches!(
            dup,
            Err(FleetReplicationError::StaleOrDuplicateRv {
                current_rv: 43,
                received_rv: 43
            })
        ));

        // 2. Stale head_rv = 41 rejected fail-closed.
        let stale = cluster.replicate_delta_batch(FleetDeltaBatch {
            prev_head_rv: 40,
            head_rv: 41,
            prev_batch_ref: receipt_43.batch_ref.clone(),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 5,
            observed_ms: 10_001,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "claim-stale",
                r#"{"fence":1}"#,
            )],
        });
        assert!(matches!(
            stale,
            Err(FleetReplicationError::StaleOrDuplicateRv {
                current_rv: 43,
                received_rv: 41
            })
        ));

        // 3. Out-of-order / gap head_rv = 45 (skipping 44) rejected fail-closed.
        let gap = cluster.replicate_delta_batch(FleetDeltaBatch {
            prev_head_rv: 44,
            head_rv: 45,
            prev_batch_ref: receipt_43.batch_ref.clone(),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 5,
            observed_ms: 10_002,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "claim-gap",
                r#"{"fence":2}"#,
            )],
        });
        assert!(matches!(
            gap,
            Err(FleetReplicationError::CausalRvGap {
                expected_prev_rv: 43,
                received_prev_rv: 44,
                received_rv: 45
            })
        ));

        // 4. Forked causal chain (wrong prev_batch_ref) rejected fail-closed.
        let forked = cluster.replicate_delta_batch(FleetDeltaBatch {
            prev_head_rv: 43,
            head_rv: 44,
            prev_batch_ref: genesis_batch_ref(999),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 5,
            observed_ms: 10_003,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "claim-fork",
                r#"{"fence":3}"#,
            )],
        });
        assert!(matches!(
            forked,
            Err(FleetReplicationError::CausalForkDetected { .. })
        ));

        // 5. Stale fencing token (< 5) rejected fail-closed.
        let stale_fence = cluster.replicate_delta_batch(FleetDeltaBatch {
            prev_head_rv: 43,
            head_rv: 44,
            prev_batch_ref: receipt_43.batch_ref.clone(),
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 4,
            observed_ms: 10_004,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "claim-old-fence",
                r#"{"fence":4}"#,
            )],
        });
        assert!(matches!(
            stale_fence,
            Err(FleetReplicationError::StaleFencingToken {
                min_token: 5,
                received_token: 4
            })
        ));

        // 6. Monolithic FleetState JSON blob rejected fail-closed.
        let blob = cluster.replicate_delta_batch(FleetDeltaBatch {
            prev_head_rv: 43,
            head_rv: 44,
            prev_batch_ref: receipt_43.batch_ref,
            leader_node: "britton-desktop".to_owned(),
            fencing_token: 5,
            observed_ms: 10_005,
            deltas: vec![FleetRowDelta::upsert(
                FleetEntityTable::Claim,
                "fleet",
                r#"{"claims":{},"watch_ring":[]}"#,
            )],
        });
        assert!(matches!(
            blob,
            Err(FleetReplicationError::MonolithicBlobRejected { .. })
        ));

        // Verify all replicas remained untouched at head_rv = 43 after all 6 rejected batches!
        for node in ["britton-desktop", "aspen3", "aspen1"] {
            let replica = cluster
                .replica(node)
                .ok_or_else(|| FleetReplicationError::UnknownReplica(node.to_owned()))?;
            assert_eq!(replica.head_rv(), 43);
            assert_eq!(replica.rows().len(), 1);
        }
        Ok(())
    }
}
