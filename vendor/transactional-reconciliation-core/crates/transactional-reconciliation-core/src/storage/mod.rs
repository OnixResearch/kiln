//! Persistence observation and quarantine values.

mod transition;

pub use transition::{admit_published, classify_commit, reconcile_read_back};

/// Exact expected persistence identities for one attempt reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PersistenceBinding {
    plan_identity: crate::name::Identity,
    operation_identity: crate::name::Identity,
    attempt_identity: crate::name::Identity,
    expected_predecessor: crate::name::Revision,
    predecessor_content_identity: crate::name::Identity,
    successor: crate::name::Revision,
    successor_content_identity: crate::name::Identity,
}

impl PersistenceBinding {
    /// Bind one publication intent to one exact active attempt.
    pub fn new(
        publication: crate::cas::PublicationIntent,
        reservation: crate::execution::AttemptReservation,
        predecessor_content_identity: crate::name::Identity,
    ) -> Result<Self, crate::issue::CoreError> {
        if publication.plan_identity() != reservation.plan_identity() {
            return Err(crate::issue::CoreError::PersistenceBindingMismatch);
        }
        Ok(Self {
            plan_identity: publication.plan_identity(),
            operation_identity: reservation.operation_identity(),
            attempt_identity: reservation.attempt_identity(),
            expected_predecessor: publication.expected_revision(),
            predecessor_content_identity,
            successor: publication.successor_revision(),
            successor_content_identity: publication.successor_content_identity(),
        })
    }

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

    /// Return the active attempt identity.
    #[must_use]
    pub const fn attempt_identity(&self) -> crate::name::Identity {
        self.attempt_identity
    }

    /// Return the expected predecessor revision.
    #[must_use]
    pub const fn expected_predecessor(&self) -> crate::name::Revision {
        self.expected_predecessor
    }

    /// Return the expected predecessor content identity.
    #[must_use]
    pub const fn predecessor_content_identity(&self) -> crate::name::Identity {
        self.predecessor_content_identity
    }

    /// Return the exact successor revision.
    #[must_use]
    pub const fn successor(&self) -> crate::name::Revision {
        self.successor
    }

    /// Return the exact successor content identity.
    #[must_use]
    pub const fn successor_content_identity(&self) -> crate::name::Identity {
        self.successor_content_identity
    }
}

/// A shell-supplied commit result.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitObservation {
    /// The exact reservation successor is visible.
    Applied(PersistenceBinding),
    /// The shell observed that no replacement occurred.
    NotApplied {
        /// The revision that remained current.
        current_revision: crate::name::Revision,
        /// The content identity that remained current.
        current_content_identity: crate::name::Identity,
    },
    /// The commit result cannot prove prior or successor state.
    OutcomeUnknown,
    /// The storage engine reported local structural repair.
    RepairReported,
    /// The storage engine reported corrupt state.
    Corrupt,
    /// The shell observed internally inconsistent state.
    Inconsistent,
}

/// A row observation after the consumer reopens its store.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadBackObservation {
    /// The expected predecessor row remains visible.
    Prior {
        /// The reopened predecessor revision.
        revision: crate::name::Revision,
        /// The reopened predecessor content identity.
        content_identity: crate::name::Identity,
    },
    /// A reservation-shaped successor row is visible.
    Reservation(PersistenceBinding),
    /// No row is visible.
    Missing,
    /// The row cannot be decoded or validated.
    Corrupt,
}

/// Publication knowledge remains separate from effect state.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PersistenceState {
    /// The expected predecessor remains visible.
    NotPublished,
    /// The exact reservation successor is visible.
    Published,
    /// Neither prior nor successor state is proven.
    PublicationUnknown,
    /// Visible facts conflict with the expected binding.
    Conflicting,
}

/// Why normal persistence and dispatch work is blocked.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuarantineReason {
    /// The commit outcome is uncertain.
    CommitOutcomeUnknown,
    /// The storage engine reported repair.
    RepairReported,
    /// A row is corrupt or cannot be decoded.
    Corrupt,
    /// No expected row is visible after reopen.
    Missing,
    /// Visible state conflicts with the expected binding.
    Inconsistent,
}

/// Whether normal persistence work is permitted.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuarantineStatus {
    /// The supplied observation is exact and normal work can continue.
    Clear,
    /// Normal mutation and dispatch stay blocked.
    Quarantined(QuarantineReason),
}

/// A pure request for the consumer shell to reopen and observe its store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReopenIntent {
    binding: PersistenceBinding,
}

impl ReopenIntent {
    pub(super) const fn new(binding: PersistenceBinding) -> Self {
        Self { binding }
    }

    /// Return the exact binding that read-back must reconcile.
    #[must_use]
    pub const fn binding(&self) -> PersistenceBinding {
        self.binding
    }
}

/// One deterministic persistence classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PersistenceDecision {
    binding: PersistenceBinding,
    state: PersistenceState,
    quarantine: QuarantineStatus,
    reopen_intent: Option<ReopenIntent>,
}

impl PersistenceDecision {
    pub(super) const fn new(
        binding: PersistenceBinding,
        state: PersistenceState,
        quarantine: QuarantineStatus,
        reopen_intent: Option<ReopenIntent>,
    ) -> Self {
        Self {
            binding,
            state,
            quarantine,
            reopen_intent,
        }
    }

    /// Return the exact expected binding.
    #[must_use]
    pub const fn binding(&self) -> PersistenceBinding {
        self.binding
    }

    /// Return current publication knowledge.
    #[must_use]
    pub const fn state(&self) -> PersistenceState {
        self.state
    }

    /// Return the quarantine status.
    #[must_use]
    pub const fn quarantine(&self) -> QuarantineStatus {
        self.quarantine
    }

    /// Return the reopen intent when read-back is required.
    #[must_use]
    pub const fn reopen_intent(&self) -> Option<ReopenIntent> {
        self.reopen_intent
    }
}

/// Proof that exact persistence facts permit the next dispatch decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublishedReservation {
    binding: PersistenceBinding,
}

impl PublishedReservation {
    pub(super) const fn new(binding: PersistenceBinding) -> Self {
        Self { binding }
    }

    /// Return the admitted published binding.
    #[must_use]
    pub const fn binding(&self) -> PersistenceBinding {
        self.binding
    }
}
