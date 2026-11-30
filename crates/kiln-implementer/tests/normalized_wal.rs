//! Integration tests for normalized SQLite fleet tables, dual-write parity,
//! idempotent migration backfill, WAL writer concurrency, safe read-only
//! snapshot observation, and bounded watch log `TooOld` cursor pruning.

use std::collections::BTreeSet;
use std::path::Path;
use std::thread;

use kiln_core::fleet::drift::{
    ConditionStatus, MachineCondition, MachineConditionKind, MachineObservedStatus,
    SpecUpdateRequest,
};
use kiln_core::fleet::finalizers::{FinalizerCommand, FinalizerKey, TargetOutcome};
use kiln_core::fleet::scheduling::{MachineTaint, TaintEffect};
use kiln_core::fleet::watch::WatchError;
use kiln_core::fleet::{ClaimCommand, ClaimOutcome, FleetAgent, parse_scope};
use kiln_core::implementation::Enrollment;
use kiln_core::types::Diagnostic;
use kiln_implementer::{DualWriteMode, Implementer};

fn enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::new(),
        actors: BTreeSet::new(),
    }
}

fn err_str(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn diag_str(error: Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

fn dir_entry_count(dir: &Path) -> Result<usize, String> {
    let mut count: usize = 0;
    for entry in std::fs::read_dir(dir).map_err(err_str)? {
        let _ = entry.map_err(err_str)?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

fn populate_all_fleet_domains(store: &mut Implementer) -> Result<(), String> {
    // 1. Claims: one open claim and one released claim.
    let scope_a = parse_scope("OnixResearch/kiln", "crates/kiln-implementer").map_err(diag_str)?;
    let holder_a = FleetAgent {
        tool: "antigravity".to_owned(),
        host: "aspen3".to_owned(),
        session: "sess-a".to_owned(),
    };
    let (outcome_a, _) = store.fleet_claim(
        ClaimCommand::Acquire {
            scope: scope_a,
            holder: holder_a,
            purpose: "normalized sqlite wal".to_owned(),
            lease_ms: 120_000,
            attempt: None,
        },
        1_000,
        "kiln",
        &[],
    )?;
    assert!(matches!(outcome_a, ClaimOutcome::Granted(_)));

    let scope_b = parse_scope("OnixResearch/kiln", "crates/kiln-core").map_err(diag_str)?;
    let holder_b = FleetAgent {
        tool: "omp".to_owned(),
        host: "aspen1".to_owned(),
        session: "sess-b".to_owned(),
    };
    let (outcome_b, _) = store.fleet_claim(
        ClaimCommand::Acquire {
            scope: scope_b,
            holder: holder_b,
            purpose: "temporary claim".to_owned(),
            lease_ms: 120_000,
            attempt: None,
        },
        1_100,
        "kiln",
        &[],
    )?;
    let ClaimOutcome::Granted(claim_b) = outcome_b else {
        return Err("expected second claim to be granted".to_owned());
    };
    let (released, _) = store.fleet_claim(
        ClaimCommand::Release {
            identity: claim_b.identity,
            fence: claim_b.fence,
            note: "finished".to_owned(),
        },
        1_200,
        "kiln",
        &[],
    )?;
    assert!(matches!(released, ClaimOutcome::Released(_)));

    // 2. Machine specs.
    let _ = store.fleet_set_machine_spec(
        &SpecUpdateRequest {
            machine: "aspen1".to_owned(),
            target_rev: "rev-001".to_owned(),
            target_flake_ref: "github:OnixResearch/onix-core/rev-001".to_owned(),
            expected_generation: None,
        },
        None,
        "operator",
        true,
        2_000,
    )?;
    let _ = store.fleet_set_machine_spec(
        &SpecUpdateRequest {
            machine: "aspen3".to_owned(),
            target_rev: "rev-002".to_owned(),
            target_flake_ref: "github:OnixResearch/onix-core/rev-002".to_owned(),
            expected_generation: None,
        },
        None,
        "operator",
        true,
        2_100,
    )?;

    // 3. Machine statuses.
    let _ = store.fleet_report_machine_status(
        MachineObservedStatus {
            machine: "aspen1".to_owned(),
            observed_rev: Some("rev-001".to_owned()),
            observed_generation: 1,
            system_path: Some("/nix/store/aaa-nixos-system".to_owned()),
            conditions: vec![MachineCondition {
                kind: MachineConditionKind::Ready,
                status: ConditionStatus::True,
                observed_generation: 1,
                reason: "healthy".to_owned(),
                updated_ms: 2_200,
            }],
            reported_ms: 2_200,
        },
        2_200,
    )?;

    // 4. Cordons (one cordoned, one explicitly active).
    let _ = store.fleet_cordon_machine(
        "aspen1",
        "kernel upgrade".to_owned(),
        60_000,
        None,
        "operator",
        true,
        2_300,
    )?;
    let _ = store.fleet_cordon_machine(
        "aspen3",
        "brief drain".to_owned(),
        60_000,
        None,
        "operator",
        true,
        2_350,
    )?;
    let _ = store.fleet_uncordon_machine("aspen3", None, "operator", true, 2_400)?;

    // 5. Taints (multiple taints on aspen1, plus empty cleared taints on aspen3).
    let _ = store.fleet_set_machine_taints(
        "aspen1",
        vec![
            MachineTaint {
                key: "gpu".to_owned(),
                value: "a100".to_owned(),
                effect: TaintEffect::NoSchedule,
            },
            MachineTaint {
                key: "pressure".to_owned(),
                value: "cpu".to_owned(),
                effect: TaintEffect::PreferNoSchedule,
            },
        ],
        None,
        "operator",
        true,
        2_500,
    )?;
    let _ = store.fleet_set_machine_taints("aspen3", Vec::new(), None, "operator", true, 2_550)?;

    // 6. Finalizers.
    let _ = store.fleet_step_finalizer(
        "attempt-alpha",
        FinalizerCommand::Attach {
            key: FinalizerKey::WorktreePruned,
        },
        2_600,
    )?;
    let _ = store.fleet_step_finalizer(
        "attempt-alpha",
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Succeeded,
            now_ms: 2_700,
        },
        2_700,
    )?;

    Ok(())
}

// r[verify kiln.storage.wal_writer]
// r[verify kiln.storage.normalized_tables]
// r[verify kiln.storage.dual_write]
#[test]
fn wal_concurrent_multi_thread_writes_preserve_monotonic_rv_and_parity() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("fleet-wal.sqlite");

    // Initialize WAL database once before spawning concurrent writers.
    {
        let _init = Implementer::open_wal(&db_path, enrollment())?;
    }

    let thread_count: usize = 4;
    let ops_per_thread: usize = 8;

    let mut handles = Vec::with_capacity(thread_count);
    for worker_idx in 0..thread_count {
        let path = db_path.clone();
        handles.push(thread::spawn(move || -> Result<Vec<u64>, String> {
            let mut store = Implementer::open_wal(&path, enrollment())?;
            let mut rvs = Vec::with_capacity(ops_per_thread);
            for step in 0..ops_per_thread {
                let host = format!("worker-{worker_idx}-host-{step}");
                let now_ms = 10_000_u64
                    .saturating_add(
                        u64::try_from(worker_idx)
                            .map_err(err_str)?
                            .saturating_mul(100),
                    )
                    .saturating_add(u64::try_from(step).map_err(err_str)?);
                let (_, rv) = store.fleet_set_machine_spec(
                    &SpecUpdateRequest {
                        machine: host,
                        target_rev: format!("rev-{worker_idx}-{step}"),
                        target_flake_ref: format!(
                            "github:OnixResearch/onix-core/rev-{worker_idx}-{step}"
                        ),
                        expected_generation: None,
                    },
                    None,
                    "operator",
                    true,
                    now_ms,
                )?;
                rvs.push(rv);
            }
            Ok(rvs)
        }));
    }

    let mut all_rvs = BTreeSet::new();
    for handle in handles {
        let worker_rvs = handle
            .join()
            .map_err(|_| "writer thread panicked".to_owned())??;
        for rv in worker_rvs {
            assert!(all_rvs.insert(rv), "duplicate rv emitted under WAL: {rv}");
        }
    }

    let expected_total = thread_count.saturating_mul(ops_per_thread);
    assert_eq!(all_rvs.len(), expected_total);
    assert_eq!(all_rvs.first().copied(), Some(1));
    assert_eq!(
        all_rvs.last().copied(),
        Some(u64::try_from(expected_total).map_err(err_str)?)
    );

    let mut reader = Implementer::open_wal(&db_path, enrollment())?;
    let parity = reader.verify_normalized_fleet_parity()?;
    assert!(parity.in_sync, "mismatches: {:?}", parity.mismatches);
    assert_eq!(parity.machine_specs_count, expected_total);
    assert_eq!(
        parity.normalized_head_rv,
        u64::try_from(expected_total).map_err(err_str)?
    );
    assert_eq!(
        reader.fleet_head_rv()?,
        u64::try_from(expected_total).map_err(err_str)?
    );

    // Confirm on-disk journal mode is WAL.
    let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
    let journal_mode: String = raw
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(err_str)?;
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    Ok(())
}

// r[verify kiln.storage.read_only_snapshot]
// r[verify kiln.storage.read_only_snapshot.refusal]
#[test]
fn open_read_only_refuses_wal_while_snapshot_observes_without_mutating_source() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(err_str)?;
    let missing_path = dir.path().join("does-not-exist.sqlite");

    // Snapshot observer must refuse non-existent files and never create them.
    assert!(Implementer::open_read_only_snapshot(&missing_path, enrollment()).is_err());
    assert!(!missing_path.exists());

    // 1. Live WAL writer with open connection and uncommitted checkpoint in -wal.
    let wal_dir = tempfile::tempdir().map_err(err_str)?;
    let wal_path = wal_dir.path().join("live-wal.sqlite");
    {
        let mut writer = Implementer::open_wal(&wal_path, enrollment())?;
        populate_all_fleet_domains(&mut writer)?;
        let expected_state = writer.fleet_state()?;
        let expected_head_rv = writer.fleet_head_rv()?;

        // Direct open_read_only must refuse WAL databases before SQLite opens them.
        let refused = Implementer::open_read_only(&wal_path, enrollment());
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains("WAL mode")),
            "expected WAL refusal, got: {refused:?}"
        );

        // Snapshot observer succeeds against the live WAL database.
        let mut snapshot = Implementer::open_read_only_snapshot(&wal_path, enrollment())?;
        assert_eq!(snapshot.fleet_state()?, expected_state);
        assert_eq!(snapshot.fleet_head_rv()?, expected_head_rv);
        let parity = snapshot.verify_normalized_fleet_parity()?;
        assert!(parity.in_sync, "mismatches: {:?}", parity.mismatches);

        // Snapshot connection enforces PRAGMA query_only = ON.
        assert!(
            snapshot
                .fleet_set_machine_spec(
                    &SpecUpdateRequest {
                        machine: "aspen9".to_owned(),
                        target_rev: "rev-nope".to_owned(),
                        target_flake_ref: "github:OnixResearch/onix-core/rev-nope".to_owned(),
                        expected_generation: None,
                    },
                    None,
                    "operator",
                    true,
                    9_000,
                )
                .is_err()
        );
        assert!(snapshot.backfill_normalized_fleet_tables().is_err());

        // Subsequent writer commit must NOT leak into the already-taken in-memory snapshot.
        let (_, next_rv) = writer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen-after-snapshot".to_owned(),
                target_rev: "rev-post".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-post".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            9_500,
        )?;
        assert_eq!(next_rv, expected_head_rv.saturating_add(1));
        assert_eq!(snapshot.fleet_head_rv()?, expected_head_rv);
        assert!(
            !snapshot
                .fleet_state()?
                .machine_specs
                .contains_key("aspen-after-snapshot")
        );

        // A new snapshot observes the newly committed write.
        let mut fresh_snapshot = Implementer::open_read_only_snapshot(&wal_path, enrollment())?;
        assert_eq!(fresh_snapshot.fleet_head_rv()?, next_rv);
        assert!(
            fresh_snapshot
                .fleet_state()?
                .machine_specs
                .contains_key("aspen-after-snapshot")
        );
    }

    // 2. Cleanly closed WAL database (no -wal/-shm on disk): snapshot must NOT mutate
    //    source bytes or create -wal/-shm sidecars.
    assert_eq!(
        dir_entry_count(wal_dir.path())?,
        1,
        "clean writer close should leave only the main WAL db file"
    );
    let source_bytes_before = std::fs::read(&wal_path).map_err(err_str)?;

    let refused = Implementer::open_read_only(&wal_path, enrollment());
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.contains("WAL mode")),
        "expected WAL refusal on closed WAL db, got: {refused:?}"
    );
    assert_eq!(dir_entry_count(wal_dir.path())?, 1);

    let mut closed_snapshot = Implementer::open_read_only_snapshot(&wal_path, enrollment())?;
    let closed_state = closed_snapshot.fleet_state()?;
    assert!(closed_state.machine_specs.contains_key("aspen1"));
    assert!(
        closed_state
            .machine_specs
            .contains_key("aspen-after-snapshot")
    );
    let closed_parity = closed_snapshot.verify_normalized_fleet_parity()?;
    assert!(
        closed_parity.in_sync,
        "mismatches: {:?}",
        closed_parity.mismatches
    );
    drop(closed_snapshot);

    assert_eq!(
        std::fs::read(&wal_path).map_err(err_str)?,
        source_bytes_before
    );
    assert_eq!(
        dir_entry_count(wal_dir.path())?,
        1,
        "open_read_only_snapshot must not create -wal or -shm sidecars"
    );

    // 3. Rollback-journal database also works cleanly with open_read_only_snapshot.
    let rb_dir = tempfile::tempdir().map_err(err_str)?;
    let rb_path = rb_dir.path().join("rollback.sqlite");
    {
        let mut rb_writer = Implementer::open(&rb_path, enrollment())?;
        populate_all_fleet_domains(&mut rb_writer)?;
    }
    let rb_bytes_before = std::fs::read(&rb_path).map_err(err_str)?;
    let mut rb_direct = Implementer::open_read_only(&rb_path, enrollment())?;
    let mut rb_snapshot = Implementer::open_read_only_snapshot(&rb_path, enrollment())?;
    assert_eq!(rb_direct.fleet_state()?, rb_snapshot.fleet_state()?);
    assert!(rb_snapshot.verify_normalized_fleet_parity()?.in_sync);
    drop(rb_direct);
    drop(rb_snapshot);
    assert_eq!(std::fs::read(&rb_path).map_err(err_str)?, rb_bytes_before);
    assert_eq!(dir_entry_count(rb_dir.path())?, 1);

    Ok(())
}

// r[verify kiln.storage.migration]
// r[verify kiln.storage.dual_write]
// r[verify kiln.storage.normalized_tables]
#[test]
fn backfill_idempotency_parity_roundtrip_and_synthetic_divergence_detection() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("migration.sqlite");

    let mut store = Implementer::open(&db_path, enrollment())?;
    store.set_clock_ms(42_000);
    assert_eq!(store.dual_write_mode(), DualWriteMode::Enabled);

    // Empty database starts in parity.
    let empty_parity = store.verify_normalized_fleet_parity()?;
    assert!(empty_parity.in_sync);
    assert_eq!(empty_parity.legacy_head_rv, 0);
    assert_eq!(empty_parity.normalized_head_rv, 0);

    // Populate all domains with DualWriteMode::Enabled.
    populate_all_fleet_domains(&mut store)?;
    let initial_parity = store.verify_normalized_fleet_parity()?;
    assert!(
        initial_parity.in_sync,
        "dual-write should keep normalized tables in parity: {:?}",
        initial_parity.mismatches
    );
    assert_eq!(initial_parity.claims_count, 2);
    assert_eq!(initial_parity.machine_specs_count, 2);
    assert_eq!(initial_parity.machine_statuses_count, 1);
    assert_eq!(initial_parity.cordons_count, 2);
    assert_eq!(initial_parity.taints_count, 2);
    assert_eq!(initial_parity.finalizers_count, 1);
    assert!(initial_parity.legacy_head_rv > 0);
    assert_eq!(
        initial_parity.legacy_head_rv,
        initial_parity.normalized_head_rv
    );

    // Simulate a legacy blob-only database by wiping all normalized tables and watch log.
    {
        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        for table in [
            "fleet_claims",
            "fleet_machine_specs",
            "fleet_machine_statuses",
            "fleet_cordons",
            "fleet_taints",
            "fleet_finalizers",
            "fleet_meta",
            "fleet_watch_log",
        ] {
            raw.execute(&format!("DELETE FROM {table}"), [])
                .map_err(err_str)?;
        }
    }

    // Parity verification must flag every missing domain before backfill.
    let pre_backfill = store.verify_normalized_fleet_parity()?;
    assert!(!pre_backfill.in_sync);
    let domains: BTreeSet<&str> = pre_backfill
        .mismatches
        .iter()
        .map(|mismatch| mismatch.domain.as_str())
        .collect();
    for expected in [
        "fleet_claims",
        "fleet_machine_specs",
        "fleet_machine_statuses",
        "fleet_cordons",
        "fleet_taints",
        "fleet_finalizers",
        "fleet_meta.head_rv",
    ] {
        assert!(
            domains.contains(expected),
            "expected mismatch for `{expected}`, got: {domains:?}"
        );
    }

    // First backfill populates every normalized table + fleet_meta + watch log.
    let first = store.backfill_normalized_fleet_tables()?;
    assert!(!first.already_migrated);
    assert_eq!(first.backfilled_at_ms, 42_000);
    assert_eq!(first.claims, 2);
    assert_eq!(first.machine_specs, 2);
    assert_eq!(first.machine_statuses, 1);
    assert_eq!(first.cordons, 2);
    assert_eq!(first.taints, 2);
    assert_eq!(first.finalizers, 1);
    assert!(first.watch_events > 0);
    assert_eq!(first.head_rv, initial_parity.legacy_head_rv);

    let after_first = store.verify_normalized_fleet_parity()?;
    assert!(
        after_first.in_sync,
        "expected parity after backfill: {:?}",
        after_first.mismatches
    );

    // Second backfill is strictly idempotent.
    let second = store.backfill_normalized_fleet_tables()?;
    assert!(second.already_migrated);
    assert_eq!(second.watch_events, 0);
    assert_eq!(second.claims, first.claims);
    assert_eq!(second.machine_specs, first.machine_specs);
    assert_eq!(second.machine_statuses, first.machine_statuses);
    assert_eq!(second.cordons, first.cordons);
    assert_eq!(second.taints, first.taints);
    assert_eq!(second.finalizers, first.finalizers);
    assert_eq!(second.head_rv, first.head_rv);
    assert!(store.verify_normalized_fleet_parity()?.in_sync);

    // Synthetic divergence 1: corrupt an indexed column while leaving payload_json intact.
    {
        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        raw.execute(
            "UPDATE fleet_machine_specs SET target_rev = 'corrupted-rev' WHERE host = 'aspen1'",
            [],
        )
        .map_err(err_str)?;
    }
    let tampered_index = store.verify_normalized_fleet_parity()?;
    assert!(!tampered_index.in_sync);
    assert!(
        tampered_index
            .mismatches
            .iter()
            .any(|mismatch| mismatch.domain == "fleet_machine_specs")
    );

    // Re-backfill heals the synthetic corruption.
    let _ = store.backfill_normalized_fleet_tables()?;
    assert!(store.verify_normalized_fleet_parity()?.in_sync);

    // Synthetic divergence 2: drop one claim row.
    {
        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        raw.execute("DELETE FROM fleet_claims WHERE holder_tool = 'omp'", [])
            .map_err(err_str)?;
    }
    let missing_claim = store.verify_normalized_fleet_parity()?;
    assert!(!missing_claim.in_sync);
    assert!(
        missing_claim
            .mismatches
            .iter()
            .any(|mismatch| mismatch.domain == "fleet_claims")
    );
    let _ = store.backfill_normalized_fleet_tables()?;
    assert!(store.verify_normalized_fleet_parity()?.in_sync);

    // DualWriteMode::NormalizedOnly updates normalized tables without touching legacy blob.
    store.set_dual_write_mode(DualWriteMode::NormalizedOnly);
    assert_eq!(store.dual_write_mode(), DualWriteMode::NormalizedOnly);
    let _ = store.fleet_set_machine_spec(
        &SpecUpdateRequest {
            machine: "aspen-norm-only".to_owned(),
            target_rev: "rev-norm".to_owned(),
            target_flake_ref: "github:OnixResearch/onix-core/rev-norm".to_owned(),
            expected_generation: None,
        },
        None,
        "operator",
        true,
        50_000,
    )?;
    // NormalizedOnly reader sees the new spec via normalized overlay.
    let norm_state = store.fleet_state()?;
    assert!(norm_state.machine_specs.contains_key("aspen-norm-only"));
    // Parity check detects that the legacy blob was intentionally not updated.
    let norm_only_parity = store.verify_normalized_fleet_parity()?;
    assert!(!norm_only_parity.in_sync);
    assert!(
        norm_only_parity
            .mismatches
            .iter()
            .any(|mismatch| mismatch.domain == "fleet_machine_specs")
    );

    Ok(())
}

// r[verify kiln.storage.watch_log]
// r[verify kiln.storage.watch_log.too_old]
#[test]
fn watch_log_pruning_returns_too_old_deterministically_with_and_without_rows() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("watch-prune.sqlite");

    let mut store = Implementer::open_wal(&db_path, enrollment())?;
    let _ = store.fleet_set_machine_spec(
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

    // Scenario from spec: committed events up to rv = 5000, pruned through rv <= 904
    // (oldest retained rv = 905).
    {
        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        raw.execute("DELETE FROM fleet_watch_log", [])
            .map_err(err_str)?;
        raw.execute(
            "INSERT INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, 'modified', 'machine_drift', 'aspen1', 5000, NULL),
                    (?2, 'modified', 'machine_drift', 'aspen1', 6000, NULL)",
            rusqlite::params![905_i64, 5_000_i64],
        )
        .map_err(err_str)?;
        raw.execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES ('oldest_retained_rv', '905')
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            [],
        )
        .map_err(err_str)?;
        raw.execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES ('head_rv', '5000')
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            [],
        )
        .map_err(err_str)?;
    }

    assert_eq!(store.fleet_head_rv()?, 5_000);
    assert_eq!(
        store.fleet_watch_since(500)?,
        Err(WatchError::TooOld {
            cursor_rv: 500,
            oldest_rv: 905,
            current_head_rv: 5_000,
        })
    );
    assert_eq!(
        store.fleet_watch_since(5_001)?,
        Err(WatchError::CursorAhead {
            cursor_rv: 5_001,
            current_head_rv: 5_000,
        })
    );

    let (head, resumed) = store
        .fleet_watch_since(904)?
        .map_err(|error| format!("expected lossless resume from 904: {error}"))?;
    assert_eq!(head, 5_000);
    let rvs: Vec<u64> = resumed.iter().map(|event| event.rv).collect();
    assert_eq!(rvs, vec![905, 5_000]);

    // Even if fleet_watch_log is completely empty after pruning, fleet_meta's
    // oldest_retained_rv still enforces deterministic TooOld refusal.
    {
        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        raw.execute("DELETE FROM fleet_watch_log", [])
            .map_err(err_str)?;
    }
    assert_eq!(store.fleet_head_rv()?, 5_000);
    assert_eq!(
        store.fleet_watch_since(500)?,
        Err(WatchError::TooOld {
            cursor_rv: 500,
            oldest_rv: 905,
            current_head_rv: 5_000,
        })
    );
    assert_eq!(store.fleet_watch_since(5_000)?, Ok((5_000, Vec::new())));

    Ok(())
}
