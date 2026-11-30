//! Deterministic evidence claim admission and legacy projection.

/// Admits one evidence fact set against the claims it makes.
///
/// A recorded observation cannot prove current execution. Only native-hardware
/// observations can satisfy device, firmware, reset, recovery, portability, or
/// performance claims.
pub fn admit_evidence_claims(
    facts: super::EvidenceFacts,
    claims: &[super::EvidenceClaim],
) -> Result<(), super::EvidenceAdmissionError> {
    let mut checked_count = 0_u32;
    for claim in claims {
        checked_count += 1;
        #[allow(
            unknown_lints,
            fragile_exhaustive_enum_match,
            reason = "the claim matrix admits every closed claim kind explicitly"
        )]
        match *claim {
            super::EvidenceClaim::CurrentExecution => {
                if facts.source != super::ObservationSource::Executed {
                    debug_assert_eq!(facts.source, super::ObservationSource::Recorded);
                    return Err(super::EvidenceAdmissionError::RecordedCannotProveCurrentExecution);
                }
            }
            super::EvidenceClaim::NativeDeviceExecution
            | super::EvidenceClaim::DeviceAccess
            | super::EvidenceClaim::FirmwareBinding
            | super::EvidenceClaim::ResetRecovery
            | super::EvidenceClaim::Portability
            | super::EvidenceClaim::Performance => {
                if facts.medium != super::ExecutionMedium::NativeHardware {
                    debug_assert!(
                        matches!(
                            facts.medium,
                            super::ExecutionMedium::Host
                                | super::ExecutionMedium::SoftwareApi
                                | super::ExecutionMedium::ArchitectureSimulator
                        ),
                        "a non-hardware claim reached a non-native medium"
                    );
                    return Err(
                        super::EvidenceAdmissionError::NonHardwareCannotClaimNativeExecution,
                    );
                }
            }
        }
    }
    debug_assert_eq!(usize::try_from(checked_count).unwrap_or(0), claims.len());
    Ok(())
}

/// Projects one legacy evidence class into split execution facts.
#[allow(
    unknown_lints,
    fragile_exhaustive_enum_match,
    reason = "the closed legacy class type maps every admitted variant to one split fact pair"
)]
#[must_use]
pub fn project_legacy_class(class: super::LegacyEvidenceClass) -> super::EvidenceFacts {
    match class {
        super::LegacyEvidenceClass::RecordedExternalObservation => super::EvidenceFacts {
            source: super::ObservationSource::Recorded,
            medium: super::ExecutionMedium::NativeHardware,
        },
        super::LegacyEvidenceClass::LiveMandatoryAmd
        | super::LegacyEvidenceClass::LiveVulkanCompute
        | super::LegacyEvidenceClass::LiveTtMetalBlackhole => super::EvidenceFacts {
            source: super::ObservationSource::Executed,
            medium: super::ExecutionMedium::NativeHardware,
        },
    }
}

/// Admits one legacy evidence class against explicit split facts.
///
/// The supplied facts must agree with the projection of the legacy class.
/// Contradictory facts reject the evidence without rewriting the stored receipt.
pub fn admit_legacy_class(
    class: super::LegacyEvidenceClass,
    facts: super::EvidenceFacts,
) -> Result<(), super::EvidenceAdmissionError> {
    let projected = project_legacy_class(class);
    if projected.source != facts.source || projected.medium != facts.medium {
        return Err(super::EvidenceAdmissionError::ContradictoryLegacyFacts);
    }
    debug_assert_eq!(projected.source, facts.source);
    debug_assert_eq!(projected.medium, facts.medium);
    Ok(())
}
