//! Positive and negative persistence-observation tests.

extern crate transactional_reconciliation_core as reconciliation;

const FIRST_BYTE: u8 = 31;
const SECOND_BYTE: u8 = 32;
const THIRD_BYTE: u8 = 33;
const FOURTH_BYTE: u8 = 34;
const FIFTH_BYTE: u8 = 35;
const SIXTH_BYTE: u8 = 36;
const SEVENTH_BYTE: u8 = 37;
const EIGHTH_BYTE: u8 = 38;
const NINTH_BYTE: u8 = 39;
const DIGEST_BYTES: usize = 32;
const OBSERVED_REVISION: u64 = 8;
const OPERATION_GENERATION: u64 = 2;
const OPERATION_BOUND: u32 = 2;
const PREREQUISITE_BOUND: u32 = 2;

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
    reconciliation::Identity::new([byte; DIGEST_BYTES])
}

#[derive(Clone, Copy)]
struct Fixture {
    binding: reconciliation::PersistenceBinding,
    reservation: reconciliation::AttemptReservation,
    publication: reconciliation::PublicationIntent,
    operation_identity: reconciliation::Identity,
}

fn fixture() -> Result<Fixture, reconciliation::CoreError> {
    let revision = reconciliation::Revision::observed(OBSERVED_REVISION);
    let desired = identity(FIRST_BYTE)?;
    let policy = identity(SECOND_BYTE)?;
    let plan = reconciliation::build_plan(
        &TestBlake3,
        reconciliation::Limits::new(
            reconciliation::Bound::new(OPERATION_BOUND)?,
            reconciliation::Bound::new(PREREQUISITE_BOUND)?,
        ),
        reconciliation::PlanningInput::new(
            revision,
            desired,
            policy,
            Vec::new(),
            vec![reconciliation::OperationDraft::new(
                identity(THIRD_BYTE)?,
                identity(FOURTH_BYTE)?,
                reconciliation::Generation::observed(OPERATION_GENERATION),
                identity(FIFTH_BYTE)?,
            )],
        ),
    )?;
    let current = reconciliation::CurrentFacts::new(revision, desired, policy, Vec::new());
    let publication = reconciliation::plan_publication(&plan, &current, identity(SIXTH_BYTE)?)?;
    let operation_identity = plan.operations()[0].idempotency_identity();
    let reservation =
        reconciliation::reserve_attempt(&plan, operation_identity, identity(SEVENTH_BYTE)?)?;
    let binding =
        reconciliation::PersistenceBinding::new(publication, reservation, identity(EIGHTH_BYTE)?)?;
    debug_assert_eq!(binding.plan_identity(), plan.identity());
    debug_assert_eq!(binding.attempt_identity(), reservation.attempt_identity());
    Ok(Fixture {
        binding,
        reservation,
        publication,
        operation_identity,
    })
}

#[test]
fn exact_applied_commit_is_published_and_dispatch_admitted() -> Result<(), reconciliation::CoreError>
{
    let fixture = fixture()?;
    let decision = reconciliation::classify_commit(
        fixture.binding,
        reconciliation::CommitObservation::Applied(fixture.binding),
    );
    let admission = reconciliation::admit_published(decision, fixture.reservation)?;

    assert_eq!(
        decision.state(),
        reconciliation::PersistenceState::Published
    );
    assert_eq!(
        decision.quarantine(),
        reconciliation::QuarantineStatus::Clear
    );
    assert_eq!(admission.binding(), fixture.binding);
    Ok(())
}

#[test]
fn uncertain_commit_quarantines_without_creating_effect_uncertainty()
-> Result<(), reconciliation::CoreError> {
    let fixture = fixture()?;
    let decision = reconciliation::classify_commit(
        fixture.binding,
        reconciliation::CommitObservation::OutcomeUnknown,
    );

    assert_eq!(
        decision.state(),
        reconciliation::PersistenceState::PublicationUnknown
    );
    assert_eq!(
        decision.quarantine(),
        reconciliation::QuarantineStatus::Quarantined(
            reconciliation::QuarantineReason::CommitOutcomeUnknown
        )
    );
    assert_eq!(
        reconciliation::admit_published(decision, fixture.reservation),
        Err(reconciliation::CoreError::PersistenceQuarantined)
    );
    assert_eq!(
        reconciliation::recover_attempt(fixture.reservation, None),
        reconciliation::RecoveryDecision::PendingUnobserved
    );
    Ok(())
}

#[test]
fn reopened_successor_and_prior_clear_quarantine() -> Result<(), reconciliation::CoreError> {
    let fixture = fixture()?;
    let uncertain = reconciliation::classify_commit(
        fixture.binding,
        reconciliation::CommitObservation::OutcomeUnknown,
    );
    let successor = reconciliation::reconcile_read_back(
        uncertain,
        reconciliation::ReadBackObservation::Reservation(fixture.binding),
    )?;
    let prior = reconciliation::reconcile_read_back(
        uncertain,
        reconciliation::ReadBackObservation::Prior {
            revision: fixture.binding.expected_predecessor(),
            content_identity: fixture.binding.predecessor_content_identity(),
        },
    )?;

    assert_eq!(
        successor.state(),
        reconciliation::PersistenceState::Published
    );
    assert_eq!(
        successor.quarantine(),
        reconciliation::QuarantineStatus::Clear
    );
    assert_eq!(
        prior.state(),
        reconciliation::PersistenceState::NotPublished
    );
    assert_eq!(prior.quarantine(), reconciliation::QuarantineStatus::Clear);
    Ok(())
}

#[test]
fn repair_corruption_missing_and_foreign_attempt_stay_blocked()
-> Result<(), reconciliation::CoreError> {
    let fixture = fixture()?;
    let repair = reconciliation::classify_commit(
        fixture.binding,
        reconciliation::CommitObservation::RepairReported,
    );
    let corrupt = reconciliation::classify_commit(
        fixture.binding,
        reconciliation::CommitObservation::Corrupt,
    );
    let missing =
        reconciliation::reconcile_read_back(repair, reconciliation::ReadBackObservation::Missing)?;
    let foreign_reservation = reconciliation::reserve_attempt(
        &reconciliation::build_plan(
            &TestBlake3,
            reconciliation::Limits::new(
                reconciliation::Bound::new(OPERATION_BOUND)?,
                reconciliation::Bound::new(PREREQUISITE_BOUND)?,
            ),
            reconciliation::PlanningInput::new(
                reconciliation::Revision::observed(OBSERVED_REVISION),
                identity(FIRST_BYTE)?,
                identity(SECOND_BYTE)?,
                Vec::new(),
                vec![reconciliation::OperationDraft::new(
                    identity(THIRD_BYTE)?,
                    identity(FOURTH_BYTE)?,
                    reconciliation::Generation::observed(OPERATION_GENERATION),
                    identity(FIFTH_BYTE)?,
                )],
            ),
        )?,
        fixture.operation_identity,
        identity(NINTH_BYTE)?,
    )?;
    let foreign_binding = reconciliation::PersistenceBinding::new(
        fixture.publication,
        foreign_reservation,
        fixture.binding.predecessor_content_identity(),
    )?;
    let conflict = reconciliation::reconcile_read_back(
        repair,
        reconciliation::ReadBackObservation::Reservation(foreign_binding),
    )?;

    assert!(matches!(
        repair.quarantine(),
        reconciliation::QuarantineStatus::Quarantined(
            reconciliation::QuarantineReason::RepairReported
        )
    ));
    assert!(matches!(
        corrupt.quarantine(),
        reconciliation::QuarantineStatus::Quarantined(reconciliation::QuarantineReason::Corrupt)
    ));
    assert!(matches!(
        missing.quarantine(),
        reconciliation::QuarantineStatus::Quarantined(reconciliation::QuarantineReason::Missing)
    ));
    assert_eq!(
        conflict.state(),
        reconciliation::PersistenceState::Conflicting
    );
    assert_eq!(
        reconciliation::admit_published(conflict, fixture.reservation),
        Err(reconciliation::CoreError::PersistenceQuarantined)
    );
    Ok(())
}
