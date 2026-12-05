//! Pure deterministic state machine for an N-deep speculative bisecting
//! `jj` + `branchfs` merge train.
//!
//! Every speculative stack `0..=k` is bound to an exact BLAKE3 [`ContentId`]
//! computed from the trunk `base_revision` and the ordered candidate prefix.
//! When speculative candidate `k` fails, the state machine deterministically
//! plans binary-search bisection so passing prefixes `0..k` land and
//! independent suffixes `k+1..n` re-speculate without stalling the train.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use crate::monorepo::blake3_framed_identity;
use crate::types::{CandidateId, ContentId};

/// Hard upper bound on simultaneous speculative depth in a single merge train.
pub const MAX_TRAIN_DEPTH: usize = 32;
/// Maximum UTF-8 byte length of a `jj` change identifier.
pub const MAX_JJ_CHANGE_ID_BYTES: usize = 128;
/// Domain separation tag for speculative stack BLAKE3 identities.
pub const STACK_IDENTITY_DOMAIN: &str = "kiln.ci.speculative_train.stack.v1";

/// One candidate change admitted to the speculative merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TrainCandidate {
    pub candidate_id: CandidateId,
    pub jj_change_id: String,
    pub source_snapshot: ContentId,
    pub affected_targets: BTreeSet<String>,
}

/// Reason a candidate was evicted from the train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvictionReason {
    GateFailed { gate_id: String },
    IsolatedByBisect,
    RemovedByOperator,
}

/// Reason an active `branchfs` speculative stack was aborted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortReason {
    BaseMoved,
    BisectNarrowed,
    CandidateEvicted,
    CandidateCancelled,
}

/// Lifecycle state of one slot in the speculative train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatus {
    Speculating { stack_identity: ContentId },
    Passed { stack_identity: ContentId },
    Bisecting { stack_identity: ContentId },
}

/// One active slot in the speculative merge train, bound to its cumulative
/// prefix stack BLAKE3 identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TrainSlot {
    pub candidate: TrainCandidate,
    pub status: CandidateStatus,
    pub stack_identity: ContentId,
}

/// Deterministic binary-search bisection plan when speculative candidate `k`
/// fails while earlier prefix candidates have not yet all been confirmed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BisectPlan {
    /// Index of the known-failing cumulative stack upper bound.
    pub failing_index: usize,
    /// Midpoint index currently being probed (`lo <= probe_index < hi`).
    pub probe_index: usize,
    /// Inclusive-exclusive suspect range `[lo, hi)` still under binary search.
    pub suspect_range: (usize, usize),
    /// Prefix candidates `0..lo` already confirmed passing.
    pub passing_prefix: Vec<CandidateId>,
    /// Independent suffix candidates `failing_index + 1..n` scheduled to
    /// re-speculate once the culprit is isolated.
    pub respeculate_suffix: Vec<CandidateId>,
    /// Exact BLAKE3 identity of the probe stack `base + candidates[0..=probe_index]`.
    pub probe_stack_identity: ContentId,
}

/// Coarse phase of the speculative merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainPhase {
    Idle,
    Speculating,
    Bisecting(BisectPlan),
}

/// Pure immutable state of a speculative bisecting merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SpeculativeTrainState {
    pub base_revision: ContentId,
    pub max_depth: usize,
    pub slots: Vec<TrainSlot>,
    pub phase: TrainPhase,
    pub generation: u64,
}

/// External event fed into the pure merge-train state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainEvent {
    Enqueue {
        candidate: TrainCandidate,
    },
    GatePassed {
        stack_identity: ContentId,
    },
    GateFailed {
        stack_identity: ContentId,
        gate_id: String,
    },
    BaseMoved {
        new_base_revision: ContentId,
    },
    CancelCandidate {
        candidate_id: CandidateId,
    },
}

/// Shell effect requested by the pure merge-train state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainEffect {
    MaterializeBranchfsStack {
        stack_identity: ContentId,
        base_revision: ContentId,
        candidates: Vec<CandidateId>,
        generation: u64,
    },
    LaunchSpeculativeGate {
        stack_identity: ContentId,
        candidates: Vec<CandidateId>,
        generation: u64,
    },
    LandJjPrefix {
        stack_identity: ContentId,
        base_revision: ContentId,
        candidates: Vec<CandidateId>,
    },
    AbortBranchfsStack {
        stack_identity: ContentId,
        reason: AbortReason,
    },
    EvictCandidate {
        candidate_id: CandidateId,
        reason: EvictionReason,
    },
    ScheduleBisectProbe {
        plan: BisectPlan,
        generation: u64,
    },
}

/// Typed rejection returned by train construction or state transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainError {
    InvalidMaxDepth { requested: usize, max_allowed: usize },
    CapacityExhausted { current: usize, max_depth: usize },
    DuplicateCandidate { candidate_id: CandidateId },
    EmptyJjChangeId,
    JjChangeIdTooLong { len: usize, max: usize },
    StaleStackIdentity { received: ContentId },
    UnknownCandidate { candidate_id: CandidateId },
}

impl fmt::Display for TrainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMaxDepth {
                requested,
                max_allowed,
            } => write!(
                formatter,
                "train max_depth {requested} must be within 1..={max_allowed}"
            ),
            Self::CapacityExhausted { current, max_depth } => write!(
                formatter,
                "train capacity exhausted ({current}/{max_depth})"
            ),
            Self::DuplicateCandidate { candidate_id } => {
                write!(formatter, "duplicate candidate {}", candidate_id.as_str())
            }
            Self::EmptyJjChangeId => formatter.write_str("jj change id must not be empty"),
            Self::JjChangeIdTooLong { len, max } => {
                write!(formatter, "jj change id length {len} exceeds bound {max}")
            }
            Self::StaleStackIdentity { received } => {
                write!(formatter, "stale stack identity {}", received.as_str())
            }
            Self::UnknownCandidate { candidate_id } => {
                write!(formatter, "unknown candidate {}", candidate_id.as_str())
            }
        }
    }
}

/// Compute the canonical BLAKE3 identity for an ordered speculative stack on top
/// of `base_revision`.
#[must_use]
pub fn compute_stack_identity(
    base_revision: &ContentId,
    candidates: &[TrainCandidate],
) -> ContentId {
    let mut fields: Vec<(&str, &[u8])> = Vec::new();
    fields.push(("base_revision", base_revision.as_str().as_bytes()));
    for candidate in candidates {
        fields.push(("candidate_id", candidate.candidate_id.as_str().as_bytes()));
        fields.push(("jj_change_id", candidate.jj_change_id.as_bytes()));
        fields.push((
            "source_snapshot",
            candidate.source_snapshot.as_str().as_bytes(),
        ));
        for target in &candidate.affected_targets {
            fields.push(("affected_target", target.as_bytes()));
        }
    }
    blake3_framed_identity(STACK_IDENTITY_DOMAIN, &fields)
}

impl SpeculativeTrainState {
    /// Construct an empty train bound to `base_revision` with a bounded depth
    /// in `1..=MAX_TRAIN_DEPTH`.
    pub fn new(base_revision: ContentId, max_depth: usize) -> Result<Self, TrainError> {
        if max_depth == 0 || max_depth > MAX_TRAIN_DEPTH {
            return Err(TrainError::InvalidMaxDepth {
                requested: max_depth,
                max_allowed: MAX_TRAIN_DEPTH,
            });
        }
        Ok(Self {
            base_revision,
            max_depth,
            slots: Vec::new(),
            phase: TrainPhase::Idle,
            generation: 0,
        })
    }

    /// Apply one [`TrainEvent`] purely, returning the next state and ordered
    /// shell effects.
    pub fn apply(&self, event: TrainEvent) -> Result<(Self, Vec<TrainEffect>), TrainError> {
        apply_event(self, event)
    }
}

/// Pure deterministic transition function for the speculative merge train.
pub fn apply_event(
    state: &SpeculativeTrainState,
    event: TrainEvent,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    match event {
        TrainEvent::Enqueue { candidate } => handle_enqueue(state, candidate),
        TrainEvent::GatePassed { stack_identity } => handle_gate_passed(state, stack_identity),
        TrainEvent::GateFailed {
            stack_identity,
            gate_id,
        } => handle_gate_failed(state, stack_identity, gate_id),
        TrainEvent::BaseMoved { new_base_revision } => {
            handle_base_moved(state, new_base_revision)
        }
        TrainEvent::CancelCandidate { candidate_id } => handle_cancel(state, candidate_id),
    }
}

fn handle_enqueue(
    state: &SpeculativeTrainState,
    candidate: TrainCandidate,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    if state.slots.len() >= state.max_depth {
        return Err(TrainError::CapacityExhausted {
            current: state.slots.len(),
            max_depth: state.max_depth,
        });
    }
    if candidate.jj_change_id.is_empty() {
        return Err(TrainError::EmptyJjChangeId);
    }
    if candidate.jj_change_id.len() > MAX_JJ_CHANGE_ID_BYTES {
        return Err(TrainError::JjChangeIdTooLong {
            len: candidate.jj_change_id.len(),
            max: MAX_JJ_CHANGE_ID_BYTES,
        });
    }
    if state
        .slots
        .iter()
        .any(|slot| slot.candidate.candidate_id == candidate.candidate_id)
    {
        return Err(TrainError::DuplicateCandidate {
            candidate_id: candidate.candidate_id,
        });
    }

    let mut next = state.clone();
    let mut prefix: Vec<TrainCandidate> = next
        .slots
        .iter()
        .map(|slot| slot.candidate.clone())
        .collect();
    prefix.push(candidate.clone());

    let stack_identity = compute_stack_identity(&next.base_revision, &prefix);
    let candidate_ids: Vec<CandidateId> = prefix
        .iter()
        .map(|item| item.candidate_id.clone())
        .collect();

    next.slots.push(TrainSlot {
        candidate,
        status: CandidateStatus::Speculating {
            stack_identity: stack_identity.clone(),
        },
        stack_identity: stack_identity.clone(),
    });
    if matches!(next.phase, TrainPhase::Idle) {
        next.phase = TrainPhase::Speculating;
    }

    let effects = alloc::vec![
        TrainEffect::MaterializeBranchfsStack {
            stack_identity: stack_identity.clone(),
            base_revision: next.base_revision.clone(),
            candidates: candidate_ids.clone(),
            generation: next.generation,
        },
        TrainEffect::LaunchSpeculativeGate {
            stack_identity,
            candidates: candidate_ids,
            generation: next.generation,
        },
    ];
    Ok((next, effects))
}

fn handle_gate_passed(
    state: &SpeculativeTrainState,
    stack_identity: ContentId,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    if let TrainPhase::Bisecting(plan) = &state.phase
        && plan.probe_stack_identity == stack_identity
    {
        return advance_bisect_on_pass(state, plan);
    }

    let Some(idx) = state
        .slots
        .iter()
        .position(|slot| slot.stack_identity == stack_identity)
    else {
        return Err(TrainError::StaleStackIdentity {
            received: stack_identity,
        });
    };

    let mut next = state.clone();
    if let Some(slot) = next.slots.get_mut(idx) {
        slot.status = CandidateStatus::Passed {
            stack_identity: stack_identity.clone(),
        };
    }

    let mut effects = Vec::new();
    // Passing cumulative stack `0..=idx` validates the entire prefix `0..=idx`
    // atomically when not currently bisecting.
    if !matches!(next.phase, TrainPhase::Bisecting(_)) {
        let landed_candidates: Vec<CandidateId> = next
            .slots
            .iter()
            .take(idx.saturating_add(1))
            .map(|slot| slot.candidate.candidate_id.clone())
            .collect();
        effects.push(TrainEffect::LandJjPrefix {
            stack_identity,
            base_revision: next.base_revision.clone(),
            candidates: landed_candidates,
        });
        next.slots = next.slots.into_iter().skip(idx.saturating_add(1)).collect();
        if next.slots.is_empty() {
            next.phase = TrainPhase::Idle;
        }
    }

    Ok((next, effects))
}

fn handle_gate_failed(
    state: &SpeculativeTrainState,
    stack_identity: ContentId,
    gate_id: String,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    if let TrainPhase::Bisecting(plan) = &state.phase
        && plan.probe_stack_identity == stack_identity
    {
        return advance_bisect_on_fail(state, plan);
    }

    let Some(failing_index) = state
        .slots
        .iter()
        .position(|slot| slot.stack_identity == stack_identity)
    else {
        return Err(TrainError::StaleStackIdentity {
            received: stack_identity,
        });
    };

    // Head candidate failed on its own: evict immediately and re-speculate suffix.
    if failing_index == 0 {
        return evict_and_respeculate(
            state,
            0,
            EvictionReason::GateFailed { gate_id },
            AbortReason::CandidateEvicted,
        );
    }

    // Determine highest already-known-passing index strictly below `failing_index`.
    let mut lo = 0_usize;
    for (idx, slot) in state.slots.iter().enumerate().take(failing_index) {
        if matches!(slot.status, CandidateStatus::Passed { .. }) {
            lo = idx.saturating_add(1);
        }
    }

    // If `0..failing_index` already passed, `failing_index` is the exact culprit.
    if lo >= failing_index {
        return evict_and_respeculate(
            state,
            failing_index,
            EvictionReason::GateFailed { gate_id },
            AbortReason::CandidateEvicted,
        );
    }

    // Otherwise start binary-search bisection over `[lo, failing_index)`.
    start_bisect_probe(state, lo, failing_index)
}

fn advance_bisect_on_pass(
    state: &SpeculativeTrainState,
    plan: &BisectPlan,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    let (_, hi) = plan.suspect_range;
    let next_lo = plan.probe_index.saturating_add(1);

    if next_lo >= hi {
        // Culprit isolated at `hi`: land `0..hi`, evict `hi`, re-speculate `hi+1..`.
        return evict_and_respeculate(
            state,
            hi,
            EvictionReason::IsolatedByBisect,
            AbortReason::BisectNarrowed,
        );
    }

    start_bisect_probe(state, next_lo, hi)
}

fn advance_bisect_on_fail(
    state: &SpeculativeTrainState,
    plan: &BisectPlan,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    let (lo, _) = plan.suspect_range;
    let next_hi = plan.probe_index;

    if lo >= next_hi {
        // Culprit isolated at `lo`: land `0..lo`, evict `lo`, re-speculate `lo+1..`.
        return evict_and_respeculate(
            state,
            lo,
            EvictionReason::IsolatedByBisect,
            AbortReason::BisectNarrowed,
        );
    }

    start_bisect_probe(state, lo, next_hi)
}

fn start_bisect_probe(
    state: &SpeculativeTrainState,
    lo: usize,
    hi: usize,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    let probe_index = lo.saturating_add(hi.saturating_sub(lo) / 2);
    let prefix_candidates: Vec<TrainCandidate> = state
        .slots
        .iter()
        .take(probe_index.saturating_add(1))
        .map(|slot| slot.candidate.clone())
        .collect();
    let probe_stack_identity = compute_stack_identity(&state.base_revision, &prefix_candidates);
    let probe_candidate_ids: Vec<CandidateId> = prefix_candidates
        .iter()
        .map(|c| c.candidate_id.clone())
        .collect();

    let passing_prefix: Vec<CandidateId> = state
        .slots
        .iter()
        .take(lo)
        .map(|slot| slot.candidate.candidate_id.clone())
        .collect();
    let respeculate_suffix: Vec<CandidateId> = state
        .slots
        .iter()
        .skip(hi.saturating_add(1))
        .map(|slot| slot.candidate.candidate_id.clone())
        .collect();

    let plan = BisectPlan {
        failing_index: hi,
        probe_index,
        suspect_range: (lo, hi),
        passing_prefix,
        respeculate_suffix,
        probe_stack_identity: probe_stack_identity.clone(),
    };

    let mut next = state.clone();
    next.generation = next.generation.saturating_add(1);
    for (idx, slot) in next.slots.iter_mut().enumerate().take(lo) {
        slot.status = CandidateStatus::Passed {
            stack_identity: slot.stack_identity.clone(),
        };
        let _ = idx;
    }
    if let Some(probe_slot) = next.slots.get_mut(probe_index) {
        probe_slot.status = CandidateStatus::Bisecting {
            stack_identity: probe_stack_identity.clone(),
        };
    }
    next.phase = TrainPhase::Bisecting(plan.clone());

    let effects = alloc::vec![
        TrainEffect::ScheduleBisectProbe {
            plan,
            generation: next.generation,
        },
        TrainEffect::MaterializeBranchfsStack {
            stack_identity: probe_stack_identity.clone(),
            base_revision: next.base_revision.clone(),
            candidates: probe_candidate_ids.clone(),
            generation: next.generation,
        },
        TrainEffect::LaunchSpeculativeGate {
            stack_identity: probe_stack_identity,
            candidates: probe_candidate_ids,
            generation: next.generation,
        },
    ];
    Ok((next, effects))
}

/// Land confirmed passing prefix `0..culprit_idx` (if non-empty), evict
/// `culprit_idx`, abort stale stacks `culprit_idx..`, and re-speculate the
/// independent suffix `culprit_idx + 1..` without stalling the train.
fn evict_and_respeculate(
    state: &SpeculativeTrainState,
    culprit_idx: usize,
    eviction_reason: EvictionReason,
    abort_reason: AbortReason,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    let Some(culprit_slot) = state.slots.get(culprit_idx) else {
        return Err(TrainError::StaleStackIdentity {
            received: state.base_revision.clone(),
        });
    };

    let mut effects = Vec::new();

    if culprit_idx > 0 {
        let prefix_candidates: Vec<TrainCandidate> = state
            .slots
            .iter()
            .take(culprit_idx)
            .map(|slot| slot.candidate.clone())
            .collect();
        let prefix_identity = compute_stack_identity(&state.base_revision, &prefix_candidates);
        let prefix_ids: Vec<CandidateId> = prefix_candidates
            .iter()
            .map(|c| c.candidate_id.clone())
            .collect();
        effects.push(TrainEffect::LandJjPrefix {
            stack_identity: prefix_identity,
            base_revision: state.base_revision.clone(),
            candidates: prefix_ids,
        });
    }

    for stale in state.slots.iter().skip(culprit_idx) {
        effects.push(TrainEffect::AbortBranchfsStack {
            stack_identity: stale.stack_identity.clone(),
            reason: abort_reason,
        });
    }

    effects.push(TrainEffect::EvictCandidate {
        candidate_id: culprit_slot.candidate.candidate_id.clone(),
        reason: eviction_reason,
    });

    let suffix_candidates: Vec<TrainCandidate> = state
        .slots
        .iter()
        .skip(culprit_idx.saturating_add(1))
        .map(|slot| slot.candidate.clone())
        .collect();

    let mut next = SpeculativeTrainState {
        base_revision: state.base_revision.clone(),
        max_depth: state.max_depth,
        slots: Vec::with_capacity(suffix_candidates.len()),
        phase: if suffix_candidates.is_empty() {
            TrainPhase::Idle
        } else {
            TrainPhase::Speculating
        },
        generation: state.generation.saturating_add(1),
    };

    respeculate_candidates(&mut next, &suffix_candidates, &mut effects);
    Ok((next, effects))
}

fn handle_base_moved(
    state: &SpeculativeTrainState,
    new_base_revision: ContentId,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    if new_base_revision == state.base_revision {
        return Ok((state.clone(), Vec::new()));
    }

    let mut effects = Vec::new();
    for slot in &state.slots {
        effects.push(TrainEffect::AbortBranchfsStack {
            stack_identity: slot.stack_identity.clone(),
            reason: AbortReason::BaseMoved,
        });
    }

    let existing_candidates: Vec<TrainCandidate> = state
        .slots
        .iter()
        .map(|slot| slot.candidate.clone())
        .collect();

    let mut next = SpeculativeTrainState {
        base_revision: new_base_revision,
        max_depth: state.max_depth,
        slots: Vec::with_capacity(existing_candidates.len()),
        phase: if existing_candidates.is_empty() {
            TrainPhase::Idle
        } else {
            TrainPhase::Speculating
        },
        generation: state.generation.saturating_add(1),
    };

    respeculate_candidates(&mut next, &existing_candidates, &mut effects);
    Ok((next, effects))
}

fn handle_cancel(
    state: &SpeculativeTrainState,
    candidate_id: CandidateId,
) -> Result<(SpeculativeTrainState, Vec<TrainEffect>), TrainError> {
    let Some(cancel_idx) = state
        .slots
        .iter()
        .position(|slot| slot.candidate.candidate_id == candidate_id)
    else {
        return Err(TrainError::UnknownCandidate { candidate_id });
    };

    let mut effects = Vec::new();
    for stale in state.slots.iter().skip(cancel_idx) {
        effects.push(TrainEffect::AbortBranchfsStack {
            stack_identity: stale.stack_identity.clone(),
            reason: AbortReason::CandidateCancelled,
        });
    }
    effects.push(TrainEffect::EvictCandidate {
        candidate_id,
        reason: EvictionReason::RemovedByOperator,
    });

    let kept_prefix: Vec<TrainSlot> = state.slots.iter().take(cancel_idx).cloned().collect();
    let suffix_candidates: Vec<TrainCandidate> = state
        .slots
        .iter()
        .skip(cancel_idx.saturating_add(1))
        .map(|slot| slot.candidate.clone())
        .collect();

    let mut next = SpeculativeTrainState {
        base_revision: state.base_revision.clone(),
        max_depth: state.max_depth,
        slots: kept_prefix,
        phase: TrainPhase::Speculating,
        generation: state.generation.saturating_add(1),
    };

    let mut cumulative: Vec<TrainCandidate> = next
        .slots
        .iter()
        .map(|slot| slot.candidate.clone())
        .collect();

    for candidate in suffix_candidates {
        cumulative.push(candidate.clone());
        let stack_identity = compute_stack_identity(&next.base_revision, &cumulative);
        let ids: Vec<CandidateId> = cumulative
            .iter()
            .map(|item| item.candidate_id.clone())
            .collect();
        next.slots.push(TrainSlot {
            candidate,
            status: CandidateStatus::Speculating {
                stack_identity: stack_identity.clone(),
            },
            stack_identity: stack_identity.clone(),
        });
        effects.push(TrainEffect::MaterializeBranchfsStack {
            stack_identity: stack_identity.clone(),
            base_revision: next.base_revision.clone(),
            candidates: ids.clone(),
            generation: next.generation,
        });
        effects.push(TrainEffect::LaunchSpeculativeGate {
            stack_identity,
            candidates: ids,
            generation: next.generation,
        });
    }

    if next.slots.is_empty() {
        next.phase = TrainPhase::Idle;
    }

    Ok((next, effects))
}

fn respeculate_candidates(
    next: &mut SpeculativeTrainState,
    candidates: &[TrainCandidate],
    effects: &mut Vec<TrainEffect>,
) {
    let mut cumulative = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        cumulative.push(candidate.clone());
        let stack_identity = compute_stack_identity(&next.base_revision, &cumulative);
        let ids: Vec<CandidateId> = cumulative
            .iter()
            .map(|item| item.candidate_id.clone())
            .collect();
        next.slots.push(TrainSlot {
            candidate: candidate.clone(),
            status: CandidateStatus::Speculating {
                stack_identity: stack_identity.clone(),
            },
            stack_identity: stack_identity.clone(),
        });
        effects.push(TrainEffect::MaterializeBranchfsStack {
            stack_identity: stack_identity.clone(),
            base_revision: next.base_revision.clone(),
            candidates: ids.clone(),
            generation: next.generation,
        });
        effects.push(TrainEffect::LaunchSpeculativeGate {
            stack_identity,
            candidates: ids,
            generation: next.generation,
        });
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    fn content_id(hex_char: char) -> ContentId {
        let mut s = String::with_capacity(64);
        for _ in 0..64 {
            s.push(hex_char);
        }
        match ContentId::from_blake3_hex(s) {
            Ok(id) => id,
            Err(_) => unreachable!(),
        }
    }

    fn candidate(name: &str, snap_char: char) -> TrainCandidate {
        let id = match CandidateId::new(name) {
            Ok(id) => id,
            Err(_) => unreachable!(),
        };
        TrainCandidate {
            candidate_id: id,
            jj_change_id: alloc::format!("jj-{name}"),
            source_snapshot: content_id(snap_char),
            affected_targets: BTreeSet::from(["kiln-ci-core".to_string()]),
        }
    }

    #[test]
    fn multi_candidate_bisection_lands_passing_prefix_and_respeculates_suffix()
    -> Result<(), TrainError> {
        let base = content_id('0');
        let mut state = SpeculativeTrainState::new(base, 8)?;

        let c0 = candidate("c0", '1');
        let c1 = candidate("c1", '2');
        let c2 = candidate("c2", '3'); // culprit
        let c3 = candidate("c3", '4'); // independent suffix

        for cand in [c0.clone(), c1.clone(), c2.clone(), c3.clone()] {
            let (next, effects) = state.apply(TrainEvent::Enqueue { candidate: cand })?;
            assert_eq!(effects.len(), 2);
            state = next;
        }
        assert_eq!(state.slots.len(), 4);

        // Speculative stack k=2 (c0+c1+c2) fails while c0 and c1 are still running.
        let k2_stack = match state.slots.get(2) {
            Some(slot) => slot.stack_identity.clone(),
            None => unreachable!(),
        };
        let (state, effects) = state.apply(TrainEvent::GateFailed {
            stack_identity: k2_stack,
            gate_id: "cargo-test".to_string(),
        })?;

        // Binary search probes midpoint of [0, 2) -> probe_index = 1 (c0+c1).
        let probe1_identity = match &state.phase {
            TrainPhase::Bisecting(plan) => {
                assert_eq!(plan.failing_index, 2);
                assert_eq!(plan.probe_index, 1);
                assert_eq!(plan.suspect_range, (0, 2));
                assert_eq!(plan.respeculate_suffix, alloc::vec![c3.candidate_id.clone()]);
                plan.probe_stack_identity.clone()
            }
            TrainPhase::Idle | TrainPhase::Speculating => unreachable!(),
        };
        assert!(matches!(
            effects.first(),
            Some(TrainEffect::ScheduleBisectProbe { .. })
        ));

        // Probe 1 (c0+c1) PASSES! That proves c0+c1 are good and c2 is the exact culprit.
        let (state, effects) = state.apply(TrainEvent::GatePassed {
            stack_identity: probe1_identity,
        })?;

        assert_eq!(state.phase, TrainPhase::Speculating);
        // c0 and c1 landed; c2 evicted; c3 remains and re-speculates!
        assert_eq!(state.slots.len(), 1);
        assert_eq!(
            state.slots.first().map(|s| &s.candidate.candidate_id),
            Some(&c3.candidate_id)
        );
        assert!(effects.iter().any(|e| matches!(
            e,
            TrainEffect::LandJjPrefix { candidates, .. }
                if candidates == &alloc::vec![c0.candidate_id.clone(), c1.candidate_id.clone()]
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            TrainEffect::EvictCandidate {
                candidate_id,
                reason: EvictionReason::IsolatedByBisect,
            } if candidate_id == &c2.candidate_id
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            TrainEffect::LaunchSpeculativeGate { candidates, .. }
                if candidates == &alloc::vec![c3.candidate_id.clone()]
        )));
        Ok(())
    }

    #[test]
    fn base_move_invalidates_stale_candidate_stacks() -> Result<(), TrainError> {
        let base_v1 = content_id('a');
        let base_v2 = content_id('b');
        let state = SpeculativeTrainState::new(base_v1, 4)?;

        let (state, _) = state.apply(TrainEvent::Enqueue {
            candidate: candidate("c0", '1'),
        })?;
        let old_stack = match state.slots.first() {
            Some(slot) => slot.stack_identity.clone(),
            None => unreachable!(),
        };

        let (state, effects) = state.apply(TrainEvent::BaseMoved {
            new_base_revision: base_v2.clone(),
        })?;
        assert_eq!(state.base_revision, base_v2);
        assert_eq!(state.generation, 1);
        assert!(effects.iter().any(|e| matches!(
            e,
            TrainEffect::AbortBranchfsStack {
                stack_identity,
                reason: AbortReason::BaseMoved,
            } if stack_identity == &old_stack
        )));

        let new_stack = match state.slots.first() {
            Some(slot) => slot.stack_identity.clone(),
            None => unreachable!(),
        };
        assert_ne!(old_stack, new_stack);

        // Stale result against old_stack is rejected fail-closed.
        let stale_err = state.apply(TrainEvent::GatePassed {
            stack_identity: old_stack.clone(),
        });
        assert_eq!(
            stale_err,
            Err(TrainError::StaleStackIdentity {
                received: old_stack,
            })
        );

        // Fresh result against new_stack lands cleanly.
        let (final_state, land_effects) = state.apply(TrainEvent::GatePassed {
            stack_identity: new_stack,
        })?;
        assert_eq!(final_state.phase, TrainPhase::Idle);
        assert!(final_state.slots.is_empty());
        assert!(matches!(
            land_effects.first(),
            Some(TrainEffect::LandJjPrefix { .. })
        ));
        Ok(())
    }

    #[test]
    fn capacity_bounds_and_invalid_depths_are_enforced() -> Result<(), TrainError> {
        let base = content_id('f');
        assert_eq!(
            SpeculativeTrainState::new(base.clone(), 0),
            Err(TrainError::InvalidMaxDepth {
                requested: 0,
                max_allowed: MAX_TRAIN_DEPTH,
            })
        );
        assert_eq!(
            SpeculativeTrainState::new(base.clone(), MAX_TRAIN_DEPTH + 1),
            Err(TrainError::InvalidMaxDepth {
                requested: MAX_TRAIN_DEPTH + 1,
                max_allowed: MAX_TRAIN_DEPTH,
            })
        );

        let state = SpeculativeTrainState::new(base, 2)?;
        let (state, _) = state.apply(TrainEvent::Enqueue {
            candidate: candidate("c0", '1'),
        })?;
        let (state, _) = state.apply(TrainEvent::Enqueue {
            candidate: candidate("c1", '2'),
        })?;
        let full_err = state.apply(TrainEvent::Enqueue {
            candidate: candidate("c2", '3'),
        });
        assert_eq!(
            full_err,
            Err(TrainError::CapacityExhausted {
                current: 2,
                max_depth: 2,
            })
        );
        Ok(())
    }
}
