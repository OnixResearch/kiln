//! Positive and negative maintained test-class inventory checks.

// r[verify onix.differential_harness.test_classes.positive]
// r[verify onix.differential_harness.test_classes.negative]
fn complete_inventory() -> differential_execution_core::TestClassInventory {
    differential_execution_core::TestClassInventory {
        positive: vec![
            differential_execution_core::PositiveTestClass::Value,
            differential_execution_core::PositiveTestClass::Effect,
            differential_execution_core::PositiveTestClass::Continuation,
            differential_execution_core::PositiveTestClass::Interrupt,
            differential_execution_core::PositiveTestClass::FinalState,
        ],
        negative: vec![
            differential_execution_core::NegativeTestClass::Malformed,
            differential_execution_core::NegativeTestClass::Rejection,
            differential_execution_core::NegativeTestClass::Trap,
            differential_execution_core::NegativeTestClass::Limit,
            differential_execution_core::NegativeTestClass::EffectDenial,
            differential_execution_core::NegativeTestClass::StateDivergence,
        ],
    }
}

#[test]
fn complete_classes_pass_and_missing_denial_fails() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    assert_eq!(
        differential_execution_core::validate_test_classes(&complete_inventory()),
        Ok(())
    );
    let mut incomplete = complete_inventory();
    incomplete
        .negative
        .retain(|class| *class != differential_execution_core::NegativeTestClass::EffectDenial);
    assert_eq!(
        differential_execution_core::validate_test_classes(&incomplete),
        Err(
            differential_execution_core::TestClassError::MissingNegative(
                differential_execution_core::NegativeTestClass::EffectDenial,
            )
        )
    );
}
