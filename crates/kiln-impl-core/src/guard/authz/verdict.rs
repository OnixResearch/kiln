//! Redacted authority decisions and the provider-neutral authority port.

use alloc::string::ToString;

/// Closed decision reason. `Allowed` is the only admitting reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthorityDenialReason {
    /// The exact request passed every check.
    Allowed,
    /// No authority profile was selected.
    MissingEvidence,
    /// A caller supplied a role label or other non-credential.
    RoleOnly,
    /// The local-operator profile was used but not selected.
    LocalOperatorNotSelected,
    /// The local-operator identity differs from the selected operator.
    PrincipalMismatch,
    /// Projection-enabled routes refuse the local-operator profile.
    ProjectionRequiresOperator,
    /// The verified adapter has no configured verifier services.
    VerifierUnavailable,
    /// The credential was malformed, unsigned or otherwise denied upstream.
    CredentialDenied,
    /// A bound field differs from the admitted session.
    BindingMismatch,
    /// Currentness is cancelled, superseded, replaced, expired or unavailable.
    AttemptNotCurrent,
    /// The session is absent or already closed.
    SessionNotFound,
    /// Revalidation failed.
    RevalidationDenied,
    /// Request fields are invalid.
    RequestInvalid,
    /// A bounded decision log or session cache limit was exceeded.
    LimitExceeded,
}

impl AuthorityDenialReason {
    /// Stable redacted label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::MissingEvidence => "missing-evidence",
            Self::RoleOnly => "role-only",
            Self::LocalOperatorNotSelected => "local-operator-not-selected",
            Self::PrincipalMismatch => "principal-mismatch",
            Self::ProjectionRequiresOperator => "projection-requires-operator",
            Self::VerifierUnavailable => "verifier-unavailable",
            Self::CredentialDenied => "credential-denied",
            Self::BindingMismatch => "binding-mismatch",
            Self::AttemptNotCurrent => "attempt-not-current",
            Self::SessionNotFound => "session-not-found",
            Self::RevalidationDenied => "revalidation-denied",
            Self::RequestInvalid => "request-invalid",
            Self::LimitExceeded => "limit-exceeded",
        }
    }
}

/// Parameters for constructing an allowed [`AuthorityDecision`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllowedDecisionInput {
    /// Live session handle.
    pub session: kiln_ci_core::authority_types::AuthoritySessionId,
    /// Decision provenance.
    pub provenance: kiln_ci_core::authority_types::AuthorityProvenance,
    /// Redacted principal or local operator.
    pub principal: alloc::string::String,
    /// Deployment audience.
    pub audience: alloc::string::String,
    /// Authority generation.
    pub generation: u64,
    /// Reviewed policy artifact reference.
    pub policy_ref: alloc::string::String,
    /// Upstream redacted receipt reference.
    pub upstream_decision: alloc::string::String,
}

// r[impl kiln.implementation.authority.enforcement.scenario.replay]
/// Bounded, redacted authority decision. It contains no capability material.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityDecision {
    /// Decision schema.
    pub schema: alloc::string::String,
    /// Whether the exact request was admitted.
    pub allowed: bool,
    /// Protected operation.
    pub operation: kiln_ci_core::authority_types::ProtectedOperation,
    /// Enforcement boundary.
    pub boundary: super::matrix::EnforcementBoundary,
    /// Effect class.
    pub effect: super::matrix::AuthorityEffect,
    /// Decision provenance.
    pub provenance: kiln_ci_core::authority_types::AuthorityProvenance,
    /// Redacted principal or local operator.
    pub principal: alloc::string::String,
    /// Deployment audience.
    pub audience: alloc::string::String,
    /// Authority generation.
    pub generation: u64,
    /// Reviewed policy artifact reference.
    pub policy_ref: alloc::string::String,
    /// Upstream redacted receipt reference.
    pub upstream_decision: alloc::string::String,
    /// BLAKE3 identity of the exact request.
    pub request_identity: alloc::string::String,
    /// Admitted-session handle, present only when allowed.
    pub session: Option<kiln_ci_core::authority_types::AuthoritySessionId>,
    /// Closed reason.
    pub reason: AuthorityDenialReason,
}

impl AuthorityDecision {
    /// Build an allowed decision for one exact request and live session.
    #[must_use]
    pub fn allowed(
        request: &super::envelope::AuthorityRequest,
        input: AllowedDecisionInput,
    ) -> Self {
        let entry = super::matrix::coverage(request.operation);
        Self {
            schema: super::envelope::IMPLEMENTATION_AUTHORITY_DECISION_SCHEMA.into(),
            allowed: true,
            operation: request.operation,
            boundary: entry.owner,
            effect: entry.effect,
            provenance: input.provenance,
            principal: input.principal,
            audience: input.audience,
            generation: input.generation,
            policy_ref: input.policy_ref,
            upstream_decision: input.upstream_decision,
            request_identity: request.digest_hex(),
            session: Some(input.session),
            reason: AuthorityDenialReason::Allowed,
        }
    }

    /// Build a denied decision for one request without any credential material.
    #[must_use]
    pub fn deny(
        request: &super::envelope::AuthorityRequest,
        reason: AuthorityDenialReason,
    ) -> Self {
        let entry = super::matrix::coverage(request.operation);
        Self {
            schema: super::envelope::IMPLEMENTATION_AUTHORITY_DECISION_SCHEMA.into(),
            allowed: false,
            operation: request.operation,
            boundary: entry.owner,
            effect: entry.effect,
            provenance: kiln_ci_core::authority_types::AuthorityProvenance::None,
            principal: alloc::string::String::new(),
            audience: alloc::string::String::new(),
            generation: 0,
            policy_ref: alloc::string::String::new(),
            upstream_decision: alloc::string::String::new(),
            request_identity: request.digest_hex(),
            session: None,
            reason,
        }
    }

    /// Canonical BLAKE3 identity of the decision.
    #[must_use]
    pub fn digest_hex(&self) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(self.schema.as_bytes());
        hasher.update(&[u8::from(self.allowed)]);
        super::envelope::hash_authority_text(&mut hasher, self.operation.basalt_operation());
        super::envelope::hash_authority_text(&mut hasher, self.boundary.as_str());
        super::envelope::hash_authority_text(&mut hasher, self.effect.as_str());
        super::envelope::hash_authority_text(&mut hasher, self.provenance.as_str());
        super::envelope::hash_authority_text(&mut hasher, &self.principal);
        super::envelope::hash_authority_text(&mut hasher, &self.audience);
        hasher.update(&self.generation.to_be_bytes());
        super::envelope::hash_authority_text(&mut hasher, &self.policy_ref);
        super::envelope::hash_authority_text(&mut hasher, &self.upstream_decision);
        super::envelope::hash_authority_text(&mut hasher, &self.request_identity);
        super::envelope::hash_authority_text(&mut hasher, self.reason.as_str());
        hasher.finalize().to_hex().to_string()
    }
}

// r[impl kiln.implementation.authority.enforcement]
/// Provider-neutral protected-authority port.
///
/// The adapter owns live sessions; the shell owns current work, attempt and
/// fence facts. Neither a request, a decision nor a receipt can be replayed as
/// authority.
#[allow(clippy::result_large_err)]
pub trait ProtectedAuthority {
    /// Verify one exact request and retain a live session when allowed.
    ///
    /// # Errors
    /// Returns the redacted denial decision before any effect.
    fn admit(
        &mut self,
        request: &super::envelope::AuthorityRequest,
        profile: &kiln_ci_core::authority_types::AuthorityProfile,
        currentness: kiln_ci_core::authority_types::AttemptCurrentness,
        now_unix_s: u64,
    ) -> core::result::Result<AuthorityDecision, AuthorityDecision>;

    /// Recheck one live session without consuming replay again.
    ///
    /// # Errors
    /// Returns the redacted denial decision before the next effect.
    fn revalidate(
        &mut self,
        session: kiln_ci_core::authority_types::AuthoritySessionId,
        request: &super::envelope::AuthorityRequest,
        currentness: kiln_ci_core::authority_types::AttemptCurrentness,
        now_unix_s: u64,
    ) -> core::result::Result<(), AuthorityDecision>;

    /// Discard one live session.
    fn close(&mut self, session: kiln_ci_core::authority_types::AuthoritySessionId);

    /// Bounded redacted decision log.
    fn decisions(&self) -> &[AuthorityDecision];
}
