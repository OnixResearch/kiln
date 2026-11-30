//! Seeded generation and metamorphic violation tests.

// r[verify onix.differential_harness.property_cases]
// r[verify onix.differential_harness.property_cases.seed]
// r[verify onix.differential_harness.property_cases.bound]
// r[verify onix.differential_harness.property_cases.metamorphic]
const IDENTITY_BYTE_COUNT: usize = 32;
const GENERATED_CASE_COUNT: u32 = 4;
const GENERATED_INPUT_BYTES: u32 = 16;
const GENERATED_SHRINK_LIMIT: u32 = 8;
const GENERATOR_SEED: u64 = 53;
const SCHEMA_IDENTITY_BYTE: u8 = 14;
const RELATION_IDENTITY_BYTE: u8 = 16;
const BASE_PROPERTY_BYTE: u8 = 42;
const CHANGED_PROPERTY_BYTE: u8 = 23;

const fn identity(byte: u8) -> differential_execution_core::Identity {
    differential_execution_core::Identity::from_bytes([byte; IDENTITY_BYTE_COUNT])
}

#[test]
fn seeded_cases_replay_and_violation_binds_both_cases() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let profile = differential_execution_core::GeneratorProfile {
        seed: GENERATOR_SEED,
        case_count: GENERATED_CASE_COUNT,
        maximum_input_bytes: GENERATED_INPUT_BYTES,
        shrink_limit: GENERATED_SHRINK_LIMIT,
        schema: identity(SCHEMA_IDENTITY_BYTE),
        relation: identity(RELATION_IDENTITY_BYTE),
    };
    let first = differential_execution_core::generate_cases(profile);
    let second = differential_execution_core::generate_cases(profile);
    assert_eq!(first, second);
    match first {
        Ok(report) => {
            let base = report.cases[0].identity;
            let transformed = report.cases[1].identity;
            assert_eq!(
                differential_execution_core::check_metamorphic_relation(
                    base,
                    transformed,
                    identity(BASE_PROPERTY_BYTE),
                    identity(CHANGED_PROPERTY_BYTE),
                ),
                differential_execution_core::MetamorphicVerdict::Violation { base, transformed }
            );
        }
        Err(error) => assert_eq!(Some(error), None),
    }
}
