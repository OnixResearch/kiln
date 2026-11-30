//! Complete replay scope and record identities.
// r[impl onix.authority_state.replay_identity]

/// Number of bytes in every BLAKE3-backed identity.
pub const DIGEST_BYTES: usize = 32;
/// First valid authority generation.
pub const FIRST_GENERATION: u64 = 1;
/// First stored record version.
pub const INITIAL_RECORD_VERSION: u64 = 1;

const RECORD_DOMAIN: &[u8] = b"onix.replay-ledger.record.v1";
const SLOT_DOMAIN: &[u8] = b"onix.replay-ledger.slot.v1";

/// Replay identity admission failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    /// A required digest was the all-zero missing sentinel.
    MissingDigest,
    /// An authority generation was missing or zero.
    MissingGeneration,
    /// A record version was zero.
    InvalidRecordVersion,
}

macro_rules! scope_digest {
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

scope_digest!(TenantDigest, "Digest of the consumer-defined tenant scope.");
scope_digest!(ActorDigest, "Digest of the consumer-defined actor scope.");
scope_digest!(OperationProfileDigest, "Digest of the operation profile.");
scope_digest!(RequestDigest, "Digest of the exact request.");
scope_digest!(NonceDigest, "Digest of the replay nonce.");
scope_digest!(LedgerNamespaceDigest, "Digest of the ledger namespace.");
scope_digest!(AttemptIdentity, "Identity of one protected-effect attempt.");
scope_digest!(OutcomeDigest, "Digest of a bounded terminal outcome.");

/// Positive authority generation.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct AuthorityGeneration(u64);

impl AuthorityGeneration {
    /// Admit a positive generation.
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

/// Positive compare-and-swap record version.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct RecordVersion(u64);

impl RecordVersion {
    /// Return the initial stored version.
    #[must_use]
    pub const fn initial() -> Self {
        Self(INITIAL_RECORD_VERSION)
    }

    /// Admit a positive stored version.
    ///
    /// # Errors
    /// Returns [`AdmissionError::InvalidRecordVersion`] for zero.
    pub const fn new(value: u64) -> Result<Self, AdmissionError> {
        if value == 0 {
            return Err(AdmissionError::InvalidRecordVersion);
        }
        Ok(Self(value))
    }

    /// Return the stored version value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Return the next version, if the counter has capacity.
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// Full replay record identity.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct ReplayRecordIdentity([u8; DIGEST_BYTES]);

impl ReplayRecordIdentity {
    /// Return the identity bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTES] {
        &self.0
    }
}

/// Reduced lookup identity used to detect conflicting nonce reuse.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct ReplaySlotIdentity([u8; DIGEST_BYTES]);

impl ReplaySlotIdentity {
    /// Return the identity bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTES] {
        &self.0
    }
}

/// Complete admitted replay scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplayScope {
    tenant: TenantDigest,
    actor: ActorDigest,
    operation_profile: OperationProfileDigest,
    request: RequestDigest,
    nonce: NonceDigest,
    generation: AuthorityGeneration,
    namespace: LedgerNamespaceDigest,
}

/// Complete fields for one admitted replay scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayScopeInput {
    /// Tenant binding.
    pub tenant: TenantDigest,
    /// Actor binding.
    pub actor: ActorDigest,
    /// Operation-profile binding.
    pub operation_profile: OperationProfileDigest,
    /// Exact request binding.
    pub request: RequestDigest,
    /// Nonce binding.
    pub nonce: NonceDigest,
    /// Authority-generation binding.
    pub generation: AuthorityGeneration,
    /// Ledger-namespace binding.
    pub namespace: LedgerNamespaceDigest,
}

impl ReplayScope {
    /// Construct a scope from already admitted role-specific values.
    #[must_use]
    pub const fn new(input: ReplayScopeInput) -> Self {
        Self {
            tenant: input.tenant,
            actor: input.actor,
            operation_profile: input.operation_profile,
            request: input.request,
            nonce: input.nonce,
            generation: input.generation,
            namespace: input.namespace,
        }
    }

    /// Derive the complete record identity.
    #[must_use]
    #[allow(
        unknown_lints,
        concrete_construction_in_core,
        reason = "the local BLAKE3 state is a pure identity computation, not an external resource"
    )]
    pub fn record_identity(&self) -> ReplayRecordIdentity {
        let mut hasher = blake3::Hasher::new();
        hasher.update(RECORD_DOMAIN);
        self.update_common(&mut hasher);
        hasher.update(self.operation_profile.as_bytes());
        hasher.update(self.request.as_bytes());
        ReplayRecordIdentity(*hasher.finalize().as_bytes())
    }

    /// Derive the reduced slot identity used for conflict detection.
    #[must_use]
    #[allow(
        unknown_lints,
        concrete_construction_in_core,
        reason = "the local BLAKE3 state is a pure identity computation, not an external resource"
    )]
    pub fn slot_identity(&self) -> ReplaySlotIdentity {
        let mut hasher = blake3::Hasher::new();
        hasher.update(SLOT_DOMAIN);
        self.update_common(&mut hasher);
        ReplaySlotIdentity(*hasher.finalize().as_bytes())
    }

    /// Return a scope with one explicitly replaced request binding.
    #[must_use]
    pub const fn with_request(self, request: RequestDigest) -> Self {
        Self { request, ..self }
    }

    /// Return the authority generation.
    #[must_use]
    pub const fn generation(&self) -> AuthorityGeneration {
        self.generation
    }

    #[allow(
        unknown_lints,
        mutating_input_in_pure,
        reason = "the borrowed object is function-local BLAKE3 state with no external identity"
    )]
    fn update_common(&self, hasher: &mut blake3::Hasher) {
        hasher.update(self.tenant.as_bytes());
        hasher.update(self.actor.as_bytes());
        hasher.update(self.nonce.as_bytes());
        hasher.update(&self.generation.get().to_le_bytes());
        hasher.update(self.namespace.as_bytes());
    }
}
