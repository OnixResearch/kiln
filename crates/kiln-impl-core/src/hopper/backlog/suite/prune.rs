//! Retirement and superseded-history compaction tests.

use alloc::string::ToString;

fn populate_cairn_retirement_ledger() -> (
    super::super::WorkLedger,
    super::super::ImplementationWork,
    super::super::ImplementationWork,
    super::super::ImplementationWork,
) {
    let mut ledger = super::super::WorkLedger::default();
    let mut env = super::fixture::enrollment();
    env.repositories.insert("onix/other".to_string());

    let active_cairn = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "active/task:1",
        '1',
    )]);
    let stale_unreferenced = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "old/task:1",
        '2',
    )]);
    let stale_referenced = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "archived-ref/task:1",
        '3',
    )]);
    let github = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "99",
        '4',
    )]);
    let artifact = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnArtifact,
        "change/design",
        '5',
    )]);
    let mixed = super::fixture::work(alloc::vec![
        super::fixture::source(super::super::WorkSourceKind::GitHubIssue, "100", '6'),
        super::fixture::source(
            super::super::WorkSourceKind::CairnTask,
            "linked/task:1",
            '7',
        ),
    ]);
    let mapping = super::super::SourceMapping {
        issue: super::fixture::source(super::super::WorkSourceKind::GitHubIssue, "100", '6'),
        tasks: alloc::vec![super::fixture::source(
            super::super::WorkSourceKind::CairnTask,
            "linked/task:1",
            '7',
        )],
    };
    let mut other_repo = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "other/task:1",
        '8',
    )]);
    other_repo.repository = "onix/other".to_string();

    for (item, map) in [
        (&active_cairn, None),
        (&stale_unreferenced, None),
        (&stale_referenced, None),
        (&github, None),
        (&artifact, None),
        (&mixed, Some(&mapping)),
        (&other_repo, None),
    ] {
        assert!(ledger.admit(item, map, &env).is_ok());
    }
    (ledger, active_cairn, stale_unreferenced, stale_referenced)
}

#[test]
fn retire_missing_cairn_work_only_retires_unlisted_cairn_tasks_for_target_repo() {
    let (mut ledger, active_cairn, stale_unreferenced, stale_referenced) =
        populate_cairn_retirement_ledger();
    assert_eq!(ledger.current().count(), 7);

    let active_keys = alloc::collections::BTreeSet::from([active_cairn
        .canonical_key()
        .unwrap_or_else(|_| unreachable!())
        .as_str()
        .to_string()]);
    let ref_id = stale_referenced
        .identity()
        .unwrap_or_else(|_| unreachable!());
    let referenced =
        alloc::collections::BTreeSet::from([(ref_id.clone(), stale_referenced.revision)]);

    // Case-insensitive repository match retires only the two stale cairn_task items.
    let retired = ledger.retire_missing_cairn_work("ONIX/KILN", &active_keys, &referenced);
    assert_eq!(retired.len(), 2);
    let retired_set: alloc::collections::BTreeSet<_> = retired.into_iter().collect();
    let stale_unref_key = stale_unreferenced
        .canonical_key()
        .unwrap_or_else(|_| unreachable!());
    let stale_ref_key = stale_referenced
        .canonical_key()
        .unwrap_or_else(|_| unreachable!());
    assert!(retired_set.contains(&stale_unref_key));
    assert!(retired_set.contains(&stale_ref_key));

    // 5 items remain in current: active_cairn, github, artifact, mixed, other_repo.
    assert_eq!(ledger.current().count(), 5);
    assert!(ledger.get(&stale_unref_key).is_none());
    assert!(ledger.get(&stale_ref_key).is_none());

    // Referenced item is preserved in superseded; unreferenced item is dropped.
    assert_eq!(ledger.superseded().len(), 1);
    assert_eq!(
        ledger.superseded().first().and_then(|w| w.identity().ok()),
        Some(ref_id)
    );
}

#[test]
fn compact_superseded_deduplicates_and_preserves_attempt_referenced_versions() {
    let mut ledger = super::super::WorkLedger::default();
    let mut item_a = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "a/task:1",
        '1',
    )]);
    let id_a1 = item_a.identity().unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .admit(&item_a, None, &super::fixture::enrollment())
            .is_ok()
    );

    // Simulate legacy bloat: push duplicate copies of item_a at revisions 1..=5
    // while current is also id_a1 at rev 6.
    for rev in 1..=5 {
        let mut dup = item_a.clone();
        dup.revision = rev;
        ledger.superseded.push(dup);
    }
    item_a.revision = 6;
    ledger.current.insert(
        item_a
            .canonical_key()
            .unwrap_or_else(|_| unreachable!())
            .as_str()
            .to_string(),
        item_a,
    );

    // Item B moved to id_b2; superseded has 3 redundant copies of id_b1 (rev 1, 2, 3)
    // plus one duplicate copy of rev 2.
    let mut item_b = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnTask,
        "b/task:1",
        '2',
    )]);
    let id_b1 = item_b.identity().unwrap_or_else(|_| unreachable!());
    for rev in [1, 2, 2, 3] {
        let mut old_b = item_b.clone();
        old_b.revision = rev;
        ledger.superseded.push(old_b);
    }
    item_b.revision = 4;
    item_b.title = "B v2".to_string();
    assert!(
        ledger
            .admit(&item_b, None, &super::fixture::enrollment())
            .is_ok()
    );

    // Attempt referenced (id_a1, 3) and (id_b1, 2).
    let referenced = alloc::collections::BTreeSet::from([(id_a1, 3), (id_b1, 2)]);
    let removed = ledger.compact_superseded(&referenced);
    assert_eq!(removed, 7_u64);
    assert_eq!(ledger.superseded().len(), 2);
    let retained: alloc::collections::BTreeSet<(crate::types::ContentId, u64)> = ledger
        .superseded()
        .iter()
        .filter_map(|w| w.identity().ok().map(|id| (id, w.revision)))
        .collect();
    assert_eq!(retained, referenced);

    // Second compaction is a zero-removal no-op.
    assert_eq!(ledger.compact_superseded(&referenced), 0_u64);
}

#[test]
fn retire_work_removes_active_entry_and_preserves_referenced_history() {
    let mut ledger = super::super::WorkLedger::default();
    let unreferenced = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::CairnArtifact,
        "op:1",
        '1',
    )]);
    let referenced_item = super::fixture::work(alloc::vec![super::fixture::source(
        super::super::WorkSourceKind::GitHubIssue,
        "gh:2",
        '2',
    )]);
    let unref_id = unreferenced.identity().unwrap_or_else(|_| unreachable!());
    let ref_id = referenced_item
        .identity()
        .unwrap_or_else(|_| unreachable!());

    assert!(
        ledger
            .admit(&unreferenced, None, &super::fixture::enrollment())
            .is_ok()
    );
    assert!(
        ledger
            .admit(&referenced_item, None, &super::fixture::enrollment())
            .is_ok()
    );
    assert_eq!(
        ledger.find_current_by_identity(&unref_id),
        Some(&unreferenced)
    );

    let referenced =
        alloc::collections::BTreeSet::from([(ref_id.clone(), referenced_item.revision)]);
    assert_eq!(
        ledger.retire_work(&unref_id, &referenced),
        Some(unreferenced)
    );
    assert!(ledger.find_current_by_identity(&unref_id).is_none());
    // Retiring an already-retired item returns None.
    assert!(ledger.retire_work(&unref_id, &referenced).is_none());

    // Referenced item is retired from current and preserved in superseded.
    assert_eq!(
        ledger.retire_work(&ref_id, &referenced),
        Some(referenced_item)
    );
    assert!(ledger.find_current_by_identity(&ref_id).is_none());
    assert_eq!(ledger.superseded().len(), 1);
}
