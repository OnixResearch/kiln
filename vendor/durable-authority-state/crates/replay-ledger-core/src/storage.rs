//! Application-owned replay persistence port and explicit observations.
// r[impl onix.authority_state.persistence_port]

/// Persistence durability observed by an adapter.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DurabilityObservation {
    /// The logical transaction committed and the adapter observed synchronization.
    Synchronized,
    /// The logical transaction committed without a synchronization claim.
    CommitOnly,
    /// A logical commit may exist, but durability is not known.
    Unknown,
}

/// Exact compare-and-swap write plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompareAndSwapCommand {
    slot: crate::ReplaySlotIdentity,
    expected_version: Option<crate::RecordVersion>,
    replacement: crate::ReplayRecord,
}

impl CompareAndSwapCommand {
    pub(crate) fn create(replacement: crate::ReplayRecord) -> Self {
        Self {
            slot: replacement.slot(),
            expected_version: None,
            replacement,
        }
    }

    pub(crate) fn replace(
        expected_version: crate::RecordVersion,
        replacement: crate::ReplayRecord,
    ) -> Self {
        Self {
            slot: replacement.slot(),
            expected_version: Some(expected_version),
            replacement,
        }
    }

    /// Return the target slot.
    #[must_use]
    pub const fn slot(&self) -> crate::ReplaySlotIdentity {
        self.slot
    }

    /// Return the expected current version, or absence for creation.
    #[must_use]
    pub const fn expected_version(&self) -> Option<crate::RecordVersion> {
        self.expected_version
    }

    /// Return the complete replacement record.
    #[must_use]
    pub const fn replacement(&self) -> crate::ReplayRecord {
        self.replacement
    }
}

/// Bounded commit classification.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CommitObservation {
    /// The exact replacement committed.
    Applied {
        /// Committed replacement version.
        version: crate::RecordVersion,
        /// Adapter-observed durability.
        durability: DurabilityObservation,
    },
    /// The expected version was stale and no mutation occurred.
    Stale {
        /// Current stored version, if a record exists.
        observed_version: Option<crate::RecordVersion>,
    },
    /// The adapter cannot determine whether the transaction committed.
    OutcomeUnknown,
}

/// Narrow replay storage capability implemented by application adapters.
pub trait ReplayLedgerPort {
    /// Bounded adapter error type.
    type Error;

    /// Load the exact slot observation.
    ///
    /// # Errors
    /// Returns the bounded adapter error when no trustworthy read is available.
    fn load(&self, slot: crate::ReplaySlotIdentity) -> Result<crate::SlotObservation, Self::Error>;

    /// Apply one exact compare-and-swap command transactionally.
    ///
    /// # Errors
    /// Returns the bounded adapter error when commit classification is unavailable.
    fn compare_and_swap(
        &self,
        command: CompareAndSwapCommand,
    ) -> Result<CommitObservation, Self::Error>;
}

/// Reason an adapter stopped trusting its persistent view.
///
/// The core receives no backend error values; adapters supply only this
/// bounded reason class.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineReason {
    /// A commit outcome could not be observed.
    UncertainCommit,
    /// Storage reported a repair after damage.
    RepairObserved,
    /// Stored bytes failed structural validation.
    CorruptRecord,
    /// Stored bytes did not decode as the owned type.
    DecodeFailure,
    /// Durable state contradicted an exact expectation.
    InconsistentState,
}

/// Gate over continued adapter operations after an untrusted observation.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateStatus {
    /// Normal operations are permitted.
    Open,
    /// Normal operations are rejected until explicit reopen and reconciliation.
    Quarantined(QuarantineReason),
}

impl GateStatus {
    /// Report whether normal operations remain permitted.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

/// Quarantine a gate; an already quarantined gate keeps its first reason.
#[must_use]
pub const fn quarantine_gate(current: GateStatus, reason: QuarantineReason) -> GateStatus {
    match current {
        GateStatus::Quarantined(existing) => GateStatus::Quarantined(existing),
        GateStatus::Open => GateStatus::Quarantined(reason),
    }
}

/// Coarse persistence classification over supplied observations only.
///
/// The core never inspects backend errors; adapters translate their own
/// results into [`CommitObservation`] or [`QuarantineReason`] inputs.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistenceOutcome {
    /// Exact evidence shows the mutation did not apply.
    NotApplied,
    /// The mutation reached durable state.
    Applied,
    /// The result cannot prove application or non-application.
    OutcomeUnknown,
    /// Persistent state was repaired or failed validation.
    CorruptOrRepaired,
}

/// Classify one commit observation.
#[must_use]
pub const fn classify_commit_observation(observation: CommitObservation) -> PersistenceOutcome {
    match observation {
        CommitObservation::Applied { .. } => PersistenceOutcome::Applied,
        CommitObservation::Stale { .. } => PersistenceOutcome::NotApplied,
        CommitObservation::OutcomeUnknown => PersistenceOutcome::OutcomeUnknown,
    }
}

/// Classify one quarantine reason.
#[must_use]
pub const fn classify_quarantine_reason(reason: QuarantineReason) -> PersistenceOutcome {
    match reason {
        QuarantineReason::UncertainCommit => PersistenceOutcome::OutcomeUnknown,
        QuarantineReason::RepairObserved
        | QuarantineReason::CorruptRecord
        | QuarantineReason::DecodeFailure
        | QuarantineReason::InconsistentState => PersistenceOutcome::CorruptOrRepaired,
    }
}

/// Automatic retry admission after one commit observation.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAdmission {
    /// The observation itself settles the outcome.
    Allowed,
    /// Only reconciliation of durable state may proceed before a retry.
    RequiresReconciliation,
}

/// Reject automatic retry whenever an outcome remains uncertain.
#[must_use]
pub const fn classify_retry_admission(observation: CommitObservation) -> RetryAdmission {
    match observation {
        CommitObservation::Applied { .. } | CommitObservation::Stale { .. } => {
            RetryAdmission::Allowed
        }
        CommitObservation::OutcomeUnknown => RetryAdmission::RequiresReconciliation,
    }
}

/// Exact facts binding one uncertain command to durable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconciliationFacts {
    slot: crate::ReplaySlotIdentity,
    expected_prior_version: Option<crate::RecordVersion>,
    replacement_version: crate::RecordVersion,
    replacement_identity: crate::ReplayRecordIdentity,
}

impl ReconciliationFacts {
    /// Bind facts to one exact compare-and-swap command.
    #[must_use]
    pub const fn for_command(command: &CompareAndSwapCommand) -> Self {
        Self {
            slot: command.slot(),
            expected_prior_version: command.expected_version(),
            replacement_version: command.replacement().version(),
            replacement_identity: command.replacement().identity(),
        }
    }

    /// Return the bound slot identity.
    #[must_use]
    pub const fn slot(&self) -> crate::ReplaySlotIdentity {
        self.slot
    }

    /// Return the expected current version, or absence for creation.
    #[must_use]
    pub const fn expected_prior_version(&self) -> Option<crate::RecordVersion> {
        self.expected_prior_version
    }

    /// Return the replacement version written by the uncertain command.
    #[must_use]
    pub const fn replacement_version(&self) -> crate::RecordVersion {
        self.replacement_version
    }

    /// Return the replacement record identity.
    #[must_use]
    pub const fn replacement_identity(&self) -> crate::ReplayRecordIdentity {
        self.replacement_identity
    }
}

/// Observation produced by explicitly reopening persisted storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBackObservation {
    /// The bound slot holds no decodable record.
    Absent,
    /// The bound slot holds one decoded record.
    Present(crate::ReplayRecord),
}

/// Pure classification of reopened storage against exact facts.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    /// The uncertain commit became persistent.
    AppliedBeforeUncertainty,
    /// Exact evidence shows the uncertain commit did not apply.
    NotApplied,
    /// Durable state matches neither the prior nor the replacement identity.
    Conflicted,
}

/// Bounded read-back failure class.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBackError {
    /// An observed record belongs to a different slot than the bound facts.
    SlotMismatch,
}

/// Compare reopened storage against exact slot, version, and identity facts.
///
/// Absence counts as exact non-application evidence only when the command
/// expected no prior record. A missing prior record fails closed as conflict.
///
/// # Errors
/// Returns [`ReadBackError::SlotMismatch`] when observed bytes belong to a
/// foreign slot and no trustworthy classification is possible.
pub fn classify_read_back(
    facts: &ReconciliationFacts,
    observed: &ReadBackObservation,
) -> Result<ReconciliationOutcome, ReadBackError> {
    debug_assert!(
        Some(facts.replacement_version()) != facts.expected_prior_version(),
        "replacement must differ from any expected prior version",
    );
    let record = match observed {
        ReadBackObservation::Absent => {
            return Ok(match facts.expected_prior_version() {
                None => ReconciliationOutcome::NotApplied,
                Some(_) => ReconciliationOutcome::Conflicted,
            });
        }
        ReadBackObservation::Present(record) => {
            debug_assert!(
                facts
                    .expected_prior_version()
                    .is_none_or(|prior| prior.get() <= record.version().get()),
                "reopened version regressed below the expected prior",
            );
            record
        }
    };
    if record.slot() != facts.slot() {
        return Ok(ReconciliationOutcome::Conflicted);
    }
    if record.identity() == facts.replacement_identity()
        && record.version() == facts.replacement_version()
    {
        return Ok(ReconciliationOutcome::AppliedBeforeUncertainty);
    }
    if Some(record.version()) == facts.expected_prior_version() {
        return Ok(ReconciliationOutcome::NotApplied);
    }
    Ok(ReconciliationOutcome::Conflicted)
}
