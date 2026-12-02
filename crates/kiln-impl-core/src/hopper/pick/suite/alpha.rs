//! Reference identity, guidance determinism, replanning, and history tests.

#[test]
// r[verify kiln.selected_work.references.scenario.distinct]
fn reference_kinds_and_scopes_stay_distinct_and_facts_survive() {
    let work = super::helpers::planned();
    let references = work.references();
    assert_eq!(references.len(), 2);
    assert!(references.iter().any(|r| {
        r.kind == super::super::ReferenceKind::Requirement
            && r.scope == super::super::ReferenceScope::Change
    }));
    assert!(references.iter().any(|r| {
        r.kind == super::super::ReferenceKind::Acceptance
            && r.scope == super::super::ReferenceScope::Task("t1".into())
    }));
    assert!(work.completion_only());
    assert_eq!(
        work.stage("completion").map(|stage| stage.state),
        Some(super::super::StageState::Blocked)
    );
    assert_eq!(
        work.readiness.blockers.first().map(|b| b.id.as_str()),
        Some("completion.missing-results")
    );
    let mut implementation = work;
    implementation
        .remaining
        .push(super::super::RemainingWorkFact {
            kind: super::super::RemainingKind::Implementation,
            state: super::super::FactState::Ready,
            subject: None,
        });
    assert!(!implementation.completion_only());
}

#[test]
fn guidance_is_deterministic_and_unselected_alternatives_never_contribute() {
    let first = super::super::guidance_projection(&super::helpers::planned())
        .unwrap_or_else(|_| unreachable!());
    let second = super::super::guidance_projection(&super::helpers::planned())
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(first, second);
    let state = |id: &str| {
        first
            .obligations
            .iter()
            .find(|brief| brief.id == id)
            .map(|brief| brief.state)
    };
    assert_eq!(
        state("verify.contract"),
        Some(super::super::BriefState::Remaining)
    );
    assert_eq!(
        state("verify.manual"),
        Some(super::super::BriefState::NotContributing)
    );
    let done = super::super::guidance_projection(&super::helpers::proved())
        .unwrap_or_else(|_| unreachable!());
    assert_ne!(done.identity, first.identity);
    assert_eq!(
        done.obligations
            .iter()
            .find(|brief| brief.id == "verify.receipt")
            .map(|brief| brief.state),
        Some(super::super::BriefState::Satisfied)
    );
}

#[test]
// r[verify kiln.selected_work.attempts.scenario.replan]
fn changed_inputs_replan_while_evaluation_changes_refresh() {
    let bound = super::helpers::contract();
    let same = super::super::classify_observation(
        &bound,
        &super::helpers::planned(),
        Some(&super::setup::h('c')),
    );
    assert_eq!(same.kind, super::super::TransitionKind::Unchanged);
    let refreshed = super::super::classify_observation(
        &bound,
        &super::helpers::proved(),
        Some(&super::setup::h('c')),
    );
    assert_eq!(refreshed.kind, super::super::TransitionKind::Refresh);
    assert_eq!(
        refreshed.changed,
        alloc::vec![
            super::super::CohortField::Obligations,
            super::super::CohortField::Observation,
        ]
    );
    type Edit = fn(&mut super::super::AdmittedSelectedWork);
    let edits: [(super::super::CohortField, Edit); 6] = [
        (super::super::CohortField::Source, |w| {
            w.cohort.source = super::setup::h('e');
        }),
        (super::super::CohortField::Intent, |w| {
            w.cohort.intent = super::setup::h('e');
        }),
        (super::super::CohortField::Context, |w| {
            w.cohort.context = super::setup::h('e');
        }),
        (super::super::CohortField::VerificationSubject, |w| {
            w.cohort.verification_subject = super::setup::h('e');
        }),
        (super::super::CohortField::Policy, |w| {
            w.policy = super::setup::h('e');
        }),
        (super::super::CohortField::Dependencies, |w| {
            w.cohort.dependencies = super::setup::h('e');
        }),
    ];
    for (field, edit) in edits {
        let mut observed = super::helpers::planned();
        observed.snapshot = super::setup::h('e');
        edit(&mut observed);
        let transition =
            super::super::classify_observation(&bound, &observed, Some(&super::setup::h('c')));
        assert_eq!(
            transition.kind,
            super::super::TransitionKind::Replan,
            "{field:?}"
        );
        assert!(transition.changed.contains(&field));
    }
    let moved = super::super::classify_observation(
        &bound,
        &super::helpers::planned(),
        Some(&super::setup::h('d')),
    );
    assert_eq!(moved.kind, super::super::TransitionKind::Replan);
    assert_eq!(
        moved.changed,
        alloc::vec![super::super::CohortField::Target]
    );
    assert_eq!(bound, super::helpers::contract());
}

#[test]
fn history_keeps_in_flight_contract_and_retains_superseded_ones() {
    let mut history =
        super::super::SelectedWorkHistory::new(super::super::IntakeProfile::TypedSnapshotV1);
    history
        .observe(super::super::SelectedWorkObservation::Admitted {
            snapshot: alloc::boxed::Box::new(super::helpers::planned()),
            target: Some(super::setup::h('c')),
        })
        .unwrap_or_else(|_| unreachable!());
    let first = super::helpers::contract();
    history
        .bind(first.clone())
        .unwrap_or_else(|_| unreachable!());
    let mut changed = super::helpers::planned();
    changed.snapshot = super::setup::h('e');
    changed.cohort.source = super::setup::h('e');
    let transition = history
        .observe(super::super::SelectedWorkObservation::Admitted {
            snapshot: alloc::boxed::Box::new(changed.clone()),
            target: Some(super::setup::h('c')),
        })
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(transition.kind, super::super::TransitionKind::Replan);
    assert_eq!(history.current.as_ref(), Some(&first));
    let rewrite = super::super::bind_attempt(
        super::setup::h('a'),
        super::setup::h('b'),
        Some(super::setup::h('c')),
        changed.clone(),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        history.bind(rewrite).err().map(|error| error.code),
        Some("selected_work_in_flight".into())
    );
    let successor = super::super::bind_attempt(
        super::setup::h('d'),
        super::setup::h('b'),
        Some(super::setup::h('c')),
        changed,
    )
    .unwrap_or_else(|_| unreachable!());
    history
        .bind(successor.clone())
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        history
            .contract_for(&super::setup::h('a'))
            .map(|(currency, c)| (currency, c.identity.clone())),
        Some((super::super::Currency::Historical, first.identity.clone()))
    );
    assert_eq!(
        history
            .contract_for(&super::setup::h('d'))
            .map(|(currency, _)| currency),
        Some(super::super::Currency::Current)
    );
    assert_eq!(
        history.historical.first().map(|item| item.transition),
        Some(super::super::TransitionKind::Replan)
    );
    let surface = history.surface().unwrap_or_else(|_| unreachable!());
    assert_eq!(surface.current_contract, Some(successor.identity));
    assert_eq!(surface.historical_contracts, alloc::vec![first.identity]);
}
