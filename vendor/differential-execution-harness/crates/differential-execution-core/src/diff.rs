//! Deterministic pairwise comparison and explicit oracle classification.

// r[impl onix.differential_harness.pairwise_comparison]
// r[impl onix.differential_harness.no_implicit_oracle]
// r[impl onix.differential_harness.two_backend_gate]
/// The first normalized surface that diverged.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum MismatchSurface {
    /// Canonical value schema.
    ValueSchema,
    /// Canonical value bytes.
    ValueBytes,
    /// Ordered event count.
    EventCount,
    /// Ordered event class.
    EventClass,
    /// Ordered event operation.
    EventOperation,
    /// Ordered event payload.
    EventPayload,
    /// Trap result.
    Trap,
    /// Interrupt result.
    Interrupt,
    /// Resource result.
    Resource,
    /// Final state identity.
    FinalState,
    /// Canonical set-valued metadata.
    SetMetadata,
}

/// One bounded mismatch location.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct MismatchPath {
    /// Divergent semantic surface.
    pub surface: MismatchSurface,
    /// Event index when the surface is ordered.
    pub index: Option<u32>,
}

/// Pairwise comparison verdict.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum ComparisonVerdict {
    /// Every normalized semantic surface agrees.
    Agreement,
    /// At least one normalized semantic surface diverges.
    Divergence,
}

/// Correctness attribution state.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum Attribution {
    /// No external oracle attributes correctness.
    Unattributed,
}

/// Deterministic pairwise comparison report.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ComparisonReport {
    /// Agreement or divergence.
    pub verdict: ComparisonVerdict,
    /// First bounded mismatch.
    pub mismatch: Option<MismatchPath>,
    /// Correctness attribution, which remains absent without an oracle.
    pub attribution: Attribution,
}

/// Two-backend independence admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndependenceError {
    /// Fewer than two observations were supplied.
    OneBackend,
    /// Both observations name the same backend implementation.
    DuplicateImplementation,
}

/// Classification against an exact external oracle fixture.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum OracleClassification {
    /// The observation exactly matches the oracle fixture.
    ExactMatch,
    /// The observation differs from the oracle fixture.
    Mismatch,
}

/// External oracle fixture bound to one case and normalizer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OracleFixture {
    /// Exact case identity.
    pub case: crate::digest::Identity,
    /// Exact normalization profile identity.
    pub normalization: crate::digest::Identity,
    /// Expected normalized observation.
    pub expected: crate::record::AdmittedObservation,
}

/// Two classifications against one exact oracle fixture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OracleReport {
    /// Left observation classification.
    pub left: OracleClassification,
    /// Right observation classification.
    pub right: OracleClassification,
}

/// External oracle admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OracleError {
    /// Fixture case differs from the compared case.
    CaseIdentity,
    /// Fixture normalizer differs from the compared normalizer.
    NormalizationProfile,
}

/// Requires two distinct backend implementation identities.
pub fn admit_independent_backends(
    left: Option<&crate::record::AdmittedObservation>,
    right: Option<&crate::record::AdmittedObservation>,
) -> Result<(), IndependenceError> {
    let (Some(left), Some(right)) = (left, right) else {
        return Err(IndependenceError::OneBackend);
    };
    if left.observation().backend_implementation == right.observation().backend_implementation {
        return Err(IndependenceError::DuplicateImplementation);
    }
    debug_assert_ne!(
        left.observation().backend_implementation,
        right.observation().backend_implementation
    );
    Ok(())
}

/// Compares admitted observations and reports the first deterministic mismatch.
#[must_use]
pub fn compare_pairwise(
    left: &crate::record::AdmittedObservation,
    right: &crate::record::AdmittedObservation,
) -> ComparisonReport {
    let mismatch = first_mismatch(left.observation(), right.observation());
    match mismatch {
        Some(path) => ComparisonReport {
            verdict: ComparisonVerdict::Divergence,
            mismatch: Some(path),
            attribution: Attribution::Unattributed,
        },
        None => ComparisonReport {
            verdict: ComparisonVerdict::Agreement,
            mismatch: None,
            attribution: Attribution::Unattributed,
        },
    }
}

/// Classifies two observations against one exact external fixture.
pub fn classify_with_oracle(
    left: &crate::record::AdmittedObservation,
    right: &crate::record::AdmittedObservation,
    fixture: &OracleFixture,
) -> Result<OracleReport, OracleError> {
    let expected = fixture.expected.observation();
    if expected.case != fixture.case {
        return Err(OracleError::CaseIdentity);
    }
    if left.observation().case != fixture.case {
        return Err(OracleError::CaseIdentity);
    }
    if right.observation().case != fixture.case {
        return Err(OracleError::CaseIdentity);
    }
    if expected.profiles.normalization != fixture.normalization {
        return Err(OracleError::NormalizationProfile);
    }
    if left.observation().profiles.normalization != fixture.normalization {
        return Err(OracleError::NormalizationProfile);
    }
    if right.observation().profiles.normalization != fixture.normalization {
        return Err(OracleError::NormalizationProfile);
    }
    debug_assert_eq!(expected.case, fixture.case);
    Ok(OracleReport {
        left: oracle_classification(left.observation(), expected),
        right: oracle_classification(right.observation(), expected),
    })
}

fn oracle_classification(
    observation: &crate::record::NormalizedObservation,
    expected: &crate::record::NormalizedObservation,
) -> OracleClassification {
    if first_mismatch(observation, expected).is_none() {
        OracleClassification::ExactMatch
    } else {
        OracleClassification::Mismatch
    }
}

fn first_mismatch(
    left: &crate::record::NormalizedObservation,
    right: &crate::record::NormalizedObservation,
) -> Option<MismatchPath> {
    debug_assert_eq!(left.case, right.case);
    debug_assert_eq!(left.profiles, right.profiles);
    if left.value.schema != right.value.schema {
        return Some(path(MismatchSurface::ValueSchema, None));
    }
    if left.value.bytes != right.value.bytes {
        return Some(path(MismatchSurface::ValueBytes, None));
    }
    if left.events.len() != right.events.len() {
        return Some(path(MismatchSurface::EventCount, None));
    }
    for (event_index, (left_event, right_event)) in
        left.events.iter().zip(right.events.iter()).enumerate()
    {
        let event_index = match u32::try_from(event_index) {
            Ok(value) => value,
            Err(_) => return Some(path(MismatchSurface::EventCount, None)),
        };
        if left_event.class != right_event.class {
            return Some(path(MismatchSurface::EventClass, Some(event_index)));
        }
        if left_event.operation != right_event.operation {
            return Some(path(MismatchSurface::EventOperation, Some(event_index)));
        }
        if left_event.payload != right_event.payload {
            return Some(path(MismatchSurface::EventPayload, Some(event_index)));
        }
    }
    if left.trap != right.trap {
        return Some(path(MismatchSurface::Trap, None));
    }
    if left.interrupt != right.interrupt {
        return Some(path(MismatchSurface::Interrupt, None));
    }
    if left.resource != right.resource {
        return Some(path(MismatchSurface::Resource, None));
    }
    if left.final_state != right.final_state {
        return Some(path(MismatchSurface::FinalState, None));
    }
    if left.set_metadata != right.set_metadata {
        return Some(path(MismatchSurface::SetMetadata, None));
    }
    None
}

const fn path(surface: MismatchSurface, index: Option<u32>) -> MismatchPath {
    MismatchPath { surface, index }
}
