//! Authority payload digests, requests, and holder invocation signers.

use alloc::string::ToString;

/// Domain of the canonical protected-payload digest.
pub const IMPLEMENTATION_AUTHORITY_PAYLOAD_SCHEMA: &str =
    "kiln.implementation-authority-payload.v2";
/// Incarnation label before the attempt's first transport launch is recorded.
pub const PRE_LAUNCH_INCARNATION: &str = "pre-launch";
/// Domain of a worker incarnation identity.
pub const INCARNATION_SCHEMA: &str = "kiln.implementation-incarnation.v1";

/// BLAKE3 identity of one recorded transport launch: the worker incarnation
/// bound into [`payload_digest_v2`]. Receivers recompute it from the launch.
///
/// # Errors
/// Returns the content-identity diagnostic; it does not occur for a BLAKE3 digest.
pub fn incarnation_identity(
    launch: &crate::TransportLaunch,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(INCARNATION_SCHEMA.as_bytes());
    hash_authority_text(&mut hasher, &launch.lattice_program);
    hash_authority_text(&mut hasher, launch.executable_blake3.as_str());
    hash_authority_text(&mut hasher, &launch.state_directory);
    crate::types::ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
}

/// Expected-target label for operations that change no remote target.
pub const NO_EXPECTED_TARGET: &str = "none";

// r[impl kiln.implementation.authority.payload]
/// Canonical digest of one protected payload.
///
/// The digest binds the operation, the worker incarnation (the attempt's
/// recorded transport launch, or [`PRE_LAUNCH_INCARNATION`]), the stable
/// effect identity, the expected remote target state and the exact payload
/// parts. Every field is length-framed; the receiving owner recomputes it from
/// its own facts. A fresh invocation of the same effect reuses the effect
/// identity; only its holder nonce differs.
#[must_use]
pub fn payload_digest_v2(
    operation: kiln_ci_core::authority_types::ProtectedOperation,
    incarnation: Option<&crate::types::ContentId>,
    effect: &str,
    expected_target: &str,
    parts: &[&str],
) -> [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(IMPLEMENTATION_AUTHORITY_PAYLOAD_SCHEMA.as_bytes());
    hash_authority_text(&mut hasher, operation.basalt_operation());
    hash_authority_text(
        &mut hasher,
        incarnation.map_or(PRE_LAUNCH_INCARNATION, crate::types::ContentId::as_str),
    );
    hash_authority_text(&mut hasher, effect);
    hash_authority_text(&mut hasher, expected_target);
    hasher.update(&(parts.len() as u64).to_be_bytes());
    for part in parts {
        hash_authority_text(&mut hasher, part);
    }
    *hasher.finalize().as_bytes()
}

/// Maximum retained redacted decisions.
pub const MAX_AUTHORITY_DECISIONS: usize = 256;
/// Redacted decision schema version.
pub const IMPLEMENTATION_AUTHORITY_DECISION_SCHEMA: &str =
    "kiln.implementation-authority-decision.v1";

// r[impl kiln.implementation.authority.binding]
/// One exact protected-operation request built from trusted owner facts.
///
/// The deployment audience, authority generation and expected holder are
/// supplied by the verified adapter, never by this caller-supplied structure.
/// Every field here is length-framed into the signed resource.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityRequest {
    /// Protected operation.
    pub operation: kiln_ci_core::authority_types::ProtectedOperation,
    /// Project identity.
    pub project: alloc::string::String,
    /// Work identity.
    pub work: alloc::string::String,
    /// Work version.
    pub work_version: u64,
    /// Attempt identity, or the work identity before an attempt exists.
    pub attempt: alloc::string::String,
    /// Attempt fence; zero only before an attempt exists.
    pub fence: u64,
    /// Digest of the exact payload the effect intends to execute.
    pub request_digest: [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    /// Canonical target.
    pub target: alloc::string::String,
    /// Exact candidate digest, or zero when the operation binds none.
    pub candidate: [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
}

impl AuthorityRequest {
    /// Validate field bounds and the operation's candidate rule.
    ///
    /// # Errors
    /// Returns a diagnostic for a missing or oversized field, non-ASCII or
    /// control bytes, an invalid work version, or a candidate that is present
    /// when the operation binds none or absent when it binds one.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        for (field, value) in [
            ("project", self.project.as_str()),
            ("work", self.work.as_str()),
            ("attempt", self.attempt.as_str()),
            ("target", self.target.as_str()),
        ] {
            if !kiln_ci_core::authority_types::valid_authority_text(value) {
                return Err(crate::types::Diagnostic::new(
                    "authority_request_field",
                    field,
                    "authority binding field must be bounded non-empty trimmed ASCII",
                ));
            }
        }
        if self.work_version == 0 {
            return Err(crate::types::Diagnostic::new(
                "authority_request_version",
                "work_version",
                "authority request requires a non-zero work version",
            ));
        }
        let has_candidate =
            self.candidate != [0; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES];
        if self.operation.requires_candidate() != has_candidate {
            return Err(crate::types::Diagnostic::new(
                "authority_request_candidate",
                "candidate",
                "candidate presence must match the reviewed operation rule",
            ));
        }
        Ok(())
    }

    /// Canonical BLAKE3 identity of this request.
    ///
    /// # Errors
    /// Returns the validation diagnostic before hashing.
    pub fn identity(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        self.validate()?;
        crate::types::ContentId::from_blake3_hex(self.digest_hex())
    }

    /// Canonical BLAKE3 hex digest. Invalid requests still produce a stable
    /// redacted reference for denial decisions.
    #[must_use]
    pub fn digest_hex(&self) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.implementation-authority-request.v1");
        hash_authority_text(&mut hasher, self.operation.basalt_operation());
        hash_authority_text(&mut hasher, &self.project);
        hash_authority_text(&mut hasher, &self.work);
        hasher.update(&self.work_version.to_be_bytes());
        hash_authority_text(&mut hasher, &self.attempt);
        hasher.update(&self.fence.to_be_bytes());
        hasher.update(&self.request_digest);
        hash_authority_text(&mut hasher, &self.target);
        hasher.update(&self.candidate);
        hasher.finalize().to_hex().to_string()
    }
}

// r[impl kiln.implementation.authority.selection]
/// Shell port that signs one exact request as the holder of the request's
/// role ([`GrantRole::of`](crate::guard::leases::GrantRole::of)).
///
/// Each call produces a single-use holder invocation with a fresh nonce over
/// the exact canonical request. Role keys stay inside the implementation;
/// a key for one role cannot sign another role's operations.
pub trait HolderInvocationSigner {
    /// Sign one exact request.
    ///
    /// # Errors
    /// Returns a diagnostic when the role has no key or grant, or signing fails.
    fn sign(
        &self,
        request: &AuthorityRequest,
    ) -> crate::types::CoreResult<kiln_ci_core::authority_types::AuthorityCredential>;

    /// Whether this process loaded the holder key of `role`. An entry point
    /// loads only the roles its own protected operations need.
    fn holds(&self, role: crate::guard::leases::GrantRole) -> bool;
}

/// Authority profile selected once at composition for every protected
/// operation of one owner.
pub enum AuthoritySelection {
    /// No profile was selected. Every protected operation denies.
    Absent,
    /// The explicit local-operator compatibility profile.
    LocalOperator {
        /// Selected operator identity.
        operator: alloc::string::String,
    },
    /// The verified UCAN profile. Every request is signed afresh.
    Verified(alloc::boxed::Box<dyn HolderInvocationSigner>),
}

impl AuthoritySelection {
    /// The presented profile for one exact request. A signer failure presents
    /// no evidence, so the request denies as missing authority.
    #[must_use]
    pub fn profile_for(
        &self,
        request: &AuthorityRequest,
    ) -> kiln_ci_core::authority_types::AuthorityProfile {
        match self {
            Self::Absent => kiln_ci_core::authority_types::AuthorityProfile::Missing,
            Self::LocalOperator { operator } => {
                kiln_ci_core::authority_types::AuthorityProfile::LocalOperator {
                    operator: operator.clone(),
                }
            }
            Self::Verified(signer) => signer.sign(request).map_or(
                kiln_ci_core::authority_types::AuthorityProfile::Missing,
                kiln_ci_core::authority_types::AuthorityProfile::VerifiedUcan,
            ),
        }
    }

    // r[impl kiln.implementation.authority.selection.scenario.scoped]
    /// Whether this selection can present evidence for `operation` at all:
    /// the verified profile only for the holder roles this entry point
    /// loaded. The absent and local-operator profiles load no holder key.
    #[must_use]
    pub fn holds(&self, operation: kiln_ci_core::authority_types::ProtectedOperation) -> bool {
        match self {
            Self::Absent | Self::LocalOperator { .. } => true,
            Self::Verified(signer) => signer.holds(crate::guard::leases::GrantRole::of(operation)),
        }
    }

    /// Stable redacted profile label.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::LocalOperator { .. } => "local-operator",
            Self::Verified(_) => "verified-ucan",
        }
    }
}

impl core::fmt::Debug for AuthoritySelection {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::LocalOperator { operator } => formatter
                .debug_struct("AuthoritySelection::LocalOperator")
                .field("operator", operator)
                .finish(),
            Self::Absent | Self::Verified(_) => formatter.write_str(self.label()),
        }
    }
}

pub(super) fn hash_authority_text(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_be_bytes());
    hasher.update(value.as_bytes());
}
