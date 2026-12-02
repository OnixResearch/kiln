//! Unavailable observations, obligation completion gating, evidence, and display tests.

#[test]
// r[verify kiln.selected_work.attempts.scenario.unavailable]
fn unavailable_is_distinct_from_an_unselected_or_empty_section() {
    let mut unavailable =
        super::super::SelectedWorkHistory::new(super::super::IntakeProfile::TypedSnapshotV1);
    unavailable
        .observe(super::super::SelectedWorkObservation::Unavailable {
            reason: "selected-work read timed out".into(),
            refusal: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let surface = unavailable.surface().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        surface.observation,
        super::super::SurfaceObservation::Unavailable
    );
    assert!(surface.guidance.is_none());

    let mut empty =
        super::super::SelectedWorkHistory::new(super::super::IntakeProfile::TypedSnapshotV1);
    empty
        .observe(super::super::SelectedWorkObservation::Admitted {
            snapshot: alloc::boxed::Box::new(super::setup::snapshot(
                'd',
                '5',
                super::super::ObligationSection::NotSelected,
            )),
            target: None,
        })
        .unwrap_or_else(|_| unreachable!());
    let surface = empty.surface().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        surface.observation,
        super::super::SurfaceObservation::Admitted
    );
    let guidance = surface.guidance.unwrap_or_else(|| unreachable!());
    assert_eq!(
        guidance.availability,
        super::super::GuidanceAvailability::NotSelected
    );
    assert!(guidance.obligations.is_empty());

    let mut legacy = super::super::SelectedWorkHistory::new(
        super::super::IntakeProfile::LegacyReadinessCompatibility,
    );
    assert!(
        legacy
            .observe(super::super::SelectedWorkObservation::Admitted {
                snapshot: alloc::boxed::Box::new(super::helpers::planned()),
                target: None,
            })
            .is_err()
    );
}

fn assert_check_state_and_stale_gaps() {
    let missing = super::helpers::decide(
        &super::helpers::proved(),
        &super::helpers::passing_checks()
            .into_iter()
            .take(1)
            .collect::<alloc::vec::Vec<_>>(),
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert_eq!(
        super::helpers::gaps(&missing),
        alloc::vec![(
            "verify.receipt".into(),
            super::super::GapReason::MissingCheck
        )]
    );

    for (state, reason) in [
        (
            super::super::CheckState::Skipped,
            super::super::GapReason::SkippedCheck,
        ),
        (
            super::super::CheckState::Unknown,
            super::super::GapReason::UnknownCheck,
        ),
        (
            super::super::CheckState::Interrupted,
            super::super::GapReason::InterruptedCheck,
        ),
        (
            super::super::CheckState::Failed,
            super::super::GapReason::FailedCheck,
        ),
    ] {
        let mut checks = super::helpers::passing_checks();
        if let Some(check) = checks.get_mut(1) {
            check.state = state;
        }
        let decision = super::helpers::decide(
            &super::helpers::proved(),
            &checks,
            Some(super::super::AuthoritativeVerdict::Passed),
        );
        assert_eq!(
            super::helpers::gaps(&decision),
            alloc::vec![("verify.receipt".into(), reason)]
        );
    }

    let mut stale = super::helpers::passing_checks();
    if let Some(check) = stale.first_mut() {
        check.candidate = super::setup::h('8');
    }
    let decision = super::helpers::decide(
        &super::helpers::proved(),
        &stale,
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert_eq!(
        super::helpers::gaps(&decision),
        alloc::vec![(
            "verify.contract".into(),
            super::super::GapReason::StaleCandidate
        )]
    );
}

fn assert_authoritative_and_selection_gaps() {
    let decision = super::helpers::decide(
        &super::helpers::proved(),
        &super::helpers::passing_checks(),
        None,
    );
    assert_eq!(
        super::helpers::gaps(&decision),
        alloc::vec![(
            "verify".into(),
            super::super::GapReason::AuthoritativeMissing
        )]
    );
    let decision = super::helpers::decide(
        &super::helpers::proved(),
        &super::helpers::passing_checks(),
        Some(super::super::AuthoritativeVerdict::Unknown),
    );
    assert_eq!(
        super::helpers::gaps(&decision),
        alloc::vec![(
            "verify".into(),
            super::super::GapReason::AuthoritativeUnknown
        )]
    );

    let mut selection_missing = super::helpers::proved();
    if let super::super::ObligationSection::Exported(plan) = &mut selection_missing.obligations
        && let Some(node) = plan.nodes.get_mut(2)
    {
        node.selection = super::super::NodeSelection::SelectionMissing;
    }
    let decision = super::helpers::decide(
        &selection_missing,
        &super::helpers::passing_checks(),
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert!(super::helpers::gaps(&decision).contains(&(
        "verify.receipt".into(),
        super::super::GapReason::SelectionMissing
    )));
}

#[test]
// r[verify kiln.selected_work.completion]
fn only_exact_passing_evidence_with_authoritative_completion_completes() {
    let complete = super::helpers::decide(
        &super::helpers::proved(),
        &super::helpers::passing_checks(),
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert!(complete.complete(), "{complete:?}");
    assert_check_state_and_stale_gaps();

    // A complete unselected alternative never substitutes for the selected one.
    let mut crossed = super::helpers::passing_checks();
    crossed.truncate(1);
    crossed.push(super::helpers::check(
        "verify.manual",
        "manual.review",
        super::super::CheckState::Passed,
    ));
    let decision = super::helpers::decide(
        &super::helpers::proved(),
        &crossed,
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert_eq!(
        super::helpers::gaps(&decision),
        alloc::vec![(
            "verify.receipt".into(),
            super::super::GapReason::MissingCheck
        )]
    );

    // Passing checks cannot override the producer's unproved evaluation.
    let decision = super::helpers::decide(
        &super::helpers::planned(),
        &super::helpers::passing_checks(),
        Some(super::super::AuthoritativeVerdict::Passed),
    );
    assert!(super::helpers::gaps(&decision).contains(&(
        "verify".into(),
        super::super::GapReason::ProducerNotDelivered
    )));
    assert!(super::helpers::gaps(&decision).contains(&(
        "verify.receipt".into(),
        super::super::GapReason::ProducerRemaining
    )));
    assert_authoritative_and_selection_gaps();
}

#[test]
fn producer_evidence_comes_only_from_bound_canonical_checks() {
    let mut checks = super::helpers::passing_checks();
    checks.push(super::helpers::check(
        "verify.contract",
        "receipt.contract",
        super::super::CheckState::Skipped,
    ));
    let mut stale = super::helpers::check(
        "verify.receipt",
        "receipt.freshness",
        super::super::CheckState::Passed,
    );
    stale.subject = super::setup::h('e');
    checks.push(stale);
    let observations = super::super::evidence_observations(
        &super::helpers::contract(),
        &super::setup::h('9'),
        &checks,
    );
    assert_eq!(observations.len(), 3);
    assert_eq!(
        observations.last().map(|item| item.state),
        Some(super::super::EvidenceObservationState::Unknown)
    );
    assert!(
        observations
            .iter()
            .all(|item| item.subject == super::setup::h('b'))
    );
}

#[test]
// r[verify kiln.selected_work.display.scenario.resubmit]
fn restricted_display_cannot_become_an_admitted_snapshot() {
    let display = super::super::restricted_display(&super::helpers::planned(), "operator")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(display.schema, super::super::SELECTED_WORK_DISPLAY_SCHEMA);
    assert_eq!(display.coverage, super::super::DisplayCoverage::Restricted);
    let bytes = serde_json::to_vec(&display).unwrap_or_else(|_| unreachable!());
    assert!(serde_json::from_slice::<super::super::AdmittedSelectedWork>(&bytes).is_err());
    let mut tampered = super::helpers::contract();
    tampered.snapshot.policy = super::setup::h('e');
    assert!(tampered.verify().is_err());
    let mut incomplete = super::helpers::planned();
    incomplete.enumeration.complete = false;
    assert!(
        super::super::bind_attempt(super::setup::h('a'), super::setup::h('b'), None, incomplete)
            .is_err()
    );
}
