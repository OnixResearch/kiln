//! Source-bound canonical revocation snapshots.
// r[impl onix.authority_state.revocation_snapshot]

extern crate alloc;

/// Number of bytes in each BLAKE3-backed identity.
pub const DIGEST_BYTES: usize = 32;
/// First valid generation.
pub const FIRST_GENERATION: u64 = 1;
/// First stored snapshot version.
pub const INITIAL_SNAPSHOT_VERSION: u64 = 1;

/// Snapshot admission failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    /// A required digest was all zero.
    MissingDigest,
    /// Source was absent.
    MissingSource,
    /// Generation was absent or zero.
    MissingGeneration,
    /// Effective time follows expiry.
    ContradictoryInterval,
    /// Entry inventory exceeded its supplied bound.
    InventoryTooLarge,
    /// Canonical input contained a duplicate entry.
    DuplicateEntry,
    /// Snapshot version was zero.
    InvalidSnapshotVersion,
}

macro_rules! role_digest {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            serde::Serialize,
            serde::Deserialize,
        )]
        pub struct $name([u8; DIGEST_BYTES]);

        impl $name {
            #[doc = "Admit a nonzero digest."]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = "Returns `AdmissionError::MissingDigest` for an all-zero value."]
            pub fn new(bytes: [u8; DIGEST_BYTES]) -> Result<Self, AdmissionError> {
                if bytes.iter().all(|byte| *byte == 0) {
                    return Err(AdmissionError::MissingDigest);
                }
                Ok(Self(bytes))
            }

            #[doc = "Return the fixed-width digest bytes."]
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTES] {
                &self.0
            }
        }
    };
}

role_digest!(
    SourceDigest,
    "Digest of the caller-selected revocation source."
);
role_digest!(
    RevocationEntryDigest,
    "Digest of one canonical revoked identifier."
);

/// Positive source generation.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SourceGeneration(u64);

impl SourceGeneration {
    /// Admit a positive source generation.
    ///
    /// # Errors
    /// Returns [`AdmissionError::MissingGeneration`] for zero.
    pub const fn new(value: u64) -> Result<Self, AdmissionError> {
        if value < FIRST_GENERATION {
            return Err(AdmissionError::MissingGeneration);
        }
        Ok(Self(value))
    }

    /// Return the generation value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Positive compare-and-swap snapshot version.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotVersion(u64);

impl SnapshotVersion {
    /// Return the first version.
    #[must_use]
    pub const fn initial() -> Self {
        Self(INITIAL_SNAPSHOT_VERSION)
    }

    /// Admit a positive version.
    ///
    /// # Errors
    /// Returns [`AdmissionError::InvalidSnapshotVersion`] for zero.
    pub const fn new(value: u64) -> Result<Self, AdmissionError> {
        if value == 0 {
            return Err(AdmissionError::InvalidSnapshotVersion);
        }
        Ok(Self(value))
    }

    /// Return the version value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Return the next version if the counter has capacity.
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// Caller-supplied Unix time in whole seconds.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct UnixTime(u64);

impl UnixTime {
    /// Construct an explicit time observation.
    #[must_use]
    pub const fn from_seconds(seconds: u64) -> Self {
        Self(seconds)
    }

    /// Return whole seconds.
    #[must_use]
    pub const fn as_seconds(self) -> u64 {
        self.0
    }
}

/// Snapshot completeness observation supplied by the caller.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CompletenessObservation {
    /// The caller reports a complete source snapshot.
    Complete,
    /// The caller reports only a partial source snapshot.
    Partial,
}

/// Authenticity observation supplied by a consumer-owned verifier.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AuthenticityObservation {
    /// The consumer reports successful verification.
    Verified,
    /// No successful authenticity observation is available.
    Unverified,
    /// The consumer reports failed verification.
    Rejected,
}

/// Positive bound for canonical entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryLimit(u32);

impl EntryLimit {
    /// Admit a positive entry bound.
    ///
    /// # Errors
    /// Returns [`AdmissionError::InventoryTooLarge`] for zero.
    pub const fn new(value: u32) -> Result<Self, AdmissionError> {
        if value == 0 {
            return Err(AdmissionError::InventoryTooLarge);
        }
        Ok(Self(value))
    }

    const fn get(self) -> u32 {
        self.0
    }
}

/// Untrusted snapshot fields before complete admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInput {
    /// Required caller-selected source.
    pub source: Option<SourceDigest>,
    /// Required positive generation.
    pub generation: Option<SourceGeneration>,
    /// Time at which the caller observed the source.
    pub observed_at: UnixTime,
    /// First effective time.
    pub effective_from: UnixTime,
    /// Last effective time.
    pub expires_at: UnixTime,
    /// Caller-supplied completeness observation.
    pub completeness: CompletenessObservation,
    /// Caller-supplied authenticity observation.
    pub authenticity: AuthenticityObservation,
    /// Revoked identifier digests.
    pub entries: alloc::vec::Vec<RevocationEntryDigest>,
    /// Explicit entry bound.
    pub entry_limit: EntryLimit,
}

/// Canonical snapshot identity.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotIdentity([u8; DIGEST_BYTES]);

impl SnapshotIdentity {
    pub(super) const fn from_hash(bytes: [u8; DIGEST_BYTES]) -> Self {
        Self(bytes)
    }

    /// Return the identity bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTES] {
        &self.0
    }
}

/// Complete canonical source-bound snapshot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevocationSnapshot {
    source: SourceDigest,
    generation: SourceGeneration,
    observed_at: UnixTime,
    effective_from: UnixTime,
    expires_at: UnixTime,
    completeness: CompletenessObservation,
    authenticity: AuthenticityObservation,
    entries: alloc::vec::Vec<RevocationEntryDigest>,
    identity: SnapshotIdentity,
}

impl RevocationSnapshot {
    /// Admit and canonicalize a complete snapshot envelope.
    ///
    /// # Errors
    /// Returns [`AdmissionError`] for missing fields, invalid intervals, duplicates, or excess entries.
    pub fn admit(input: SnapshotInput) -> Result<Self, AdmissionError> {
        let source = input.source.ok_or(AdmissionError::MissingSource)?;
        let generation = input.generation.ok_or(AdmissionError::MissingGeneration)?;
        if input.effective_from > input.expires_at {
            return Err(AdmissionError::ContradictoryInterval);
        }
        let count =
            u32::try_from(input.entries.len()).map_err(|_| AdmissionError::InventoryTooLarge)?;
        if count > input.entry_limit.get() {
            return Err(AdmissionError::InventoryTooLarge);
        }
        let mut entries = input.entries;
        entries.sort_unstable();
        if entries.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(AdmissionError::DuplicateEntry);
        }
        let identity = crate::digest::derive(&crate::digest::Fields {
            source,
            generation,
            observed_at: input.observed_at,
            effective_from: input.effective_from,
            expires_at: input.expires_at,
            completeness: input.completeness,
            authenticity: input.authenticity,
            entries: &entries,
        })?;
        Ok(Self {
            source,
            generation,
            observed_at: input.observed_at,
            effective_from: input.effective_from,
            expires_at: input.expires_at,
            completeness: input.completeness,
            authenticity: input.authenticity,
            entries,
            identity,
        })
    }

    /// Return the source digest.
    #[must_use]
    pub const fn source(&self) -> SourceDigest {
        self.source
    }

    /// Return the source generation.
    #[must_use]
    pub const fn generation(&self) -> SourceGeneration {
        self.generation
    }

    /// Return observation time.
    #[must_use]
    pub const fn observed_at(&self) -> UnixTime {
        self.observed_at
    }

    /// Return first effective time.
    #[must_use]
    pub const fn effective_from(&self) -> UnixTime {
        self.effective_from
    }

    /// Return expiry time.
    #[must_use]
    pub const fn expires_at(&self) -> UnixTime {
        self.expires_at
    }

    /// Return completeness observation.
    #[must_use]
    pub const fn completeness(&self) -> CompletenessObservation {
        self.completeness
    }

    /// Return authenticity observation.
    #[must_use]
    pub const fn authenticity(&self) -> AuthenticityObservation {
        self.authenticity
    }

    /// Return canonical entries.
    #[must_use]
    pub fn entries(&self) -> &[RevocationEntryDigest] {
        &self.entries
    }

    /// Return canonical snapshot identity.
    #[must_use]
    pub const fn identity(&self) -> SnapshotIdentity {
        self.identity
    }
}
