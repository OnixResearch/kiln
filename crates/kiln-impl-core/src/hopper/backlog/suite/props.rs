//! Property-style invariant tests for dedup, revision monotonicity, and isolation.

use alloc::string::ToString;

fn assert_idempotent_and_stale(
    ledger: &mut super::super::WorkLedger,
    env: &super::super::Enrollment,
    item: &super::super::ImplementationWork,
    key: &crate::types::ContentId,
    initial_id: &crate::types::ContentId,
    expected_active: usize,
) {
    let superseded_before = ledger.superseded().len();
    for rev in [5_u64, 6, 7, 42, 10_000] {
        let mut replay = item.clone();
        replay.revision = rev;
        assert_eq!(
            ledger.admit(&replay, None, env),
            Ok(super::super::AdmissionDecision::Duplicate {
                identity: initial_id.clone(),
            })
        );
        assert_eq!(ledger.current().count(), expected_active);
        assert_eq!(ledger.superseded().len(), superseded_before);
        assert_eq!(
            ledger.get(key).and_then(|w| w.identity().ok()),
            Some(initial_id.clone())
        );
    }

    let snapshot = ledger.clone();
    for stale_rev in [0_u64, 1, 4] {
        let mut stale_same = item.clone();
        stale_same.revision = stale_rev;
        assert_eq!(
            ledger.admit(&stale_same, None, env),
            Ok(super::super::AdmissionDecision::Stale {
                current: initial_id.clone(),
            })
        );
        let mut stale_changed = item.clone();
        stale_changed.revision = stale_rev;
        stale_changed.title = alloc::format!("stale change {stale_rev}");
        assert_eq!(
            ledger.admit(&stale_changed, None, env),
            Ok(super::super::AdmissionDecision::Stale {
                current: initial_id.clone(),
            })
        );
    }
    assert_eq!(*ledger, snapshot);

    let mut ambiguous = item.clone();
    ambiguous.title = "divergent title at same revision".to_string();
    assert!(ledger.admit(&ambiguous, None, env).is_err());
    assert_eq!(*ledger, snapshot);
}

fn assert_monotonic_supersession(
    ledger: &mut super::super::WorkLedger,
    env: &super::super::Enrollment,
    item: &super::super::ImplementationWork,
    key: &crate::types::ContentId,
    initial_id: &crate::types::ContentId,
    idx: usize,
    expected_active: usize,
) {
    let mut prev_rev = ledger.get(key).map_or(0, |w| w.revision);
    let mut prev_id = initial_id.clone();
    for step in 1..=8_u64 {
        let mut next = item.clone();
        next.revision = prev_rev.saturating_add(step);
        next.title = alloc::format!("evolved-{idx}-v{step}");
        let next_id = next.identity().unwrap_or_else(|_| unreachable!());
        assert_ne!(next_id, prev_id);

        let decision = ledger
            .admit(&next, None, env)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            decision,
            super::super::AdmissionDecision::Superseded {
                previous: prev_id.clone(),
                identity: next_id.clone(),
            }
        );
        assert_eq!(ledger.current().count(), expected_active);
        let retained = ledger.get(key).unwrap_or_else(|| unreachable!());
        let retained_rev = retained.revision;
        assert!(retained_rev > prev_rev);
        assert_eq!(retained_rev, next.revision);
        assert_eq!(retained.identity().ok(), Some(next_id.clone()));

        let mut dup_higher = next.clone();
        dup_higher.revision = next.revision.saturating_add(99);
        assert_eq!(
            ledger.admit(&dup_higher, None, env),
            Ok(super::super::AdmissionDecision::Duplicate {
                identity: next_id.clone(),
            })
        );
        assert_eq!(ledger.current().count(), expected_active);
        prev_rev = retained_rev;
        prev_id = next_id;
    }
}

#[test]
fn invariant_work_ledger_dedup_idempotence_and_revision_monotonicity() {
    let env = super::fixture::enrollment();
    let mut ledger = super::super::WorkLedger::default();
    let kinds = [
        (super::super::WorkSourceKind::GitHubIssue, "gh-101", 'a'),
        (
            super::super::WorkSourceKind::CairnTask,
            "change/task:1",
            'b',
        ),
        (
            super::super::WorkSourceKind::CairnArtifact,
            "change/proposal",
            'c',
        ),
    ];

    for (idx, (kind, native_id, digit)) in kinds.into_iter().enumerate() {
        let mut item =
            super::fixture::work(alloc::vec![super::fixture::source(kind, native_id, digit)]);
        item.revision = 5;
        let key = item.canonical_key().unwrap_or_else(|_| unreachable!());
        let initial_id = item.identity().unwrap_or_else(|_| unreachable!());
        let admitted = ledger
            .admit(&item, None, &env)
            .unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            admitted,
            super::super::AdmissionDecision::Admitted { ref identity, .. } if identity == &initial_id
        ));
        let expected_active = idx + 1;
        assert_idempotent_and_stale(&mut ledger, &env, &item, &key, &initial_id, expected_active);
        assert_monotonic_supersession(
            &mut ledger,
            &env,
            &item,
            &key,
            &initial_id,
            idx,
            expected_active,
        );
    }
}

type RepoWorkMap = alloc::collections::BTreeMap<
    &'static str,
    alloc::vec::Vec<(crate::types::ContentId, super::super::ImplementationWork)>,
>;

fn seed_sibling_repos(repos: [&'static str; 4]) -> (super::super::WorkLedger, RepoWorkMap) {
    let env = super::super::Enrollment {
        repositories: repos.iter().map(|r| (*r).to_string()).collect(),
        actors: alloc::collections::BTreeSet::from(["operator".to_string()]),
    };
    let mut ledger = super::super::WorkLedger::default();
    let items_by_repo: RepoWorkMap = repos
        .iter()
        .enumerate()
        .map(|(r_idx, repo)| {
            let entries = [
                super::super::WorkSourceKind::CairnTask,
                super::super::WorkSourceKind::CairnArtifact,
                super::super::WorkSourceKind::GitHubIssue,
            ]
            .into_iter()
            .enumerate()
            .map(|(t_idx, kind)| {
                let digit = char::from(b'1' + u8::try_from((r_idx * 3 + t_idx) % 9).unwrap_or(0));
                let mut item = super::fixture::work(alloc::vec![super::fixture::source(
                    kind,
                    &alloc::format!("{repo}:task:{t_idx}"),
                    digit,
                )]);
                item.repository = (*repo).to_string();
                item.revision = u64::try_from(t_idx + 1).unwrap_or(1);
                item.title = alloc::format!("shared-title-{t_idx}");
                let id = item.identity().unwrap_or_else(|_| unreachable!());
                assert!(ledger.admit(&item, None, &env).is_ok());
                (id, item)
            })
            .collect();
            (*repo, entries)
        })
        .collect();
    (ledger, items_by_repo)
}

#[test]
fn invariant_retire_work_removes_exact_identity_without_affecting_sibling_repos() {
    let repos = ["onix/alpha", "onix/beta", "onix/gamma", "onix/delta"];
    let (mut ledger, items_by_repo) = seed_sibling_repos(repos);
    assert_eq!(ledger.current().count(), 12);

    let beta_items = items_by_repo
        .get("onix/beta")
        .cloned()
        .unwrap_or_else(|| unreachable!());
    let referenced = beta_items
        .get(1)
        .map_or_else(alloc::collections::BTreeSet::new, |(id, w)| {
            alloc::collections::BTreeSet::from([(id.clone(), w.revision)])
        });

    for (target_id, expected_work) in &beta_items {
        assert_eq!(
            ledger.retire_work(target_id, &referenced),
            Some(expected_work.clone())
        );
        assert!(ledger.find_current_by_identity(target_id).is_none());
        assert!(ledger.retire_work(target_id, &referenced).is_none());
    }

    assert_eq!(ledger.superseded().len(), 1);
    assert_eq!(ledger.current().count(), 9);

    for sibling in ["onix/alpha", "onix/gamma", "onix/delta"] {
        for (id, expected) in items_by_repo.get(sibling).into_iter().flatten() {
            assert_eq!(
                ledger.find_current_by_identity(id),
                Some(expected),
                "sibling repo {sibling} item was unexpectedly altered"
            );
        }
    }

    let retired_alpha = ledger.retire_missing_cairn_work(
        "ONIX/ALPHA",
        &alloc::collections::BTreeSet::new(),
        &alloc::collections::BTreeSet::new(),
    );
    assert_eq!(retired_alpha.len(), 1);
    assert_eq!(ledger.current().count(), 8);
    for sibling in ["onix/gamma", "onix/delta"] {
        for (id, expected) in items_by_repo.get(sibling).into_iter().flatten() {
            assert_eq!(ledger.find_current_by_identity(id), Some(expected));
        }
    }
}
