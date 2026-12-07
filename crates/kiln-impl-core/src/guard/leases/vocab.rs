//! Attempt grant lineage constants, refusal vocabulary, and hashing helpers.

/// Contract schema of an attempt authority binding.
pub const ATTEMPT_AUTHORITY_BINDING_SCHEMA: &str = "kiln.attempt-authority-binding.v1";

const fn u8_to_usize(value: u8) -> usize {
    let mut result = 0_usize;
    let mut step = 0_u8;
    while step < value {
        result = result.saturating_add(1);
        step = step.saturating_add(1);
    }
    result
}

/// Maximum bindings in one lineage chain, root included.
pub const MAX_GRANT_LINEAGE: usize =
    u8_to_usize(kiln_ci_core::authority_types::MAX_GRANT_DEPTH) + 1;
/// Maximum disclosure routes one ceiling may name.
pub const MAX_DISCLOSURE_ROUTES: usize = 32;

pub(super) const CEILING_DOMAIN: &[u8] = b"kiln.authority-ceiling.v1";
pub(super) const BINDING_DOMAIN: &[u8] = b"kiln.attempt-authority-binding.v1";
pub(super) const INTENT_DOMAIN: &[u8] = b"kiln.attempt-authority-grant-intent.v1";
pub(super) const NO_GRANT_REF: [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES] =
    [0; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES];

pub(super) fn role_bits(
    operations: &alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
) -> u8 {
    operations.iter().fold(0, |bits, operation| {
        bits | kiln_ci_core::authority_types::GrantRole::of(*operation).bit()
    })
}

/// Closed lineage refusal reasons (`kiln.attempt-authority-binding.v1`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineageRefusal {
    /// The child names another project, drops the parent's work scope or adds a
    /// disclosure route the parent does not hold.
    WidenResource,
    /// The child requests an operation the parent does not hold.
    WidenOperation,
    /// The child names another service audience.
    WidenAudience,
    /// The child would outlive its parent, or an ancestor or ceiling expired.
    OutlivesParent,
    /// The child requests delegation depth the parent cannot grant, or the
    /// lineage exceeds [`super::MAX_GRANT_DEPTH`].
    DepthExceeded,
    /// The delegator holds no explicit delegation permission, or the parent
    /// ceiling permits no further delegation.
    DelegationNotPermitted,
    /// The child mixes roles or crosses from one role into another, such as
    /// coding into verification, publication, integration or lifecycle.
    RoleEscalation,
    /// A binding names another campaign, work, version, attempt or holder, its
    /// identity does not recompute, or its lineage chain is broken.
    ForeignLineage,
    /// No owner-confirmed #61 reservation binds the grant, or the requested
    /// reservation differs from it or from the parent's account.
    BudgetUnbound,
    /// The authority generation moved, the revocation view is older than the
    /// binding, a lineage grant is revoked, or a later fence replaced the attempt.
    StaleGeneration,
}

impl LineageRefusal {
    /// Every refusal in contract order.
    pub const ALL: [Self; 10] = [
        Self::WidenResource,
        Self::WidenOperation,
        Self::WidenAudience,
        Self::OutlivesParent,
        Self::DepthExceeded,
        Self::DelegationNotPermitted,
        Self::RoleEscalation,
        Self::ForeignLineage,
        Self::BudgetUnbound,
        Self::StaleGeneration,
    ];

    /// Stable redacted label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WidenResource => "widen_resource",
            Self::WidenOperation => "widen_operation",
            Self::WidenAudience => "widen_audience",
            Self::OutlivesParent => "outlives_parent",
            Self::DepthExceeded => "depth_exceeded",
            Self::DelegationNotPermitted => "delegation_not_permitted",
            Self::RoleEscalation => "role_escalation",
            Self::ForeignLineage => "foreign_lineage",
            Self::BudgetUnbound => "budget_unbound",
            Self::StaleGeneration => "stale_generation",
        }
    }
}

/// Why a grant was not admitted: malformed input, or a lineage refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LineageError {
    /// A requested field is missing, oversized or otherwise malformed.
    Invalid(crate::types::Diagnostic),
    /// The request is well formed but the lineage refuses it.
    Refused(LineageRefusal),
}

impl From<crate::types::Diagnostic> for LineageError {
    fn from(diagnostic: crate::types::Diagnostic) -> Self {
        Self::Invalid(diagnostic)
    }
}

impl From<LineageRefusal> for LineageError {
    fn from(refusal: LineageRefusal) -> Self {
        Self::Refused(refusal)
    }
}

pub(super) fn text_field(
    field: &str,
    value: &str,
    max_bytes: usize,
) -> crate::types::CoreResult<()> {
    if value.is_empty()
        || value.len() > max_bytes
        || !value.is_ascii()
        || value.trim() != value
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(crate::types::Diagnostic::new(
            "authority_grant_field",
            field,
            "authority grant field must be bounded non-empty trimmed ASCII",
        ));
    }
    Ok(())
}

pub(super) fn put_text(hasher: &mut blake3::Hasher, value: &str) {
    put_u64(hasher, value.len() as u64);
    hasher.update(value.as_bytes());
}

pub(super) fn put_u64(hasher: &mut blake3::Hasher, value: u64) {
    hasher.update(&value.to_be_bytes());
}

pub(super) fn put_id(hasher: &mut blake3::Hasher, value: &crate::types::ContentId) {
    put_text(hasher, value.as_str());
}

pub(super) fn put_optional_id(
    hasher: &mut blake3::Hasher,
    value: Option<&crate::types::ContentId>,
) {
    match value {
        None => {
            hasher.update(&[0]);
        }
        Some(value) => {
            hasher.update(&[1]);
            put_id(hasher, value);
        }
    }
}
