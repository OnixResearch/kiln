//! Closed protected-operation coverage matrix and consistency validation.

pub const IMPLEMENTATION_AUTHORITY_SCHEMA: &str = "kiln.implementation-authority-coverage.v2";
pub const MAX_OWNER_PATH_BYTES: usize = 256;

/// Enforcement owner for one protected operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnforcementBoundary {
    Admission,
    Campaign,
    Verification,
    Publication,
    Lifecycle,
}

impl EnforcementBoundary {
    /// Stable boundary label for redacted decisions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admission => "admission",
            Self::Campaign => "campaign",
            Self::Verification => "verification",
            Self::Publication => "publication",
            Self::Lifecycle => "lifecycle",
        }
    }
}

/// Effect class governed by the operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthorityEffect {
    Mutation,
    Publication,
    Integration,
    Lifecycle,
}

impl AuthorityEffect {
    /// Stable effect label for redacted decisions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mutation => "mutation",
            Self::Publication => "publication",
            Self::Integration => "integration",
            Self::Lifecycle => "lifecycle",
        }
    }
}

/// One reviewed coverage entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverageEntry {
    /// Protected operation.
    pub operation: kiln_ci_core::authority_types::ProtectedOperation,
    /// Basalt operation identifier.
    pub basalt_operation: &'static str,
    /// Enforcement boundary.
    pub owner: EnforcementBoundary,
    /// Reviewed repository path that owns enforcement.
    pub owner_path: &'static str,
    /// Effect class.
    pub effect: AuthorityEffect,
    /// Whether the operation binds an exact candidate.
    pub candidate_bound: bool,
}

// r[impl kiln.implementation.authority.coverage]
/// Every protected operation with its reviewed owner and binding rule.
pub const COVERAGE: [CoverageEntry; 9] = [
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire,
        basalt_operation: "claim-acquire",
        owner: EnforcementBoundary::Admission,
        owner_path: "crates/kiln-implementer/src/admission.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: false,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew,
        basalt_operation: "claim-renew",
        owner: EnforcementBoundary::Admission,
        owner_path: "crates/kiln-implementer/src/claim_dispatch.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: false,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
        basalt_operation: "dispatch",
        owner: EnforcementBoundary::Admission,
        owner_path: "crates/kiln-implementer/src/admission.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: false,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
        basalt_operation: "candidate-submit",
        owner: EnforcementBoundary::Campaign,
        owner_path: "crates/kiln-implementer/src/attempt_outcomes.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: true,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
        basalt_operation: "verification-admit",
        owner: EnforcementBoundary::Verification,
        owner_path: "crates/kiln-implementer/src/attempt_outcomes.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: true,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel,
        basalt_operation: "attempt-cancel",
        owner: EnforcementBoundary::Campaign,
        owner_path: "crates/kiln-implementer/src/attempt_outcomes.rs",
        effect: AuthorityEffect::Mutation,
        candidate_bound: false,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
        basalt_operation: "publication-publish",
        owner: EnforcementBoundary::Publication,
        owner_path: "crates/kiln-implementer/src/publication_effects.rs",
        effect: AuthorityEffect::Publication,
        candidate_bound: true,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand,
        basalt_operation: "integration-land",
        owner: EnforcementBoundary::Publication,
        owner_path: "crates/kiln-implementer/src/native_publication.rs",
        effect: AuthorityEffect::Integration,
        candidate_bound: true,
    },
    CoverageEntry {
        operation: kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete,
        basalt_operation: "lifecycle-complete",
        owner: EnforcementBoundary::Lifecycle,
        owner_path: "crates/kiln-implementer/src/native_publication.rs",
        effect: AuthorityEffect::Lifecycle,
        candidate_bound: true,
    },
];

/// Return the reviewed entry for one protected operation.
#[must_use]
pub const fn coverage(
    operation: kiln_ci_core::authority_types::ProtectedOperation,
) -> &'static CoverageEntry {
    match operation {
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire => &COVERAGE[0],
        kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew => &COVERAGE[1],
        kiln_ci_core::authority_types::ProtectedOperation::Dispatch => &COVERAGE[2],
        kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit => &COVERAGE[3],
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit => &COVERAGE[4],
        kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel => &COVERAGE[5],
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish => &COVERAGE[6],
        kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand => &COVERAGE[7],
        kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete => &COVERAGE[8],
    }
}

/// Return the reviewed entry for one protected path, or `None` when unmapped.
#[must_use]
pub fn coverage_for_path(path: &str) -> Option<&'static CoverageEntry> {
    COVERAGE.iter().find(|entry| entry.owner_path == path)
}

/// Verify that a coverage table is closed, consistent and unambiguous.
///
/// # Errors
/// Returns a diagnostic for a missing or duplicate operation, a duplicate Basalt
/// operation identifier, an empty or oversized owner path, a mismatched Basalt
/// name, or a candidate rule that disagrees with the operation.
pub fn validate_coverage(entries: &[CoverageEntry]) -> crate::types::CoreResult<()> {
    if entries.len() != kiln_ci_core::authority_types::ProtectedOperation::ALL.len() {
        return Err(crate::types::Diagnostic::new(
            "authority_coverage_incomplete",
            "coverage",
            "coverage must list every protected operation exactly once",
        ));
    }
    for (index, entry) in entries.iter().enumerate() {
        validate_entry(entry)?;
        validate_uniqueness(entry, entries.get(index.saturating_add(1)..).unwrap_or(&[]))?;
    }
    for (position, operation) in kiln_ci_core::authority_types::ProtectedOperation::ALL
        .iter()
        .enumerate()
    {
        let Some(entry) = entries.get(position) else {
            return Err(crate::types::Diagnostic::new(
                "authority_coverage_incomplete",
                "coverage.operation",
                "coverage must list every protected operation exactly once",
            ));
        };
        if entry.operation != *operation {
            return Err(crate::types::Diagnostic::new(
                "authority_coverage_order",
                "coverage.operation",
                "coverage order must match the closed operation order",
            ));
        }
    }
    Ok(())
}

fn validate_entry(entry: &CoverageEntry) -> crate::types::CoreResult<()> {
    if entry.owner_path.is_empty()
        || entry.owner_path.len() > MAX_OWNER_PATH_BYTES
        || entry.owner_path.trim() != entry.owner_path
    {
        return Err(crate::types::Diagnostic::new(
            "authority_coverage_owner",
            "coverage.owner_path",
            "owner path must be a bounded non-empty repository path",
        ));
    }
    if entry.effect != authority_effect(entry.operation) {
        return Err(crate::types::Diagnostic::new(
            "authority_coverage_effect",
            "coverage.effect",
            "effect class does not match the reviewed operation",
        ));
    }
    if entry.basalt_operation != entry.operation.basalt_operation() {
        return Err(crate::types::Diagnostic::new(
            "authority_coverage_operation",
            "coverage.basalt_operation",
            "Basalt operation does not match the protected operation",
        ));
    }
    if entry.candidate_bound != entry.operation.requires_candidate() {
        return Err(crate::types::Diagnostic::new(
            "authority_coverage_candidate",
            "coverage.candidate_bound",
            "candidate binding does not match the reviewed operation",
        ));
    }
    Ok(())
}

fn validate_uniqueness(
    entry: &CoverageEntry,
    remaining: &[CoverageEntry],
) -> crate::types::CoreResult<()> {
    for other in remaining {
        if other.operation == entry.operation {
            return Err(crate::types::Diagnostic::new(
                "authority_coverage_duplicate",
                "coverage.operation",
                "protected operation appears more than once",
            ));
        }
        if other.basalt_operation == entry.basalt_operation {
            return Err(crate::types::Diagnostic::new(
                "authority_coverage_duplicate",
                "coverage.basalt_operation",
                "Basalt operation id appears more than once",
            ));
        }
    }
    Ok(())
}

const fn authority_effect(
    operation: kiln_ci_core::authority_types::ProtectedOperation,
) -> AuthorityEffect {
    match operation {
        kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire
        | kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew
        | kiln_ci_core::authority_types::ProtectedOperation::Dispatch
        | kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit
        | kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit
        | kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel => {
            AuthorityEffect::Mutation
        }
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish => {
            AuthorityEffect::Publication
        }
        kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand => {
            AuthorityEffect::Integration
        }
        kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete => {
            AuthorityEffect::Lifecycle
        }
    }
}
