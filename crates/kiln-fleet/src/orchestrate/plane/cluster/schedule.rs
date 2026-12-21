//! Aspen Wave 3 Durable Schedule / Timer Claim Adapter.
//!
//! Coordinates periodic fleet ticks (`cairn-intake`, `github-poll`,
//! `spec-sync`, and `status-reporter`) behind Kiln's [`VerifiedLeaderFence`]
//! / [`super::ClusterCoordinator::verify_leader`] so that in a multi-node
//! Molten Raft HA cluster (`britton-desktop`, `aspen1`, `aspen2`), ONLY the
//! fenced Raft leader executes scheduled ticks — zero duplicate execution
//! across standby voters and automatic fenced failover on leader change.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::ClusterCoordinator;
use super::fence::{CommitRefusal, VerifiedLeaderFence};

/// Domain-separation prefix for deterministic durable schedule claim digests.
pub const DURABLE_SCHEDULE_CLAIM_DOMAIN_V1: &str = "kiln.aspen.durable-schedule-claim.v1";
/// Default schedule interval (milliseconds) for `cairn-intake` ticks.
pub const DEFAULT_CAIRN_INTAKE_INTERVAL_MS: u64 = 15_000;
/// Default schedule interval (milliseconds) for `github-poll` ticks.
pub const DEFAULT_GITHUB_POLL_INTERVAL_MS: u64 = 30_000;
/// Default schedule interval (milliseconds) for `spec-sync` ticks.
pub const DEFAULT_SPEC_SYNC_INTERVAL_MS: u64 = 60_000;
/// Default schedule interval (milliseconds) for `status-reporter` ticks.
pub const DEFAULT_STATUS_REPORTER_INTERVAL_MS: u64 = 15_000;
/// Default schedule lease TTL (milliseconds).
pub const DEFAULT_SCHEDULE_LEASE_TTL_MS: u64 = 30_000;

/// Canonical scheduled fleet tick classes governed by the Aspen durable
/// schedule / timer claim adapter.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScheduledTickKind {
    CairnIntake,
    GithubPoll,
    SpecSync,
    StatusReporter,
}

impl ScheduledTickKind {
    /// All four canonical Aspen Wave 3 scheduled tick classes in deterministic order.
    pub const ALL: [Self; 4] = [
        Self::CairnIntake,
        Self::GithubPoll,
        Self::SpecSync,
        Self::StatusReporter,
    ];

    /// Stable kebab-case identifier used in claim keys, logs, and BLAKE3 digests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CairnIntake => "cairn-intake",
            Self::GithubPoll => "github-poll",
            Self::SpecSync => "spec-sync",
            Self::StatusReporter => "status-reporter",
        }
    }

    /// Parse a canonical tick identifier.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "cairn-intake" => Some(Self::CairnIntake),
            "github-poll" => Some(Self::GithubPoll),
            "spec-sync" => Some(Self::SpecSync),
            "status-reporter" => Some(Self::StatusReporter),
            _ => None,
        }
    }

    /// Default cadence (milliseconds) for this tick class.
    #[must_use]
    pub const fn default_interval_ms(self) -> u64 {
        match self {
            Self::CairnIntake => DEFAULT_CAIRN_INTAKE_INTERVAL_MS,
            Self::GithubPoll => DEFAULT_GITHUB_POLL_INTERVAL_MS,
            Self::SpecSync => DEFAULT_SPEC_SYNC_INTERVAL_MS,
            Self::StatusReporter => DEFAULT_STATUS_REPORTER_INTERVAL_MS,
        }
    }
}

impl fmt::Display for ScheduledTickKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Cadence and lease TTL configuration for one scheduled tick class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DurableScheduleTickConfig {
    pub interval_ms: u64,
    pub lease_ttl_ms: u64,
}

impl DurableScheduleTickConfig {
    #[must_use]
    pub const fn for_kind(kind: ScheduledTickKind) -> Self {
        Self {
            interval_ms: kind.default_interval_ms(),
            lease_ttl_ms: DEFAULT_SCHEDULE_LEASE_TTL_MS,
        }
    }
}

/// Fenced durable schedule claim proving that `leader_node` held Raft leadership
/// at `(term, fencing_token)` when executing tick `tick_seq` for `kind`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DurableScheduleClaim {
    pub kind: ScheduledTickKind,
    pub leader_node: String,
    pub term: u64,
    pub fencing_token: u64,
    pub tick_seq: u64,
    pub claimed_at_ms: u64,
    pub lease_until_ms: u64,
    pub claim_digest: String,
}

/// Compute the deterministic BLAKE3 digest for a durable schedule claim.
#[must_use]
pub fn compute_schedule_claim_digest(
    kind: ScheduledTickKind,
    leader_node: &str,
    term: u64,
    fencing_token: u64,
    tick_seq: u64,
    claimed_at_ms: u64,
    lease_until_ms: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [DURABLE_SCHEDULE_CLAIM_DOMAIN_V1, kind.as_str(), leader_node] {
        let len = u64::try_from(field.len()).unwrap_or(0);
        hasher.update(&len.to_le_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.update(&term.to_le_bytes());
    hasher.update(&fencing_token.to_le_bytes());
    hasher.update(&tick_seq.to_le_bytes());
    hasher.update(&claimed_at_ms.to_le_bytes());
    hasher.update(&lease_until_ms.to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Fail-closed reason why a scheduled tick was refused execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ScheduleClaimRefusal {
    /// Local node is not the quorum-confirmed fenced Raft leader.
    LeaderFenceDenied(CommitRefusal),
    /// Presented `(term, fencing_token)` regressed below a previously observed
    /// higher fence, or attempted a `term == 0` single-node downgrade after a
    /// cluster-mode claim was recorded.
    StaleFence {
        presented_term: u64,
        presented_token: u64,
        highest_term: u64,
        highest_token: u64,
    },
    /// Another leader with an equal-or-higher fence holds an unexpired lease.
    ActiveLeaseHeld { holder: String, lease_until_ms: u64 },
    /// Checked arithmetic on sequence number or lease expiration overflowed.
    CounterOverflow { field: &'static str },
    /// Internal schedule state lock was poisoned.
    StatePoisoned,
}

impl fmt::Display for ScheduleClaimRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeaderFenceDenied(refusal) => {
                write!(f, "scheduled tick refused by leader fence: {refusal}")
            }
            Self::StaleFence {
                presented_term,
                presented_token,
                highest_term,
                highest_token,
            } => write!(
                f,
                "scheduled tick refused: stale fence (term={presented_term}, token={presented_token}) < highest seen (term={highest_term}, token={highest_token})"
            ),
            Self::ActiveLeaseHeld {
                holder,
                lease_until_ms,
            } => write!(
                f,
                "scheduled tick lease still held by `{holder}` until {lease_until_ms}"
            ),
            Self::CounterOverflow { field } => {
                write!(
                    f,
                    "scheduled tick refused: arithmetic overflow on `{field}`"
                )
            }
            Self::StatePoisoned => f.write_str("aspen durable schedule state lock poisoned"),
        }
    }
}

/// Outcome of attempting to run one fenced Aspen scheduled tick.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScheduleTickOutcome<T> {
    /// Leader held a valid fence, claimed the schedule window, and executed the tick.
    Executed {
        claim: DurableScheduleClaim,
        value: T,
    },
    /// Leader holds a valid fence, but the interval cadence has not elapsed yet.
    SkippedNotDue { next_due_ms: u64 },
    /// Node is standby/non-leader or presented a stale fence; zero side effects occurred.
    Refused(ScheduleClaimRefusal),
}

#[cfg(test)]
impl<T> ScheduleTickOutcome<T> {
    #[must_use]
    pub const fn is_executed(&self) -> bool {
        matches!(self, Self::Executed { .. })
    }

    #[must_use]
    pub const fn is_refused(&self) -> bool {
        matches!(self, Self::Refused(_))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct TickSlotState {
    last_run_ms: Option<u64>,
    tick_seq: u64,
    highest_term: u64,
    highest_fencing_token: u64,
    active_claim: Option<DurableScheduleClaim>,
}

#[derive(Debug)]
struct AdapterInner {
    configs: BTreeMap<ScheduledTickKind, DurableScheduleTickConfig>,
    slots: BTreeMap<ScheduledTickKind, TickSlotState>,
}

/// Leader-fenced Aspen durable schedule / timer claim adapter for Kiln's
/// periodic background ticks (`cairn-intake`, `github-poll`, `spec-sync`,
/// `status-reporter`).
#[derive(Debug)]
pub struct AspenDurableScheduleAdapter {
    inner: Mutex<AdapterInner>,
}

impl Default for AspenDurableScheduleAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl AspenDurableScheduleAdapter {
    /// Construct an adapter with default production intervals for all four
    /// Aspen scheduled tick classes.
    #[must_use]
    pub fn new() -> Self {
        let mut configs = BTreeMap::new();
        let mut slots = BTreeMap::new();
        for kind in ScheduledTickKind::ALL {
            configs.insert(kind, DurableScheduleTickConfig::for_kind(kind));
            slots.insert(kind, TickSlotState::default());
        }
        Self {
            inner: Mutex::new(AdapterInner { configs, slots }),
        }
    }

    /// Override the cadence and lease TTL for one scheduled tick class.
    pub fn configure_tick(&self, kind: ScheduledTickKind, config: DurableScheduleTickConfig) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.configs.insert(kind, config);
        }
    }

    /// Snapshot the most recent durable claim recorded for `kind`, if any.
    #[cfg(test)]
    #[must_use]
    pub fn last_claim(&self, kind: ScheduledTickKind) -> Option<DurableScheduleClaim> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.slots.get(&kind).and_then(|s| s.active_claim.clone()))
    }

    /// Attempt to claim the schedule slot for `kind` under an already-verified
    /// [`VerifiedLeaderFence`].
    ///
    /// Returns:
    /// - `Ok(Some(claim))` if the slot was due and claimed under `fence`.
    /// - `Ok(None)` if the slot is not yet due according to `interval_ms`.
    /// - `Err(refusal)` if `fence` regressed below `highest_fencing_token` or
    ///   another leader with an equal-or-higher fence holds an active lease.
    pub fn try_claim_with_fence(
        &self,
        kind: ScheduledTickKind,
        fence: &VerifiedLeaderFence,
        now_ms: u64,
    ) -> Result<Option<DurableScheduleClaim>, ScheduleClaimRefusal> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ScheduleClaimRefusal::StatePoisoned)?;
        let config = guard
            .configs
            .get(&kind)
            .copied()
            .unwrap_or_else(|| DurableScheduleTickConfig::for_kind(kind));
        let slot = guard.slots.entry(kind).or_default();

        // Once any cluster-mode claim (positive term or fencing token) has been
        // recorded on this slot, reject any single-node (`term == 0`) downgrade
        // and enforce strict monotonicity across both `(term, fencing_token)`.
        let has_cluster_history = slot.highest_term > 0 || slot.highest_fencing_token > 0;
        if has_cluster_history
            && (fence.term() == 0
                || fence.term() < slot.highest_term
                || fence.token() < slot.highest_fencing_token)
        {
            return Err(ScheduleClaimRefusal::StaleFence {
                presented_term: fence.term(),
                presented_token: fence.token(),
                highest_term: slot.highest_term,
                highest_token: slot.highest_fencing_token,
            });
        }

        // If another node holds a live lease at an equal or higher `(term, token)`,
        // refuse overlap. A strictly higher `(term, token)` from a newly elected
        // leader preempts cleanly (automatic Raft failover).
        if let Some(active) = &slot.active_claim
            && active.leader_node != fence.node_id()
            && now_ms < active.lease_until_ms
            && (fence.term(), fence.token()) <= (active.term, active.fencing_token)
        {
            return Err(ScheduleClaimRefusal::ActiveLeaseHeld {
                holder: active.leader_node.clone(),
                lease_until_ms: active.lease_until_ms,
            });
        }

        // Enforce interval cadence only for the same leader term/fence; a newly
        // elected leader with a strictly higher `(term, token)` takes over
        // immediately without waiting out the deposed leader's interval.
        let is_failover_takeover = slot
            .active_claim
            .as_ref()
            .is_some_and(|prev| (fence.term(), fence.token()) > (prev.term, prev.fencing_token));
        if !is_failover_takeover
            && let Some(last_ms) = slot.last_run_ms
            && now_ms.saturating_sub(last_ms) < config.interval_ms
        {
            return Ok(None);
        }

        // Validate checked arithmetic BEFORE mutating any slot state so refused
        // claims leave `TickSlotState` strictly unchanged.
        let next_tick_seq = slot
            .tick_seq
            .checked_add(1)
            .ok_or(ScheduleClaimRefusal::CounterOverflow { field: "tick_seq" })?;
        let lease_until_ms = now_ms.checked_add(config.lease_ttl_ms).ok_or(
            ScheduleClaimRefusal::CounterOverflow {
                field: "lease_until_ms",
            },
        )?;

        let claim_digest = compute_schedule_claim_digest(
            kind,
            fence.node_id(),
            fence.term(),
            fence.token(),
            next_tick_seq,
            now_ms,
            lease_until_ms,
        );
        let claim = DurableScheduleClaim {
            kind,
            leader_node: fence.node_id().to_owned(),
            term: fence.term(),
            fencing_token: fence.token(),
            tick_seq: next_tick_seq,
            claimed_at_ms: now_ms,
            lease_until_ms,
            claim_digest,
        };
        slot.tick_seq = next_tick_seq;
        if fence.term() > slot.highest_term {
            slot.highest_term = fence.term();
        }
        if fence.token() > slot.highest_fencing_token {
            slot.highest_fencing_token = fence.token();
        }
        slot.last_run_ms = Some(now_ms);
        slot.active_claim = Some(claim.clone());
        Ok(Some(claim))
    }

    /// Verify leadership through `cluster` (or mint a single-node fence when
    /// cluster mode is disabled), claim the durable schedule slot for `kind`,
    /// and execute `tick_fn` ONLY on the fenced leader.
    pub fn run_fenced_tick<T>(
        &self,
        cluster: Option<&ClusterCoordinator>,
        single_node_id: &str,
        kind: ScheduledTickKind,
        now_ms: u64,
        tick_fn: impl FnOnce(&DurableScheduleClaim) -> T,
    ) -> ScheduleTickOutcome<T> {
        let fence = match cluster {
            Some(coord) => match coord.verify_leader() {
                Ok(fence) => fence,
                Err(refusal) => {
                    return ScheduleTickOutcome::Refused(ScheduleClaimRefusal::LeaderFenceDenied(
                        refusal,
                    ));
                }
            },
            None => VerifiedLeaderFence::single_node(single_node_id),
        };
        self.run_with_verified_fence(&fence, kind, now_ms, tick_fn)
    }

    /// Execute `tick_fn` under a pre-verified [`VerifiedLeaderFence`] obtained
    /// from `Service::require_leader_fence()`.
    pub fn run_with_verified_fence<T>(
        &self,
        fence: &VerifiedLeaderFence,
        kind: ScheduledTickKind,
        now_ms: u64,
        tick_fn: impl FnOnce(&DurableScheduleClaim) -> T,
    ) -> ScheduleTickOutcome<T> {
        match self.try_claim_with_fence(kind, fence, now_ms) {
            Ok(Some(claim)) => {
                let value = tick_fn(&claim);
                ScheduleTickOutcome::Executed { claim, value }
            }
            Ok(None) => {
                let next_due_ms = self.inner.lock().ok().map_or(now_ms, |guard| {
                    let interval = guard
                        .configs
                        .get(&kind)
                        .map_or(kind.default_interval_ms(), |cfg| cfg.interval_ms);
                    guard
                        .slots
                        .get(&kind)
                        .and_then(|s| s.last_run_ms)
                        .map_or(now_ms, |last| last.saturating_add(interval))
                });
                ScheduleTickOutcome::SkippedNotDue { next_due_ms }
            }
            Err(refusal) => ScheduleTickOutcome::Refused(refusal),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::orchestrate::plane::cluster::{ClusterKey, ClusterSettings, ReplicaApplier};

    fn start_three_voter_aspen_cluster() -> Result<Vec<(String, ClusterCoordinator)>, String> {
        let names = ["britton-desktop", "aspen1", "aspen2"];
        let key = ClusterKey::derive(b"aspen-wave3-schedule-fence-secret")
            .map_err(|err| err.to_string())?;
        let mut listeners = Vec::with_capacity(names.len());
        let mut addrs = Vec::with_capacity(names.len());
        for _ in &names {
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
            addrs.push(listener.local_addr().map_err(|err| err.to_string())?);
            listeners.push(listener);
        }

        let mut nodes = Vec::with_capacity(names.len());
        for (idx, (name, listener)) in names.into_iter().zip(listeners).enumerate() {
            let mut peers = BTreeMap::new();
            for (other_idx, other_name) in
                ["britton-desktop", "aspen1", "aspen2"].iter().enumerate()
            {
                if other_idx != idx
                    && let Some(&addr) = addrs.get(other_idx)
                {
                    peers.insert((*other_name).to_owned(), addr);
                }
            }
            let listen = *addrs.get(idx).ok_or("missing bound addr")?;
            let settings = ClusterSettings::new(name, listen, peers, key.clone())
                .with_listener(listener)
                .with_bootstrap(idx == 0);
            let applier = ReplicaApplier::new(|_auth, _rec| {
                crate::http::Response::new(200, serde_json::json!({ "ok": true }))
            });
            let node =
                ClusterCoordinator::start(settings, applier).map_err(|err| err.to_string())?;
            nodes.push((name.to_owned(), node));
        }
        Ok(nodes)
    }

    fn converged_leader(nodes: &[(String, ClusterCoordinator)]) -> Option<usize> {
        let telemetry: Vec<_> = nodes
            .iter()
            .map(|(_, node)| node.telemetry().ok())
            .collect::<Option<_>>()?;
        let leaders: Vec<usize> = telemetry
            .iter()
            .enumerate()
            .filter(|(idx, status)| {
                status.role == "leader"
                    && status.leader_ready
                    && status.has_quorum
                    && status.fencing_token.is_some()
                    && nodes
                        .get(*idx)
                        .is_some_and(|(_, node)| node.verify_leader().is_ok())
            })
            .map(|(idx, _)| idx)
            .collect();
        let [leader] = leaders.as_slice() else {
            return None;
        };
        let leader_status = telemetry.get(*leader)?;
        let agreed = telemetry.iter().all(|status| {
            status.term == leader_status.term
                && status.leader_id.as_deref() == Some(leader_status.node_id.as_str())
                && status.fencing_token == leader_status.fencing_token
        });
        agreed.then_some(*leader)
    }

    fn wait_for_converged_leader(nodes: &[(String, ClusterCoordinator)]) -> Option<usize> {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(idx) = converged_leader(nodes) {
                return Some(idx);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn wait_for_ready_leader(
        nodes: &[(String, ClusterCoordinator)],
        excluded: Option<usize>,
        min_term: u64,
    ) -> Option<usize> {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            for (idx, (_, node)) in nodes.iter().enumerate() {
                if excluded != Some(idx)
                    && let Ok(fence) = node.verify_leader()
                    && fence.term() > min_term
                {
                    return Some(idx);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn fenced_schedule_ticks_refuse_standbys_and_fail_over_cleanly_on_leader_change()
    -> Result<(), String> {
        for kind in ScheduledTickKind::ALL {
            assert_eq!(ScheduledTickKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ScheduledTickKind::parse("unknown-tick"), None);

        let nodes = start_three_voter_aspen_cluster()?;
        let Some(leader_idx) = wait_for_converged_leader(&nodes) else {
            for (_, node) in &nodes {
                let _ = node.shutdown();
            }
            return Err("timed out waiting for converged 3-node Raft leader".to_owned());
        };
        let initial_term = nodes
            .get(leader_idx)
            .ok_or("missing leader")?
            .1
            .telemetry()
            .map_err(|err| err.to_string())?
            .term;

        let adapters: Vec<AspenDurableScheduleAdapter> = (0..nodes.len())
            .map(|_| {
                let adapter = AspenDurableScheduleAdapter::new();
                for kind in ScheduledTickKind::ALL {
                    adapter.configure_tick(
                        kind,
                        DurableScheduleTickConfig {
                            interval_ms: 5_000,
                            lease_ttl_ms: 10_000,
                        },
                    );
                }
                adapter
            })
            .collect();

        // Phase 1: Every scheduled tick class runs ONLY on the fenced leader;
        // both standby/follower voters MUST refuse execution with LeaderFenceDenied.
        let mut first_leader_tokens = BTreeMap::new();
        for kind in ScheduledTickKind::ALL {
            let executions = Arc::new(AtomicUsize::new(0));
            for (idx, (name, coord)) in nodes.iter().enumerate() {
                let adapter = adapters.get(idx).ok_or("missing adapter")?;
                let exec_counter = Arc::clone(&executions);
                let outcome =
                    adapter.run_fenced_tick(Some(coord), name, kind, 1_800_000_000_000, |_claim| {
                        exec_counter.fetch_add(1, Ordering::SeqCst)
                    });
                if idx == leader_idx {
                    assert!(outcome.is_executed());
                    match outcome {
                        ScheduleTickOutcome::Executed { claim, .. } => {
                            assert_eq!(claim.kind, kind);
                            assert_eq!(claim.leader_node, *name);
                            assert!(claim.term >= 1);
                            assert!(claim.fencing_token > 0);
                            assert_eq!(adapter.last_claim(kind), Some(claim.clone()));
                            first_leader_tokens.insert(kind, (claim.term, claim.fencing_token));
                        }
                        other => {
                            for (_, n) in &nodes {
                                let _ = n.shutdown();
                            }
                            return Err(format!(
                                "leader {name} failed to execute {kind}: {other:?}"
                            ));
                        }
                    }
                } else {
                    assert!(
                        matches!(
                            outcome,
                            ScheduleTickOutcome::Refused(ScheduleClaimRefusal::LeaderFenceDenied(
                                _
                            ))
                        ),
                        "standby node {name} must refuse scheduled tick {kind}, got {outcome:?}"
                    );
                }
            }
            assert_eq!(
                executions.load(Ordering::SeqCst),
                1,
                "scheduled tick {kind} must execute exactly once across all 3 voters"
            );
        }

        // Phase 2: Shut down the initial leader to trigger Raft failover to one of the
        // remaining 2 voters (`britton-desktop`, `aspen1`, `aspen2`).
        let old_leader = nodes.get(leader_idx).ok_or("missing leader")?;
        let old_leader_name = old_leader.0.clone();
        old_leader.1.shutdown().map_err(|err| err.to_string())?;

        let Some(new_leader_idx) = wait_for_ready_leader(&nodes, Some(leader_idx), initial_term)
        else {
            for (idx, (_, node)) in nodes.iter().enumerate() {
                if idx != leader_idx {
                    let _ = node.shutdown();
                }
            }
            return Err("timed out waiting for failover leader after shutdown".to_owned());
        };
        assert_ne!(new_leader_idx, leader_idx);

        // Phase 3: New leader takes over all 4 scheduled ticks with strictly higher
        // Raft term and fencing token, while the remaining standby continues to refuse!
        for kind in ScheduledTickKind::ALL {
            let executions = Arc::new(AtomicUsize::new(0));
            for (idx, (name, coord)) in nodes.iter().enumerate() {
                if idx == leader_idx {
                    continue;
                }
                let adapter = adapters.get(idx).ok_or("missing adapter")?;
                let exec_counter = Arc::clone(&executions);
                let outcome =
                    adapter.run_fenced_tick(Some(coord), name, kind, 1_800_000_001_000, |_claim| {
                        exec_counter.fetch_add(1, Ordering::SeqCst)
                    });
                if idx == new_leader_idx {
                    match outcome {
                        ScheduleTickOutcome::Executed { claim, .. } => {
                            assert_ne!(claim.leader_node, old_leader_name);
                            let (prev_term, prev_token) = first_leader_tokens
                                .get(&kind)
                                .copied()
                                .ok_or("missing prior leader token")?;
                            assert!(
                                claim.term > prev_term,
                                "failover term {} must strictly exceed prior term {prev_term}",
                                claim.term
                            );
                            assert!(
                                claim.fencing_token > prev_token,
                                "failover fence {} must strictly exceed prior fence {prev_token}",
                                claim.fencing_token
                            );
                        }
                        other => {
                            for (i, (_, n)) in nodes.iter().enumerate() {
                                if i != leader_idx {
                                    let _ = n.shutdown();
                                }
                            }
                            return Err(format!(
                                "new leader {name} failed to execute {kind} after failover: {other:?}"
                            ));
                        }
                    }
                } else {
                    assert!(
                        outcome.is_refused(),
                        "remaining standby {name} must refuse {kind} after failover"
                    );
                }
            }
            assert_eq!(
                executions.load(Ordering::SeqCst),
                1,
                "post-failover tick {kind} must execute exactly once on new leader"
            );
        }

        for (idx, (_, node)) in nodes.iter().enumerate() {
            if idx != leader_idx {
                let _ = node.shutdown();
            }
        }
        Ok(())
    }

    #[test]
    fn shared_schedule_adapter_enforces_monotonic_fences_lease_exclusivity_cadence_and_checked_overflow()
    -> Result<(), String> {
        let adapter = AspenDurableScheduleAdapter::new();
        adapter.configure_tick(
            ScheduledTickKind::CairnIntake,
            DurableScheduleTickConfig {
                interval_ms: 5_000,
                lease_ttl_ms: 10_000,
            },
        );

        let snapshot_slot = |kind: ScheduledTickKind| -> Result<TickSlotState, String> {
            adapter
                .inner
                .lock()
                .map_err(|_| "poisoned".to_owned())?
                .slots
                .get(&kind)
                .cloned()
                .ok_or_else(|| "missing slot".to_owned())
        };

        let leader_a_t3 = VerifiedLeaderFence {
            node_id: "britton-desktop".to_owned(),
            term: 3,
            token: 300,
        };
        let first = adapter.run_with_verified_fence(
            &leader_a_t3,
            ScheduledTickKind::CairnIntake,
            100_000,
            |claim| claim.tick_seq,
        );
        let ScheduleTickOutcome::Executed {
            claim: first_claim,
            value: first_seq,
        } = first
        else {
            return Err(format!("expected initial execution, got {first:?}"));
        };
        assert_eq!(first_seq, 1);
        assert_eq!(first_claim.term, 3);
        assert_eq!(first_claim.fencing_token, 300);
        let baseline_state = snapshot_slot(ScheduledTickKind::CairnIntake)?;

        // 1. SkippedNotDue when same leader retries before interval_ms elapses.
        let invoked = AtomicUsize::new(0);
        let not_due = adapter.run_with_verified_fence(
            &leader_a_t3,
            ScheduledTickKind::CairnIntake,
            102_000,
            |_| invoked.fetch_add(1, Ordering::SeqCst),
        );
        assert_eq!(invoked.load(Ordering::SeqCst), 0);
        assert_eq!(
            not_due,
            ScheduleTickOutcome::SkippedNotDue {
                next_due_ms: 105_000
            }
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            baseline_state,
            "SkippedNotDue must not mutate TickSlotState"
        );

        // 2. StaleFence on regressed term (term 2 < 3 even with higher token 400).
        let regressed_term = VerifiedLeaderFence {
            node_id: "aspen1".to_owned(),
            term: 2,
            token: 400,
        };
        assert_eq!(
            adapter.try_claim_with_fence(ScheduledTickKind::CairnIntake, &regressed_term, 120_000),
            Err(ScheduleClaimRefusal::StaleFence {
                presented_term: 2,
                presented_token: 400,
                highest_term: 3,
                highest_token: 300,
            })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            baseline_state,
            "regressed-term refusal must not mutate TickSlotState"
        );

        // 3. StaleFence on regressed fencing token (same term 3, token 299 < 300).
        let regressed_token = VerifiedLeaderFence {
            node_id: "aspen1".to_owned(),
            term: 3,
            token: 299,
        };
        assert_eq!(
            adapter.try_claim_with_fence(ScheduledTickKind::CairnIntake, &regressed_token, 120_000),
            Err(ScheduleClaimRefusal::StaleFence {
                presented_term: 3,
                presented_token: 299,
                highest_term: 3,
                highest_token: 300,
            })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            baseline_state,
            "regressed-token refusal must not mutate TickSlotState"
        );

        // 4. StaleFence on single-node `term == 0` downgrade after a cluster claim.
        let single_node_downgrade = VerifiedLeaderFence::single_node("britton-desktop");
        assert_eq!(
            adapter.try_claim_with_fence(
                ScheduledTickKind::CairnIntake,
                &single_node_downgrade,
                120_000,
            ),
            Err(ScheduleClaimRefusal::StaleFence {
                presented_term: 0,
                presented_token: 0,
                highest_term: 3,
                highest_token: 300,
            })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            baseline_state,
            "term==0 downgrade refusal must not mutate TickSlotState"
        );

        // 5. ActiveLeaseHeld when another node presents equal `(term, token)` before lease expiry.
        let competing_equal_fence = VerifiedLeaderFence {
            node_id: "aspen1".to_owned(),
            term: 3,
            token: 300,
        };
        assert_eq!(
            adapter.try_claim_with_fence(
                ScheduledTickKind::CairnIntake,
                &competing_equal_fence,
                105_000,
            ),
            Err(ScheduleClaimRefusal::ActiveLeaseHeld {
                holder: "britton-desktop".to_owned(),
                lease_until_ms: 110_000,
            })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            baseline_state,
            "ActiveLeaseHeld refusal must not mutate TickSlotState"
        );

        // 6. Strictly higher `(term, token)` from newly elected leader preempts cleanly.
        let leader_b_t4 = VerifiedLeaderFence {
            node_id: "aspen2".to_owned(),
            term: 4,
            token: 400,
        };
        let takeover = adapter
            .try_claim_with_fence(ScheduledTickKind::CairnIntake, &leader_b_t4, 102_000)
            .map_err(|err| err.to_string())?
            .ok_or("failover leader must preempt immediately")?;
        assert_eq!(takeover.leader_node, "aspen2");
        assert_eq!(takeover.term, 4);
        assert_eq!(takeover.fencing_token, 400);
        assert_eq!(takeover.tick_seq, 2);
        let post_takeover_state = snapshot_slot(ScheduledTickKind::CairnIntake)?;

        // 7. Checked overflow on `lease_until_ms` fails closed with zero state mutation.
        assert_eq!(
            adapter.try_claim_with_fence(
                ScheduledTickKind::CairnIntake,
                &leader_b_t4,
                u64::MAX - 5,
            ),
            Err(ScheduleClaimRefusal::CounterOverflow {
                field: "lease_until_ms",
            })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            post_takeover_state,
            "lease_until_ms overflow refusal must not mutate TickSlotState"
        );

        // 8. Checked overflow on `tick_seq` fails closed with zero state mutation.
        {
            let mut guard = adapter.inner.lock().map_err(|_| "poisoned".to_owned())?;
            if let Some(slot) = guard.slots.get_mut(&ScheduledTickKind::CairnIntake) {
                slot.tick_seq = u64::MAX;
            }
        }
        let pre_seq_overflow = snapshot_slot(ScheduledTickKind::CairnIntake)?;
        assert_eq!(
            adapter.try_claim_with_fence(ScheduledTickKind::CairnIntake, &leader_b_t4, 200_000),
            Err(ScheduleClaimRefusal::CounterOverflow { field: "tick_seq" })
        );
        assert_eq!(
            snapshot_slot(ScheduledTickKind::CairnIntake)?,
            pre_seq_overflow,
            "tick_seq overflow refusal must not mutate TickSlotState"
        );

        Ok(())
    }
}
