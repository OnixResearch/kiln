//! Pure `#![no_std]` ChaosControl-style Deterministic Simulation Testing (DST)
//! for Kiln Raft leader-election safety & bounded recovery liveness, plus the
//! sealed [`VerifiedFleetRolloutReceipt`] proof-carrying rollout witness.
//!
//! Directly eliminates the `fleet_cluster_not_leader` (`leader_hint: null` after
//! restart or asymmetric partition) stall class by verifying three invariants on
//! every simulated tick across seeded fault-injection runs:
//!
//! 1. **Election Safety:** At most one leader is ever elected per term.
//! 2. **Bounded Leader Recovery (Liveness):** Whenever a healthy majority quorum
//!    exists (including after a leader crash, restart, split vote, or healed
//!    asymmetric partition), a valid leader is elected and majority `leader_hint`
//!    converges within [`MAX_RECOVERY_TICKS`].
//! 3. **Monotonic Terms:** Every node's Raft term is monotonically non-decreasing.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::rising_tide_gate::is_canonical_blake3_hex;
use crate::support::bounded_token;

/// Maximum ticks permitted for a healthy majority quorum to elect a valid leader
/// and converge majority `leader_hint` after any crash, split vote, or partition heal.
pub const MAX_RECOVERY_TICKS: u64 = 120;

/// Minimum deterministic simulation seeds that must pass before a
/// [`VerifiedFleetRolloutReceipt`] can be sealed.
pub const MIN_REQUIRED_DST_SEEDS: u32 = 100;

/// Maximum byte length accepted for generation identifiers (`target_generation`
/// and `rollback_generation`).
pub const MAX_GENERATION_ID_BYTES: usize = 256;

/// Leader heartbeat broadcast interval in simulation ticks.
pub const HEARTBEAT_INTERVAL_TICKS: u64 = 3;

/// Minimum base randomized election timeout in simulation ticks.
pub const BASE_ELECTION_TIMEOUT_MIN: u64 = 9;

/// Maximum base randomized election timeout in simulation ticks.
pub const BASE_ELECTION_TIMEOUT_MAX: u64 = 19;

/// Leader check-quorum lease duration in simulation ticks. If a leader does not
/// receive majority heartbeat acknowledgements within this window, it steps down
/// to follower so stale deposed leaders cannot wedge routing.
pub const LEADER_LEASE_TICKS: u64 = 12;

/// Maximum packet drop rate (in basis points, 25%) under which bounded recovery
/// liveness is enforced on a healthy majority quorum.
pub const LIVENESS_MAX_DROP_BPS: u16 = 2_500;

/// Maximum backoff exponent tier for split-vote desynchronization.
const MAX_BACKOFF_LEVEL: u8 = 3;

/// Non-zero fallback constant when a caller passes seed `0` to xorshift64.
const XORSHIFT_ZERO_SEED_FALLBACK: u64 = 0x9e37_79b9_7f4a_7c15;

/// Basis points denominator (`10_000` = 100%).
const BPS_SCALE: u64 = 10_000;

/// Domain tag for deterministic DST suite report BLAKE3 digests.
const DST_REPORT_DOMAIN: &[u8] = b"kiln.raft-liveness-dst-report.v1\0";

/// Domain tag for sealed proof-carrying fleet rollout receipts.
const ROLLOUT_RECEIPT_DOMAIN: &[u8] = b"kiln.verified-fleet-rollout-receipt.v1\0";

/// Logical node identifier within a simulated Raft cluster (`0..cluster_size`).
pub type NodeId = u8;

/// Supported odd-sized Raft quorum topologies for Kiln fleet clusters.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ClusterSize {
    Three,
    Five,
}

impl ClusterSize {
    /// Total node count in the cluster.
    #[must_use]
    pub const fn node_count(self) -> u8 {
        match self {
            Self::Three => 3,
            Self::Five => 5,
        }
    }

    /// Strict majority quorum size (`floor(N / 2) + 1`).
    #[must_use]
    pub const fn quorum(self) -> usize {
        match self {
            Self::Three => 2,
            Self::Five => 3,
        }
    }

    /// Canonical label for digesting and reporting.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Three => "three",
            Self::Five => "five",
        }
    }
}

/// Deterministic xorshift64 PRNG with zero external entropy or wall-clock input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeterministicPrng {
    state: u64,
}

impl DeterministicPrng {
    /// Creates a deterministic PRNG from `seed` (mapping `0` to a fixed non-zero constant).
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        let state = if seed == 0 {
            XORSHIFT_ZERO_SEED_FALLBACK
        } else {
            seed
        };
        Self { state }
    }

    /// Advances xorshift64 and returns the next pseudo-random `u64`.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Returns a deterministic value uniformly reduced into `[min_inclusive, max_inclusive]`.
    pub fn next_range_u64(&mut self, min_inclusive: u64, max_inclusive: u64) -> u64 {
        if max_inclusive <= min_inclusive {
            return min_inclusive;
        }
        let span = max_inclusive
            .saturating_sub(min_inclusive)
            .saturating_add(1);
        let offset = self.next_u64().checked_rem(span).unwrap_or(0);
        min_inclusive.saturating_add(offset)
    }

    /// Returns `true` with probability `bps / 10_000`.
    pub fn chance_bps(&mut self, bps: u16) -> bool {
        let threshold = u64::from(bps);
        if threshold == 0 {
            return false;
        }
        if threshold >= BPS_SCALE {
            return true;
        }
        let sample = self.next_u64().checked_rem(BPS_SCALE).unwrap_or(0);
        sample < threshold
    }
}

/// Raft role of a simulated cluster member.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RaftRole {
    Follower,
    PreCandidate,
    Candidate,
    Leader,
}

/// Pure deterministic state of one Raft node inside [`RaftClusterSim`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaftNodeState {
    pub id: NodeId,
    pub term: u64,
    pub role: RaftRole,
    pub voted_for: Option<NodeId>,
    pub leader_hint: Option<NodeId>,
    pub crashed: bool,
    pub election_deadline: u64,
    pub heartbeat_deadline: u64,
    pub backoff_level: u8,
    pub pre_votes_granted: BTreeSet<NodeId>,
    pub votes_granted: BTreeSet<NodeId>,
    pub heartbeat_acks: BTreeSet<NodeId>,
    pub last_quorum_ack_tick: u64,
    pub last_leader_contact_tick: u64,
}

/// Wire message exchanged between nodes inside [`RaftClusterSim`].
#[derive(Clone, Debug, Eq, PartialEq)]
enum RaftMessage {
    PreVoteRequest {
        from: NodeId,
        next_term: u64,
    },
    PreVoteResponse {
        from: NodeId,
        next_term: u64,
        granted: bool,
        responder_term: u64,
    },
    RequestVote {
        from: NodeId,
        term: u64,
    },
    RequestVoteResponse {
        from: NodeId,
        term: u64,
        granted: bool,
    },
    AppendEntriesHeartbeat {
        from: NodeId,
        term: u64,
    },
    AppendEntriesAck {
        from: NodeId,
        term: u64,
        accepted: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InFlightMessage {
    deliver_at_tick: u64,
    to: NodeId,
    payload: RaftMessage,
}

/// Directed network fault configuration for [`RaftClusterSim`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkFaults {
    /// Directed `(from, to)` links that deterministically drop all traffic.
    pub blocked_links: BTreeSet<(NodeId, NodeId)>,
    /// Probabilistic packet drop rate in basis points (`0..=10_000`).
    pub packet_drop_bps: u16,
}

impl NetworkFaults {
    #[must_use]
    fn clear() -> Self {
        Self {
            blocked_links: BTreeSet::new(),
            packet_drop_bps: 0,
        }
    }
}

/// Invariant violation raised immediately on the violating tick during simulation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaftInvariantViolation {
    /// Election Safety violated: two distinct nodes held leadership in the same term.
    SplitBrainLeader {
        term: u64,
        existing_leader: NodeId,
        conflicting_leader: NodeId,
        tick: u64,
    },
    /// Monotonic Terms violated: a node's term decreased between consecutive ticks.
    NonMonotonicTerm {
        node: NodeId,
        previous_term: u64,
        observed_term: u64,
        tick: u64,
    },
    /// Bounded Leader Recovery violated: a healthy majority quorum stayed without
    /// a converged leader (`leader_hint: null` stall) longer than [`MAX_RECOVERY_TICKS`].
    BoundedRecoveryExceeded {
        elapsed_ticks: u64,
        max_recovery_ticks: u64,
        tick: u64,
        highest_term: u64,
    },
}

impl fmt::Display for RaftInvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SplitBrainLeader {
                term,
                existing_leader,
                conflicting_leader,
                tick,
            } => write!(
                f,
                "election safety violated at tick {tick}: term {term} had leaders {existing_leader} and {conflicting_leader}"
            ),
            Self::NonMonotonicTerm {
                node,
                previous_term,
                observed_term,
                tick,
            } => write!(
                f,
                "monotonic term violated at tick {tick}: node {node} regressed from term {previous_term} to {observed_term}"
            ),
            Self::BoundedRecoveryExceeded {
                elapsed_ticks,
                max_recovery_ticks,
                tick,
                highest_term,
            } => write!(
                f,
                "bounded leader recovery exceeded at tick {tick}: {elapsed_ticks} ticks > {max_recovery_ticks} (highest_term={highest_term})"
            ),
        }
    }
}

/// Deterministic ChaosControl-style Raft cluster simulator.
#[derive(Clone, Debug)]
pub struct RaftClusterSim {
    cluster_size: ClusterSize,
    tick: u64,
    prng: DeterministicPrng,
    nodes: Vec<RaftNodeState>,
    in_flight: Vec<InFlightMessage>,
    faults: NetworkFaults,
    leaders_by_term: BTreeMap<u64, NodeId>,
    last_observed_terms: Vec<u64>,
    recovery_window_start: Option<u64>,
    max_observed_recovery_ticks: u64,
}

impl RaftClusterSim {
    /// Initializes a deterministic 3-node or 5-node Raft cluster seeded by `seed`.
    #[must_use]
    pub fn new(cluster_size: ClusterSize, seed: u64) -> Self {
        let mut prng = DeterministicPrng::from_seed(seed);
        let count = cluster_size.node_count();
        let mut nodes = Vec::with_capacity(usize::from(count));
        let mut last_observed_terms = Vec::with_capacity(usize::from(count));

        for id in 0..count {
            let initial_timeout =
                prng.next_range_u64(BASE_ELECTION_TIMEOUT_MIN, BASE_ELECTION_TIMEOUT_MAX);
            nodes.push(RaftNodeState {
                id,
                term: 0,
                role: RaftRole::Follower,
                voted_for: None,
                leader_hint: None,
                crashed: false,
                election_deadline: initial_timeout,
                heartbeat_deadline: 0,
                backoff_level: 0,
                pre_votes_granted: BTreeSet::new(),
                votes_granted: BTreeSet::new(),
                heartbeat_acks: BTreeSet::new(),
                last_quorum_ack_tick: 0,
                last_leader_contact_tick: 0,
            });
            last_observed_terms.push(0);
        }

        Self {
            cluster_size,
            tick: 0,
            prng,
            nodes,
            in_flight: Vec::new(),
            faults: NetworkFaults::clear(),
            leaders_by_term: BTreeMap::new(),
            last_observed_terms,
            recovery_window_start: Some(0),
            max_observed_recovery_ticks: 0,
        }
    }

    /// Current logical simulation tick.
    #[must_use]
    pub const fn tick(&self) -> u64 {
        self.tick
    }

    /// Configured topology size.
    #[must_use]
    pub const fn cluster_size(&self) -> ClusterSize {
        self.cluster_size
    }

    /// Read-only view of all simulated nodes.
    #[must_use]
    pub fn nodes(&self) -> &[RaftNodeState] {
        &self.nodes
    }

    /// Maximum recovery duration (in ticks) observed so far across all recovery windows.
    #[must_use]
    pub const fn max_observed_recovery_ticks(&self) -> u64 {
        self.max_observed_recovery_ticks
    }

    /// Map of every term that elected a leader to its unique leader [`NodeId`].
    #[must_use]
    pub const fn leaders_by_term(&self) -> &BTreeMap<u64, NodeId> {
        &self.leaders_by_term
    }

    /// Simulates an abrupt crash of `node` (drops volatile leader/vote sets, stops responding).
    pub fn crash_node(&mut self, node: NodeId) {
        if let Some(state) = self.nodes.get_mut(usize::from(node)) {
            state.crashed = true;
            state.role = RaftRole::Follower;
            state.leader_hint = None;
            state.pre_votes_granted.clear();
            state.votes_granted.clear();
            state.heartbeat_acks.clear();
        }
    }

    /// Restarts a previously crashed `node`, preserving durable `term` and `voted_for`
    /// while clearing volatile `leader_hint` (`leader_hint: null` on restart).
    pub fn restart_node(&mut self, node: NodeId) {
        let next_deadline = self.sample_election_deadline(0);
        if let Some(state) = self.nodes.get_mut(usize::from(node)) {
            state.crashed = false;
            state.role = RaftRole::Follower;
            state.leader_hint = None;
            state.backoff_level = 0;
            state.pre_votes_granted.clear();
            state.votes_granted.clear();
            state.heartbeat_acks.clear();
            state.election_deadline = next_deadline;
            state.last_leader_contact_tick = 0;
        }
    }

    /// Blocks directed traffic on `(from, to)` while leaving `(to, from)` untouched.
    pub fn block_link(&mut self, from: NodeId, to: NodeId) {
        let count = self.cluster_size.node_count();
        if from < count && to < count && from != to {
            self.faults.blocked_links.insert((from, to));
        }
    }

    /// Injects an asymmetric (or symmetric) isolation around `victim`.
    pub fn isolate_node_asymmetric(
        &mut self,
        victim: NodeId,
        block_outbound: bool,
        block_inbound: bool,
    ) {
        let count = self.cluster_size.node_count();
        if victim >= count {
            return;
        }
        for peer in 0..count {
            if peer == victim {
                continue;
            }
            if block_outbound {
                self.faults.blocked_links.insert((victim, peer));
            }
            if block_inbound {
                self.faults.blocked_links.insert((peer, victim));
            }
        }
    }

    /// Cuts bidirectional links between every pair `(a in group_a, b in group_b)`.
    pub fn partition_groups(&mut self, group_a: &[NodeId], group_b: &[NodeId]) {
        for &a in group_a {
            for &b in group_b {
                self.block_link(a, b);
                self.block_link(b, a);
            }
        }
    }

    /// Heals all directed link partitions.
    pub fn heal_all_partitions(&mut self) {
        self.faults.blocked_links.clear();
    }

    /// Configures deterministic packet drop rate in basis points (`0..=10_000`).
    pub fn set_packet_drop_bps(&mut self, drop_bps: u16) {
        self.faults.packet_drop_bps = drop_bps.min(10_000);
    }

    /// Forces the specified live nodes to share an identical election deadline on the
    /// next tick so tests can deterministically inject simultaneous split votes.
    pub fn force_split_vote_alignment(&mut self, candidates: &[NodeId]) {
        let aligned_tick = self.tick.saturating_add(1);
        for &id in candidates {
            if let Some(node) = self.nodes.get_mut(usize::from(id))
                && !node.crashed
            {
                node.role = RaftRole::Follower;
                node.leader_hint = None;
                node.election_deadline = aligned_tick;
                node.last_leader_contact_tick = 0;
                node.backoff_level = 0;
            }
        }
    }

    /// Returns `(leader_id, term)` for the highest-term live leader, if any.
    #[must_use]
    pub fn current_leader(&self) -> Option<(NodeId, u64)> {
        let mut best: Option<(NodeId, u64)> = None;
        for node in &self.nodes {
            if !node.crashed && node.role == RaftRole::Leader {
                match best {
                    None => best = Some((node.id, node.term)),
                    Some((_, best_term)) => {
                        if node.term > best_term {
                            best = Some((node.id, node.term));
                        }
                    }
                }
            }
        }
        best
    }

    /// Returns `Some(leader_id)` iff `leader_id` is a live `Leader` AND a strict
    /// majority quorum of live nodes agree on `leader_hint == Some(leader_id)`.
    #[must_use]
    pub fn majority_leader_hint(&self) -> Option<NodeId> {
        let (leader_id, _) = self.current_leader()?;
        let quorum = self.cluster_size.quorum();
        let agreeing = self
            .nodes
            .iter()
            .filter(|n| !n.crashed && n.leader_hint == Some(leader_id))
            .count();
        if agreeing >= quorum {
            Some(leader_id)
        } else {
            None
        }
    }

    /// Advances the simulation by `ticks` steps, halting immediately on any invariant violation.
    pub fn run_ticks(&mut self, ticks: u64) -> Result<(), RaftInvariantViolation> {
        for _ in 0..ticks {
            self.step_tick()?;
        }
        Ok(())
    }

    /// Advances the simulation by one logical tick and verifies all three invariants:
    /// Monotonic Terms, Election Safety, and Bounded Leader Recovery.
    pub fn step_tick(&mut self) -> Result<(), RaftInvariantViolation> {
        self.tick = self.tick.saturating_add(1);
        let now = self.tick;

        // 1. Partition in-flight messages into ready vs still-delayed.
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for msg in self.in_flight.drain(..) {
            if msg.deliver_at_tick <= now {
                ready.push(msg);
            } else {
                pending.push(msg);
            }
        }
        self.in_flight = pending;

        // 2. Deliver due messages in deterministic order.
        for msg in ready {
            self.deliver_message(msg.to, msg.payload)?;
        }

        // 3. Process per-node timers (leader leases/heartbeats & election timeouts).
        let count = self.cluster_size.node_count();
        for id in 0..count {
            self.process_node_timers(id);
        }

        // 4. Verify all three continuous invariants on this tick.
        self.check_invariants()
    }

    fn sample_election_deadline(&mut self, backoff_level: u8) -> u64 {
        let base = self
            .prng
            .next_range_u64(BASE_ELECTION_TIMEOUT_MIN, BASE_ELECTION_TIMEOUT_MAX);
        let capped_level = backoff_level.min(MAX_BACKOFF_LEVEL);
        let extra_span = u64::from(capped_level).saturating_mul(3);
        let jitter = if extra_span == 0 {
            0
        } else {
            self.prng.next_range_u64(0, extra_span)
        };
        self.tick.saturating_add(base).saturating_add(jitter)
    }

    fn enqueue_message(&mut self, from: NodeId, to: NodeId, payload: RaftMessage) {
        if from == to {
            return;
        }
        if self.faults.blocked_links.contains(&(from, to)) {
            return;
        }
        if self.prng.chance_bps(self.faults.packet_drop_bps) {
            return;
        }
        let delay = self.prng.next_range_u64(1, 2);
        self.in_flight.push(InFlightMessage {
            deliver_at_tick: self.tick.saturating_add(delay),
            to,
            payload,
        });
    }

    fn broadcast_from(&mut self, from: NodeId, payload: &RaftMessage) {
        let count = self.cluster_size.node_count();
        for peer in 0..count {
            if peer != from {
                self.enqueue_message(from, peer, payload.clone());
            }
        }
    }

    fn process_node_timers(&mut self, id: NodeId) {
        let now = self.tick;
        let snapshot = match self.nodes.get(usize::from(id)) {
            Some(node) => (
                node.crashed,
                node.role,
                node.term,
                node.election_deadline,
                node.heartbeat_deadline,
                node.last_quorum_ack_tick,
                node.backoff_level,
            ),
            None => return,
        };

        let (
            crashed,
            role,
            term,
            election_deadline,
            heartbeat_deadline,
            last_quorum_ack_tick,
            backoff_level,
        ) = snapshot;

        if crashed {
            return;
        }

        match role {
            RaftRole::Leader => {
                if now.saturating_sub(last_quorum_ack_tick) >= LEADER_LEASE_TICKS {
                    let next_deadline = self.sample_election_deadline(0);
                    if let Some(node) = self.nodes.get_mut(usize::from(id)) {
                        node.role = RaftRole::Follower;
                        node.leader_hint = None;
                        node.heartbeat_acks.clear();
                        node.election_deadline = next_deadline;
                    }
                    return;
                }

                if now >= heartbeat_deadline {
                    if let Some(node) = self.nodes.get_mut(usize::from(id)) {
                        node.heartbeat_acks.clear();
                        node.heartbeat_acks.insert(id);
                        node.heartbeat_deadline = now.saturating_add(HEARTBEAT_INTERVAL_TICKS);
                    }
                    self.broadcast_from(
                        id,
                        &RaftMessage::AppendEntriesHeartbeat { from: id, term },
                    );
                }
            }
            RaftRole::Follower => {
                if now >= election_deadline {
                    let next_deadline = self.sample_election_deadline(backoff_level);
                    let next_term = term.saturating_add(1);
                    if let Some(node) = self.nodes.get_mut(usize::from(id)) {
                        node.role = RaftRole::PreCandidate;
                        node.leader_hint = None;
                        node.pre_votes_granted.clear();
                        node.pre_votes_granted.insert(id);
                        node.election_deadline = next_deadline;
                    }
                    self.broadcast_from(
                        id,
                        &RaftMessage::PreVoteRequest {
                            from: id,
                            next_term,
                        },
                    );
                }
            }
            RaftRole::PreCandidate | RaftRole::Candidate => {
                if now >= election_deadline {
                    let next_backoff = if backoff_level >= MAX_BACKOFF_LEVEL {
                        0
                    } else {
                        backoff_level.saturating_add(1)
                    };
                    let next_deadline = self.sample_election_deadline(next_backoff);
                    let next_term = term.saturating_add(1);
                    if let Some(node) = self.nodes.get_mut(usize::from(id)) {
                        node.role = RaftRole::PreCandidate;
                        node.leader_hint = None;
                        node.backoff_level = next_backoff;
                        node.pre_votes_granted.clear();
                        node.pre_votes_granted.insert(id);
                        node.votes_granted.clear();
                        node.election_deadline = next_deadline;
                    }
                    self.broadcast_from(
                        id,
                        &RaftMessage::PreVoteRequest {
                            from: id,
                            next_term,
                        },
                    );
                }
            }
        }
    }

    fn deliver_message(
        &mut self,
        to: NodeId,
        payload: RaftMessage,
    ) -> Result<(), RaftInvariantViolation> {
        let now = self.tick;
        let quorum = self.cluster_size.quorum();

        let is_crashed = self
            .nodes
            .get(usize::from(to))
            .is_none_or(|node| node.crashed);
        if is_crashed {
            return Ok(());
        }

        match payload {
            RaftMessage::PreVoteRequest { from, next_term } => {
                let reply = match self.nodes.get(usize::from(to)) {
                    Some(node) => {
                        let recent_leader = node.leader_hint.is_some()
                            && now.saturating_sub(node.last_leader_contact_tick)
                                < BASE_ELECTION_TIMEOUT_MIN;
                        let healthy_leader = node.role == RaftRole::Leader
                            && now.saturating_sub(node.last_quorum_ack_tick) < LEADER_LEASE_TICKS;
                        let granted = next_term > node.term && !recent_leader && !healthy_leader;
                        RaftMessage::PreVoteResponse {
                            from: to,
                            next_term,
                            granted,
                            responder_term: node.term,
                        }
                    }
                    None => return Ok(()),
                };
                self.enqueue_message(to, from, reply);
            }
            RaftMessage::PreVoteResponse {
                from,
                next_term,
                granted,
                responder_term,
            } => {
                let mut promote_term: Option<u64> = None;
                let reset_deadline = self.sample_election_deadline(0);
                if let Some(node) = self.nodes.get_mut(usize::from(to)) {
                    if responder_term > node.term {
                        node.term = responder_term;
                        node.role = RaftRole::Follower;
                        node.voted_for = None;
                        node.leader_hint = None;
                        node.pre_votes_granted.clear();
                        node.votes_granted.clear();
                        node.election_deadline = reset_deadline;
                        return Ok(());
                    }

                    if node.role == RaftRole::PreCandidate
                        && granted
                        && next_term == node.term.saturating_add(1)
                    {
                        node.pre_votes_granted.insert(from);
                        if node.pre_votes_granted.len() >= quorum {
                            node.term = next_term;
                            node.role = RaftRole::Candidate;
                            node.voted_for = Some(to);
                            node.leader_hint = None;
                            node.votes_granted.clear();
                            node.votes_granted.insert(to);
                            node.election_deadline = reset_deadline;
                            promote_term = Some(node.term);
                        }
                    }
                }
                if let Some(new_term) = promote_term {
                    self.broadcast_from(
                        to,
                        &RaftMessage::RequestVote {
                            from: to,
                            term: new_term,
                        },
                    );
                }
            }
            RaftMessage::RequestVote { from, term } => {
                let reset_deadline = self.sample_election_deadline(0);
                let reply = match self.nodes.get_mut(usize::from(to)) {
                    Some(node) => {
                        if term > node.term {
                            node.term = term;
                            node.role = RaftRole::Follower;
                            node.voted_for = None;
                            node.leader_hint = None;
                            node.pre_votes_granted.clear();
                            node.votes_granted.clear();
                        }
                        let can_vote = term == node.term
                            && (node.voted_for.is_none() || node.voted_for == Some(from));
                        if can_vote {
                            node.voted_for = Some(from);
                            node.election_deadline = reset_deadline;
                        }
                        RaftMessage::RequestVoteResponse {
                            from: to,
                            term: node.term,
                            granted: can_vote,
                        }
                    }
                    None => return Ok(()),
                };
                self.enqueue_message(to, from, reply);
            }
            RaftMessage::RequestVoteResponse {
                from,
                term,
                granted,
            } => {
                let reset_deadline = self.sample_election_deadline(0);
                let mut elected_term: Option<u64> = None;
                if let Some(node) = self.nodes.get_mut(usize::from(to)) {
                    if term > node.term {
                        node.term = term;
                        node.role = RaftRole::Follower;
                        node.voted_for = None;
                        node.leader_hint = None;
                        node.pre_votes_granted.clear();
                        node.votes_granted.clear();
                        node.election_deadline = reset_deadline;
                        return Ok(());
                    }

                    if node.role == RaftRole::Candidate && term == node.term && granted {
                        node.votes_granted.insert(from);
                        if node.votes_granted.len() >= quorum {
                            node.role = RaftRole::Leader;
                            node.leader_hint = Some(to);
                            node.backoff_level = 0;
                            node.last_quorum_ack_tick = now;
                            node.last_leader_contact_tick = now;
                            node.heartbeat_acks.clear();
                            node.heartbeat_acks.insert(to);
                            node.heartbeat_deadline = now.saturating_add(HEARTBEAT_INTERVAL_TICKS);
                            elected_term = Some(node.term);
                        }
                    }
                }
                if let Some(leader_term) = elected_term {
                    self.record_leader_for_term(leader_term, to)?;
                    self.broadcast_from(
                        to,
                        &RaftMessage::AppendEntriesHeartbeat {
                            from: to,
                            term: leader_term,
                        },
                    );
                }
            }
            RaftMessage::AppendEntriesHeartbeat { from, term } => {
                let reset_deadline = self.sample_election_deadline(0);
                let reply = match self.nodes.get_mut(usize::from(to)) {
                    Some(node) => {
                        if term < node.term {
                            RaftMessage::AppendEntriesAck {
                                from: to,
                                term: node.term,
                                accepted: false,
                            }
                        } else {
                            if term > node.term {
                                node.term = term;
                                node.voted_for = None;
                            }
                            node.role = RaftRole::Follower;
                            node.leader_hint = Some(from);
                            node.backoff_level = 0;
                            node.last_leader_contact_tick = now;
                            node.election_deadline = reset_deadline;
                            node.pre_votes_granted.clear();
                            node.votes_granted.clear();
                            RaftMessage::AppendEntriesAck {
                                from: to,
                                term: node.term,
                                accepted: true,
                            }
                        }
                    }
                    None => return Ok(()),
                };
                self.enqueue_message(to, from, reply);
            }
            RaftMessage::AppendEntriesAck {
                from,
                term,
                accepted,
            } => {
                let reset_deadline = self.sample_election_deadline(0);
                if let Some(node) = self.nodes.get_mut(usize::from(to)) {
                    if term > node.term {
                        node.term = term;
                        node.role = RaftRole::Follower;
                        node.voted_for = None;
                        node.leader_hint = None;
                        node.heartbeat_acks.clear();
                        node.election_deadline = reset_deadline;
                    } else if node.role == RaftRole::Leader && term == node.term && accepted {
                        node.heartbeat_acks.insert(from);
                        if node.heartbeat_acks.len() >= quorum {
                            node.last_quorum_ack_tick = now;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn record_leader_for_term(
        &mut self,
        term: u64,
        leader: NodeId,
    ) -> Result<(), RaftInvariantViolation> {
        if let Some(&existing_leader) = self.leaders_by_term.get(&term) {
            if existing_leader != leader {
                return Err(RaftInvariantViolation::SplitBrainLeader {
                    term,
                    existing_leader,
                    conflicting_leader: leader,
                    tick: self.tick,
                });
            }
        } else {
            self.leaders_by_term.insert(term, leader);
        }
        Ok(())
    }

    /// Finds a fully mutually reachable healthy majority quorum (size >= `quorum`)
    /// when packet drops are within [`LIVENESS_MAX_DROP_BPS`].
    fn healthy_majority_quorum(&self) -> Option<BTreeSet<NodeId>> {
        if self.faults.packet_drop_bps > LIVENESS_MAX_DROP_BPS {
            return None;
        }
        let quorum = self.cluster_size.quorum();
        let live: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|n| !n.crashed)
            .map(|n| n.id)
            .collect();
        if live.len() < quorum {
            return None;
        }

        for &anchor in &live {
            let mut clique = BTreeSet::new();
            clique.insert(anchor);
            for &candidate in &live {
                if candidate == anchor {
                    continue;
                }
                let mutually_connected = clique.iter().all(|&member| {
                    !self.faults.blocked_links.contains(&(member, candidate))
                        && !self.faults.blocked_links.contains(&(candidate, member))
                });
                if mutually_connected {
                    clique.insert(candidate);
                }
            }
            if clique.len() >= quorum {
                return Some(clique);
            }
        }
        None
    }

    fn check_invariants(&mut self) -> Result<(), RaftInvariantViolation> {
        let mut highest_term = 0u64;

        // Invariant 1 (Monotonic Terms) + Invariant 2 (Election Safety).
        for idx in 0..self.nodes.len() {
            let (node_id, node_term, node_role, node_crashed) = match self.nodes.get(idx) {
                Some(n) => (n.id, n.term, n.role, n.crashed),
                None => continue,
            };
            if node_term > highest_term {
                highest_term = node_term;
            }

            if let Some(prev) = self.last_observed_terms.get_mut(idx) {
                if node_term < *prev {
                    return Err(RaftInvariantViolation::NonMonotonicTerm {
                        node: node_id,
                        previous_term: *prev,
                        observed_term: node_term,
                        tick: self.tick,
                    });
                }
                *prev = node_term;
            }

            if !node_crashed && node_role == RaftRole::Leader {
                self.record_leader_for_term(node_term, node_id)?;
            }
        }

        // Invariant 3 (Bounded Leader Recovery / Liveness).
        match self.healthy_majority_quorum() {
            Some(healthy_quorum) => {
                let quorum_needed = self.cluster_size.quorum();
                let converged_leader = self.nodes.iter().find(|n| {
                    !n.crashed
                        && n.role == RaftRole::Leader
                        && healthy_quorum.contains(&n.id)
                        && self
                            .nodes
                            .iter()
                            .filter(|peer| {
                                !peer.crashed
                                    && healthy_quorum.contains(&peer.id)
                                    && peer.leader_hint == Some(n.id)
                            })
                            .count()
                            >= quorum_needed
                });

                if converged_leader.is_some() {
                    if let Some(start) = self.recovery_window_start.take() {
                        let elapsed = self.tick.saturating_sub(start);
                        if elapsed > self.max_observed_recovery_ticks {
                            self.max_observed_recovery_ticks = elapsed;
                        }
                    }
                } else {
                    let start = *self.recovery_window_start.get_or_insert(self.tick);
                    let elapsed = self.tick.saturating_sub(start);
                    if elapsed > MAX_RECOVERY_TICKS {
                        return Err(RaftInvariantViolation::BoundedRecoveryExceeded {
                            elapsed_ticks: elapsed,
                            max_recovery_ticks: MAX_RECOVERY_TICKS,
                            tick: self.tick,
                            highest_term,
                        });
                    }
                }
            }
            None => {
                // No healthy majority quorum exists right now (e.g., total network blackout).
                // Reset recovery timer until quorum connectivity is restored.
                self.recovery_window_start = None;
            }
        }

        Ok(())
    }
}

/// Summary report emitted by [`run_chaos_dst_suite`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DstSuiteReport {
    pub cluster_size: ClusterSize,
    pub seed_start: u64,
    pub seeds_run: u32,
    pub seeds_passed: u32,
    pub failures: u32,
    pub max_recovery_ticks_observed: u64,
    pub total_ticks_simulated: u64,
    pub first_violation: Option<RaftInvariantViolation>,
    pub report_blake3: String,
}

fn compute_dst_report_blake3(
    cluster_size: ClusterSize,
    seed_start: u64,
    seeds_run: u32,
    seeds_passed: u32,
    failures: u32,
    max_recovery_ticks_observed: u64,
    total_ticks_simulated: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DST_REPORT_DOMAIN);
    hasher.update(cluster_size.as_str().as_bytes());
    hasher.update(&[0u8]);
    hasher.update(&seed_start.to_be_bytes());
    hasher.update(&seeds_run.to_be_bytes());
    hasher.update(&seeds_passed.to_be_bytes());
    hasher.update(&failures.to_be_bytes());
    hasher.update(&max_recovery_ticks_observed.to_be_bytes());
    hasher.update(&total_ticks_simulated.to_be_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Runs a multi-phase ChaosControl fault-injection scenario for one seed:
/// 1. Initial bootstrap election & majority `leader_hint` convergence.
/// 2. Leader crash + bounded re-election + crashed node restart.
/// 3. Asymmetric leader/minority partition + transient packet drops (5%..15%).
/// 4. Partition heal + packet drop clearance + full quorum convergence.
/// 5. Forced split-vote alignment after leader crash + randomized backoff tie-break.
pub fn run_chaos_dst_seed(
    cluster_size: ClusterSize,
    seed: u64,
) -> Result<(u64, u64), RaftInvariantViolation> {
    let mut sim = RaftClusterSim::new(cluster_size, seed);
    let mut fault_prng = DeterministicPrng::from_seed(seed ^ 0xa5a5_5a5a_f0f0_0f0f);

    // Phase 1: Bootstrap leader election.
    sim.run_ticks(45)?;
    let initial_leader = sim.majority_leader_hint().unwrap_or(0);

    // Phase 2: Crash current leader -> bounded recovery -> restart crashed node.
    sim.crash_node(initial_leader);
    sim.run_ticks(65)?;
    sim.restart_node(initial_leader);
    sim.run_ticks(30)?;

    // Phase 3: Asymmetric partition + moderate packet drops (500..1500 bps).
    let active_leader = sim.majority_leader_hint().unwrap_or(0);
    let block_outbound = fault_prng.chance_bps(5_000);
    let block_inbound = !block_outbound || fault_prng.chance_bps(5_000);
    sim.isolate_node_asymmetric(active_leader, block_outbound, block_inbound);
    let drop_bps_u64 = fault_prng.next_range_u64(500, 1_500);
    let drop_bps = u16::try_from(drop_bps_u64).unwrap_or(1_000);
    sim.set_packet_drop_bps(drop_bps);
    sim.run_ticks(75)?;

    // Phase 4: Heal partition & clear packet loss -> verify full convergence.
    sim.heal_all_partitions();
    sim.set_packet_drop_bps(0);
    sim.run_ticks(55)?;

    // Phase 5: Crash current leader and force simultaneous split-vote alignment on two peers.
    let pre_split_leader = sim.majority_leader_hint().unwrap_or(0);
    sim.crash_node(pre_split_leader);
    let count = cluster_size.node_count();
    let mut aligned = Vec::new();
    for id in 0..count {
        if id != pre_split_leader && aligned.len() < 2 {
            aligned.push(id);
        }
    }
    sim.force_split_vote_alignment(&aligned);
    sim.run_ticks(80)?;
    sim.restart_node(pre_split_leader);
    sim.run_ticks(30)?;

    Ok((sim.max_observed_recovery_ticks(), sim.tick()))
}

/// Executes ChaosControl DST across `seed_count` consecutive seeds starting at `seed_start`.
#[must_use]
pub fn run_chaos_dst_suite(
    cluster_size: ClusterSize,
    seed_start: u64,
    seed_count: u32,
) -> DstSuiteReport {
    let mut seeds_passed = 0u32;
    let mut failures = 0u32;
    let mut max_recovery_ticks_observed = 0u64;
    let mut total_ticks_simulated = 0u64;
    let mut first_violation: Option<RaftInvariantViolation> = None;

    for offset in 0..seed_count {
        let seed = seed_start.saturating_add(u64::from(offset));
        match run_chaos_dst_seed(cluster_size, seed) {
            Ok((seed_max_recovery, ticks)) => {
                seeds_passed = seeds_passed.saturating_add(1);
                if seed_max_recovery > max_recovery_ticks_observed {
                    max_recovery_ticks_observed = seed_max_recovery;
                }
                total_ticks_simulated = total_ticks_simulated.saturating_add(ticks);
            }
            Err(violation) => {
                failures = failures.saturating_add(1);
                if first_violation.is_none() {
                    first_violation = Some(violation);
                }
            }
        }
    }

    let report_blake3 = compute_dst_report_blake3(
        cluster_size,
        seed_start,
        seed_count,
        seeds_passed,
        failures,
        max_recovery_ticks_observed,
        total_ticks_simulated,
    );

    DstSuiteReport {
        cluster_size,
        seed_start,
        seeds_run: seed_count,
        seeds_passed,
        failures,
        max_recovery_ticks_observed,
        total_ticks_simulated,
        first_violation,
        report_blake3,
    }
}

/// Unverified input submitted to [`verify_proof_carrying_rollout_receipt`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetRolloutReceiptInput {
    pub dst_seeds_passed: u32,
    pub dst_failures: u32,
    pub generation_blake3: String,
    pub target_generation: String,
    pub rollback_generation: String,
    pub verus_or_contract_digest: String,
    pub trial_boot_armed: bool,
}

impl FleetRolloutReceiptInput {
    /// Builds an unverified rollout receipt input from a completed [`DstSuiteReport`].
    /// Callers MUST still pass the returned struct to [`verify_proof_carrying_rollout_receipt`].
    #[must_use]
    pub fn from_dst_report(
        report: &DstSuiteReport,
        generation_blake3: String,
        target_generation: String,
        rollback_generation: String,
        verus_or_contract_digest: String,
        trial_boot_armed: bool,
    ) -> Self {
        Self {
            dst_seeds_passed: report.seeds_passed,
            dst_failures: report.failures,
            generation_blake3,
            target_generation,
            rollback_generation,
            verus_or_contract_digest,
            trial_boot_armed,
        }
    }
}

/// Fail-closed validation errors returned by [`verify_proof_carrying_rollout_receipt`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetRolloutReceiptError {
    InsufficientDstSeeds { passed: u32, required: u32 },
    DstFailuresPresent { failures: u32 },
    InvalidGenerationBlake3,
    InvalidVerusOrContractDigest,
    TrialBootNotArmed,
    InvalidTargetGeneration,
    InvalidRollbackGeneration,
    RollbackMatchesTarget,
}

impl fmt::Display for FleetRolloutReceiptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientDstSeeds { passed, required } => {
                write!(f, "insufficient DST seeds passed: {passed} < {required}")
            }
            Self::DstFailuresPresent { failures } => {
                write!(f, "DST reported {failures} failure(s); must be 0")
            }
            Self::InvalidGenerationBlake3 => {
                f.write_str("generation_blake3 must be 64 lowercase hex characters")
            }
            Self::InvalidVerusOrContractDigest => {
                f.write_str("verus_or_contract_digest must be 64 lowercase hex characters")
            }
            Self::TrialBootNotArmed => {
                f.write_str("trial_boot_armed must be true before autonomous rollout")
            }
            Self::InvalidTargetGeneration => {
                f.write_str("target_generation must be a non-empty bounded ASCII token")
            }
            Self::InvalidRollbackGeneration => {
                f.write_str("rollback_generation must be a non-empty bounded ASCII token")
            }
            Self::RollbackMatchesTarget => {
                f.write_str("rollback_generation must differ from target generation")
            }
        }
    }
}

/// Sealed, unforgeable compile-time witness proving an autonomous fleet rollout
/// carries verified ChaosControl DST evidence, a pinned Verus/Nickel contract
/// digest, an armed trial boot, and a distinct rollback generation.
///
/// This type intentionally has private fields, no `pub fn new`, no `Default`,
/// no `Clone`, no `Copy`, and no `Deserialize`. It can ONLY be obtained from
/// [`verify_proof_carrying_rollout_receipt`].
///
/// # Anti-Forgery Proofs
///
/// Direct struct construction fails to compile because all fields are private:
///
/// ```compile_fail
/// use kiln_fleet_core::raft_liveness::VerifiedFleetRolloutReceipt;
///
/// let _forged = VerifiedFleetRolloutReceipt {
///     dst_seeds_passed: 200,
///     generation_blake3: String::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
///     target_generation: String::from("gen-2"),
///     rollback_generation: String::from("gen-1"),
///     verus_or_contract_digest: String::from("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
///     trial_boot_armed: true,
///     receipt_blake3: String::from("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"),
/// };
/// ```
///
/// Attempting to clone a sealed receipt fails to compile (linear witness; no `Clone`/`Copy`):
///
/// ```compile_fail
/// use kiln_fleet_core::raft_liveness::VerifiedFleetRolloutReceipt;
///
/// fn try_clone(receipt: &VerifiedFleetRolloutReceipt) -> VerifiedFleetRolloutReceipt {
///     receipt.clone()
/// }
/// ```
///
/// Attempting to forge a receipt via serde deserialization fails to compile (no `Deserialize`):
///
/// ```compile_fail
/// use kiln_fleet_core::raft_liveness::VerifiedFleetRolloutReceipt;
///
/// fn try_deserialize(raw: &str) -> Result<VerifiedFleetRolloutReceipt, serde_json::Error> {
///     serde_json::from_str(raw)
/// }
/// ```
#[derive(Debug, Eq, PartialEq, serde::Serialize)]
pub struct VerifiedFleetRolloutReceipt {
    dst_seeds_passed: u32,
    generation_blake3: String,
    target_generation: String,
    rollback_generation: String,
    verus_or_contract_digest: String,
    trial_boot_armed: bool,
    receipt_blake3: String,
}

impl VerifiedFleetRolloutReceipt {
    /// Number of deterministic ChaosControl DST seeds that passed with zero failures.
    #[must_use]
    pub const fn dst_seeds_passed(&self) -> u32 {
        self.dst_seeds_passed
    }

    /// Canonical 64-lowercase-hex BLAKE3 digest of the target fleet generation.
    #[must_use]
    pub fn generation_blake3(&self) -> &str {
        &self.generation_blake3
    }

    /// Target generation identifier being rolled out.
    #[must_use]
    pub fn target_generation(&self) -> &str {
        &self.target_generation
    }

    /// Distinct rollback generation identifier armed for automatic recovery.
    #[must_use]
    pub fn rollback_generation(&self) -> &str {
        &self.rollback_generation
    }

    /// Canonical 64-lowercase-hex BLAKE3 digest of the Verus proof or Nickel contract.
    #[must_use]
    pub fn verus_or_contract_digest(&self) -> &str {
        &self.verus_or_contract_digest
    }

    /// Always `true` for any sealed receipt.
    #[must_use]
    pub const fn trial_boot_armed(&self) -> bool {
        self.trial_boot_armed
    }

    /// Deterministic BLAKE3 commitment over all sealed receipt fields.
    #[must_use]
    pub fn receipt_blake3(&self) -> &str {
        &self.receipt_blake3
    }
}

fn compute_rollout_receipt_blake3(input: &FleetRolloutReceiptInput) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(ROLLOUT_RECEIPT_DOMAIN);
    hasher.update(&input.dst_seeds_passed.to_be_bytes());
    hasher.update(&input.dst_failures.to_be_bytes());
    hasher.update(input.generation_blake3.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(input.target_generation.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(input.rollback_generation.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(input.verus_or_contract_digest.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(&[u8::from(input.trial_boot_armed)]);
    hasher.finalize().to_hex().to_string()
}

/// Validates every proof-carrying rollout invariant and seals a linear
/// [`VerifiedFleetRolloutReceipt`] witness. Fails closed on the first violation.
pub fn verify_proof_carrying_rollout_receipt(
    input: &FleetRolloutReceiptInput,
) -> Result<VerifiedFleetRolloutReceipt, FleetRolloutReceiptError> {
    if input.dst_failures > 0 {
        return Err(FleetRolloutReceiptError::DstFailuresPresent {
            failures: input.dst_failures,
        });
    }
    if input.dst_seeds_passed < MIN_REQUIRED_DST_SEEDS {
        return Err(FleetRolloutReceiptError::InsufficientDstSeeds {
            passed: input.dst_seeds_passed,
            required: MIN_REQUIRED_DST_SEEDS,
        });
    }
    if !is_canonical_blake3_hex(&input.generation_blake3) {
        return Err(FleetRolloutReceiptError::InvalidGenerationBlake3);
    }
    if !is_canonical_blake3_hex(&input.verus_or_contract_digest) {
        return Err(FleetRolloutReceiptError::InvalidVerusOrContractDigest);
    }
    if !input.trial_boot_armed {
        return Err(FleetRolloutReceiptError::TrialBootNotArmed);
    }
    if !bounded_token(&input.target_generation, MAX_GENERATION_ID_BYTES) {
        return Err(FleetRolloutReceiptError::InvalidTargetGeneration);
    }
    if !bounded_token(&input.rollback_generation, MAX_GENERATION_ID_BYTES) {
        return Err(FleetRolloutReceiptError::InvalidRollbackGeneration);
    }
    if input.rollback_generation == input.target_generation
        || input.rollback_generation == input.generation_blake3
    {
        return Err(FleetRolloutReceiptError::RollbackMatchesTarget);
    }

    let receipt_blake3 = compute_rollout_receipt_blake3(input);
    Ok(VerifiedFleetRolloutReceipt {
        dst_seeds_passed: input.dst_seeds_passed,
        generation_blake3: input.generation_blake3.clone(),
        target_generation: input.target_generation.clone(),
        rollback_generation: input.rollback_generation.clone(),
        verus_or_contract_digest: input.verus_or_contract_digest.clone(),
        trial_boot_armed: input.trial_boot_armed,
        receipt_blake3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEN_BLAKE3: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const VERUS_BLAKE3: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn valid_receipt_input() -> FleetRolloutReceiptInput {
        FleetRolloutReceiptInput {
            dst_seeds_passed: 200,
            dst_failures: 0,
            generation_blake3: GEN_BLAKE3.to_string(),
            target_generation: "onixos-gen-2026-12-24-b".to_string(),
            rollback_generation: "onixos-gen-2026-12-24-a".to_string(),
            verus_or_contract_digest: VERUS_BLAKE3.to_string(),
            trial_boot_armed: true,
        }
    }

    #[test]
    fn chaos_dst_200_seeds_three_node_cluster_preserves_safety_and_liveness() {
        let report = run_chaos_dst_suite(ClusterSize::Three, 1, 200);
        assert_eq!(report.seeds_run, 200);
        assert_eq!(report.seeds_passed, 200);
        assert_eq!(report.failures, 0);
        assert_eq!(report.first_violation, None);
        assert!(report.max_recovery_ticks_observed <= MAX_RECOVERY_TICKS);
        assert!(is_canonical_blake3_hex(&report.report_blake3));
    }

    #[test]
    fn chaos_dst_200_seeds_five_node_cluster_preserves_safety_and_liveness() {
        let report = run_chaos_dst_suite(ClusterSize::Five, 1_001, 200);
        assert_eq!(report.seeds_run, 200);
        assert_eq!(report.seeds_passed, 200);
        assert_eq!(report.failures, 0);
        assert_eq!(report.first_violation, None);
        assert!(report.max_recovery_ticks_observed <= MAX_RECOVERY_TICKS);
        assert!(is_canonical_blake3_hex(&report.report_blake3));
    }

    #[test]
    fn leader_crash_recovers_bounded_without_null_leader_hint_stall() {
        let mut sim = RaftClusterSim::new(ClusterSize::Three, 42);
        assert_eq!(sim.run_ticks(40), Ok(()));
        let first_leader = sim.majority_leader_hint();
        assert!(first_leader.is_some());

        if let Some(crashed_id) = first_leader {
            sim.crash_node(crashed_id);
            assert_eq!(sim.run_ticks(70), Ok(()));
            let replacement = sim.majority_leader_hint();
            assert!(replacement.is_some());
            assert_ne!(replacement, Some(crashed_id));
            assert!(sim.max_observed_recovery_ticks() <= MAX_RECOVERY_TICKS);

            // Restart old leader (starts with leader_hint: None) and ensure it converges.
            sim.restart_node(crashed_id);
            assert_eq!(sim.run_ticks(30), Ok(()));
            let restarted = sim.nodes().get(usize::from(crashed_id));
            assert!(restarted.is_some());
            if let Some(node) = restarted {
                assert!(node.leader_hint.is_some());
            }
        }
    }

    #[test]
    fn asymmetric_partition_and_heal_prevents_term_explosion_and_recovers() {
        let mut sim = RaftClusterSim::new(ClusterSize::Five, 777);
        assert_eq!(sim.run_ticks(45), Ok(()));
        let initial_leader = sim.majority_leader_hint();
        assert!(initial_leader.is_some());

        if let Some(isolated) = initial_leader {
            let term_before = sim
                .nodes()
                .get(usize::from(isolated))
                .map_or(0, |node| node.term);

            // Asymmetric isolation: victim cannot send outbound heartbeats/votes,
            // while remaining 4 nodes form a healthy majority quorum.
            sim.isolate_node_asymmetric(isolated, true, false);
            assert_eq!(sim.run_ticks(80), Ok(()));

            // Pre-Vote prevents the isolated node from inflating its term unboundedly.
            let isolated_term_after = sim
                .nodes()
                .get(usize::from(isolated))
                .map_or(0, |node| node.term);
            assert!(isolated_term_after <= term_before.saturating_add(4));

            // Majority must have elected a healthy replacement leader.
            let quorum_leader = sim.majority_leader_hint();
            assert!(quorum_leader.is_some());
            assert_ne!(quorum_leader, Some(isolated));

            // Heal partition and confirm full cluster converges cleanly.
            sim.heal_all_partitions();
            assert_eq!(sim.run_ticks(40), Ok(()));
            assert!(sim.majority_leader_hint().is_some());
            assert!(sim.max_observed_recovery_ticks() <= MAX_RECOVERY_TICKS);
        }
    }

    #[test]
    fn split_vote_tie_break_recovers_via_randomized_backoff() {
        let mut sim = RaftClusterSim::new(ClusterSize::Three, 9_001);
        assert_eq!(sim.run_ticks(35), Ok(()));
        let leader = sim.majority_leader_hint();
        assert!(leader.is_some());

        if let Some(leader_id) = leader {
            sim.crash_node(leader_id);
            let mut peers = Vec::new();
            for id in 0..ClusterSize::Three.node_count() {
                if id != leader_id {
                    peers.push(id);
                }
            }
            sim.force_split_vote_alignment(&peers);
            assert_eq!(sim.run_ticks(90), Ok(()));
            assert!(sim.majority_leader_hint().is_some());
            assert!(sim.max_observed_recovery_ticks() <= MAX_RECOVERY_TICKS);
        }
    }

    #[test]
    fn deterministic_replay_produces_identical_blake3_report() {
        let first = run_chaos_dst_suite(ClusterSize::Three, 500, 32);
        let second = run_chaos_dst_suite(ClusterSize::Three, 500, 32);
        assert_eq!(first, second);
        assert_eq!(first.report_blake3, second.report_blake3);
    }

    #[test]
    fn proof_carrying_rollout_receipt_accepts_valid_200_seed_evidence() {
        let report = run_chaos_dst_suite(ClusterSize::Three, 10_000, 200);
        let input = FleetRolloutReceiptInput::from_dst_report(
            &report,
            GEN_BLAKE3.to_string(),
            "onixos-gen-42".to_string(),
            "onixos-gen-41".to_string(),
            VERUS_BLAKE3.to_string(),
            true,
        );
        let sealed = verify_proof_carrying_rollout_receipt(&input);
        assert!(sealed.is_ok());
        if let Ok(receipt) = sealed {
            assert_eq!(receipt.dst_seeds_passed(), 200);
            assert_eq!(receipt.generation_blake3(), GEN_BLAKE3);
            assert_eq!(receipt.target_generation(), "onixos-gen-42");
            assert_eq!(receipt.rollback_generation(), "onixos-gen-41");
            assert_eq!(receipt.verus_or_contract_digest(), VERUS_BLAKE3);
            assert!(receipt.trial_boot_armed());
            assert!(is_canonical_blake3_hex(receipt.receipt_blake3()));
        }
    }

    #[test]
    fn proof_carrying_rollout_receipt_rejects_unarmed_trial_boot() {
        let mut input = valid_receipt_input();
        input.trial_boot_armed = false;
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&input),
            Err(FleetRolloutReceiptError::TrialBootNotArmed)
        );
    }

    #[test]
    fn proof_carrying_rollout_receipt_rejects_dst_failures_or_insufficient_seeds() {
        let mut with_failure = valid_receipt_input();
        with_failure.dst_failures = 1;
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&with_failure),
            Err(FleetRolloutReceiptError::DstFailuresPresent { failures: 1 })
        );

        let mut too_few = valid_receipt_input();
        too_few.dst_seeds_passed = 99;
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&too_few),
            Err(FleetRolloutReceiptError::InsufficientDstSeeds {
                passed: 99,
                required: MIN_REQUIRED_DST_SEEDS,
            })
        );
    }

    #[test]
    fn proof_carrying_rollout_receipt_rejects_bad_digests_and_invalid_rollback() {
        let mut bad_gen = valid_receipt_input();
        bad_gen.generation_blake3 = "not-a-blake3-digest".to_string();
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&bad_gen),
            Err(FleetRolloutReceiptError::InvalidGenerationBlake3)
        );

        let mut bad_verus = valid_receipt_input();
        bad_verus.verus_or_contract_digest =
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string();
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&bad_verus),
            Err(FleetRolloutReceiptError::InvalidVerusOrContractDigest)
        );

        let mut empty_rollback = valid_receipt_input();
        empty_rollback.rollback_generation = String::new();
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&empty_rollback),
            Err(FleetRolloutReceiptError::InvalidRollbackGeneration)
        );

        let mut same_rollback = valid_receipt_input();
        same_rollback.rollback_generation = same_rollback.target_generation.clone();
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&same_rollback),
            Err(FleetRolloutReceiptError::RollbackMatchesTarget)
        );

        let mut rollback_eq_blake3 = valid_receipt_input();
        rollback_eq_blake3.rollback_generation = GEN_BLAKE3.to_string();
        assert_eq!(
            verify_proof_carrying_rollout_receipt(&rollback_eq_blake3),
            Err(FleetRolloutReceiptError::RollbackMatchesTarget)
        );
    }
}
