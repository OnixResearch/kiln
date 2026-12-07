use std::collections::BTreeSet;

use kiln_fleet_core::finalizers::FinalizerKey;
use kiln_impl_core::Enrollment;

use super::txn::begin;
use super::watch_log::append_watch_log_row;
use super::{Access, DualWriteMode, MAX_DURABLE_WATCH_LOG_ROWS};
use crate::{Implementer, text};
use kiln_fleet_core::drift::SpecUpdateRequest;
use kiln_fleet_core::finalizers::FinalizerCommand;
use kiln_fleet_core::watch::{WatchError, WatchEvent, WatchEventKind, WatchResourceKind};

fn test_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::new(),
        actors: BTreeSet::new(),
    }
}

#[test]
fn fleet_watch_log_persists_across_reopen_and_resumes_in_order() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");

    {
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;
        assert_eq!(implementer.fleet_head_rv()?, 0);
        assert_eq!(implementer.fleet_watch_since(0)?, Ok((0, Vec::new())));

        let (_, rv1) = implementer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen3".to_owned(),
                target_rev: "rev-1".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            1_000,
        )?;
        assert_eq!(rv1, 1);

        let (_, rv2) = implementer.fleet_pause_machine(
            "aspen3",
            "deploy maintenance".to_owned(),
            5_000,
            Some(rv1),
            "operator",
            true,
            2_000,
        )?;
        assert_eq!(rv2, 2);

        let (_, _, rv3) = implementer.fleet_step_finalizer(
            "attempt-1",
            FinalizerCommand::Attach {
                key: FinalizerKey::WorktreePruned,
            },
            3_000,
        )?;
        assert_eq!(rv3, 3);

        let row_count: i64 = implementer
            .connection
            .query_row("SELECT COUNT(*) FROM fleet_watch_log", [], |row| row.get(0))
            .map_err(text)?;
        assert_eq!(row_count, 3);
    }

    let mut reopened = Implementer::open(&db_path, test_enrollment())?;
    assert_eq!(reopened.fleet_head_rv()?, 3);

    let (head_rv, all_events) = reopened
        .fleet_watch_since(0)?
        .map_err(|error| format!("unexpected watch error: {error}"))?;
    assert_eq!(head_rv, 3);
    let rvs: Vec<u64> = all_events.iter().map(|event| event.rv).collect();
    assert_eq!(rvs, vec![1, 2, 3]);
    assert_eq!(
        all_events.first().map(|event| (
            event.kind,
            event.resource,
            event.key.as_str(),
            event.observed_ms
        )),
        Some((
            WatchEventKind::Added,
            WatchResourceKind::MachineDrift,
            "aspen3",
            1_000
        ))
    );
    assert_eq!(
        all_events.get(1).map(|event| (
            event.kind,
            event.resource,
            event.key.as_str(),
            event.observed_ms
        )),
        Some((
            WatchEventKind::Modified,
            WatchResourceKind::MachineScheduling,
            "aspen3",
            2_000
        ))
    );
    assert_eq!(
        all_events.get(2).map(|event| (
            event.kind,
            event.resource,
            event.key.as_str(),
            event.observed_ms
        )),
        Some((
            WatchEventKind::Added,
            WatchResourceKind::Finalizer,
            "attempt-1",
            3_000
        ))
    );
    assert!(all_events.iter().all(|event| event.payload_json.is_some()));

    let (head_after_1, resumed) = reopened
        .fleet_watch_since(1)?
        .map_err(|error| format!("unexpected watch error: {error}"))?;
    assert_eq!(head_after_1, 3);
    let resumed_rvs: Vec<u64> = resumed.iter().map(|event| event.rv).collect();
    assert_eq!(resumed_rvs, vec![2, 3]);
    assert_eq!(reopened.fleet_watch_since(3)?, Ok((3, Vec::new())));
    Ok(())
}

#[test]
fn fleet_watch_since_rejects_cursor_ahead_and_evicted_cursor() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");
    let mut implementer = Implementer::open(&db_path, test_enrollment())?;

    let (_, rv1) = implementer.fleet_set_machine_spec(
        &SpecUpdateRequest {
            machine: "aspen1".to_owned(),
            target_rev: "rev-1".to_owned(),
            target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
            expected_generation: None,
        },
        None,
        "operator",
        true,
        1_000,
    )?;
    let (_, rv2) = implementer.fleet_pause_machine(
        "aspen1",
        "drain".to_owned(),
        4_000,
        Some(rv1),
        "operator",
        true,
        2_000,
    )?;
    let (_, _, rv3) = implementer.fleet_step_finalizer(
        "attempt-2",
        FinalizerCommand::Attach {
            key: FinalizerKey::ClaimReleased,
        },
        3_000,
    )?;
    assert_eq!(rv2, 2);
    assert_eq!(rv3, 3);

    assert_eq!(
        implementer.fleet_watch_since(4)?,
        Err(WatchError::CursorAhead {
            cursor_rv: 4,
            current_head_rv: 3,
        })
    );

    let pruned_head = MAX_DURABLE_WATCH_LOG_ROWS.saturating_add(2);
    {
        let transaction = begin(&mut implementer.connection, Access::Write)?;
        append_watch_log_row(
            &transaction,
            &WatchEvent {
                rv: pruned_head,
                kind: WatchEventKind::Modified,
                resource: WatchResourceKind::MachineDrift,
                key: "aspen1".to_owned(),
                observed_ms: 9_000,
                payload_json: None,
            },
        )?;
        transaction.commit().map_err(text)?;
    }

    assert_eq!(
        implementer.fleet_watch_since(1)?,
        Err(WatchError::TooOld {
            cursor_rv: 1,
            oldest_rv: 3,
            current_head_rv: pruned_head,
        })
    );

    let (head, tail) = implementer
        .fleet_watch_since(2)?
        .map_err(|error| format!("unexpected watch error: {error}"))?;
    assert_eq!(head, pruned_head);
    let tail_rvs: Vec<u64> = tail.iter().map(|event| event.rv).collect();
    assert_eq!(tail_rvs, vec![3, pruned_head]);
    Ok(())
}

#[test]
fn fleet_watch_since_falls_back_to_blob_ring_when_watch_log_is_empty() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");
    let mut implementer = Implementer::open(&db_path, test_enrollment())?;
    implementer.set_dual_write_mode(DualWriteMode::Enabled);

    let _ = implementer.fleet_set_machine_spec(
        &SpecUpdateRequest {
            machine: "aspen2".to_owned(),
            target_rev: "rev-1".to_owned(),
            target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
            expected_generation: None,
        },
        None,
        "operator",
        true,
        1_000,
    )?;
    let _ = implementer.fleet_pause_machine(
        "aspen2",
        "maintenance".to_owned(),
        5_000,
        None,
        "operator",
        true,
        2_000,
    )?;

    implementer
        .connection
        .execute("DELETE FROM fleet_watch_log", [])
        .map_err(text)?;

    assert_eq!(implementer.fleet_head_rv()?, 2);
    let (head, events) = implementer
        .fleet_watch_since(1)?
        .map_err(|error| format!("unexpected watch error: {error}"))?;
    assert_eq!(head, 2);
    let rvs: Vec<u64> = events.iter().map(|event| event.rv).collect();
    assert_eq!(rvs, vec![2]);
    Ok(())
}
