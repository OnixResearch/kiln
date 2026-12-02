//! Bounded concurrent child grant limits and admission enforcement.

/// Bounded concurrent child grant limit for a single parent binding (#61, #70).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildConcurrencyLimit {
    /// Maximum simultaneous pending, active, and unresolved-unknown children.
    pub max_concurrent_children: u32,
}

impl ChildConcurrencyLimit {
    /// Construct and validate a concurrent child limit.
    ///
    /// # Errors
    /// Returns a diagnostic if zero or above [`super::MAX_CONCURRENT_CHILDREN_PER_PARENT`].
    pub fn new(max_concurrent_children: u32) -> crate::types::CoreResult<Self> {
        let limit = Self {
            max_concurrent_children,
        };
        limit.validate()?;
        Ok(limit)
    }

    /// Validate that the limit is positive and within [`super::MAX_CONCURRENT_CHILDREN_PER_PARENT`].
    ///
    /// # Errors
    /// Returns a diagnostic if the limit is out of bounds.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.max_concurrent_children == 0
            || self.max_concurrent_children
                > kiln_ci_core::authority_types::MAX_CONCURRENT_CHILDREN_PER_PARENT
        {
            return Err(crate::types::Diagnostic::new(
                "grant_child_concurrency_bound",
                "limit.max_concurrent_children",
                "child concurrency limit must be positive and bounded",
            ));
        }
        Ok(())
    }
}

/// Observed child grant slots held under one parent binding.
///
/// Unresolved `unknown_children` count toward held capacity so an unknown
/// termination cannot silently free a slot for duplicate child capacity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildConcurrencyState {
    pub active_children: u32,
    pub pending_children: u32,
    pub unknown_children: u32,
}

impl ChildConcurrencyState {
    /// Total child slots currently held (active + pending + unresolved unknown).
    #[must_use]
    pub const fn total_held(&self) -> Option<u32> {
        match self.active_children.checked_add(self.pending_children) {
            Some(sum) => sum.checked_add(self.unknown_children),
            None => None,
        }
    }

    /// Check whether one additional child slot fits within `limit`.
    ///
    /// # Errors
    /// Returns `grant_child_concurrency_bound` for an invalid limit, or
    /// `grant_child_concurrency_full` when held capacity equals or exceeds it.
    pub fn check_available(&self, limit: ChildConcurrencyLimit) -> crate::types::CoreResult<()> {
        limit.validate()?;
        let held = self.total_held().ok_or_else(|| {
            crate::types::Diagnostic::new(
                "grant_child_concurrency_full",
                "concurrency.held",
                "child grant concurrency count overflowed",
            )
        })?;
        if held >= limit.max_concurrent_children {
            return Err(crate::types::Diagnostic::new(
                "grant_child_concurrency_full",
                "concurrency.held",
                "parent grant concurrent child budget exhausted",
            ));
        }
        Ok(())
    }
}

/// Refusal returned when admitting a child grant with concurrency enforcement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChildGrantError {
    /// Lineage, attenuation, currentness, or #61 budget check failed.
    Lineage(super::vocab::LineageError),
    /// Parent grant concurrent child cap (including unknown-held slots) is full.
    ConcurrencyFull,
    /// Parent binding is revoked, released, or fenced by an unknown termination.
    ParentFenced,
}

impl From<super::vocab::LineageError> for ChildGrantError {
    fn from(error: super::vocab::LineageError) -> Self {
        Self::Lineage(error)
    }
}

impl From<super::vocab::LineageRefusal> for ChildGrantError {
    fn from(refusal: super::vocab::LineageRefusal) -> Self {
        Self::Lineage(super::vocab::LineageError::Refused(refusal))
    }
}

impl From<crate::types::Diagnostic> for ChildGrantError {
    fn from(diagnostic: crate::types::Diagnostic) -> Self {
        Self::Lineage(super::vocab::LineageError::Invalid(diagnostic))
    }
}

impl ChildGrantError {
    /// Closed redacted code for logs and `#60` explanations.
    #[must_use]
    pub fn redacted_code(&self) -> &str {
        match self {
            Self::Lineage(super::vocab::LineageError::Invalid(diagnostic)) => &diagnostic.code,
            Self::Lineage(super::vocab::LineageError::Refused(refusal)) => refusal.as_str(),
            Self::ConcurrencyFull => "concurrency_full",
            Self::ParentFenced => "parent_fenced",
        }
    }

    /// Convert to a bounded diagnostic.
    #[must_use]
    pub fn into_diagnostic(self) -> crate::types::Diagnostic {
        match self {
            Self::Lineage(super::vocab::LineageError::Invalid(diagnostic)) => diagnostic,
            Self::Lineage(super::vocab::LineageError::Refused(refusal)) => {
                crate::types::Diagnostic::new(
                    refusal.as_str(),
                    "grant.lineage",
                    "child grant refused by lineage policy",
                )
            }
            Self::ConcurrencyFull => crate::types::Diagnostic::new(
                "grant_child_concurrency_full",
                "grant.concurrency",
                "parent grant concurrent child budget exhausted",
            ),
            Self::ParentFenced => crate::types::Diagnostic::new(
                "grant_parent_fenced",
                "grant.parent",
                "parent grant is revoked or fenced",
            ),
        }
    }
}

/// Admit a child grant while enforcing parent-child attenuation, #61 budget
/// binding, and concurrent child slot availability.
///
/// # Errors
/// Returns [`ChildGrantError`] if the limit is invalid, the lineage/budget
/// checks fail, or concurrent held slots (active + pending + unknown) are full.
pub fn admit_child_with_concurrency(
    parent: &super::record::AttemptAuthorityBinding,
    request: super::policy::ChildGrantRequest,
    facts: &super::policy::DelegationFacts<'_>,
    concurrency: ChildConcurrencyState,
    limit: ChildConcurrencyLimit,
) -> core::result::Result<super::record::AdmittedGrant, ChildGrantError> {
    limit.validate()?;
    let grant = super::policy::admit_child(parent, request, facts)?;
    if concurrency.check_available(limit).is_err() {
        return Err(ChildGrantError::ConcurrencyFull);
    }
    Ok(grant)
}
