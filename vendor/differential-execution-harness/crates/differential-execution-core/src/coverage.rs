//! Required positive and negative semantic test-class inventory.

// r[impl onix.differential_harness.test_classes]
const MAXIMUM_TEST_CLASSES: u32 = 32;

/// Required successful semantic path.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositiveTestClass {
    /// Returned canonical value.
    Value,
    /// Ordered effect.
    Effect,
    /// Continuation checkpoint.
    Continuation,
    /// Interruption handling.
    Interrupt,
    /// Final state identity.
    FinalState,
}

/// Required rejected or divergent semantic path.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NegativeTestClass {
    /// Malformed input.
    Malformed,
    /// Explicit backend rejection.
    Rejection,
    /// Trap outcome.
    Trap,
    /// Resource-limit exhaustion.
    Limit,
    /// Effect denial.
    EffectDenial,
    /// Final-state divergence.
    StateDivergence,
}

/// Maintained semantic test-class inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TestClassInventory {
    /// Successful semantic classes.
    pub positive: alloc::vec::Vec<PositiveTestClass>,
    /// Rejected or divergent semantic classes.
    pub negative: alloc::vec::Vec<NegativeTestClass>,
}

/// Inventory admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestClassError {
    /// The inventory exceeds its explicit bound.
    TooManyClasses,
    /// One required successful class is absent.
    MissingPositive(PositiveTestClass),
    /// One required rejected class is absent.
    MissingNegative(NegativeTestClass),
}

/// Validates all required positive and negative semantic classes.
pub fn validate_test_classes(inventory: &TestClassInventory) -> Result<(), TestClassError> {
    check_bound(inventory.positive.len())?;
    check_bound(inventory.negative.len())?;
    for required in [
        PositiveTestClass::Value,
        PositiveTestClass::Effect,
        PositiveTestClass::Continuation,
        PositiveTestClass::Interrupt,
        PositiveTestClass::FinalState,
    ] {
        if !inventory.positive.contains(&required) {
            return Err(TestClassError::MissingPositive(required));
        }
    }
    for required in [
        NegativeTestClass::Malformed,
        NegativeTestClass::Rejection,
        NegativeTestClass::Trap,
        NegativeTestClass::Limit,
        NegativeTestClass::EffectDenial,
        NegativeTestClass::StateDivergence,
    ] {
        if !inventory.negative.contains(&required) {
            return Err(TestClassError::MissingNegative(required));
        }
    }
    debug_assert!(inventory.positive.len() <= inventory.positive.capacity());
    debug_assert!(inventory.negative.len() <= inventory.negative.capacity());
    Ok(())
}

fn check_bound(found: usize) -> Result<(), TestClassError> {
    let found = u32::try_from(found).map_err(|_| TestClassError::TooManyClasses)?;
    if found > MAXIMUM_TEST_CLASSES {
        return Err(TestClassError::TooManyClasses);
    }
    Ok(())
}
