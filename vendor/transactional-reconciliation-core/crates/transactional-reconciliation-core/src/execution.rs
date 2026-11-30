//! Reserve-before-effect, recovery, retry, and abandonment decisions.

/// One active attempt reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttemptReservation {
    plan_identity: crate::name::Identity,
    operation_identity: crate::name::Identity,
    idempotency_identity: crate::name::Identity,
    attempt_identity: crate::name::Identity,
}

impl AttemptReservation {
    /// Return the immutable plan identity.
    #[must_use]
    pub const fn plan_identity(&self) -> crate::name::Identity {
        self.plan_identity
    }

    /// Return the logical operation identity.
    #[must_use]
    pub const fn operation_identity(&self) -> crate::name::Identity {
        self.operation_identity
    }

    /// Return the distinct identity for this dispatch attempt.
    #[must_use]
    pub const fn attempt_identity(&self) -> crate::name::Identity {
        self.attempt_identity
    }

    /// Return the stable logical operation identity.
    #[must_use]
    pub const fn idempotency_identity(&self) -> crate::name::Identity {
        self.idempotency_identity
    }
}

/// A shell observation of durable reservation state.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReservationObservation {
    /// The exact reservation is durably visible.
    Durable(AttemptReservation),
    /// No matching reservation is visible.
    Missing,
    /// A different reservation is visible.
    Foreign(AttemptReservation),
}

/// An effect intent emitted only after exact reservation admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatchIntent {
    plan_identity: crate::name::Identity,
    operation_identity: crate::name::Identity,
    idempotency_identity: crate::name::Identity,
    attempt_identity: crate::name::Identity,
}

impl DispatchIntent {
    /// Return the immutable plan identity.
    #[must_use]
    pub const fn plan_identity(&self) -> crate::name::Identity {
        self.plan_identity
    }

    /// Return the logical operation identity.
    #[must_use]
    pub const fn operation_identity(&self) -> crate::name::Identity {
        self.operation_identity
    }

    /// Return the stable idempotency identity.
    #[must_use]
    pub const fn idempotency_identity(&self) -> crate::name::Identity {
        self.idempotency_identity
    }

    /// Return the admitted attempt identity.
    #[must_use]
    pub const fn attempt_identity(&self) -> crate::name::Identity {
        self.attempt_identity
    }
}

/// One terminal effect observation class.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectTerminal {
    /// The shell observed successful completion and supplied a receipt identity.
    Succeeded(crate::name::Identity),
    /// The shell observed failed completion and supplied a receipt identity.
    Failed(crate::name::Identity),
}

/// A terminal observation bound to one exact attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalObservation {
    plan_identity: crate::name::Identity,
    operation_identity: crate::name::Identity,
    attempt_identity: crate::name::Identity,
    terminal: EffectTerminal,
}

impl TerminalObservation {
    /// Create a terminal observation from explicit shell facts.
    #[must_use]
    pub const fn new(
        plan_identity: crate::name::Identity,
        operation_identity: crate::name::Identity,
        attempt_identity: crate::name::Identity,
        terminal: EffectTerminal,
    ) -> Self {
        Self {
            plan_identity,
            operation_identity,
            attempt_identity,
            terminal,
        }
    }
}

/// Recovery classification for one reserved attempt.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryDecision {
    /// No exact durable terminal observation exists.
    PendingUnobserved,
    /// An exact durable terminal observation settles the attempt.
    Terminal(EffectTerminal),
}

/// The current lifecycle state of one attempt.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptState {
    /// The effect outcome is not durably known.
    PendingUnobserved(AttemptReservation),
    /// The effect has an exact terminal observation.
    Terminal(EffectTerminal),
    /// An operator closed the unknown outcome without inventing failure.
    AbandonedUnknown,
}

/// Explicit duplicate-risk acknowledgement for a retry.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DuplicateRiskAcknowledgement {
    /// The operator accepted duplicate-effect risk.
    Accepted,
    /// The required acknowledgement is absent.
    Missing,
}

/// Explicit unknown-outcome acknowledgement for abandonment.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnknownOutcomeAcknowledgement {
    /// The operator accepted closure without effect truth.
    Accepted,
    /// The required acknowledgement is absent.
    Missing,
}

/// The result of an acknowledged abandonment.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbandonDecision {
    /// The attempt closes without an inferred effect result.
    AbandonedUnknown,
}

/// Build one attempt reservation for an operation in the immutable plan.
pub fn reserve_attempt(
    plan: &crate::planner::ImmutablePlan,
    operation_identity: crate::name::Identity,
    attempt_identity: crate::name::Identity,
) -> Result<AttemptReservation, crate::issue::CoreError> {
    let operation = plan
        .operation(operation_identity)
        .ok_or(crate::issue::CoreError::UnknownOperation)?;
    Ok(AttemptReservation {
        plan_identity: plan.identity(),
        operation_identity,
        idempotency_identity: operation.idempotency_identity(),
        attempt_identity,
    })
}

/// Admit dispatch only for an exact durable reservation and current plan.
pub fn admit_dispatch(
    plan: &crate::planner::ImmutablePlan,
    current: &crate::planner::CurrentFacts,
    active: AttemptReservation,
    observation: ReservationObservation,
) -> Result<DispatchIntent, crate::issue::CoreError> {
    crate::planner::check_freshness(plan, current)
        .map_err(|_| crate::issue::CoreError::StalePlan)?;
    let ReservationObservation::Durable(observed) = observation else {
        return Err(crate::issue::CoreError::ReservationMismatch);
    };
    if active != observed || active.plan_identity != plan.identity() {
        return Err(crate::issue::CoreError::ReservationMismatch);
    }
    Ok(DispatchIntent {
        plan_identity: active.plan_identity,
        operation_identity: active.operation_identity,
        idempotency_identity: active.idempotency_identity,
        attempt_identity: active.attempt_identity,
    })
}

/// Recover only an exact terminal observation for the active attempt.
#[must_use]
pub fn recover_attempt(
    reservation: AttemptReservation,
    observation: Option<TerminalObservation>,
) -> RecoveryDecision {
    match observation {
        Some(observed)
            if observed.plan_identity == reservation.plan_identity
                && observed.operation_identity == reservation.operation_identity
                && observed.attempt_identity == reservation.attempt_identity =>
        {
            RecoveryDecision::Terminal(observed.terminal)
        }
        Some(_) | None => RecoveryDecision::PendingUnobserved,
    }
}

/// Plan an acknowledged retry with a distinct attempt identity.
pub fn plan_retry(
    plan: &crate::planner::ImmutablePlan,
    current: &crate::planner::CurrentFacts,
    state: AttemptState,
    next_attempt_identity: crate::name::Identity,
    acknowledgement: DuplicateRiskAcknowledgement,
) -> Result<AttemptReservation, crate::issue::CoreError> {
    if acknowledgement != DuplicateRiskAcknowledgement::Accepted {
        return Err(crate::issue::CoreError::AcknowledgementRequired);
    }
    let AttemptState::PendingUnobserved(previous) = state else {
        return Err(crate::issue::CoreError::AttemptNotPending);
    };
    crate::planner::check_freshness(plan, current)
        .map_err(|_| crate::issue::CoreError::StalePlan)?;
    if previous.attempt_identity == next_attempt_identity {
        return Err(crate::issue::CoreError::AttemptIdentityReused);
    }
    reserve_attempt(plan, previous.operation_identity, next_attempt_identity)
}

/// Close one unknown attempt only after explicit acknowledgement.
pub fn abandon_attempt(
    state: AttemptState,
    acknowledgement: UnknownOutcomeAcknowledgement,
) -> Result<AbandonDecision, crate::issue::CoreError> {
    if acknowledgement != UnknownOutcomeAcknowledgement::Accepted {
        return Err(crate::issue::CoreError::AcknowledgementRequired);
    }
    match state {
        AttemptState::PendingUnobserved(_) => Ok(AbandonDecision::AbandonedUnknown),
        AttemptState::Terminal(_) | AttemptState::AbandonedUnknown => {
            Err(crate::issue::CoreError::AttemptNotPending)
        }
    }
}
