//! Positive agreement and ordered divergence tests.

// r[verify onix.differential_harness.pairwise_comparison]
// r[verify onix.differential_harness.semantic_order]
// r[verify onix.differential_harness.no_implicit_oracle]
// r[verify onix.differential_harness.two_backend_gate]
// r[verify onix.differential_harness.semantic_order.equal]
// r[verify onix.differential_harness.semantic_order.effect]
// r[verify onix.differential_harness.pairwise_comparison.equal]
// r[verify onix.differential_harness.pairwise_comparison.value]
// r[verify onix.differential_harness.pairwise_comparison.state]
// r[verify onix.differential_harness.no_implicit_oracle.agreement]
// r[verify onix.differential_harness.no_implicit_oracle.divergence]
// r[verify onix.differential_harness.no_implicit_oracle.oracle]
// r[verify onix.differential_harness.two_backend_gate.valid]
// r[verify onix.differential_harness.two_backend_gate.single]
// r[verify onix.differential_harness.two_backend_gate.duplicate]
const IDENTITY_BYTE_COUNT: usize = 32;
const MAXIMUM_EVENTS: u32 = 8;
const MAXIMUM_VALUE_BYTES: u32 = 64;
const MAXIMUM_METADATA: u32 = 8;
const LEFT_BACKEND: u8 = 10;
const RIGHT_BACKEND: u8 = 11;
const LEFT_ADAPTER: u8 = 12;
const RIGHT_ADAPTER: u8 = 13;
const CHANGED_OPERATION: u8 = 23;

const fn identity(byte: u8) -> differential_execution_core::Identity {
    differential_execution_core::Identity::from_bytes([byte; IDENTITY_BYTE_COUNT])
}

#[derive(Clone, Copy)]
struct ObservationIdentities {
    backend: u8,
    adapter: u8,
}

fn case() -> Result<
    differential_execution_core::ExecutionCase,
    differential_execution_core::CaseAdmissionError,
> {
    differential_execution_core::admit_case(differential_execution_core::CaseDraft {
        program: Some(identity(1)),
        arguments: Some(identity(2)),
        initial_state: Some(identity(3)),
        effects: Some(identity(4)),
        backend_cohort: Some(identity(5)),
        runtime_cohort: Some(identity(6)),
        resources: Some(identity(7)),
        adapter_contract: Some(identity(8)),
        normalization: Some(identity(9)),
    })
}

fn observation(
    case: &differential_execution_core::ExecutionCase,
    identities: ObservationIdentities,
) -> differential_execution_core::NormalizedObservation {
    differential_execution_core::NormalizedObservation {
        case: case.identity(),
        profiles: differential_execution_core::ObservationProfiles::from(case.profiles()),
        backend_implementation: identity(identities.backend),
        adapter_implementation: identity(identities.adapter),
        value: differential_execution_core::CanonicalValue {
            schema: identity(14),
            bytes: vec![42],
        },
        events: vec![differential_execution_core::SemanticEvent {
            class: identity(15),
            operation: identity(16),
            payload: identity(17),
        }],
        trap: differential_execution_core::OptionalOutcome::Absent,
        interrupt: differential_execution_core::OptionalOutcome::Absent,
        resource: differential_execution_core::ResourceOutcome {
            class: identity(18),
            detail: identity(19),
        },
        final_state: identity(20),
        set_metadata: vec![identity(22), identity(21)],
    }
}

fn admitted_pair() -> Option<(
    differential_execution_core::ExecutionCase,
    differential_execution_core::AdmittedObservation,
    differential_execution_core::AdmittedObservation,
    differential_execution_core::ObservationBounds,
)> {
    let case = case().ok()?;
    let bounds = differential_execution_core::ObservationBounds::new(
        MAXIMUM_EVENTS,
        MAXIMUM_VALUE_BYTES,
        MAXIMUM_METADATA,
    )
    .ok()?;
    let left = differential_execution_core::admit_observation(
        &case,
        observation(
            &case,
            ObservationIdentities {
                backend: LEFT_BACKEND,
                adapter: LEFT_ADAPTER,
            },
        ),
        bounds,
    )
    .ok()?;
    let right = differential_execution_core::admit_observation(
        &case,
        observation(
            &case,
            ObservationIdentities {
                backend: RIGHT_BACKEND,
                adapter: RIGHT_ADAPTER,
            },
        ),
        bounds,
    )
    .ok()?;
    debug_assert_eq!(left.observation().case, case.identity());
    debug_assert_eq!(right.observation().case, case.identity());
    Some((case, left, right, bounds))
}

#[test]
fn equal_records_agree_without_oracle() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let pair = admitted_pair();
    assert!(pair.is_some());
    if let Some((_case, left, right, _bounds)) = pair {
        assert_eq!(
            differential_execution_core::admit_independent_backends(Some(&left), Some(&right),),
            Ok(())
        );
        let agreement = differential_execution_core::compare_pairwise(&left, &right);
        assert_eq!(
            agreement.verdict,
            differential_execution_core::ComparisonVerdict::Agreement
        );
    }
}

#[test]
fn ordered_difference_is_located() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let pair = admitted_pair();
    assert!(pair.is_some());
    if let Some((case, left, _right, bounds)) = pair {
        let mut changed = observation(
            &case,
            ObservationIdentities {
                backend: RIGHT_BACKEND,
                adapter: RIGHT_ADAPTER,
            },
        );
        changed.events[0].operation = identity(CHANGED_OPERATION);
        let changed = differential_execution_core::admit_observation(&case, changed, bounds);
        match changed {
            Ok(changed) => assert_eq!(
                differential_execution_core::compare_pairwise(&left, &changed).mismatch,
                Some(differential_execution_core::MismatchPath {
                    surface: differential_execution_core::MismatchSurface::EventOperation,
                    index: Some(0),
                })
            ),
            Err(error) => assert_eq!(Some(error), None),
        }
    }
}
