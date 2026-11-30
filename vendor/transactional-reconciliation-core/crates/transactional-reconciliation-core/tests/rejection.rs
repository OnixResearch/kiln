//! Negative identity and plan-admission tests.

extern crate transactional_reconciliation_core as reconciliation;

const FIRST_BYTE: u8 = 1;
const SECOND_BYTE: u8 = 2;
const FOURTH_BYTE: u8 = 4;
const FIFTH_BYTE: u8 = 5;
const SIXTH_BYTE: u8 = 6;
const INITIAL_REVISION: u64 = 7;
const INITIAL_GENERATION: u64 = 3;
const OPERATION_BOUND: u32 = 8;
const PREREQUISITE_BOUND: u32 = 8;
const TEST_DIGEST_BYTES: usize = 32;

struct TestBlake3;

impl reconciliation::Blake3IdentityDeriver for TestBlake3 {
    fn derive_identity(
        &self,
        framed_bytes: &[u8],
    ) -> Result<reconciliation::Identity, reconciliation::CoreError> {
        reconciliation::Identity::new(*blake3::hash(framed_bytes).as_bytes())
    }
}

fn identity(byte: u8) -> Result<reconciliation::Identity, reconciliation::CoreError> {
    reconciliation::Identity::new([byte; TEST_DIGEST_BYTES])
}

fn limits() -> Result<reconciliation::Limits, reconciliation::CoreError> {
    Ok(reconciliation::Limits::new(
        reconciliation::Bound::new(OPERATION_BOUND)?,
        reconciliation::Bound::new(PREREQUISITE_BOUND)?,
    ))
}

#[test]
fn zero_identity_empty_plan_and_duplicate_operations_are_rejected()
-> Result<(), reconciliation::CoreError> {
    assert_eq!(
        reconciliation::Identity::new([0; TEST_DIGEST_BYTES]),
        Err(reconciliation::CoreError::ZeroIdentity)
    );
    let empty = reconciliation::PlanningInput::new(
        reconciliation::Revision::observed(INITIAL_REVISION),
        identity(FIRST_BYTE)?,
        identity(SECOND_BYTE)?,
        Vec::new(),
        Vec::new(),
    );
    assert_eq!(
        reconciliation::build_plan(&TestBlake3, limits()?, empty),
        Err(reconciliation::CoreError::EmptyPlan)
    );

    let duplicate = reconciliation::OperationDraft::new(
        identity(FOURTH_BYTE)?,
        identity(FIFTH_BYTE)?,
        reconciliation::Generation::observed(INITIAL_GENERATION),
        identity(SIXTH_BYTE)?,
    );
    let input = reconciliation::PlanningInput::new(
        reconciliation::Revision::observed(INITIAL_REVISION),
        identity(FIRST_BYTE)?,
        identity(SECOND_BYTE)?,
        Vec::new(),
        vec![duplicate, duplicate],
    );
    assert_eq!(
        reconciliation::build_plan(&TestBlake3, limits()?, input),
        Err(reconciliation::CoreError::DuplicateOperation)
    );
    Ok(())
}
