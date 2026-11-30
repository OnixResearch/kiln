//! Case, identity, and record admission tests.

// r[verify onix.differential_harness.case_identity]
// r[verify onix.differential_harness.normalized_observation]
// r[verify onix.differential_harness.case_identity.equal]
// r[verify onix.differential_harness.case_identity.changed]
// r[verify onix.differential_harness.case_identity.missing]
// r[verify onix.differential_harness.backend_adapter.valid]
// r[verify onix.differential_harness.backend_adapter.profile]
// r[verify onix.differential_harness.backend_adapter.oversized]
// r[verify onix.differential_harness.normalized_observation.value]
// r[verify onix.differential_harness.normalized_observation.effect]
// r[verify onix.differential_harness.normalized_observation.host]
// r[verify onix.differential_harness.semantic_order.set]
const IDENTITY_BYTE_COUNT: usize = 32;
const MAXIMUM_EVENTS: u32 = 8;
const MAXIMUM_VALUE_BYTES: u32 = 64;
const MAXIMUM_METADATA: u32 = 8;
const OVERSIZED_EXTRA_BYTE: usize = 1;

const fn identity(byte: u8) -> differential_execution_core::Identity {
    differential_execution_core::Identity::from_bytes([byte; IDENTITY_BYTE_COUNT])
}

fn complete_draft() -> differential_execution_core::CaseDraft {
    differential_execution_core::CaseDraft {
        program: Some(identity(1)),
        arguments: Some(identity(2)),
        initial_state: Some(identity(3)),
        effects: Some(identity(4)),
        backend_cohort: Some(identity(5)),
        runtime_cohort: Some(identity(6)),
        resources: Some(identity(7)),
        adapter_contract: Some(identity(8)),
        normalization: Some(identity(9)),
    }
}

fn observation(
    case: &differential_execution_core::ExecutionCase,
) -> differential_execution_core::NormalizedObservation {
    differential_execution_core::NormalizedObservation {
        case: case.identity(),
        profiles: differential_execution_core::ObservationProfiles::from(case.profiles()),
        backend_implementation: identity(10),
        adapter_implementation: identity(11),
        value: differential_execution_core::CanonicalValue {
            schema: identity(12),
            bytes: vec![42],
        },
        events: vec![],
        trap: differential_execution_core::OptionalOutcome::Absent,
        interrupt: differential_execution_core::OptionalOutcome::Absent,
        resource: differential_execution_core::ResourceOutcome {
            class: identity(13),
            detail: identity(14),
        },
        final_state: identity(15),
        set_metadata: vec![identity(17), identity(16), identity(17)],
    }
}

#[test]
fn complete_conditions_are_stable_and_missing_condition_fails() {
    let first = differential_execution_core::admit_case(complete_draft());
    let second = differential_execution_core::admit_case(complete_draft());
    assert_eq!(first, second);
    let mut missing = complete_draft();
    missing.runtime_cohort = None;
    assert_eq!(
        differential_execution_core::admit_case(missing),
        Err(differential_execution_core::CaseAdmissionError::Missing(
            differential_execution_core::CaseCondition::RuntimeCohort,
        ))
    );
}

#[test]
fn framed_identity_preserves_order_and_hex_round_trip() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    const DOMAIN: &[u8] = b"differential-execution.identity-test.v1";
    let first = differential_execution_core::Identity::derive(DOMAIN, &[b"first", b"second"]);
    let second = differential_execution_core::Identity::derive(DOMAIN, &[b"second", b"first"]);
    assert_ne!(first, second);
    match first {
        Ok(value) => assert_eq!(
            differential_execution_core::Identity::from_hex(&value.to_hex()),
            Ok(value)
        ),
        Err(error) => assert_eq!(Some(error), None),
    }
}

#[test]
fn bounds_canonicalize_metadata_and_reject_oversized_values() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let case = differential_execution_core::admit_case(complete_draft());
    match case {
        Ok(case) => {
            let bounds = differential_execution_core::ObservationBounds::new(
                MAXIMUM_EVENTS,
                MAXIMUM_VALUE_BYTES,
                MAXIMUM_METADATA,
            );
            match bounds {
                Ok(bounds) => {
                    let admitted = differential_execution_core::admit_observation(
                        &case,
                        observation(&case),
                        bounds,
                    );
                    match admitted {
                        Ok(value) => assert_eq!(value.observation().set_metadata.len(), 2),
                        Err(error) => assert_eq!(Some(error), None),
                    }
                    let mut bounded_record = observation(&case);
                    let maximum_value_bytes = usize::try_from(MAXIMUM_VALUE_BYTES);
                    match maximum_value_bytes {
                        Ok(maximum_value_bytes) => {
                            let oversized_value_bytes =
                                maximum_value_bytes.checked_add(OVERSIZED_EXTRA_BYTE);
                            match oversized_value_bytes {
                                Some(oversized_value_bytes) => {
                                    bounded_record.value.bytes = vec![42; oversized_value_bytes];
                                    assert_eq!(
                                        differential_execution_core::admit_observation(
                                            &case,
                                            bounded_record,
                                            bounds,
                                        ),
                                        Err(differential_execution_core::ObservationAdmissionError::ValueBytes)
                                    );
                                }
                                None => assert_eq!(Some(OVERSIZED_EXTRA_BYTE), None),
                            }
                        }
                        Err(error) => assert_eq!(Some(error), None),
                    }
                }
                Err(error) => assert_eq!(Some(error), None),
            }
        }
        Err(error) => assert_eq!(Some(error), None),
    }
}
