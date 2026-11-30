//! Deterministic process-death and observation boundary fixtures.

extern crate transactional_reconciliation_core as reconciliation;

const FIRST_BYTE: u8 = 11;
const SECOND_BYTE: u8 = 12;
const THIRD_BYTE: u8 = 13;
const FOURTH_BYTE: u8 = 14;
const FIFTH_BYTE: u8 = 15;
const SIXTH_BYTE: u8 = 16;
const TEST_DIGEST_BYTES: usize = 32;
const OPERATION_BOUND: u32 = 2;
const PREREQUISITE_BOUND: u32 = 2;
const OBSERVED_REVISION: u64 = 4;
const OPERATION_GENERATION: u64 = 1;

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

fn fixture() -> Result<
    (
        reconciliation::ImmutablePlan,
        reconciliation::CurrentFacts,
        reconciliation::Identity,
    ),
    reconciliation::CoreError,
> {
    let desired = identity(FIRST_BYTE)?;
    let policy = identity(SECOND_BYTE)?;
    let operation = reconciliation::OperationDraft::new(
        identity(THIRD_BYTE)?,
        identity(FOURTH_BYTE)?,
        reconciliation::Generation::observed(OPERATION_GENERATION),
        identity(FIFTH_BYTE)?,
    );
    let input = reconciliation::PlanningInput::new(
        reconciliation::Revision::observed(OBSERVED_REVISION),
        desired,
        policy,
        Vec::new(),
        vec![operation],
    );
    let limits = reconciliation::Limits::new(
        reconciliation::Bound::new(OPERATION_BOUND)?,
        reconciliation::Bound::new(PREREQUISITE_BOUND)?,
    );
    let plan = reconciliation::build_plan(&TestBlake3, limits, input)?;
    let operation_identity = plan.operations()[0].idempotency_identity();
    let current = reconciliation::CurrentFacts::new(
        reconciliation::Revision::observed(OBSERVED_REVISION),
        desired,
        policy,
        Vec::new(),
    );
    debug_assert_eq!(plan.operations().len(), 1);
    debug_assert_eq!(reconciliation::check_freshness(&plan, &current), Ok(()));
    Ok((plan, current, operation_identity))
}

#[test]
fn crash_before_reserve_admits_no_dispatch() -> Result<(), reconciliation::CoreError> {
    let (plan, current, operation_identity) = fixture()?;
    let reservation =
        reconciliation::reserve_attempt(&plan, operation_identity, identity(SIXTH_BYTE)?)?;

    assert_eq!(
        reconciliation::admit_dispatch(
            &plan,
            &current,
            reservation,
            reconciliation::ReservationObservation::Missing,
        ),
        Err(reconciliation::CoreError::ReservationMismatch)
    );
    Ok(())
}

#[test]
fn crashes_after_reserve_and_before_terminal_stay_unknown() -> Result<(), reconciliation::CoreError>
{
    let (plan, current, operation_identity) = fixture()?;
    let reservation =
        reconciliation::reserve_attempt(&plan, operation_identity, identity(SIXTH_BYTE)?)?;
    let dispatch = reconciliation::admit_dispatch(
        &plan,
        &current,
        reservation,
        reconciliation::ReservationObservation::Durable(reservation),
    )?;

    assert_eq!(dispatch.attempt_identity(), reservation.attempt_identity());
    assert_eq!(
        reconciliation::recover_attempt(reservation, None),
        reconciliation::RecoveryDecision::PendingUnobserved
    );
    Ok(())
}
