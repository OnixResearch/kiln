use alloc::string::{String, ToString};
use serde::{Deserialize, Serialize};

use crate::types::{ContentId, CoreResult, Diagnostic};

/// Digest width used by authority request and decision identities.
pub const AUTHORITY_DIGEST_BYTES: usize = 32;
/// Maximum bytes in one caller-supplied authority binding field.
pub const MAX_AUTHORITY_FIELD_BYTES: usize = 512;
/// Maximum bytes in a redacted policy or upstream decision reference.
pub const MAX_AUTHORITY_REFERENCE_BYTES: usize = 128;
/// Maximum compact-token bytes accepted by the credential profile.
pub const MAX_AUTHORITY_TOKEN_BYTES: usize = 16_384;
/// Holder-invocation nonce width.
pub const AUTHORITY_NONCE_BYTES: usize = 32;
/// Ed25519 holder-signature width.
pub const AUTHORITY_SIGNATURE_BYTES: usize = 64;

/// Contract schema of a redacted grant-issuance explanation (`#60`, `#70`).
pub const GRANT_ISSUANCE_EXPLANATION_SCHEMA: &str = "kiln.grant-issuance-explanation.v1";
/// Maximum lineage depth below a root binding. Bounds every chain walk.
pub const MAX_GRANT_DEPTH: u8 = 8;
/// Maximum concurrent child grants permitted under a single parent binding.
pub const MAX_CONCURRENT_CHILDREN_PER_PARENT: u32 = 64;
/// Maximum bytes in a redacted denial reason token.
pub const MAX_REDACTED_DENIAL_BYTES: usize = 128;
/// Hex characters in a redacted 32-byte proof reference digest.
pub const GRANT_REF_HEX_CHARS: usize = AUTHORITY_DIGEST_BYTES * 2;

/// Closed protected implementation operations, one-to-one with the reviewed
/// Basalt adapter vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProtectedOperation {
    ClaimAcquire,
    ClaimRenew,
    Dispatch,
    CandidateSubmit,
    VerificationAdmit,
    AttemptCancel,
    PublicationPublish,
    IntegrationLand,
    LifecycleComplete,
}

impl ProtectedOperation {
    /// Every protected operation in review order.
    pub const ALL: [Self; 9] = [
        Self::ClaimAcquire,
        Self::ClaimRenew,
        Self::Dispatch,
        Self::CandidateSubmit,
        Self::VerificationAdmit,
        Self::AttemptCancel,
        Self::PublicationPublish,
        Self::IntegrationLand,
        Self::LifecycleComplete,
    ];

    /// Position in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::ClaimAcquire => 0,
            Self::ClaimRenew => 1,
            Self::Dispatch => 2,
            Self::CandidateSubmit => 3,
            Self::VerificationAdmit => 4,
            Self::AttemptCancel => 5,
            Self::PublicationPublish => 6,
            Self::IntegrationLand => 7,
            Self::LifecycleComplete => 8,
        }
    }

    /// Stable Basalt operation identifier. This MUST equal the reviewed adapter's
    /// serialized operation name; the adapter and this table are reviewed together.
    #[must_use]
    pub const fn basalt_operation(self) -> &'static str {
        match self {
            Self::ClaimAcquire => "claim-acquire",
            Self::ClaimRenew => "claim-renew",
            Self::Dispatch => "dispatch",
            Self::CandidateSubmit => "candidate-submit",
            Self::VerificationAdmit => "verification-admit",
            Self::AttemptCancel => "attempt-cancel",
            Self::PublicationPublish => "publication-publish",
            Self::IntegrationLand => "integration-land",
            Self::LifecycleComplete => "lifecycle-complete",
        }
    }

    /// Whether the operation binds an exact candidate identity.
    #[must_use]
    pub const fn requires_candidate(self) -> bool {
        match self {
            Self::ClaimAcquire | Self::ClaimRenew | Self::Dispatch | Self::AttemptCancel => false,
            Self::CandidateSubmit
            | Self::VerificationAdmit
            | Self::PublicationPublish
            | Self::IntegrationLand
            | Self::LifecycleComplete => true,
        }
    }
}

/// Credential-bearing holder invocation. It has no serialization or clone surface.
pub struct AuthorityCredential {
    subject: String,
    compact_token: String,
    nonce: [u8; AUTHORITY_NONCE_BYTES],
    holder_signature: [u8; AUTHORITY_SIGNATURE_BYTES],
}

impl core::fmt::Debug for AuthorityCredential {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("AuthorityCredential")
            .field("subject", &self.subject)
            .field("token_bytes", &self.compact_token.len())
            .finish_non_exhaustive()
    }
}

impl AuthorityCredential {
    /// Retain one exact holder invocation.
    ///
    /// # Errors
    /// Returns a diagnostic for a missing or oversized subject or token, or for
    /// non-ASCII token bytes.
    pub fn new(
        subject: impl Into<String>,
        compact_token: impl Into<String>,
        nonce: [u8; AUTHORITY_NONCE_BYTES],
        holder_signature: [u8; AUTHORITY_SIGNATURE_BYTES],
    ) -> CoreResult<Self> {
        let subject = subject.into();
        let compact_token = compact_token.into();
        if !valid_authority_text(&subject) {
            return Err(Diagnostic::new(
                "authority_credential_subject",
                "subject",
                "holder subject must be bounded non-empty trimmed ASCII",
            ));
        }
        if compact_token.is_empty()
            || compact_token.len() > MAX_AUTHORITY_TOKEN_BYTES
            || !compact_token.is_ascii()
            || compact_token.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(Diagnostic::new(
                "authority_credential_token",
                "compact_token",
                "compact token must be bounded printable ASCII",
            ));
        }
        Ok(Self {
            subject,
            compact_token,
            nonce,
            holder_signature,
        })
    }

    /// Exact asserted holder subject. The adapter checks it against the token.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Compact token bytes.
    #[must_use]
    pub fn compact_token(&self) -> &str {
        &self.compact_token
    }

    /// Exact holder-invocation nonce.
    #[must_use]
    pub const fn nonce(&self) -> &[u8; AUTHORITY_NONCE_BYTES] {
        &self.nonce
    }

    /// Exact holder signature.
    #[must_use]
    pub const fn holder_signature(&self) -> &[u8; AUTHORITY_SIGNATURE_BYTES] {
        &self.holder_signature
    }
}

/// One caller-presented authority profile, selected explicitly at composition.
pub enum AuthorityProfile {
    /// No credential was selected. Every protected operation denies.
    Missing,
    /// A signed UCAN holder invocation with its exact nonce and signature.
    VerifiedUcan(AuthorityCredential),
    /// An explicitly selected local-operator compatibility profile.
    LocalOperator {
        /// Operator identity retained in the decision provenance.
        operator: String,
    },
}

impl core::fmt::Debug for AuthorityProfile {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Missing => formatter.write_str("AuthorityProfile::Missing"),
            Self::VerifiedUcan(credential) => formatter
                .debug_struct("AuthorityProfile::VerifiedUcan")
                .field("subject", &credential.subject)
                .field("token_bytes", &credential.compact_token.len())
                .finish_non_exhaustive(),
            Self::LocalOperator { operator } => formatter
                .debug_struct("AuthorityProfile::LocalOperator")
                .field("operator", operator)
                .finish(),
        }
    }
}

/// Currentness of the attempt named by an authority request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttemptCurrentness {
    /// The attempt exists and is current, or the operation precedes an attempt.
    Current,
    /// The attempt was cancelled.
    Cancelled,
    /// The attempt was superseded.
    Superseded,
    /// A later fence replaced the attempt.
    FenceReplaced,
    /// The attempt lease expired.
    LeaseExpired,
    /// Currentness could not be read. New effects fail closed.
    Unavailable,
}

impl AttemptCurrentness {
    /// Stable redacted label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
            Self::FenceReplaced => "fence-replaced",
            Self::LeaseExpired => "lease-expired",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Provenance of an allowed or denied decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthorityProvenance {
    /// No authority profile produced the decision.
    None,
    /// Verified UCAN holder invocation.
    VerifiedUcan,
    /// Explicitly selected local-operator compatibility profile.
    LocalOperator,
}

impl AuthorityProvenance {
    /// Stable redacted label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::VerifiedUcan => "verified-ucan",
            Self::LocalOperator => "local-operator",
        }
    }
}

/// Opaque admitted-session handle retained by the adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuthoritySessionId(pub u64);

#[must_use]
pub fn valid_authority_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_AUTHORITY_FIELD_BYTES
        && value.is_ascii()
        && value.trim() == value
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

/// Separated authority roles. A delegated child holds exactly one role, and no
/// child crosses into a role its parent does not hold.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrantRole {
    /// Claim, renewal, dispatch, candidate submission and cancellation.
    Coding,
    /// Independent verification admission.
    Verification,
    /// Publication, integration and lifecycle completion.
    Publication,
}

impl GrantRole {
    /// Role that owns one protected operation.
    #[must_use]
    pub const fn of(operation: ProtectedOperation) -> Self {
        match operation {
            ProtectedOperation::ClaimAcquire
            | ProtectedOperation::ClaimRenew
            | ProtectedOperation::Dispatch
            | ProtectedOperation::CandidateSubmit
            | ProtectedOperation::AttemptCancel => Self::Coding,
            ProtectedOperation::VerificationAdmit => Self::Verification,
            ProtectedOperation::PublicationPublish
            | ProtectedOperation::IntegrationLand
            | ProtectedOperation::LifecycleComplete => Self::Publication,
        }
    }

    #[must_use]
    pub const fn bit(self) -> u8 {
        match self {
            Self::Coding => 1,
            Self::Verification => 2,
            Self::Publication => 4,
        }
    }

    /// Stable redacted role label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coding => "coding",
            Self::Verification => "verification",
            Self::Publication => "publication",
        }
    }
}

/// Durable lifecycle phase of a grant issuance record for `#60` projections.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantLifecyclePhase {
    /// No grant intent exists for this work yet.
    None,
    /// Admitted grant intent persisted prior to token minting.
    Intended,
    /// Token minted and proof reference persisted.
    Issued,
    /// Proof reference durably revoked (directly or via ancestor).
    Revoked,
    /// Terminated in `Unknown`: grant fenced/revoked, slot held until resolved.
    UnknownFenced,
    /// Unknown termination independently observed; grant remains revoked, slot freed.
    UnknownResolved,
    /// Cleanly completed/settled and released.
    Released,
    /// Unissued intent abandoned before minting.
    Abandoned,
}

impl GrantLifecyclePhase {
    /// Stable redacted label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Intended => "intended",
            Self::Issued => "issued",
            Self::Revoked => "revoked",
            Self::UnknownFenced => "unknown_fenced",
            Self::UnknownResolved => "unknown_resolved",
            Self::Released => "released",
            Self::Abandoned => "abandoned",
        }
    }

    /// Whether this phase blocks new dispatch or issuance.
    #[must_use]
    pub const fn is_blocking(self) -> bool {
        matches!(
            self,
            Self::Revoked | Self::UnknownFenced | Self::UnknownResolved | Self::Abandoned
        )
    }
}

/// Redacted, non-credential grant-issuance and authority status (`#60`, `#70`).
///
/// Carries only content identities, proof reference digests (never tokens),
/// bounded enum/count fields, and strictly validated closed denial tokens.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactedGrantExplanation {
    pub schema: String,
    pub work_version: ContentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<ContentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<ContentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_binding: Option<ContentId>,
    /// 64-char lowercase hex BLAKE3 digest of the proof reference, never token bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_ref_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<GrantRole>,
    pub authority_generation: u64,
    pub revocation_generation: u64,
    pub phase: GrantLifecyclePhase,
    /// Closed redacted denial token, never free text, paths, or secret material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denial_reason: Option<String>,
    pub active_children: u32,
    pub pending_children: u32,
    pub unknown_children: u32,
    pub max_concurrent_children: u32,
}

impl RedactedGrantExplanation {
    /// Validate that all identifiers, digests, and denial tokens are strictly redacted.
    ///
    /// # Errors
    /// Returns a diagnostic if the schema, identities, hex digest, depth, or
    /// denial token contain non-redacted, oversized, path-like, or secret-like content.
    pub fn validate(&self) -> CoreResult<()> {
        if self.schema != GRANT_ISSUANCE_EXPLANATION_SCHEMA {
            return Err(Diagnostic::new(
                "grant_explanation_schema",
                "explanation.schema",
                "unsupported grant explanation schema",
            ));
        }
        self.work_version.validate()?;
        for id in [&self.attempt, &self.intent, &self.parent_binding]
            .into_iter()
            .flatten()
        {
            id.validate()?;
        }
        if let Some(digest) = &self.grant_ref_digest
            && (digest.len() != GRANT_REF_HEX_CHARS
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
        {
            return Err(Diagnostic::new(
                "grant_explanation_digest",
                "explanation.grant_ref_digest",
                "grant reference digest must be 64 lowercase hex chars",
            ));
        }
        if let Some(depth) = self.depth
            && depth > MAX_GRANT_DEPTH
        {
            return Err(Diagnostic::new(
                "grant_explanation_depth",
                "explanation.depth",
                "grant depth exceeds lineage bound",
            ));
        }
        if let Some(reason) = &self.denial_reason
            && !is_redacted_token(reason)
        {
            return Err(Diagnostic::new(
                "grant_explanation_redaction",
                "explanation.denial_reason",
                "denial reason must be a bounded redacted token without paths or secrets",
            ));
        }
        if self.max_concurrent_children > MAX_CONCURRENT_CHILDREN_PER_PARENT {
            return Err(Diagnostic::new(
                "grant_explanation_bound",
                "explanation.max_concurrent_children",
                "max concurrent children exceeds bound",
            ));
        }
        Ok(())
    }
}

/// Whether `value` is a safe redacted identifier/reason token: bounded ASCII
/// of `[a-zA-Z0-9_-.:]` with no `..`, whitespace, slashes, `=`, or token delimiters.
#[must_use]
pub fn is_redacted_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REDACTED_DENIAL_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        && !value.contains("..")
}

/// Format a 32-byte proof reference digest into 64 lowercase hex characters.
#[must_use]
pub fn format_grant_ref_digest(grant_ref: &[u8; AUTHORITY_DIGEST_BYTES]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(GRANT_REF_HEX_CHARS);
    for &byte in grant_ref {
        if let Some(&hi) = HEX.get(usize::from(byte >> 4)) {
            out.push(char::from(hi));
        }
        if let Some(&lo) = HEX.get(usize::from(byte & 0x0f)) {
            out.push(char::from(lo));
        }
    }
    out
}

/// Map an internal error or diagnostic string into a safe redacted token.
///
/// Never echoes file paths, tokens, URLs, or free-form messages; extracts a
/// closed/safe code prefix if present, otherwise returns `"denied"`.
#[must_use]
pub fn sanitize_redacted_denial_code(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("authority:") {
        let code = rest
            .trim()
            .split(|ch: char| ch.is_ascii_whitespace() || ch == '(')
            .next()
            .unwrap_or_default();
        if is_redacted_token(code) {
            return code.to_string();
        }
        return "authority_denied".to_string();
    }
    let prefix = trimmed
        .split([':', ' '])
        .next()
        .unwrap_or_default()
        .trim();
    if is_redacted_token(prefix) {
        prefix.to_string()
    } else {
        "denied".to_string()
    }
}
