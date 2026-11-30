//! Closed observation-source and execution-medium evidence classification checks.

// r[verify onix.differential_harness.simulation_evidence.classification]
// r[verify onix.differential_harness.simulation_evidence.compatibility]

#[test]
fn legacy_classes_project_to_expected_split_facts() {
    let recorded = differential_execution_core::project_legacy_class(
        differential_execution_core::LegacyEvidenceClass::RecordedExternalObservation,
    );
    assert_eq!(
        recorded.source,
        differential_execution_core::ObservationSource::Recorded
    );
    assert_eq!(
        recorded.medium,
        differential_execution_core::ExecutionMedium::NativeHardware
    );
    for class in [
        differential_execution_core::LegacyEvidenceClass::LiveMandatoryAmd,
        differential_execution_core::LegacyEvidenceClass::LiveVulkanCompute,
        differential_execution_core::LegacyEvidenceClass::LiveTtMetalBlackhole,
    ] {
        let projected = differential_execution_core::project_legacy_class(class);
        assert_eq!(
            projected.source,
            differential_execution_core::ObservationSource::Executed
        );
        assert_eq!(
            projected.medium,
            differential_execution_core::ExecutionMedium::NativeHardware
        );
    }
}

#[test]
fn legacy_class_admission_accepts_matching_split_facts() {
    assert_eq!(
        differential_execution_core::admit_legacy_class(
            differential_execution_core::LegacyEvidenceClass::LiveVulkanCompute,
            differential_execution_core::EvidenceFacts {
                source: differential_execution_core::ObservationSource::Executed,
                medium: differential_execution_core::ExecutionMedium::NativeHardware,
            },
        ),
        Ok(())
    );
    assert_eq!(
        differential_execution_core::admit_legacy_class(
            differential_execution_core::LegacyEvidenceClass::RecordedExternalObservation,
            differential_execution_core::EvidenceFacts {
                source: differential_execution_core::ObservationSource::Recorded,
                medium: differential_execution_core::ExecutionMedium::NativeHardware,
            },
        ),
        Ok(())
    );
}

#[test]
fn legacy_class_rejects_contradictory_split_facts() {
    assert_eq!(
        differential_execution_core::admit_legacy_class(
            differential_execution_core::LegacyEvidenceClass::LiveVulkanCompute,
            differential_execution_core::EvidenceFacts {
                source: differential_execution_core::ObservationSource::Recorded,
                medium: differential_execution_core::ExecutionMedium::NativeHardware,
            },
        ),
        Err(differential_execution_core::EvidenceAdmissionError::ContradictoryLegacyFacts)
    );
    assert_eq!(
        differential_execution_core::admit_legacy_class(
            differential_execution_core::LegacyEvidenceClass::RecordedExternalObservation,
            differential_execution_core::EvidenceFacts {
                source: differential_execution_core::ObservationSource::Executed,
                medium: differential_execution_core::ExecutionMedium::NativeHardware,
            },
        ),
        Err(differential_execution_core::EvidenceAdmissionError::ContradictoryLegacyFacts)
    );
}

#[test]
fn canonical_labels_round_trip() {
    for source in [
        differential_execution_core::ObservationSource::Executed,
        differential_execution_core::ObservationSource::Recorded,
    ] {
        assert_eq!(
            differential_execution_core::classify_source(
                differential_execution_core::source_label(source),
            ),
            Ok(source)
        );
    }
    for medium in [
        differential_execution_core::ExecutionMedium::Host,
        differential_execution_core::ExecutionMedium::SoftwareApi,
        differential_execution_core::ExecutionMedium::ArchitectureSimulator,
        differential_execution_core::ExecutionMedium::NativeHardware,
    ] {
        assert_eq!(
            differential_execution_core::classify_medium(
                differential_execution_core::medium_label(medium),
            ),
            Ok(medium)
        );
    }
    for claim in [
        differential_execution_core::EvidenceClaim::CurrentExecution,
        differential_execution_core::EvidenceClaim::NativeDeviceExecution,
        differential_execution_core::EvidenceClaim::DeviceAccess,
        differential_execution_core::EvidenceClaim::FirmwareBinding,
        differential_execution_core::EvidenceClaim::ResetRecovery,
        differential_execution_core::EvidenceClaim::Portability,
        differential_execution_core::EvidenceClaim::Performance,
    ] {
        assert_eq!(
            differential_execution_core::classify_claim(differential_execution_core::claim_label(
                claim
            ),),
            Ok(claim)
        );
    }
    for class in [
        differential_execution_core::LegacyEvidenceClass::RecordedExternalObservation,
        differential_execution_core::LegacyEvidenceClass::LiveMandatoryAmd,
        differential_execution_core::LegacyEvidenceClass::LiveVulkanCompute,
        differential_execution_core::LegacyEvidenceClass::LiveTtMetalBlackhole,
    ] {
        assert_eq!(
            differential_execution_core::classify_legacy_class(
                differential_execution_core::legacy_class_label(class),
            ),
            Ok(class)
        );
    }
}

#[test]
fn unknown_labels_fail_closed() {
    assert_eq!(
        differential_execution_core::classify_source("replayed"),
        Err(differential_execution_core::EvidenceAdmissionError::UnknownSource)
    );
    assert_eq!(
        differential_execution_core::classify_medium("accelerator"),
        Err(differential_execution_core::EvidenceAdmissionError::UnknownMedium)
    );
    assert_eq!(
        differential_execution_core::classify_claim("correctness"),
        Err(differential_execution_core::EvidenceAdmissionError::UnknownClaim)
    );
    assert_eq!(
        differential_execution_core::classify_legacy_class("live_driver"),
        Err(differential_execution_core::EvidenceAdmissionError::UnknownLegacyClass)
    );
}

#[test]
fn medium_labels_distinguish_all_admitted_classes() {
    let labels = [
        "host",
        "software_api",
        "architecture_simulator",
        "native_hardware",
    ];
    let mediums = [
        differential_execution_core::ExecutionMedium::Host,
        differential_execution_core::ExecutionMedium::SoftwareApi,
        differential_execution_core::ExecutionMedium::ArchitectureSimulator,
        differential_execution_core::ExecutionMedium::NativeHardware,
    ];
    for (label, medium) in labels.iter().zip(mediums) {
        assert_eq!(
            differential_execution_core::classify_medium(label),
            Ok(medium)
        );
    }
    let mut distinct: Vec<differential_execution_core::ExecutionMedium> =
        Vec::with_capacity(mediums.len());
    for medium in mediums {
        if !distinct.contains(&medium) {
            distinct.push(medium);
        }
    }
    assert_eq!(distinct.len(), mediums.len());
}
