//! Pure consume-once and recovery transitions.
// r[impl onix.authority_state.replay_consumption]
// r[impl onix.authority_state.replay_recovery]

/// Stored replay lifecycle state.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReplayState {
    /// A protected-effect attempt owns the reservation.
    Reserved {
        /// Owning attempt identity.
        attempt: crate::AttemptIdentity,
    },
    /// The protected effect has one exact terminal outcome.
    Committed {
        /// Attempt that produced the outcome.
        attempt: crate::AttemptIdentity,
        /// Bounded terminal-outcome digest.
        outcome: crate::OutcomeDigest,
    },
    /// The owner proved that the protected effect did not start.
    Cancelled {
        /// Attempt that was cancelled.
        attempt: crate::AttemptIdentity,
    },
    /// Available evidence cannot determine whether the effect completed.
    Uncertain {
        /// Attempt with an uncertain effect outcome.
        attempt: crate::AttemptIdentity,
    },
}

/// One durable replay record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplayRecord {
    identity: crate::ReplayRecordIdentity,
    slot: crate::ReplaySlotIdentity,
    version: crate::RecordVersion,
    state: ReplayState,
}

impl ReplayRecord {
    fn reserved(scope: crate::ReplayScope, attempt: crate::AttemptIdentity) -> Self {
        Self {
            identity: scope.record_identity(),
            slot: scope.slot_identity(),
            version: crate::RecordVersion::initial(),
            state: ReplayState::Reserved { attempt },
        }
    }

    fn transition(self, state: ReplayState) -> Result<Self, TransitionError> {
        let version = self
            .version
            .checked_next()
            .ok_or(TransitionError::VersionExhausted)?;
        Ok(Self {
            version,
            state,
            ..self
        })
    }

    /// Return the full record identity.
    #[must_use]
    pub const fn identity(&self) -> crate::ReplayRecordIdentity {
        self.identity
    }

    /// Return the conflict-detection slot identity.
    #[must_use]
    pub const fn slot(&self) -> crate::ReplaySlotIdentity {
        self.slot
    }

    /// Return the compare-and-swap version.
    #[must_use]
    pub const fn version(&self) -> crate::RecordVersion {
        self.version
    }

    /// Return the lifecycle state.
    #[must_use]
    pub const fn state(&self) -> ReplayState {
        self.state
    }
}

/// Exact state observed at one replay slot.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotObservation {
    /// The slot does not exist.
    Empty,
    /// The slot contains this record.
    Present(ReplayRecord),
    /// The store could not provide a trustworthy observation.
    Unavailable,
}

/// Consume-once planning result.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumptionDecision {
    /// This is the first observed use and must reserve before any effect.
    First {
        /// Compare-and-swap reservation plan.
        command: crate::CompareAndSwapCommand,
    },
    /// A committed exact duplicate returned its existing outcome.
    ExactDuplicate {
        /// Existing terminal outcome.
        outcome: crate::OutcomeDigest,
    },
    /// A reservation already owns this exact request.
    Reserved {
        /// Existing reservation owner.
        attempt: crate::AttemptIdentity,
    },
    /// This exact request was cancelled and is terminal in this generation.
    Cancelled,
    /// Existing evidence cannot support automatic retry.
    Uncertain,
    /// The nonce slot is bound to a different complete record identity.
    Conflict,
    /// Persistence did not provide a trustworthy observation.
    StateUnavailable,
}

/// Recovery evidence supplied by the shell after restart.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectObservation {
    /// The shell proved the protected effect did not start.
    NotStarted,
    /// The shell observed the exact completed outcome.
    Completed(crate::OutcomeDigest),
    /// The shell cannot prove absence or completion.
    Unknown,
}

/// Pure transition failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    /// A transition was attempted from a non-reserved state.
    NotReserved,
    /// The attempt does not own the reservation.
    ForeignAttempt,
    /// The stored version cannot advance.
    VersionExhausted,
}

/// Plan first consumption, duplicate handling, or denial.
#[must_use]
pub fn plan_consumption(
    scope: crate::ReplayScope,
    attempt: crate::AttemptIdentity,
    observation: SlotObservation,
) -> ConsumptionDecision {
    match observation {
        SlotObservation::Empty => {
            let record = ReplayRecord::reserved(scope, attempt);
            ConsumptionDecision::First {
                command: crate::CompareAndSwapCommand::create(record),
            }
        }
        SlotObservation::Unavailable => ConsumptionDecision::StateUnavailable,
        SlotObservation::Present(record) => classify_present(scope, record),
    }
}

#[allow(
    unknown_lints,
    missing_const_fn,
    reason = "record identity uses a runtime BLAKE3 hasher and cannot be evaluated as const"
)]
fn classify_present(scope: crate::ReplayScope, record: ReplayRecord) -> ConsumptionDecision {
    if record.identity() != scope.record_identity() {
        return ConsumptionDecision::Conflict;
    }
    match record.state() {
        ReplayState::Reserved { attempt } => ConsumptionDecision::Reserved { attempt },
        ReplayState::Committed { outcome, .. } => ConsumptionDecision::ExactDuplicate { outcome },
        ReplayState::Cancelled { .. } => ConsumptionDecision::Cancelled,
        ReplayState::Uncertain { .. } => ConsumptionDecision::Uncertain,
    }
}

/// Plan a terminal commit for the reservation owner.
///
/// # Errors
/// Returns [`TransitionError`] for a foreign owner, non-reservation, or exhausted version.
#[allow(
    unknown_lints,
    resource_return_from_core,
    reason = "the returned value is a typed persistence plan and contains no resource handle"
)]
pub fn plan_commit(
    record: ReplayRecord,
    attempt: crate::AttemptIdentity,
    outcome: crate::OutcomeDigest,
) -> Result<crate::CompareAndSwapCommand, TransitionError> {
    ensure_owner(record, attempt)?;
    let replacement = record.transition(ReplayState::Committed { attempt, outcome })?;
    Ok(crate::CompareAndSwapCommand::replace(
        record.version(),
        replacement,
    ))
}

/// Plan cancellation after proof that the protected effect did not start.
///
/// # Errors
/// Returns [`TransitionError`] for a foreign owner, non-reservation, or exhausted version.
#[allow(
    unknown_lints,
    resource_return_from_core,
    reason = "the returned value is a typed persistence plan and contains no resource handle"
)]
pub fn plan_cancel(
    record: ReplayRecord,
    attempt: crate::AttemptIdentity,
) -> Result<crate::CompareAndSwapCommand, TransitionError> {
    ensure_owner(record, attempt)?;
    let replacement = record.transition(ReplayState::Cancelled { attempt })?;
    Ok(crate::CompareAndSwapCommand::replace(
        record.version(),
        replacement,
    ))
}

/// Plan an uncertain terminal record when effect completion is unknown.
///
/// # Errors
/// Returns [`TransitionError`] for a foreign owner, non-reservation, or exhausted version.
#[allow(
    unknown_lints,
    resource_return_from_core,
    reason = "the returned value is a typed persistence plan and contains no resource handle"
)]
pub fn plan_uncertain(
    record: ReplayRecord,
    attempt: crate::AttemptIdentity,
) -> Result<crate::CompareAndSwapCommand, TransitionError> {
    ensure_owner(record, attempt)?;
    let replacement = record.transition(ReplayState::Uncertain { attempt })?;
    Ok(crate::CompareAndSwapCommand::replace(
        record.version(),
        replacement,
    ))
}

/// Convert explicit restart evidence into a recovery command.
///
/// # Errors
/// Returns [`TransitionError`] for a foreign owner, non-reservation, or exhausted version.
#[allow(
    unknown_lints,
    resource_return_from_core,
    reason = "the returned value is a typed persistence plan and contains no resource handle"
)]
pub fn plan_recovery(
    record: ReplayRecord,
    attempt: crate::AttemptIdentity,
    observation: EffectObservation,
) -> Result<crate::CompareAndSwapCommand, TransitionError> {
    match observation {
        EffectObservation::NotStarted => plan_cancel(record, attempt),
        EffectObservation::Completed(outcome) => plan_commit(record, attempt, outcome),
        EffectObservation::Unknown => plan_uncertain(record, attempt),
    }
}

#[allow(
    unknown_lints,
    missing_const_fn,
    reason = "derived role-identity equality is not a stable const operation on the pinned MSRV"
)]
fn ensure_owner(
    record: ReplayRecord,
    attempt: crate::AttemptIdentity,
) -> Result<(), TransitionError> {
    match record.state() {
        ReplayState::Reserved { attempt: owner } if owner == attempt => Ok(()),
        ReplayState::Reserved { .. } => Err(TransitionError::ForeignAttempt),
        ReplayState::Committed { .. }
        | ReplayState::Cancelled { .. }
        | ReplayState::Uncertain { .. } => Err(TransitionError::NotReserved),
    }
}
