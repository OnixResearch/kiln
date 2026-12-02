//! Typed readiness, campaign intake agreement, and legacy compatibility tests.

#[test]
// r[verify kiln.selected_work.stages]
// r[verify kiln.selected_work.stages.scenario.disagree]
fn typed_profile_follows_the_snapshot_when_legacy_readiness_disagrees() {
    assert_eq!(
        super::super::typed_readiness(&super::helpers::admitted(super::helpers::implementing())),
        super::super::TypedReadiness::Ready
    );
    // Legacy says ready; the snapshot holds the design phase with a stable blocker.
    let mut blocked = super::helpers::implementing();
    for stage in &mut blocked.readiness.stages {
        if stage.stage == "design" {
            stage.state = super::super::StageState::Blocked;
        }
    }
    blocked
        .readiness
        .blockers
        .push(super::super::StableBlocker {
            id: "design.missing-decision".into(),
            stage: "design".into(),
            code: "missing_decision".into(),
            target: "sample".into(),
        });
    let mut observation = super::helpers::member(crate::campaign::MemberStage::Ready);
    observation.apply_intake_readiness(
        super::super::IntakeProfile::TypedSnapshotV1,
        &super::helpers::admitted(blocked),
    );
    assert_eq!(observation.stage, crate::campaign::MemberStage::Blocked);
    assert_eq!(
        observation.blockers,
        alloc::vec![alloc::string::String::from("design.missing-decision")]
    );
    // Legacy says blocked; the snapshot is ready and canonical work exists.
    let mut observation = super::helpers::member(crate::campaign::MemberStage::Blocked);
    observation
        .blockers
        .push("native Cairn workflow status is invalid".into());
    observation.apply_intake_readiness(
        super::super::IntakeProfile::TypedSnapshotV1,
        &super::helpers::admitted(super::helpers::implementing()),
    );
    assert_eq!(observation.stage, crate::campaign::MemberStage::Ready);
    assert!(observation.blockers.is_empty());
    // Ready without canonical work, or legacy artifact work the snapshot no
    // longer calls for, is never selectable.
    let mut observation = super::helpers::member(crate::campaign::MemberStage::Blocked);
    observation.work_identity = None;
    observation.apply_intake_readiness(
        super::super::IntakeProfile::TypedSnapshotV1,
        &super::helpers::admitted(super::helpers::implementing()),
    );
    assert_eq!(observation.stage, crate::campaign::MemberStage::Blocked);
    let mut observation = super::helpers::member(crate::campaign::MemberStage::Selected);
    observation.apply_intake_readiness(
        super::super::IntakeProfile::TypedSnapshotV1,
        &super::helpers::admitted(super::helpers::implementing()),
    );
    assert_eq!(observation.stage, crate::campaign::MemberStage::Blocked);
}

fn hold_cases() -> [(
    super::super::SelectedWorkObservation,
    super::super::HoldReason,
    crate::campaign::EnumerationState,
); 6] {
    let mut incomplete = super::helpers::implementing();
    incomplete.enumeration.complete = false;
    let mut unit = super::helpers::implementing();
    for item in &mut unit.units {
        item.state = super::super::UnitState::Blocked;
    }
    let mut dependency = super::helpers::implementing();
    dependency.dependencies.push(super::super::DependencyFact {
        task: "t1".into(),
        prerequisite: "t0".into(),
        state: super::super::FactState::Unavailable,
        identity: super::setup::h('3'),
    });
    let mut missing_phase = super::helpers::implementing();
    missing_phase
        .readiness
        .stages
        .retain(|stage| stage.stage != "tasks");
    [
        (
            super::super::SelectedWorkObservation::NotObserved,
            super::super::HoldReason::Unobserved,
            crate::campaign::EnumerationState::NotObserved,
        ),
        (
            super::super::SelectedWorkObservation::Unavailable {
                reason: "selected-work read timed out".into(),
                refusal: None,
            },
            super::super::HoldReason::Unavailable,
            crate::campaign::EnumerationState::NotObserved,
        ),
        (
            super::helpers::admitted(incomplete),
            super::super::HoldReason::IncompleteEnumeration,
            crate::campaign::EnumerationState::IncompleteLimit,
        ),
        (
            super::helpers::admitted(unit),
            super::super::HoldReason::UnitBlocked,
            crate::campaign::EnumerationState::Complete,
        ),
        (
            super::helpers::admitted(dependency),
            super::super::HoldReason::DependencyBlocked,
            crate::campaign::EnumerationState::Complete,
        ),
        (
            super::helpers::admitted(missing_phase),
            super::super::HoldReason::PhaseBlocked,
            crate::campaign::EnumerationState::Complete,
        ),
    ]
}

#[test]
// r[verify kiln.selected_work.stages]
fn unavailable_incomplete_or_blocked_snapshot_members_are_never_ready() {
    for (typed, reason, enumeration) in hold_cases() {
        assert!(matches!(
            super::super::typed_readiness(&typed),
            super::super::TypedReadiness::Held { reason: held, .. } if held == reason
        ));
        let mut observation = super::helpers::member(crate::campaign::MemberStage::Ready);
        observation.apply_intake_readiness(super::super::IntakeProfile::TypedSnapshotV1, &typed);
        assert_eq!(
            observation.stage,
            crate::campaign::MemberStage::Blocked,
            "{reason:?}"
        );
        assert_eq!(observation.enumeration, enumeration, "{reason:?}");
        assert!(!observation.blockers.is_empty());
    }
    // Completion-only work is not implementation work.
    assert_eq!(
        super::super::typed_readiness(&super::helpers::admitted(super::helpers::planned())),
        super::super::TypedReadiness::CompletionOnly
    );
    let mut observation = super::helpers::member(crate::campaign::MemberStage::Ready);
    observation.apply_intake_readiness(
        super::super::IntakeProfile::TypedSnapshotV1,
        &super::helpers::admitted(super::helpers::planned()),
    );
    assert_eq!(observation.stage, crate::campaign::MemberStage::Blocked);
}

#[test]
// r[verify kiln.selected_work.stages]
fn legacy_profile_and_in_flight_members_are_unchanged() {
    let held = super::super::SelectedWorkObservation::Unavailable {
        reason: "selected-work read timed out".into(),
        refusal: None,
    };
    for stage in [
        crate::campaign::MemberStage::Ready,
        crate::campaign::MemberStage::Blocked,
        crate::campaign::MemberStage::Selected,
    ] {
        let before = super::helpers::member(stage);
        let mut after = before.clone();
        after.apply_intake_readiness(
            super::super::IntakeProfile::LegacyReadinessCompatibility,
            &held,
        );
        assert_eq!(after, before);
    }
    let before = super::helpers::member(crate::campaign::MemberStage::Executing);
    let mut after = before.clone();
    after.apply_intake_readiness(super::super::IntakeProfile::TypedSnapshotV1, &held);
    assert_eq!(after, before);
}
