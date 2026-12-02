//! Convenience builders for contracts, checks, and campaign member observations.

pub(super) fn planned() -> super::super::AdmittedSelectedWork {
    super::setup::snapshot(
        'd',
        '5',
        super::super::ObligationSection::Exported(alloc::boxed::Box::new(super::setup::plan(
            super::super::ObligationOutcome::Unknown,
            &[],
            &["verify.contract", "verify.receipt"],
        ))),
    )
}

pub(super) fn proved() -> super::super::AdmittedSelectedWork {
    super::setup::snapshot(
        'e',
        '6',
        super::super::ObligationSection::Exported(alloc::boxed::Box::new(super::setup::plan(
            super::super::ObligationOutcome::Proved,
            &["verify", "verify.contract", "verify.receipt"],
            &[],
        ))),
    )
}

pub(super) fn contract() -> super::super::AttemptSnapshotContract {
    super::super::bind_attempt(
        super::setup::h('a'),
        super::setup::h('b'),
        Some(super::setup::h('c')),
        planned(),
    )
    .unwrap_or_else(|_| unreachable!())
}

/// `_node` names the obligation the predicate belongs to, for readability.
pub(super) fn check(
    _node: &str,
    predicate: &str,
    state: super::super::CheckState,
) -> super::super::CanonicalCheckObservation {
    super::super::CanonicalCheckObservation {
        check: super::setup::h(if state == super::super::CheckState::Passed {
            'd'
        } else {
            'e'
        }),
        predicate: predicate.into(),
        requirement_id: alloc::format!("req.{predicate}"),
        revision: super::setup::h('d'),
        subject: super::setup::h('b'),
        context: super::setup::h('c'),
        policy: super::setup::h('a'),
        candidate: super::setup::h('9'),
        state,
    }
}

pub(super) fn passing_checks() -> alloc::vec::Vec<super::super::CanonicalCheckObservation> {
    alloc::vec![
        check(
            "verify.contract",
            "receipt.contract",
            super::super::CheckState::Passed
        ),
        check(
            "verify.receipt",
            "receipt.freshness",
            super::super::CheckState::Passed
        ),
    ]
}

pub(super) fn authoritative(
    verdict: super::super::AuthoritativeVerdict,
) -> super::super::AuthoritativeCompletion {
    super::super::AuthoritativeCompletion {
        subject: super::setup::h('b'),
        policy: super::setup::h('a'),
        candidate: super::setup::h('9'),
        verdict,
    }
}

pub(super) fn gaps(
    decision: &super::super::ObligationCompletion,
) -> alloc::vec::Vec<(alloc::string::String, super::super::GapReason)> {
    match decision {
        super::super::ObligationCompletion::Complete { .. } => alloc::vec::Vec::new(),
        super::super::ObligationCompletion::Incomplete { gaps, .. } => gaps
            .iter()
            .map(|gap| (gap.obligation.clone(), gap.reason))
            .collect(),
    }
}

pub(super) fn decide(
    evaluated: &super::super::AdmittedSelectedWork,
    checks: &[super::super::CanonicalCheckObservation],
    verdict: Option<super::super::AuthoritativeVerdict>,
) -> super::super::ObligationCompletion {
    let result = verdict.map(authoritative);
    super::super::decide_obligation_completion(
        &contract(),
        evaluated,
        &super::setup::h('9'),
        checks,
        result.as_ref(),
    )
    .unwrap_or_else(|_| unreachable!())
}

pub(super) fn implementing() -> super::super::AdmittedSelectedWork {
    let mut work = planned();
    work.remaining.push(super::super::RemainingWorkFact {
        kind: super::super::RemainingKind::Implementation,
        state: super::super::FactState::Ready,
        subject: None,
    });
    for unit in &mut work.units {
        unit.state = super::super::UnitState::Ready;
    }
    work.readiness.stages = super::super::PLANNING_STAGES
        .iter()
        .map(|stage| super::super::StageReadiness {
            stage: (*stage).into(),
            state: super::super::StageState::Ready,
            decision: super::setup::h('2'),
        })
        .collect();
    work.readiness.blockers.clear();
    work
}

pub(super) fn admitted(
    work: super::super::AdmittedSelectedWork,
) -> super::super::SelectedWorkObservation {
    super::super::SelectedWorkObservation::Admitted {
        snapshot: alloc::boxed::Box::new(work),
        target: None,
    }
}

pub(super) fn member(stage: crate::campaign::MemberStage) -> crate::campaign::MemberObservation {
    crate::campaign::MemberObservation {
        member: "change/t1".into(),
        stage,
        enumeration: crate::campaign::EnumerationState::Complete,
        source_identity: Some(super::setup::h('a')),
        policy_identity: super::setup::h('a'),
        subject_identity: Some(super::setup::h('b')),
        integration_target_identity: None,
        profile_identity: super::setup::h('a'),
        dependencies: alloc::vec::Vec::new(),
        remaining_obligations: alloc::collections::BTreeSet::new(),
        dependency_reason: None,
        canonical_work_key: Some(super::setup::h('a')),
        work_identity: Some(super::setup::h('b')),
        attempt_identity: None,
        attempt_fence: None,
        context_identity: None,
        native_context_identity: None,
        context_freshness: crate::campaign::Freshness::NotApplicable,
        candidate_freshness: crate::campaign::Freshness::Unknown,
        policy_freshness: crate::campaign::Freshness::Current,
        verifier_freshness: crate::campaign::Freshness::Unknown,
        target_freshness: crate::campaign::Freshness::Current,
        evidence: alloc::vec::Vec::new(),
        blockers: alloc::vec::Vec::new(),
        required_checks_satisfied: false,
        required_reviews_satisfied: false,
        delivery_route_supported: Some(true),
        recovery: None,
        consumed_budget: 0,
        reserved_budget: 0,
        unknown_budget: 0,
        cancelled: false,
    }
}
