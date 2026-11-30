//! Positive and negative reconciliation-core contract tests.

extern crate transactional_reconciliation_core as reconciliation;

const FIRST_BYTE: u8 = 1;
const SECOND_BYTE: u8 = 2;
const THIRD_BYTE: u8 = 3;
const FOURTH_BYTE: u8 = 4;
const FIFTH_BYTE: u8 = 5;
const SIXTH_BYTE: u8 = 6;
const SEVENTH_BYTE: u8 = 7;
const EIGHTH_BYTE: u8 = 8;
const NINTH_BYTE: u8 = 9;
const INITIAL_REVISION: u64 = 7;
const INITIAL_GENERATION: u64 = 3;
const OPERATION_BOUND: u32 = 8;
const PREREQUISITE_BOUND: u32 = 8;
const TEST_DIGEST_BYTES: usize = 32;
const EXPECTED_OPERATION_COUNT: usize = 2;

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

fn planning_input(
    reverse_order: bool,
) -> Result<reconciliation::PlanningInput, reconciliation::CoreError> {
    let first = reconciliation::OperationDraft::new(
        identity(FOURTH_BYTE)?,
        identity(FIFTH_BYTE)?,
        reconciliation::Generation::observed(INITIAL_GENERATION),
        identity(SIXTH_BYTE)?,
    );
    let second = reconciliation::OperationDraft::new(
        identity(SEVENTH_BYTE)?,
        identity(EIGHTH_BYTE)?,
        reconciliation::Generation::observed(INITIAL_GENERATION),
        identity(NINTH_BYTE)?,
    );
    debug_assert_ne!(first, second);
    let operations = if reverse_order {
        vec![second, first]
    } else {
        vec![first, second]
    };
    debug_assert_eq!(operations.len(), EXPECTED_OPERATION_COUNT);
    Ok(reconciliation::PlanningInput::new(
        reconciliation::Revision::observed(INITIAL_REVISION),
        identity(FIRST_BYTE)?,
        identity(SECOND_BYTE)?,
        vec![reconciliation::Prerequisite::new(
            identity(THIRD_BYTE)?,
            identity(FOURTH_BYTE)?,
        )],
        operations,
    ))
}

fn current() -> Result<reconciliation::CurrentFacts, reconciliation::CoreError> {
    Ok(reconciliation::CurrentFacts::new(
        reconciliation::Revision::observed(INITIAL_REVISION),
        identity(FIRST_BYTE)?,
        identity(SECOND_BYTE)?,
        vec![reconciliation::Prerequisite::new(
            identity(THIRD_BYTE)?,
            identity(FOURTH_BYTE)?,
        )],
    ))
}

#[test]
fn equal_inputs_and_reordered_operations_have_one_identity() -> Result<(), reconciliation::CoreError>
{
    let first = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let reordered = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(true)?)?;

    assert_eq!(first, reordered);
    assert_eq!(first.operations().len(), EXPECTED_OPERATION_COUNT);
    Ok(())
}

#[test]
fn changed_desired_state_and_stale_facts_fail_closed() -> Result<(), reconciliation::CoreError> {
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let changed = reconciliation::CurrentFacts::new(
        reconciliation::Revision::observed(INITIAL_REVISION),
        identity(NINTH_BYTE)?,
        identity(SECOND_BYTE)?,
        vec![reconciliation::Prerequisite::new(
            identity(THIRD_BYTE)?,
            identity(FOURTH_BYTE)?,
        )],
    );

    assert_eq!(reconciliation::check_freshness(&plan, &current()?), Ok(()));
    assert_eq!(
        reconciliation::check_freshness(&plan, &changed),
        Err(reconciliation::FreshnessError::DesiredState)
    );
    Ok(())
}

#[test]
fn publication_requires_exact_predecessor_successor_and_content()
-> Result<(), reconciliation::CoreError> {
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let content = identity(NINTH_BYTE)?;
    let command = reconciliation::plan_publication(&plan, &current()?, content)?;
    let exact = reconciliation::PublicationObservation::Applied {
        predecessor: command.expected_revision(),
        successor: command.successor_revision(),
        successor_content_identity: content,
    };
    let wrong = reconciliation::PublicationObservation::Applied {
        predecessor: command.expected_revision(),
        successor: command.successor_revision(),
        successor_content_identity: identity(EIGHTH_BYTE)?,
    };

    assert_eq!(
        reconciliation::classify_publication(&command, exact),
        reconciliation::PublicationClassification::Published
    );
    assert_eq!(
        reconciliation::classify_publication(&command, wrong),
        reconciliation::PublicationClassification::Invalid
    );
    assert_eq!(
        reconciliation::classify_publication(
            &command,
            reconciliation::PublicationObservation::OutcomeUnknown
        ),
        reconciliation::PublicationClassification::Uncertain
    );
    Ok(())
}

#[test]
fn only_exact_durable_reservation_admits_dispatch() -> Result<(), reconciliation::CoreError> {
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let operation = plan.operations()[0].idempotency_identity();
    let reservation = reconciliation::reserve_attempt(&plan, operation, identity(NINTH_BYTE)?)?;

    assert!(
        reconciliation::admit_dispatch(
            &plan,
            &current()?,
            reservation,
            reconciliation::ReservationObservation::Missing
        )
        .is_err()
    );
    let dispatch = reconciliation::admit_dispatch(
        &plan,
        &current()?,
        reservation,
        reconciliation::ReservationObservation::Durable(reservation),
    )?;
    assert_eq!(dispatch.attempt_identity(), reservation.attempt_identity());
    Ok(())
}

#[test]
fn missing_or_foreign_terminal_remains_pending_unobserved() -> Result<(), reconciliation::CoreError>
{
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let operation = plan.operations()[0].idempotency_identity();
    let reservation = reconciliation::reserve_attempt(&plan, operation, identity(EIGHTH_BYTE)?)?;
    let foreign = reconciliation::TerminalObservation::new(
        plan.identity(),
        operation,
        identity(NINTH_BYTE)?,
        reconciliation::EffectTerminal::Succeeded(identity(SEVENTH_BYTE)?),
    );

    assert_eq!(
        reconciliation::recover_attempt(reservation, None),
        reconciliation::RecoveryDecision::PendingUnobserved
    );
    assert_eq!(
        reconciliation::recover_attempt(reservation, Some(foreign)),
        reconciliation::RecoveryDecision::PendingUnobserved
    );
    Ok(())
}

#[test]
fn exact_terminal_settles_and_retry_requires_acknowledgement()
-> Result<(), reconciliation::CoreError> {
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let operation = plan.operations()[0].idempotency_identity();
    let reservation = reconciliation::reserve_attempt(&plan, operation, identity(EIGHTH_BYTE)?)?;
    let terminal = reconciliation::EffectTerminal::Succeeded(identity(SEVENTH_BYTE)?);
    let observation = reconciliation::TerminalObservation::new(
        plan.identity(),
        operation,
        reservation.attempt_identity(),
        terminal,
    );

    assert_eq!(
        reconciliation::recover_attempt(reservation, Some(observation)),
        reconciliation::RecoveryDecision::Terminal(terminal)
    );
    assert_eq!(
        reconciliation::plan_retry(
            &plan,
            &current()?,
            reconciliation::AttemptState::PendingUnobserved(reservation),
            identity(NINTH_BYTE)?,
            reconciliation::DuplicateRiskAcknowledgement::Missing,
        ),
        Err(reconciliation::CoreError::AcknowledgementRequired)
    );
    let retry = reconciliation::plan_retry(
        &plan,
        &current()?,
        reconciliation::AttemptState::PendingUnobserved(reservation),
        identity(NINTH_BYTE)?,
        reconciliation::DuplicateRiskAcknowledgement::Accepted,
    )?;
    assert_eq!(
        retry.idempotency_identity(),
        reservation.idempotency_identity()
    );
    assert_ne!(retry.attempt_identity(), reservation.attempt_identity());
    Ok(())
}

#[test]
fn abandonment_preserves_unknown_and_rejects_terminal_state()
-> Result<(), reconciliation::CoreError> {
    let plan = reconciliation::build_plan(&TestBlake3, limits()?, planning_input(false)?)?;
    let operation = plan.operations()[0].idempotency_identity();
    let reservation = reconciliation::reserve_attempt(&plan, operation, identity(EIGHTH_BYTE)?)?;

    assert_eq!(
        reconciliation::abandon_attempt(
            reconciliation::AttemptState::PendingUnobserved(reservation),
            reconciliation::UnknownOutcomeAcknowledgement::Accepted,
        ),
        Ok(reconciliation::AbandonDecision::AbandonedUnknown)
    );
    assert_eq!(
        reconciliation::abandon_attempt(
            reconciliation::AttemptState::Terminal(reconciliation::EffectTerminal::Failed(
                identity(NINTH_BYTE)?
            )),
            reconciliation::UnknownOutcomeAcknowledgement::Accepted,
        ),
        Err(reconciliation::CoreError::AttemptNotPending)
    );
    Ok(())
}
