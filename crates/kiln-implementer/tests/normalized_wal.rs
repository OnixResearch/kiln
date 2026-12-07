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
use kiln_core::fleet::scheduling::{FleetDisruptionBudget, MachineTaint, TaintEffect};
use kiln_core::fleet::watch::WatchError;
use kiln_core::fleet::{
    BoardPostKind, ClaimCommand, ClaimOutcome, FleetAgent, FleetEffect, MentionTarget, Observation,
    Placement, SessionWorkspace, SpawnMemberRequest, SwarmEnvelope, SwarmMemberState, SwarmRole,
    SwarmRunConfig, parse_scope,
};
use kiln_core::implementation::{
    AcceptanceObligation, DEFAULT_LEASE_MS, DISPATCH_PLAN_SCHEMA, DispatchControls,
    DispatchWorkspace, Enrollment, IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT,
    INTERACTIVE_PROVIDER_PROFILE, ImplementationAttempt, ImplementationDispatchPlan,
    ImplementationWork, SourceRef, TerminalPolicy, WorkBudget, WorkSourceKind, WorkspaceIsolation,
};
use kiln_core::types::{ContentId, Diagnostic, ExternalRef, ProviderProfileId};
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

    // 4. Pauses (one paused, one explicitly active).
    let _ = store.fleet_pause_machine(
        "aspen1",
        "kernel upgrade".to_owned(),
        60_000,
        None,
        "operator",
        true,
        2_300,
    )?;
    let _ = store.fleet_pause_machine(
        "aspen3",
        "brief drain".to_owned(),
        60_000,
        None,
        "operator",
        true,
        2_350,
    )?;
    let _ = store.fleet_resume_machine("aspen3", None, "operator", true, 2_400)?;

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
            store.set_dual_write_mode(DualWriteMode::Enabled);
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
        writer.set_dual_write_mode(DualWriteMode::Enabled);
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
        snapshot.set_dual_write_mode(DualWriteMode::Enabled);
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
        fresh_snapshot.set_dual_write_mode(DualWriteMode::Enabled);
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
    closed_snapshot.set_dual_write_mode(DualWriteMode::Enabled);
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
        rb_writer.set_dual_write_mode(DualWriteMode::Enabled);
        populate_all_fleet_domains(&mut rb_writer)?;
    }
    let rb_bytes_before = std::fs::read(&rb_path).map_err(err_str)?;
    let mut rb_direct = Implementer::open_read_only(&rb_path, enrollment())?;
    rb_direct.set_dual_write_mode(DualWriteMode::Enabled);
    let mut rb_snapshot = Implementer::open_read_only_snapshot(&rb_path, enrollment())?;
    rb_snapshot.set_dual_write_mode(DualWriteMode::Enabled);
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
    assert_eq!(store.dual_write_mode(), DualWriteMode::NormalizedOnly);
    store.set_dual_write_mode(DualWriteMode::Enabled);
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
    assert_eq!(initial_parity.pauses_count, 2);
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
            "fleet_pauses",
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
        "fleet_pauses",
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
    assert_eq!(first.pauses, 2);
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
    assert_eq!(second.pauses, first.pauses);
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

fn full_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from(["onix/kiln".to_owned()]),
        actors: BTreeSet::from(["operator".to_owned()]),
    }
}

fn sample_work(issue: &str, path: &str, idx: usize) -> Result<kiln_core::implementation::ImplementationWork, String> {
    let ver = ContentId::from_blake3_hex(format!("{idx:064x}")).map_err(diag_str)?;
    Ok(kiln_core::implementation::ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".to_owned(),
        repository: "onix/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(ExternalRef::new("git", "commit", &"1".repeat(40)).map_err(diag_str)?),
        title: format!("Fleet work {idx}"),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec![path.to_owned()],
        permitted_effects: BTreeSet::from([
            "write_source".to_owned(),
            INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: ContentId::from_blake3_hex("9".repeat(64)).map_err(diag_str)?,
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![SourceRef {
            kind: WorkSourceKind::GitHubIssue,
            source: ExternalRef::new("github", "issue", issue).map_err(diag_str)?,
            native_id: issue.to_owned(),
            version: ver,
        }],
    })
}

fn interactive_dispatch_plan(
    work: &ImplementationWork,
    attempt: &ImplementationAttempt,
) -> Result<ImplementationDispatchPlan, String> {
    let cid = |c: char| ContentId::from_blake3_hex(c.to_string().repeat(64)).map_err(diag_str);
    Ok(ImplementationDispatchPlan {
        schema: DISPATCH_PLAN_SCHEMA.to_owned(),
        work_identity: work.identity().map_err(diag_str)?,
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: DispatchWorkspace {
            identity: cid('a')?,
            isolation: WorkspaceIsolation::InteractiveWorktree,
            network: true,
            credentials: true,
            projection: None,
        },
        provider_profile: ProviderProfileId::new(INTERACTIVE_PROVIDER_PROFILE).map_err(diag_str)?,
        permitted_paths: work.permitted_paths.clone(),
        permitted_effects: work.permitted_effects.clone(),
        controls: DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: 60,
        token_budget: 1_000,
        invocation_budget: 1,
        expected_output: cid('b')?,
        execution: None,
    })
}

fn populate_all_11_fleet_domains(store: &mut Implementer) -> Result<ContentId, String> {
    populate_all_fleet_domains(store)?;

    // Register a claim waiter on the live open claim.
    let open_claim_id = store
        .fleet_state()?
        .claims
        .live(2_750)
        .next()
        .map(|claim| claim.identity.clone())
        .ok_or_else(|| "expected live open claim for waiter".to_owned())?;
    let (waiter_outcome, _) = store.fleet_claim(
        ClaimCommand::RegisterWaiter {
            claim_identity: open_claim_id,
            waiter: FleetAgent {
                tool: "codex".to_owned(),
                host: "aspen1".to_owned(),
                session: "sess-waiter".to_owned(),
            },
            requested_scope: parse_scope("OnixResearch/kiln", "crates/kiln-implementer")
                .map_err(diag_str)?,
        },
        2_750,
        "kiln",
        &[],
    )?;
    assert!(matches!(waiter_outcome, ClaimOutcome::WaiterRegistered(_)));

    // 7. Disruption budgets.
    let _ = store.fleet_set_disruption_budgets(
        vec![FleetDisruptionBudget {
            name: "aspen-quorum".to_owned(),
            hosts: vec!["aspen1".to_owned(), "aspen3".to_owned()],
            max_unavailable: 1,
        }],
        None,
        "operator",
        true,
        2_800,
    )?;

    // 8. Sessions (+ placing + bound + observed).
    let work_1 = sample_work("onix/kiln#901", "crates/kiln-implementer", 1)?;
    store.admit(&work_1, None)?;
    let attempt_1 = store
        .claim_next(2_900, DEFAULT_LEASE_MS)?
        .ok_or_else(|| "expected work_1 to be claimed".to_owned())?;

    let work_2 = sample_work("onix/kiln#902", "crates/kiln-core", 2)?;
    store.admit(&work_2, None)?;
    let attempt_2 = store
        .claim_next(2_910, DEFAULT_LEASE_MS)?
        .ok_or_else(|| "expected work_2 to be claimed".to_owned())?;
    let plan_2 = interactive_dispatch_plan(&work_2, &attempt_2)?;
    store.reserve_dispatch_plan(&work_2, &attempt_2.identity, attempt_2.fence, 2_915, &plan_2)?;
    store.fleet_record_issued(
        2_920,
        1,
        &[FleetEffect::Place {
            attempt: attempt_2.identity.clone(),
            fence: attempt_2.fence,
        }],
    )?;

    let session = store.fleet_bind_session(
        Placement {
            attempt: attempt_1.identity.clone(),
            fence: attempt_1.fence,
            work: attempt_1.work_identity.clone(),
            work_revision: attempt_1.work_revision,
            machine: "aspen3".to_owned(),
            kind: "omp".to_owned(),
        },
        2_950,
    )?;
    let workspace = SessionWorkspace::new(
        "ws-norm",
        "pane-1",
        "/var/lib/kiln/wt-1",
        "feat/norm",
        &"a".repeat(40),
    )
    .map_err(diag_str)?;
    let _ = store.fleet_observe(
        &session.identity,
        Observation::Started {
            agent_name: "agent-norm".to_owned(),
            workspace,
        },
        2_960,
    )?;

    // 9. Decisions (one answered, one open).
    let d1 = store.fleet_raise_decision(&session.identity, "Proceed with cutover?".to_owned(), 3_000)?;
    let _ = store.fleet_answer_decision(
        &d1.identity,
        "yes, proceed".to_owned(),
        "operator",
        true,
        3_010,
    )?;
    let _d2 = store.fleet_raise_decision(
        &session.identity,
        "Confirm finalizer timeout?".to_owned(),
        3_020,
    )?;

    // 10. Swarms (run + members + board posts).
    let run = store.fleet_swarm_create(
        SwarmRunConfig {
            title: "storage-normalization".to_owned(),
            envelope: SwarmEnvelope {
                allowed_scopes: vec![
                    parse_scope("onix/kiln", "crates/kiln-implementer").map_err(diag_str)?,
                ],
            },
            max_concurrency: 4,
            max_repair_rounds: 2,
            budget_ceiling_units: 1_000,
            stale_after_ms: 60_000,
        },
        3_100,
    )?;
    let _ = store.fleet_swarm_spawn(
        &run.identity,
        None,
        SpawnMemberRequest {
            name: "w2-storage".to_owned(),
            role: SwarmRole::Author,
            host: "aspen3".to_owned(),
            harness: "omp".to_owned(),
            model: "claude-opus-4".to_owned(),
            scope: Some(parse_scope("onix/kiln", "crates/kiln-implementer").map_err(diag_str)?),
            brief: "normalize fleet tables".to_owned(),
            attempt: None,
            claim_identity: None,
            claim_fence: None,
        },
        3_110,
    )?;
    let _ = store.fleet_swarm_update_member(
        &run.identity,
        "w2-storage",
        SwarmMemberState::Waiting { since_seq: 1 },
        42,
        3_120,
    )?;
    let _ = store.fleet_swarm_post(
        &run.identity,
        "w2-storage",
        BoardPostKind::Status,
        vec![MentionTarget::All],
        "normalized tables ready".to_owned(),
        Some(1),
        Some("b".repeat(40)),
        3_130,
    )?;

    Ok(run.identity)
}

// r[verify kiln.storage.fleet_full_normalization]
// r[verify kiln.storage.retire_blob_dual_write]
#[test]
fn normalized_only_roundtrips_all_11_fleet_entities_without_writing_legacy_blob() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("norm-only-full.sqlite");

    let mut store = Implementer::open_with_local_operator(&db_path, full_enrollment(), "test-op")?;
    assert_eq!(store.dual_write_mode(), DualWriteMode::NormalizedOnly);

    let swarm_id = populate_all_11_fleet_domains(&mut store)?;

    // Zero legacy `implementation_state` "fleet" blob rows must be written.
    let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
    let blob_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM implementation_state WHERE kind = 'fleet'",
            [],
            |row| row.get(0),
        )
        .map_err(err_str)?;
    assert_eq!(
        blob_count, 0,
        "NormalizedOnly mode must not write legacy implementation_state fleet blob"
    );

    let expected_state = store.fleet_state()?;
    let expected_head_rv = store.fleet_head_rv()?;
    let expected_version = store.fleet_version()?;
    let expected_obs_version = store.fleet_observation_version()?;
    let expected_swarm = store
        .fleet_swarm(&swarm_id)?
        .ok_or_else(|| "missing swarm run".to_owned())?;
    let expected_board = store.fleet_swarm_read_board(&swarm_id, None, None, None, None)?;
    assert!(expected_version > 0);
    assert_eq!(expected_state.claims.claims.len(), 2);
    assert_eq!(expected_state.claims.waiters.len(), 1);
    assert_eq!(expected_state.sessions.sessions.len(), 1);
    assert_eq!(expected_state.sessions.placing.len(), 1);
    assert_eq!(expected_state.decisions.decisions.len(), 2);
    assert_eq!(expected_state.swarms.runs.len(), 1);
    assert_eq!(expected_state.disruption_budgets.len(), 1);
    assert_eq!(expected_swarm.members.len(), 1);
    assert_eq!(expected_swarm.board.posts.len(), 2);
    drop(store);

    // Reload from normalized tables in a fresh Implementer instance.
    let mut reopened = Implementer::open(&db_path, full_enrollment())?;
    assert_eq!(reopened.dual_write_mode(), DualWriteMode::NormalizedOnly);
    assert_eq!(reopened.fleet_state()?, expected_state);
    assert_eq!(reopened.fleet_head_rv()?, expected_head_rv);
    assert_eq!(reopened.fleet_version()?, expected_version);
    assert_eq!(reopened.fleet_observation_version()?, expected_obs_version);
    assert_eq!(reopened.fleet_swarm(&swarm_id)?, Some(expected_swarm));
    assert_eq!(
        reopened.fleet_swarm_read_board(&swarm_id, None, None, None, None)?,
        expected_board
    );

    let blob_count_after: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM implementation_state WHERE kind = 'fleet'",
            [],
            |row| row.get(0),
        )
        .map_err(err_str)?;
    assert_eq!(blob_count_after, 0);
    Ok(())
}

// r[verify kiln.storage.fleet_row_delta]
#[test]
fn report_touched_updates_only_touched_claim_row_without_full_table_wipe() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("row-delta.sqlite");

    let mut store = Implementer::open_wal(&db_path, full_enrollment())?;
    store.select_local_operator("test-op")?;

    // Populate 500 claims (300 released + 200 open <= MAX_OPEN_FLEET_CLAIMS).
    let mut target_claim = None;
    for idx in 0..500_usize {
        let scope = parse_scope("onix/kiln", &format!("crates/unit-{idx}")).map_err(diag_str)?;
        let ts = 10_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?);
        let (outcome, _) = store.fleet_claim(
            ClaimCommand::Acquire {
                scope,
                holder: FleetAgent {
                    tool: "omp".to_owned(),
                    host: "aspen3".to_owned(),
                    session: format!("sess-{idx}"),
                },
                purpose: format!("row-delta-{idx}"),
                lease_ms: 120_000,
                attempt: None,
            },
            ts,
            "kiln",
            &[],
        )?;
        let ClaimOutcome::Granted(claim) = outcome else {
            return Err(format!("expected claim {idx} to be granted"));
        };
        if idx < 300 {
            let (released, _) = store.fleet_claim(
                ClaimCommand::Release {
                    identity: claim.identity,
                    fence: claim.fence,
                    note: "seeded".to_owned(),
                },
                ts.saturating_add(1),
                "kiln",
                &[],
            )?;
            assert!(matches!(released, ClaimOutcome::Released(_)));
        } else if idx == 350 {
            target_claim = Some(claim);
        }
    }
    let target = target_claim.ok_or_else(|| "missing target claim".to_owned())?;

    // Populate 50 sessions and 100 decisions (2 per session).
    for idx in 0..50_usize {
        let work = sample_work(&format!("onix/kiln#{idx}"), &format!("crates/sess-{idx}"), idx + 1)?;
        store.admit(&work, None)?;
        let attempt = store
            .claim_next(
                20_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?),
                DEFAULT_LEASE_MS,
            )?
            .ok_or_else(|| format!("expected attempt {idx}"))?;
        let session = store.fleet_bind_session(
            Placement {
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                work: attempt.work_identity.clone(),
                work_revision: attempt.work_revision,
                machine: "aspen3".to_owned(),
                kind: "omp".to_owned(),
            },
            21_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?),
        )?;
        let d1 = store.fleet_raise_decision(
            &session.identity,
            format!("first decision {idx}?"),
            22_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?),
        )?;
        let _ = store.fleet_answer_decision(
            &d1.identity,
            "ok".to_owned(),
            "operator",
            true,
            23_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?),
        )?;
        let _d2 = store.fleet_raise_decision(
            &session.identity,
            format!("second decision {idx}?"),
            24_000_u64.saturating_add(u64::try_from(idx).map_err(err_str)?),
        )?;
    }

    // Install SQLite triggers recording every INSERT/UPDATE/DELETE across all fleet tables.
    let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
    raw.execute_batch(
        "CREATE TABLE _sql_audit (tbl TEXT NOT NULL, op TEXT NOT NULL);",
    )
    .map_err(err_str)?;
    for table in [
        "fleet_claims",
        "fleet_claim_waiters",
        "fleet_resource_leases",
        "fleet_sessions",
        "fleet_session_placing",
        "fleet_decisions",
        "fleet_swarms",
        "fleet_swarm_members",
        "fleet_swarm_posts",
        "fleet_machine_specs",
        "fleet_machine_statuses",
        "fleet_pauses",
        "fleet_taints",
        "fleet_disruption_budgets",
        "fleet_finalizers",
        "fleet_watch_log",
        "fleet_meta",
        "implementation_state",
    ] {
        for (suffix, op) in [("ins", "INSERT"), ("upd", "UPDATE"), ("del", "DELETE")] {
            raw.execute_batch(&format!(
                "CREATE TRIGGER _audit_{table}_{suffix} AFTER {op} ON {table}
                 BEGIN
                     INSERT INTO _sql_audit (tbl, op) VALUES ('{table}', '{op}');
                 END;"
            ))
            .map_err(err_str)?;
        }
    }

    let sibling_rowids_before: Vec<(String, i64)> = {
        let mut stmt = raw
            .prepare("SELECT claim_id, rowid FROM fleet_claims ORDER BY claim_id ASC LIMIT 10")
            .map_err(err_str)?;
        let mut rows = stmt.query([]).map_err(err_str)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(err_str)? {
            out.push((
                row.get::<_, String>(0).map_err(err_str)?,
                row.get::<_, i64>(1).map_err(err_str)?,
            ));
        }
        out
    };

    raw.execute("DELETE FROM _sql_audit", []).map_err(err_str)?;

    // Execute ReportTouched on 1 of the 500 claims.
    let (touch_outcome, _) = store.fleet_claim(
        ClaimCommand::ReportTouched {
            identity: target.identity.clone(),
            fence: target.fence,
            files: vec!["crates/unit-350/src/lib.rs".to_owned()],
            pinned: Vec::new(),
        },
        30_000,
        "kiln",
        &[],
    )?;
    assert!(matches!(touch_outcome, ClaimOutcome::Touched(_)));

    let audit_counts: Vec<(String, String, i64)> = {
        let mut stmt = raw
            .prepare("SELECT tbl, op, COUNT(*) FROM _sql_audit GROUP BY tbl, op ORDER BY tbl, op")
            .map_err(err_str)?;
        let mut rows = stmt.query([]).map_err(err_str)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(err_str)? {
            out.push((
                row.get::<_, String>(0).map_err(err_str)?,
                row.get::<_, String>(1).map_err(err_str)?,
                row.get::<_, i64>(2).map_err(err_str)?,
            ));
        }
        out
    };

    // Only 1 UPDATE on fleet_claims (zero DELETE/INSERT), 1 INSERT on fleet_watch_log,
    // and fleet_meta updates (head_rv + state_version); ZERO writes to any sibling table!
    assert!(
        audit_counts
            .iter()
            .any(|(t, op, c)| t == "fleet_claims" && op == "UPDATE" && *c == 1),
        "expected exactly 1 UPDATE on fleet_claims, got: {audit_counts:?}"
    );
    assert!(
        !audit_counts
            .iter()
            .any(|(t, op, _)| t == "fleet_claims" && (op == "DELETE" || op == "INSERT")),
        "expected zero DELETE/INSERT on fleet_claims, got: {audit_counts:?}"
    );
    assert!(
        audit_counts
            .iter()
            .any(|(t, op, c)| t == "fleet_watch_log" && op == "INSERT" && *c == 1),
        "expected 1 INSERT on fleet_watch_log, got: {audit_counts:?}"
    );
    for (table, op, count) in &audit_counts {
        assert!(
            matches!(table.as_str(), "fleet_claims" | "fleet_watch_log" | "fleet_meta"),
            "unexpected SQL mutation on unrelated table `{table}` ({op} x{count}): {audit_counts:?}"
        );
    }

    let sibling_rowids_after: Vec<(String, i64)> = {
        let mut stmt = raw
            .prepare("SELECT claim_id, rowid FROM fleet_claims ORDER BY claim_id ASC LIMIT 10")
            .map_err(err_str)?;
        let mut rows = stmt.query([]).map_err(err_str)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(err_str)? {
            out.push((
                row.get::<_, String>(0).map_err(err_str)?,
                row.get::<_, i64>(1).map_err(err_str)?,
            ));
        }
        out
    };
    assert_eq!(sibling_rowids_before, sibling_rowids_after);
    Ok(())
}

// r[verify kiln.storage.retire_blob_dual_write]
#[test]
fn legacy_blob_db_auto_migrates_losslessly_on_first_open() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(err_str)?;
    let db_path = dir.path().join("legacy-upgrade.sqlite");

    let (expected_state, expected_head_rv, expected_watch_events, legacy_blob_before) = {
        let mut store =
            Implementer::open_with_local_operator(&db_path, full_enrollment(), "test-op")?;
        store.set_dual_write_mode(DualWriteMode::Enabled);
        let _ = populate_all_11_fleet_domains(&mut store)?;
        let mut expected_state = store.fleet_state()?;
        expected_state
            .machine_taints
            .retain(|_, taints| !taints.is_empty());
        let expected_watch_events: Vec<_> = expected_state.watch.events.iter().cloned().collect();
        expected_state.watch.events.clear();
        let expected_head_rv = store.fleet_head_rv()?;
        drop(store);

        let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
        for table in [
            "fleet_claims",
            "fleet_claim_waiters",
            "fleet_resource_leases",
            "fleet_sessions",
            "fleet_session_placing",
            "fleet_decisions",
            "fleet_swarms",
            "fleet_swarm_members",
            "fleet_swarm_posts",
            "fleet_machine_specs",
            "fleet_machine_statuses",
            "fleet_pauses",
            "fleet_taints",
            "fleet_disruption_budgets",
            "fleet_finalizers",
            "fleet_meta",
            "fleet_watch_log",
        ] {
            raw.execute(&format!("DELETE FROM {table}"), [])
                .map_err(err_str)?;
        }
        let blob_bytes: (i64, Vec<u8>) = raw
            .query_row(
                "SELECT version, bytes FROM implementation_state WHERE kind = 'fleet'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(err_str)?;
        (expected_state, expected_head_rv, expected_watch_events, blob_bytes)
    };

    // Reopening in default NormalizedOnly mode auto-migrates once into normalized tables.
    let mut reopened = Implementer::open(&db_path, full_enrollment())?;
    assert_eq!(reopened.dual_write_mode(), DualWriteMode::NormalizedOnly);
    assert_eq!(reopened.fleet_state()?, expected_state);
    assert_eq!(reopened.fleet_head_rv()?, expected_head_rv);
    assert_eq!(
        reopened.fleet_watch_since(0)?,
        Ok((expected_head_rv, expected_watch_events))
    );

    // Mutate after migration and verify legacy blob remains untouched while new state persists.
    // Migrated disruption budget must reject pausing aspen3 while aspen1 is paused.
    assert!(
        reopened
            .fleet_pause_machine(
                "aspen3",
                "should be blocked by migrated budget".to_owned(),
                90_000,
                None,
                "operator",
                true,
                50_000,
            )
            .is_err()
    );
    let _ = reopened.fleet_pause_machine(
        "aspen2",
        "post-migration pause".to_owned(),
        90_000,
        None,
        "operator",
        true,
        50_000,
    )?;
    drop(reopened);

    let raw = rusqlite::Connection::open(&db_path).map_err(err_str)?;
    let blob_after: (i64, Vec<u8>) = raw
        .query_row(
            "SELECT version, bytes FROM implementation_state WHERE kind = 'fleet'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(err_str)?;
    assert_eq!(
        blob_after, legacy_blob_before,
        "post-migration mutations must not rewrite the legacy fleet blob"
    );

    let mut reopened_again = Implementer::open(&db_path, full_enrollment())?;
    let state_after = reopened_again.fleet_state()?;
    assert!(matches!(
        state_after.machine_pauses.get("aspen2"),
        Some(kiln_core::fleet::scheduling::PauseState::Paused { .. })
    ));
    assert_eq!(state_after.sessions, expected_state.sessions);
    assert_eq!(state_after.decisions, expected_state.decisions);
    assert_eq!(state_after.swarms, expected_state.swarms);
    assert_eq!(
        state_after.disruption_budgets,
        expected_state.disruption_budgets
    );
    Ok(())
}
