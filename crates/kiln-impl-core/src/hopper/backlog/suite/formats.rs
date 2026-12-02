//! Source kind serialization, base identity, and no-op revision tests.

use alloc::string::ToString;

// r[verify kiln.implementation.base.scenario.identity]
#[test]
fn resolved_base_participates_in_work_identity() {
    let mut candidate = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    let absent = candidate.identity().unwrap_or_else(|_| unreachable!());
    let revision = "a".repeat(40);
    candidate.base = Some(
        crate::types::ExternalRef::new("git", "revision", &revision)
            .unwrap_or_else(|_| unreachable!()),
    );
    let present = candidate.identity().unwrap_or_else(|_| unreachable!());
    assert_ne!(absent, present);
    candidate.base = None;
    assert_eq!(
        candidate.identity().unwrap_or_else(|_| unreachable!()),
        absent
    );
}

// r[verify kiln.implementation.replay.scenario.edit]
#[test]
fn source_version_changes_supersede_without_changing_the_canonical_key() {
    let mut ledger = super::super::WorkLedger::default();
    let mut candidate = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "44",
        '1',
    )]);
    let key = candidate.canonical_key().unwrap_or_else(|_| unreachable!());
    let first = candidate.identity().unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .admit(&candidate, None, &super::fixture::enrollment())
            .is_ok()
    );
    candidate.revision = 2;
    candidate
        .aliases
        .first_mut()
        .unwrap_or_else(|| unreachable!())
        .version = super::fixture::content('2');
    assert_eq!(
        candidate.canonical_key().unwrap_or_else(|_| unreachable!()),
        key
    );
    let second = candidate.identity().unwrap_or_else(|_| unreachable!());
    assert_ne!(first, second);
    assert_eq!(
        ledger.admit(&candidate, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Superseded {
            previous: first,
            identity: second,
        })
    );
}

#[test]
fn github_issue_source_kind_serializes_as_github_issue_and_accepts_legacy_alias() {
    let serialized = serde_json::to_string(&super::super::WorkSourceKind::GitHubIssue)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(serialized, "\"github_issue\"");
    assert_eq!(
        serialized,
        alloc::format!("\"{}\"", super::super::WorkSourceKind::GitHubIssue.as_str())
    );
    assert_eq!(
        serde_json::from_str::<super::super::WorkSourceKind>(&serialized).ok(),
        Some(super::super::WorkSourceKind::GitHubIssue)
    );
    let legacy: super::super::WorkSourceKind =
        serde_json::from_str("\"git_hub_issue\"").unwrap_or_else(|_| unreachable!());
    assert_eq!(legacy, super::super::WorkSourceKind::GitHubIssue);
    assert_eq!(
        serde_json::to_string(&legacy).unwrap_or_else(|_| unreachable!()),
        "\"github_issue\""
    );
}

#[test]
fn cairn_artifact_source_is_distinct_and_legacy_task_ids_remain_stable() {
    let task = super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "change/design",
        '1',
    );
    let artifact = super::fixture::source(
        super::super::WorkSourceKind::CairnArtifact,
        "change/design",
        '1',
    );
    assert_eq!(
        serde_json::to_string(&task.kind).unwrap_or_else(|_| unreachable!()),
        "\"cairn_task\""
    );
    assert_eq!(
        serde_json::to_string(&artifact.kind).unwrap_or_else(|_| unreachable!()),
        "\"cairn_artifact\""
    );
    let task_work = super::fixture::work(alloc::vec![task]);
    let artifact_work = super::fixture::work(alloc::vec![artifact]);
    assert_ne!(
        task_work.canonical_key().unwrap_or_else(|_| unreachable!()),
        artifact_work
            .canonical_key()
            .unwrap_or_else(|_| unreachable!())
    );
    assert_ne!(
        task_work.identity().unwrap_or_else(|_| unreachable!()),
        artifact_work.identity().unwrap_or_else(|_| unreachable!())
    );
    let mut ledger = super::super::WorkLedger::default();
    assert!(
        ledger
            .admit(&task_work, None, &super::fixture::enrollment())
            .is_ok()
    );
    assert!(
        ledger
            .admit(&artifact_work, None, &super::fixture::enrollment())
            .is_ok()
    );
    assert_eq!(ledger.current().count(), 2);
}

// r[verify kiln.implementation.contract] r[verify kiln.implementation.contract.scenario.admit] r[verify kiln.implementation.replay.scenario.lifecycle]
#[test]
fn archive_readiness_is_not_part_of_work_admission() {
    // The Cairn adapter supplies only ready task identities and versions.
    // Archive readiness is a separate lifecycle field and is deliberately
    // absent from this contract, so an implementation-ready task can be
    // admitted while archive readiness stays false.
    let cairn = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "change/task",
        '1',
    )]);
    let mut ledger = super::super::WorkLedger::default();
    assert!(matches!(
        ledger.admit(&cairn, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted {
            eligibility: super::super::Eligibility::Ready,
            ..
        })
    ));
}

#[test]
fn higher_revision_with_identical_content_returns_duplicate_without_growing_superseded() {
    let mut ledger = super::super::WorkLedger::default();
    let mut candidate = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "demo/task:1",
        '1',
    )]);
    let identity = candidate.identity().unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        ledger.admit(&candidate, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted { .. })
    ));
    for rev in 2..=10 {
        candidate.revision = rev;
        assert_eq!(
            ledger.admit(&candidate, None, &super::fixture::enrollment()),
            Ok(super::super::AdmissionDecision::Duplicate {
                identity: identity.clone(),
            })
        );
    }
    assert_eq!(ledger.current().count(), 1);
    assert_eq!(
        ledger.current().next().map(|w| w.revision),
        Some(1),
        "original admitted revision remains in current on no-op bumps"
    );
    assert!(ledger.superseded().is_empty());

    // Genuinely changed content at higher revision still supersedes.
    candidate.revision = 11;
    candidate.title = "Updated title".to_string();
    let updated_id = candidate.identity().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        ledger.admit(&candidate, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Superseded {
            previous: identity,
            identity: updated_id,
        })
    );
    assert_eq!(ledger.superseded().len(), 1);
}

#[test]
fn linear_issue_source_kind_roundtrips_and_is_distinct_from_cairn_and_github() {
    let encoded = serde_json::to_string(&super::super::WorkSourceKind::LinearIssue)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(encoded, "\"linear_issue\"");
    let decoded: super::super::WorkSourceKind =
        serde_json::from_str(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, super::super::WorkSourceKind::LinearIssue);
    assert_eq!(
        super::super::WorkSourceKind::LinearIssue.as_str(),
        "linear_issue"
    );

    let mut ledger = super::super::WorkLedger::default();
    let linear = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::LinearIssue,
        "ENG-123",
        '1',
    )]);
    let github = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "ENG-123",
        '1',
    )]);
    assert_ne!(
        linear.canonical_key().unwrap_or_else(|_| unreachable!()),
        github.canonical_key().unwrap_or_else(|_| unreachable!())
    );
    assert!(matches!(
        ledger.admit(&linear, None, &super::fixture::enrollment()),
        Ok(super::super::AdmissionDecision::Admitted {
            eligibility: super::super::Eligibility::Ready,
            ..
        })
    ));
    let retired = ledger.retire_missing_cairn_work(
        "onix/kiln",
        &alloc::collections::BTreeSet::new(),
        &alloc::collections::BTreeSet::new(),
    );
    assert!(retired.is_empty());
    assert_eq!(ledger.current().count(), 1);
}
