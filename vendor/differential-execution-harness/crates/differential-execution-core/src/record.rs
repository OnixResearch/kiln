//! Bounded normalized records and profile admission.

// r[impl onix.differential_harness.normalized_observation]
// r[impl onix.differential_harness.semantic_order]
mod digest;

/// The identities a record must share with its case.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ObservationProfiles {
    /// Backend cohort identity.
    pub backend_cohort: crate::digest::Identity,
    /// Runtime cohort identity.
    pub runtime_cohort: crate::digest::Identity,
    /// Resource profile identity.
    pub resources: crate::digest::Identity,
    /// Adapter contract identity.
    pub adapter_contract: crate::digest::Identity,
    /// Normalization profile identity.
    pub normalization: crate::digest::Identity,
}

impl From<crate::request::CaseProfiles> for ObservationProfiles {
    fn from(profiles: crate::request::CaseProfiles) -> Self {
        Self {
            backend_cohort: profiles.backend_cohort,
            runtime_cohort: profiles.runtime_cohort,
            resources: profiles.resources,
            adapter_contract: profiles.adapter_contract,
            normalization: profiles.normalization,
        }
    }
}

/// One schema-bound canonical returned value.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct CanonicalValue {
    /// Canonical value schema identity.
    pub schema: crate::digest::Identity,
    /// Canonical bytes under that schema.
    pub bytes: alloc::vec::Vec<u8>,
}

/// One ordered semantic event.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct SemanticEvent {
    /// Event class identity.
    pub class: crate::digest::Identity,
    /// Operation identity.
    pub operation: crate::digest::Identity,
    /// Canonical payload identity.
    pub payload: crate::digest::Identity,
}

/// One optional normalized semantic outcome.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum OptionalOutcome {
    /// No outcome occurred.
    Absent,
    /// One identity-bound outcome occurred.
    Present(crate::digest::Identity),
}

/// One normalized resource result.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ResourceOutcome {
    /// Resource result class identity.
    pub class: crate::digest::Identity,
    /// Bounded result detail identity.
    pub detail: crate::digest::Identity,
}

/// One complete normalized backend observation.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct NormalizedObservation {
    /// Case identity.
    pub case: crate::digest::Identity,
    /// Shared comparison profiles.
    pub profiles: ObservationProfiles,
    /// Exact backend implementation identity.
    pub backend_implementation: crate::digest::Identity,
    /// Exact adapter implementation identity.
    pub adapter_implementation: crate::digest::Identity,
    /// Canonical returned value.
    pub value: CanonicalValue,
    /// Ordered semantic events.
    pub events: alloc::vec::Vec<SemanticEvent>,
    /// Normalized trap result.
    pub trap: OptionalOutcome,
    /// Normalized interruption result.
    pub interrupt: OptionalOutcome,
    /// Normalized resource result.
    pub resource: ResourceOutcome,
    /// Final state identity.
    pub final_state: crate::digest::Identity,
    /// Canonical set-valued metadata.
    pub set_metadata: alloc::vec::Vec<crate::digest::Identity>,
}

/// Explicit record limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservationBounds {
    maximum_events: u32,
    maximum_value_bytes: u32,
    maximum_set_metadata: u32,
}

impl ObservationBounds {
    /// Creates nonzero record bounds.
    pub const fn new(
        maximum_events: u32,
        maximum_value_bytes: u32,
        maximum_set_metadata: u32,
    ) -> Result<Self, ObservationAdmissionError> {
        if maximum_events == 0 {
            return Err(ObservationAdmissionError::ZeroBound);
        }
        if maximum_value_bytes == 0 {
            return Err(ObservationAdmissionError::ZeroBound);
        }
        if maximum_set_metadata == 0 {
            return Err(ObservationAdmissionError::ZeroBound);
        }
        Ok(Self {
            maximum_events,
            maximum_value_bytes,
            maximum_set_metadata,
        })
    }

    /// Returns the event limit.
    #[must_use]
    pub const fn maximum_events(self) -> u32 {
        self.maximum_events
    }

    /// Returns the canonical value-byte limit.
    #[must_use]
    pub const fn maximum_value_bytes(self) -> u32 {
        self.maximum_value_bytes
    }

    /// Returns the set-metadata limit.
    #[must_use]
    pub const fn maximum_set_metadata(self) -> u32 {
        self.maximum_set_metadata
    }
}

/// One admitted normalized observation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedObservation(NormalizedObservation);

impl AdmittedObservation {
    /// Returns the admitted observation.
    #[must_use]
    pub const fn observation(&self) -> &NormalizedObservation {
        &self.0
    }

    /// Derives an identity over every normalized surface.
    pub fn identity(&self) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
        digest::derive(&self.0)
    }
}

/// Record admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationAdmissionError {
    /// A configured bound is zero.
    ZeroBound,
    /// The case identity differs.
    CaseIdentity,
    /// The backend cohort differs.
    BackendCohort,
    /// The runtime cohort differs.
    RuntimeCohort,
    /// The resource profile differs.
    ResourceProfile,
    /// The adapter contract differs.
    AdapterContract,
    /// The normalization profile differs.
    NormalizationProfile,
    /// The canonical value exceeds its byte limit.
    ValueBytes,
    /// The ordered event stream exceeds its limit.
    Events,
    /// Set-valued metadata exceeds its limit.
    SetMetadata,
}

/// Validates profiles and bounds, then canonicalizes set-valued metadata.
pub fn admit_observation(
    case: &crate::request::ExecutionCase,
    observation: NormalizedObservation,
    bounds: ObservationBounds,
) -> Result<AdmittedObservation, ObservationAdmissionError> {
    let expected = ObservationProfiles::from(case.profiles());
    if observation.case != case.identity() {
        return Err(ObservationAdmissionError::CaseIdentity);
    }
    if observation.profiles.backend_cohort != expected.backend_cohort {
        return Err(ObservationAdmissionError::BackendCohort);
    }
    if observation.profiles.runtime_cohort != expected.runtime_cohort {
        return Err(ObservationAdmissionError::RuntimeCohort);
    }
    if observation.profiles.resources != expected.resources {
        return Err(ObservationAdmissionError::ResourceProfile);
    }
    if observation.profiles.adapter_contract != expected.adapter_contract {
        return Err(ObservationAdmissionError::AdapterContract);
    }
    if observation.profiles.normalization != expected.normalization {
        return Err(ObservationAdmissionError::NormalizationProfile);
    }
    check_count(
        observation.value.bytes.len(),
        bounds.maximum_value_bytes,
        ObservationAdmissionError::ValueBytes,
    )?;
    check_count(
        observation.events.len(),
        bounds.maximum_events,
        ObservationAdmissionError::Events,
    )?;
    check_count(
        observation.set_metadata.len(),
        bounds.maximum_set_metadata,
        ObservationAdmissionError::SetMetadata,
    )?;
    let mut set_metadata = observation.set_metadata.clone();
    set_metadata.sort_unstable();
    set_metadata.dedup();
    let admitted = NormalizedObservation {
        set_metadata,
        ..observation
    };
    debug_assert!(
        admitted
            .set_metadata
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    );
    Ok(AdmittedObservation(admitted))
}

fn check_count(
    found: usize,
    maximum: u32,
    error: ObservationAdmissionError,
) -> Result<(), ObservationAdmissionError> {
    let found = u32::try_from(found).map_err(|_| error)?;
    if found > maximum {
        return Err(error);
    }
    Ok(())
}
