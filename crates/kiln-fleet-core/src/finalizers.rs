//! Pure attempt lifecycle finalizers state machine (`no_std + alloc`).
//!
//! Models Kubernetes-style lifecycle finalizers for fleet attempts so that
//! attached cleanup obligations cannot be bypassed when an attempt finishes
//! work. While any finalizer remains in `pending`, the attempt stays in
//! `Terminating` (or `FinalizerStuck` once bounded retries are exhausted) until
//! every finalizer completes or an operator records an explicit, bounded
//! force-clear audit.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use super::bounded_line;

/// Maximum failed attempts per finalizer key before transitioning to stuck.
pub const MAX_FINALIZER_ATTEMPTS: u32 = 3;
/// Initial retry backoff delay in milliseconds after the first failure.
pub const BASE_FINALIZER_RETRY_DELAY_MS: u64 = 5_000;
/// Maximum capped retry backoff delay in milliseconds.
pub const MAX_FINALIZER_RETRY_DELAY_MS: u64 = 60_000;
/// Maximum UTF-8 byte length for an operator force-clear reason.
pub const MAX_FORCE_CLEAR_REASON_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an operator identifier on force-clear.
pub const MAX_FORCE_CLEAR_OPERATOR_BYTES: usize = 128;
/// Maximum UTF-8 byte length for a recorded finalizer failure diagnostic.
pub const MAX_FINALIZER_ERROR_BYTES: usize = 512;

/// Canonical cleanup obligations attached to an attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizerKey {
    WorktreePruned,
    ClaimReleased,
    HerdrPaneClosed,
    GuestStopped,
    ArtifactFlushed,
}

impl FinalizerKey {
    /// All canonical finalizer keys in deterministic order.
    pub const ALL: [Self; 5] = [
        Self::WorktreePruned,
        Self::ClaimReleased,
        Self::HerdrPaneClosed,
        Self::GuestStopped,
        Self::ArtifactFlushed,
    ];

    /// Canonical string identifier for telemetry, logs, and wire contracts.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorktreePruned => "kiln.worktree/pruned",
            Self::ClaimReleased => "kiln.claim/released",
            Self::HerdrPaneClosed => "kiln.herdr/pane-closed",
            Self::GuestStopped => "kiln.guest/stopped",
            Self::ArtifactFlushed => "kiln.artifact/flushed",
        }
    }
}

/// Intended terminal outcome recorded once attempt execution finishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// Lifecycle phase of an attempt with respect to finalizer completion.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum AttemptLifecyclePhase {
    #[default]
    Running,
    Terminating {
        target: TargetOutcome,
        started_ms: u64,
    },
    FinalizerStuck {
        target: TargetOutcome,
        stuck_key: FinalizerKey,
        last_error: String,
    },
    Terminal {
        outcome: TargetOutcome,
        completed_ms: u64,
        force_cleared: bool,
    },
}

impl AttemptLifecyclePhase {
    /// Returns `true` once the lifecycle has reached a terminal outcome.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal { .. })
    }
}

/// Auditable record created when an operator force-clears a pending finalizer.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForceClearAudit {
    pub key: FinalizerKey,
    pub operator: String,
    pub reason: String,
    pub cleared_ms: u64,
}

/// Pure state tracked for one attempt's lifecycle finalizers.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalizerState {
    pub phase: AttemptLifecyclePhase,
    pub pending: BTreeSet<FinalizerKey>,
    pub attempts: BTreeMap<FinalizerKey, u32>,
    pub force_clear_audit: Option<ForceClearAudit>,
}

impl FinalizerState {
    /// Creates a fresh attempt lifecycle in [`AttemptLifecyclePhase::Running`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Pure commands driving the finalizer state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum FinalizerCommand {
    Attach {
        key: FinalizerKey,
    },
    RequestFinish {
        target: TargetOutcome,
        now_ms: u64,
    },
    Complete {
        key: FinalizerKey,
        now_ms: u64,
    },
    FailAttempt {
        key: FinalizerKey,
        error: String,
        now_ms: u64,
    },
    OperatorForceClear {
        key: FinalizerKey,
        operator: String,
        reason: String,
        now_ms: u64,
    },
}

/// Pure shell effects requested by [`step_finalizers`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum FinalizerEffect {
    RunFinalizer {
        key: FinalizerKey,
        attempt: u32,
        not_before_ms: u64,
    },
    EmitStuckAlert {
        key: FinalizerKey,
        last_error: String,
    },
    RecordForceClear {
        key: FinalizerKey,
        operator: String,
        reason: String,
    },
}

/// Rejection reasons returned by [`step_finalizers`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum FinalizerError {
    InvalidPhaseForAttach,
    InvalidPhaseForComplete,
    InvalidPhaseForFailAttempt,
    InvalidPhaseForForceClear,
    FinalizerNotPending { key: FinalizerKey },
    InvalidErrorMessage,
    InvalidForceClearOperator,
    InvalidForceClearReason,
}

impl fmt::Display for FinalizerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPhaseForAttach => {
                write!(
                    f,
                    "finalizers may only be attached while attempt is running"
                )
            }
            Self::InvalidPhaseForComplete => {
                write!(
                    f,
                    "cannot complete finalizers while attempt is still running"
                )
            }
            Self::InvalidPhaseForFailAttempt => {
                write!(f, "finalizer failures are only accepted while terminating")
            }
            Self::InvalidPhaseForForceClear => {
                write!(
                    f,
                    "force-clear is only permitted while terminating or stuck"
                )
            }
            Self::FinalizerNotPending { key } => {
                write!(f, "finalizer {} is not pending", key.as_str())
            }
            Self::InvalidErrorMessage => write!(
                f,
                "finalizer error message must be non-empty, bounded, and single-line"
            ),
            Self::InvalidForceClearOperator => write!(
                f,
                "force-clear operator must be non-empty, bounded, and single-line"
            ),
            Self::InvalidForceClearReason => write!(
                f,
                "force-clear reason must be non-empty, bounded, and single-line"
            ),
        }
    }
}

/// Computes the bounded exponential retry delay after `failed_attempts` failures.
///
/// Uses `BASE_FINALIZER_RETRY_DELAY_MS * 2^(failed_attempts - 1)` capped at
/// `MAX_FINALIZER_RETRY_DELAY_MS`.
#[must_use]
pub fn retry_delay_ms(failed_attempts: u32) -> u64 {
    let shift = failed_attempts.saturating_sub(1).min(31);
    let multiplier = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    BASE_FINALIZER_RETRY_DELAY_MS
        .saturating_mul(multiplier)
        .min(MAX_FINALIZER_RETRY_DELAY_MS)
}

/// Pure reducer advancing one attempt's finalizer lifecycle state machine.
///
/// Validates command preconditions before computing transitions or effects.
/// Never mutates `state` in place and performs no I/O or clock reads.
pub fn step_finalizers(
    state: &FinalizerState,
    cmd: FinalizerCommand,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    match cmd {
        FinalizerCommand::Attach { key } => step_attach(state, key),
        FinalizerCommand::RequestFinish { target, now_ms } => {
            step_request_finish(state, target, now_ms)
        }
        FinalizerCommand::Complete { key, now_ms } => step_complete(state, key, now_ms),
        FinalizerCommand::FailAttempt { key, error, now_ms } => {
            step_fail_attempt(state, key, error, now_ms)
        }
        FinalizerCommand::OperatorForceClear {
            key,
            operator,
            reason,
            now_ms,
        } => step_force_clear(state, key, operator, reason, now_ms),
    }
}

fn step_attach(
    state: &FinalizerState,
    key: FinalizerKey,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    if state.phase != AttemptLifecyclePhase::Running {
        return Err(FinalizerError::InvalidPhaseForAttach);
    }
    let mut next = state.clone();
    next.pending.insert(key);
    Ok((next, Vec::new()))
}

fn step_request_finish(
    state: &FinalizerState,
    target: TargetOutcome,
    now_ms: u64,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    match &state.phase {
        AttemptLifecyclePhase::Running => {
            let mut next = state.clone();
            if next.pending.is_empty() {
                next.phase = AttemptLifecyclePhase::Terminal {
                    outcome: target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
                return Ok((next, Vec::new()));
            }
            next.phase = AttemptLifecyclePhase::Terminating {
                target,
                started_ms: now_ms,
            };
            let effects = next
                .pending
                .iter()
                .map(|&key| FinalizerEffect::RunFinalizer {
                    key,
                    attempt: next
                        .attempts
                        .get(&key)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(1),
                    not_before_ms: now_ms,
                })
                .collect();
            Ok((next, effects))
        }
        AttemptLifecyclePhase::Terminating { .. }
        | AttemptLifecyclePhase::FinalizerStuck { .. }
        | AttemptLifecyclePhase::Terminal { .. } => Ok((state.clone(), Vec::new())),
    }
}

fn step_complete(
    state: &FinalizerState,
    key: FinalizerKey,
    now_ms: u64,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    match &state.phase {
        AttemptLifecyclePhase::Running => Err(FinalizerError::InvalidPhaseForComplete),
        AttemptLifecyclePhase::Terminal { .. } => Ok((state.clone(), Vec::new())),
        AttemptLifecyclePhase::Terminating { target, .. } => {
            if !state.pending.contains(&key) {
                return Ok((state.clone(), Vec::new()));
            }
            let mut next = state.clone();
            next.pending.remove(&key);
            if next.pending.is_empty() {
                next.phase = AttemptLifecyclePhase::Terminal {
                    outcome: *target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
            }
            Ok((next, Vec::new()))
        }
        AttemptLifecyclePhase::FinalizerStuck {
            target, stuck_key, ..
        } => {
            if !state.pending.contains(&key) {
                return Ok((state.clone(), Vec::new()));
            }
            let mut next = state.clone();
            next.pending.remove(&key);
            if next.pending.is_empty() {
                next.phase = AttemptLifecyclePhase::Terminal {
                    outcome: *target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
            } else if *stuck_key == key {
                next.phase = AttemptLifecyclePhase::Terminating {
                    target: *target,
                    started_ms: now_ms,
                };
            }
            Ok((next, Vec::new()))
        }
    }
}

fn step_fail_attempt(
    state: &FinalizerState,
    key: FinalizerKey,
    error: String,
    now_ms: u64,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    if !bounded_line(&error, MAX_FINALIZER_ERROR_BYTES) {
        return Err(FinalizerError::InvalidErrorMessage);
    }
    let AttemptLifecyclePhase::Terminating { target, .. } = state.phase else {
        return Err(FinalizerError::InvalidPhaseForFailAttempt);
    };
    if !state.pending.contains(&key) {
        return Err(FinalizerError::FinalizerNotPending { key });
    }

    let mut next = state.clone();
    let prev_attempts = next.attempts.get(&key).copied().unwrap_or(0);
    let next_attempts = prev_attempts.saturating_add(1).min(MAX_FINALIZER_ATTEMPTS);
    next.attempts.insert(key, next_attempts);

    if next_attempts < MAX_FINALIZER_ATTEMPTS {
        let delay = retry_delay_ms(next_attempts);
        let effect = FinalizerEffect::RunFinalizer {
            key,
            attempt: next_attempts.saturating_add(1),
            not_before_ms: now_ms.saturating_add(delay),
        };
        Ok((next, alloc::vec![effect]))
    } else {
        next.phase = AttemptLifecyclePhase::FinalizerStuck {
            target,
            stuck_key: key,
            last_error: error.clone(),
        };
        let effect = FinalizerEffect::EmitStuckAlert {
            key,
            last_error: error,
        };
        Ok((next, alloc::vec![effect]))
    }
}

fn step_force_clear(
    state: &FinalizerState,
    key: FinalizerKey,
    operator: String,
    reason: String,
    now_ms: u64,
) -> Result<(FinalizerState, Vec<FinalizerEffect>), FinalizerError> {
    if !bounded_line(&operator, MAX_FORCE_CLEAR_OPERATOR_BYTES) {
        return Err(FinalizerError::InvalidForceClearOperator);
    }
    if !bounded_line(&reason, MAX_FORCE_CLEAR_REASON_BYTES) {
        return Err(FinalizerError::InvalidForceClearReason);
    }

    let (target, cleared_stuck_key) = match &state.phase {
        AttemptLifecyclePhase::Terminating { target, .. } => (*target, false),
        AttemptLifecyclePhase::FinalizerStuck {
            target, stuck_key, ..
        } => (*target, *stuck_key == key),
        AttemptLifecyclePhase::Running | AttemptLifecyclePhase::Terminal { .. } => {
            return Err(FinalizerError::InvalidPhaseForForceClear);
        }
    };

    if !state.pending.contains(&key) {
        return Err(FinalizerError::FinalizerNotPending { key });
    }

    let mut next = state.clone();
    next.pending.remove(&key);
    next.force_clear_audit = Some(ForceClearAudit {
        key,
        operator: operator.clone(),
        reason: reason.clone(),
        cleared_ms: now_ms,
    });

    if next.pending.is_empty() {
        next.phase = AttemptLifecyclePhase::Terminal {
            outcome: target,
            completed_ms: now_ms,
            force_cleared: true,
        };
    } else if cleared_stuck_key {
        next.phase = AttemptLifecyclePhase::Terminating {
            target,
            started_ms: now_ms,
        };
    }

    let effect = FinalizerEffect::RecordForceClear {
        key,
        operator,
        reason,
    };
    Ok((next, alloc::vec![effect]))
}

#[cfg(test)]
#[path = "finalizers_tests.rs"]
mod finalizers_tests;
