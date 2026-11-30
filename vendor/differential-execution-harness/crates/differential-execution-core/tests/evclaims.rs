//! Deterministic evidence claim-matrix checks.

// r[verify onix.differential_harness.simulation_evidence.claim_boundary]
// r[verify onix.differential_harness.simulation_evidence.classification]

const NATIVE_CLAIM_COUNT: u32 = 6;

#[test]
fn executed_host_observation_admits_current_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::Host,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(
            facts,
            &[differential_execution_core::EvidenceClaim::CurrentExecution],
        ),
        Ok(())
    );
    assert_eq!(
        differential_execution_core::admit_evidence_claims(facts, &[]),
        Ok(())
    );
}

#[test]
fn executed_software_observation_admits_current_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::SoftwareApi,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(
            facts,
            &[differential_execution_core::EvidenceClaim::CurrentExecution],
        ),
        Ok(())
    );
}

#[test]
fn executed_simulator_observation_admits_current_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::ArchitectureSimulator,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(
            facts,
            &[differential_execution_core::EvidenceClaim::CurrentExecution],
        ),
        Ok(())
    );
}

#[test]
fn executed_native_observation_admits_full_claim_set() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::NativeHardware,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(facts, hardware_claims()),
        Ok(())
    );
}

#[test]
fn recorded_native_observation_admits_non_current_hardware_claims() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Recorded,
        medium: differential_execution_core::ExecutionMedium::NativeHardware,
    };
    let claims = [
        differential_execution_core::EvidenceClaim::NativeDeviceExecution,
        differential_execution_core::EvidenceClaim::DeviceAccess,
        differential_execution_core::EvidenceClaim::FirmwareBinding,
        differential_execution_core::EvidenceClaim::ResetRecovery,
        differential_execution_core::EvidenceClaim::Portability,
        differential_execution_core::EvidenceClaim::Performance,
    ];
    assert_eq!(
        differential_execution_core::admit_evidence_claims(facts, &claims),
        Ok(())
    );
}

#[test]
fn recorded_source_cannot_prove_current_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Recorded,
        medium: differential_execution_core::ExecutionMedium::NativeHardware,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(
            facts,
            &[differential_execution_core::EvidenceClaim::CurrentExecution],
        ),
        Err(
            differential_execution_core::EvidenceAdmissionError::RecordedCannotProveCurrentExecution
        )
    );
}

#[test]
fn software_api_cannot_claim_native_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::SoftwareApi,
    };
    let mut checked = 0_u32;
    for claim in [
        differential_execution_core::EvidenceClaim::NativeDeviceExecution,
        differential_execution_core::EvidenceClaim::DeviceAccess,
        differential_execution_core::EvidenceClaim::FirmwareBinding,
        differential_execution_core::EvidenceClaim::ResetRecovery,
        differential_execution_core::EvidenceClaim::Portability,
        differential_execution_core::EvidenceClaim::Performance,
    ] {
        checked += 1;
        assert_eq!(
            differential_execution_core::admit_evidence_claims(facts, &[claim]),
            Err(
                differential_execution_core::EvidenceAdmissionError::NonHardwareCannotClaimNativeExecution
            )
        );
    }
    debug_assert_eq!(checked, NATIVE_CLAIM_COUNT);
}

#[test]
fn simulator_cannot_claim_native_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::ArchitectureSimulator,
    };
    let mut checked = 0_u32;
    for claim in [
        differential_execution_core::EvidenceClaim::NativeDeviceExecution,
        differential_execution_core::EvidenceClaim::DeviceAccess,
        differential_execution_core::EvidenceClaim::FirmwareBinding,
        differential_execution_core::EvidenceClaim::ResetRecovery,
        differential_execution_core::EvidenceClaim::Portability,
        differential_execution_core::EvidenceClaim::Performance,
    ] {
        checked += 1;
        assert_eq!(
            differential_execution_core::admit_evidence_claims(facts, &[claim]),
            Err(
                differential_execution_core::EvidenceAdmissionError::NonHardwareCannotClaimNativeExecution
            )
        );
    }
    debug_assert_eq!(checked, NATIVE_CLAIM_COUNT);
}

#[test]
fn host_cannot_claim_native_device_execution() {
    let facts = differential_execution_core::EvidenceFacts {
        source: differential_execution_core::ObservationSource::Executed,
        medium: differential_execution_core::ExecutionMedium::Host,
    };
    assert_eq!(
        differential_execution_core::admit_evidence_claims(
            facts,
            &[differential_execution_core::EvidenceClaim::NativeDeviceExecution],
        ),
        Err(
            differential_execution_core::EvidenceAdmissionError::NonHardwareCannotClaimNativeExecution
        )
    );
}

fn hardware_claims() -> &'static [differential_execution_core::EvidenceClaim] {
    &[
        differential_execution_core::EvidenceClaim::CurrentExecution,
        differential_execution_core::EvidenceClaim::NativeDeviceExecution,
        differential_execution_core::EvidenceClaim::DeviceAccess,
        differential_execution_core::EvidenceClaim::FirmwareBinding,
        differential_execution_core::EvidenceClaim::ResetRecovery,
        differential_execution_core::EvidenceClaim::Portability,
        differential_execution_core::EvidenceClaim::Performance,
    ]
}
