//! Exact replay and profile-drift tests.

// r[verify onix.differential_harness.replay_artifact]
// r[verify onix.differential_harness.replay_artifact.valid]
// r[verify onix.differential_harness.replay_artifact.drift]
// r[verify onix.differential_harness.replay_artifact.entropy]
const IDENTITY_BYTE_COUNT: usize = 32;
const MAXIMUM_EVENTS: u32 = 8;
const MAXIMUM_VALUE_BYTES: u32 = 64;
const MAXIMUM_METADATA: u32 = 8;
const LEFT_BACKEND: u8 = 10;
const RIGHT_BACKEND: u8 = 11;
const CHANGED_RESOURCE: u8 = 23;

const fn identity(byte: u8) -> differential_execution_core::Identity {
    differential_execution_core::Identity::from_bytes([byte; IDENTITY_BYTE_COUNT])
}

fn admitted_pair() -> Option<(
    differential_execution_core::ExecutionCase,
    differential_execution_core::AdmittedObservation,
    differential_execution_core::AdmittedObservation,
)> {
    let case = differential_execution_core::admit_case(differential_execution_core::CaseDraft {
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
    .ok()?;
    let bounds = differential_execution_core::ObservationBounds::new(
        MAXIMUM_EVENTS,
        MAXIMUM_VALUE_BYTES,
        MAXIMUM_METADATA,
    )
    .ok()?;
    let left = differential_execution_core::admit_observation(
        &case,
        observation(&case, LEFT_BACKEND),
        bounds,
    )
    .ok()?;
    let right = differential_execution_core::admit_observation(
        &case,
        observation(&case, RIGHT_BACKEND),
        bounds,
    )
    .ok()?;
    debug_assert_eq!(left.observation().case, case.identity());
    debug_assert_eq!(right.observation().case, case.identity());
    Some((case, left, right))
}

fn observation(
    case: &differential_execution_core::ExecutionCase,
    backend_identity_byte: u8,
) -> differential_execution_core::NormalizedObservation {
    differential_execution_core::NormalizedObservation {
        case: case.identity(),
        profiles: differential_execution_core::ObservationProfiles::from(case.profiles()),
        backend_implementation: identity(backend_identity_byte),
        adapter_implementation: identity(backend_identity_byte),
        value: differential_execution_core::CanonicalValue {
            schema: identity(14),
            bytes: vec![42],
        },
        events: vec![],
        trap: differential_execution_core::OptionalOutcome::Absent,
        interrupt: differential_execution_core::OptionalOutcome::Absent,
        resource: differential_execution_core::ResourceOutcome {
            class: identity(18),
            detail: identity(19),
        },
        final_state: identity(20),
        set_metadata: vec![],
    }
}

#[test]
fn exact_context_passes_and_drift_or_hidden_entropy_fails() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let pair = admitted_pair();
    assert!(pair.is_some());
    if let Some((case, left, right)) = pair {
        let context = differential_execution_core::ReplayContext {
            case: case.identity(),
            adapter_contract: identity(8),
            backend_cohort: identity(5),
            runtime_cohort: identity(6),
            resources: identity(7),
            normalization: identity(9),
            left_backend: identity(LEFT_BACKEND),
            right_backend: identity(RIGHT_BACKEND),
        };
        let comparison = differential_execution_core::compare_pairwise(&left, &right);
        let artifact = differential_execution_core::build_replay_artifact(
            context,
            differential_execution_core::EntropyBinding::NoneRequired,
            &left,
            &right,
            comparison,
        );
        match artifact {
            Ok(artifact) => {
                assert_eq!(
                    differential_execution_core::validate_replay(&artifact, context),
                    Ok(())
                );
                let mut drifted = context;
                drifted.resources = identity(CHANGED_RESOURCE);
                assert_eq!(
                    differential_execution_core::validate_replay(&artifact, drifted),
                    Err(differential_execution_core::ReplayError::ProfileDrift)
                );
            }
            Err(error) => assert_eq!(Some(error), None),
        }
        assert_eq!(
            differential_execution_core::build_replay_artifact(
                context,
                differential_execution_core::EntropyBinding::Undeclared,
                &left,
                &right,
                comparison,
            ),
            Err(differential_execution_core::ReplayError::UndeclaredEntropy)
        );
    }
}
