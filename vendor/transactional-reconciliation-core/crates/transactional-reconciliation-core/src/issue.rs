//! Shared deterministic errors.

/// A deterministic rejection from the reconciliation core.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoreError {
    /// A supplied identity is the all-zero value.
    ZeroIdentity,
    /// A supplied bound is zero.
    ZeroBound,
    /// The caller supplied no operation.
    EmptyPlan,
    /// The number of operations exceeds the declared bound.
    OperationLimitExceeded,
    /// The number of prerequisites exceeds the declared bound.
    PrerequisiteLimitExceeded,
    /// Two normalized operations have the same idempotency identity.
    DuplicateOperation,
    /// The requested operation is absent from the plan.
    UnknownOperation,
    /// Revision arithmetic overflowed.
    RevisionOverflow,
    /// A collection length cannot fit the canonical framing width.
    FramingOverflow,
    /// Current facts do not match the immutable plan.
    StalePlan,
    /// The durable reservation does not match the active attempt.
    ReservationMismatch,
    /// A retry reused the prior attempt identity.
    AttemptIdentityReused,
    /// The requested transition requires an explicit acknowledgement.
    AcknowledgementRequired,
    /// A terminal or abandoned attempt cannot retry or abandon again.
    AttemptNotPending,
    /// Publication and reservation identities do not form one binding.
    PersistenceBindingMismatch,
    /// Dispatch admission requires observed publication.
    PersistenceNotPublished,
    /// The selected persistence decision remains quarantined.
    PersistenceQuarantined,
    /// Read-back reconciliation requires a quarantined decision.
    PersistenceNotQuarantined,
}
