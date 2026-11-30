//! Application-owned revocation persistence port and explicit observations.

/// Persistence durability observed by a revocation adapter.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DurabilityObservation {
    /// Logical commit and synchronization were observed.
    Synchronized,
    /// Logical commit completed without a synchronization claim.
    CommitOnly,
    /// A commit may exist, but durability is not known.
    Unknown,
}

/// Versioned stored revocation snapshot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredSnapshot {
    version: crate::SnapshotVersion,
    snapshot: crate::RevocationSnapshot,
}

impl StoredSnapshot {
    pub(crate) const fn initial(snapshot: crate::RevocationSnapshot) -> Self {
        Self {
            version: crate::SnapshotVersion::initial(),
            snapshot,
        }
    }

    pub(crate) const fn replacement(
        version: crate::SnapshotVersion,
        snapshot: crate::RevocationSnapshot,
    ) -> Self {
        Self { version, snapshot }
    }

    /// Return the stored version.
    #[must_use]
    pub const fn version(&self) -> crate::SnapshotVersion {
        self.version
    }

    /// Return the canonical snapshot.
    #[must_use]
    pub const fn snapshot(&self) -> &crate::RevocationSnapshot {
        &self.snapshot
    }
}

/// Exact compare-and-swap snapshot plan.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompareAndSwapCommand {
    source: crate::SourceDigest,
    expected_version: Option<crate::SnapshotVersion>,
    replacement: StoredSnapshot,
}

impl CompareAndSwapCommand {
    pub(crate) fn create(snapshot: crate::RevocationSnapshot) -> Self {
        let source = snapshot.source();
        Self {
            source,
            expected_version: None,
            replacement: StoredSnapshot::initial(snapshot),
        }
    }

    pub(crate) const fn replace(
        expected_version: crate::SnapshotVersion,
        replacement: StoredSnapshot,
    ) -> Self {
        Self {
            source: replacement.snapshot().source(),
            expected_version: Some(expected_version),
            replacement,
        }
    }

    /// Return the selected source.
    #[must_use]
    pub const fn source(&self) -> crate::SourceDigest {
        self.source
    }

    /// Return the expected stored version.
    #[must_use]
    pub const fn expected_version(&self) -> Option<crate::SnapshotVersion> {
        self.expected_version
    }

    /// Return the complete replacement.
    #[must_use]
    pub const fn replacement(&self) -> &StoredSnapshot {
        &self.replacement
    }
}

/// Exact source lookup observation.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotObservation {
    /// No source snapshot exists.
    Empty,
    /// This versioned snapshot exists.
    Present(StoredSnapshot),
    /// Store did not provide a trustworthy observation.
    Unavailable,
}

/// Bounded snapshot commit classification.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CommitObservation {
    /// Exact replacement committed.
    Applied {
        /// Committed version.
        version: crate::SnapshotVersion,
        /// Explicit durability observation.
        durability: DurabilityObservation,
    },
    /// Expected version was stale and no mutation occurred.
    Stale {
        /// Current version, if present.
        observed_version: Option<crate::SnapshotVersion>,
    },
    /// Adapter cannot determine whether commit occurred.
    OutcomeUnknown,
}

/// Narrow revocation storage capability implemented by application adapters.
pub trait RevocationViewPort {
    /// Bounded adapter error type.
    type Error;

    /// Load the snapshot for one source.
    ///
    /// # Errors
    /// Returns the bounded adapter error when no trustworthy read is available.
    fn load(&self, source: crate::SourceDigest) -> Result<SnapshotObservation, Self::Error>;

    /// Apply one exact compare-and-swap command.
    ///
    /// # Errors
    /// Returns the bounded adapter error when commit classification is unavailable.
    fn compare_and_swap(
        &self,
        command: CompareAndSwapCommand,
    ) -> Result<CommitObservation, Self::Error>;
}

/// Reason an adapter stopped trusting its persistent view.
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
