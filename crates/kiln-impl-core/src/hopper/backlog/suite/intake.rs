//! Admission, deduplication, dependency, and replay tests.

use alloc::string::ToString;

// r[verify kiln.implementation.contract]
#[test]
fn budget_minutes_above_the_reviewed_bound_fail() {
    let mut ledger = super::super::WorkLedger::default();
    let mut candidate = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    candidate.budget.minutes_per_attempt = super::super::MAX_MINUTES_PER_ATTEMPT + 1;
    let error = ledger
        .admit(&candidate, None, &super::fixture::enrollment())
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(error.code.as_str(), "implementation_budget");
}

// r[verify kiln.implementation.replay] r[verify kiln.implementation.replay.scenario.duplicate]
#[test]
fn duplicate_and_out_of_order_observations_change_nothing() {
    let mut ledger = super::super::WorkLedger::default();
    let mut first = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    assert!(matches!(
        ledger.admit(&first, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted { .. })
    ));
    let admitted = ledger
        .current()
        .next()
        .cloned()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        ledger.admit(&first, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Duplicate {
            identity: first.identity().unwrap_or_else(|_| unreachable!()),
        })
    );
    first.revision = 2;
    first.requested_outcome = "different".to_string();
    assert!(matches!(
        ledger.admit(&first, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Superseded { .. })
    ));
    first.revision = 1;
    assert!(matches!(
        ledger.admit(&first, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Stale { .. })
    ));
    assert_eq!(ledger.current().count(), 1);
    assert_eq!(ledger.superseded().len(), 1);
    assert_eq!(
        ledger.current().next(),
        Some(&{
            let mut newer = admitted;
            newer.revision = 2;
            newer.requested_outcome = "different".to_string();
            newer
        })
    );
}

// r[verify kiln.implementation.mapping] r[verify kiln.implementation.mapping.scenario.linked] r[verify kiln.implementation.mapping.scenario.forged]
#[test]
fn explicit_mapping_merges_linked_units_and_rejects_forgeries() {
    let issue = super::fixture::source(super::super::WorkSourceKind::GitHubIssue, "44", '1');
    let task = super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "change/task-1",
        '2',
    );
    let mut linked = super::fixture::work(alloc::vec![issue.clone(), task.clone()]);
    let mapping = super::super::SourceMapping {
        issue,
        tasks: alloc::vec![task],
    };
    let mut ledger = super::super::WorkLedger::default();
    assert!(
        ledger
            .admit(&linked, Some(&mapping), &super::fixture::enrollment())
            .is_ok()
    );
    assert_eq!(ledger.current().count(), 1);

    let unrelated = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "other/task-1",
        '3',
    )]);
    assert!(
        ledger
            .admit(&unrelated, None, &super::fixture::enrollment())
            .is_ok()
    );
    assert_eq!(ledger.current().count(), 2);

    linked.aliases.push(super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "forged",
        '4',
    ));
    assert_eq!(
        ledger
            .admit(&linked, Some(&mapping), &super::fixture::enrollment())
            .map(|_| ()),
        Err(super::super::refusal(
            "implementation_mapping_forged",
            "work.mapping",
            "source mapping does not match the admitted aliases",
        ))
    );
}

// r[verify kiln.implementation.eligibility] r[verify kiln.implementation.eligibility.scenario.blocked]
#[test]
fn missing_dependencies_and_cycles_are_blocked_not_executable() {
    let mut ledger = super::super::WorkLedger::default();
    let mut dependent = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "45",
        '1',
    )]);
    dependent.dependencies = alloc::vec![super::fixture::content('a')];
    assert!(matches!(
        ledger.admit(&dependent, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted {
            eligibility: super::super::Eligibility::Blocked { .. },
            ..
        })
    ));
    assert!(ledger.ranked().is_empty());

    let mut cyclic = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "46",
        '1',
    )]);
    cyclic.dependencies = alloc::vec![cyclic.identity().unwrap_or_else(|_| unreachable!())];
    assert!(matches!(
        ledger.admit(&cyclic, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted {
            eligibility: super::super::Eligibility::Blocked { .. },
            ..
        })
    ));
    assert!(ledger.ranked().is_empty());
}

// r[verify kiln.implementation.replay] r[verify kiln.implementation.replay.scenario.edit] r[verify kiln.implementation.eligibility.scenario.rank]
#[test]
fn edits_supersede_the_old_snapshot_and_selection_is_replayable() {
    let mut ledger = super::super::WorkLedger::default();
    let mut edited = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    ledger
        .admit(&edited, None, &super::fixture::enrollment())
        .unwrap_or_else(|_| unreachable!());
    let first = edited.identity().unwrap_or_else(|_| unreachable!());
    edited.revision = 2;
    edited.acceptance.push(super::super::AcceptanceObligation {
        id: "extra".to_string(),
        statement: "an extra reviewed obligation".to_string(),
    });
    assert_eq!(
        ledger.admit(&edited, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Superseded {
            previous: first,
            identity: edited.identity().unwrap_or_else(|_| unreachable!()),
        })
    );
    assert_eq!(ledger.superseded().len(), 1);
    let selection: alloc::vec::Vec<_> = ledger
        .ranked()
        .iter()
        .map(|row| row.identity.clone())
        .collect();
    let replay: alloc::vec::Vec<_> = ledger
        .ranked()
        .iter()
        .map(|row| row.identity.clone())
        .collect();
    assert_eq!(selection, replay);
    assert_eq!(selection.len(), 1);
}

// r[verify kiln.implementation.contract] r[verify kiln.implementation.contract.scenario.refused]
#[test]
fn unenrolled_unknown_and_oversized_inputs_are_refused() {
    let mut ledger = super::super::WorkLedger::default();
    let mut candidate = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    candidate.actor = "stranger".to_string();
    assert!(
        ledger
            .admit(&candidate, None, &super::fixture::enrollment())
            .is_err()
    );
    candidate.actor = "operator".to_string();
    candidate.schema = "kiln.other.v1".to_string();
    assert!(
        ledger
            .admit(&candidate, None, &super::fixture::enrollment())
            .is_err()
    );
    candidate.schema = super::super::IMPLEMENTATION_WORK_SCHEMA.to_string();
    candidate.permitted_paths = alloc::vec!["../escape".to_string()];
    assert!(
        ledger
            .admit(&candidate, None, &super::fixture::enrollment())
            .is_err()
    );
    candidate.permitted_paths = alloc::vec!["crates".to_string()];
    candidate.acceptance.clear();
    assert!(
        ledger
            .admit(&candidate, None, &super::fixture::enrollment())
            .is_err()
    );
    assert_eq!(ledger.current().count(), 0);
}
