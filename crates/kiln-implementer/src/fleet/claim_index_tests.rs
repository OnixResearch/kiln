//! Scaling armor: claim mutations touch rows proportional to the active
//! claims, never to the released history.
//!
//! The assertions are structural, not wall-clock: released history rows are
//! made undecodable (so any read that deserializes one fails), the claim
//! statements' SQLite query plans are pinned to index searches, and SQLite's
//! own full-scan step counter must stay at zero while the history is large.

use std::collections::BTreeSet;

use kiln_fleet_core::{
    ClaimCommand, ClaimEffect, ClaimOutcome, ClaimState, FleetAgent, FleetClaim, MirrorStatus,
    ResourceLeaseState, default_lease_for, parse_scope,
};
use kiln_impl_core::Enrollment;
use kiln_types::ContentId;
use rusqlite::types::Value;
use rusqlite::{Connection, StatementStatus};
use tempfile::TempDir;

use super::claim_index::ACTIVE_STATE_SQL;
use super::normalized_meta::{check_open_claim_bound, claim_state_tag, resource_lease_state_tag};
use super::{
    DualWriteMode, MAX_NORMALIZED_TABLE_ROWS, META_KEY_HEAD_RV, META_KEY_NEXT_FENCE,
    META_KEY_NORMALIZATION_VERSION, META_KEY_SCHEMA, META_KEY_STATE_VERSION,
};
use crate::{Implementer, text};

fn tick(now: &mut u64) -> u64 {
    *now += 7;
    *now
}

const REPOSITORY: &str = "onixresearch/kiln";
const COORDINATOR: &str = "scaling-coordinator";
const BASE_MS: u64 = 1_800_000_000_000;
/// Released claims seeded before the measured mutations; well above any
/// plausible active set, so an O(history) read is unmistakable.
const HISTORY_CLAIMS: usize = 1_200;
const ACTIVE_CLAIMS: usize = 4;
const CORRUPT_PAYLOAD: &str = "{released-history-must-never-be-decoded";

fn enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from([REPOSITORY.to_owned()]),
        actors: BTreeSet::from([COORDINATOR.to_owned()]),
    }
}

fn agent(index: usize) -> FleetAgent {
    FleetAgent {
        tool: "scaling".to_owned(),
        host: format!("node-{:02}", index % 4),
        session: format!("session-{index:05}"),
    }
}

fn acquire(
    implementer: &mut Implementer,
    unit: &str,
    holder: FleetAgent,
    now_ms: u64,
) -> Result<kiln_fleet_core::FleetClaim, String> {
    let scope = parse_scope(REPOSITORY, unit).map_err(|error| format!("{error:?}"))?;
    let lease_ms = default_lease_for(&scope);
    let (outcome, _) = implementer.fleet_claim(
        ClaimCommand::Acquire {
            scope,
            holder,
            purpose: format!("scaling {unit}"),
            lease_ms,
            attempt: None,
        },
        now_ms,
        COORDINATOR,
        &[],
    )?;
    match outcome {
        ClaimOutcome::Granted(claim) => Ok(claim),
        other => Err(format!("expected Granted for {unit}, got {other:?}")),
    }
}

fn release(
    implementer: &mut Implementer,
    claim: &kiln_fleet_core::FleetClaim,
    now_ms: u64,
) -> Result<(), String> {
    let (outcome, _) = implementer.fleet_claim(
        ClaimCommand::Release {
            identity: claim.identity.clone(),
            fence: claim.fence,
            note: "done".to_owned(),
        },
        now_ms,
        COORDINATOR,
        &[],
    )?;
    match outcome {
        ClaimOutcome::Released(_) => Ok(()),
        other => Err(format!("expected Released, got {other:?}")),
    }
}

/// Open a WAL ledger holding `ACTIVE_CLAIMS` open claims and `HISTORY_CLAIMS`
/// released ones. Returns the next free clock tick.
fn seeded() -> Result<(TempDir, Implementer, u64), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let mut implementer = Implementer::open_wal(&dir.path().join("ledger.sqlite3"), enrollment())?;
    let mut now_ms = BASE_MS;
    for index in 0..ACTIVE_CLAIMS {
        acquire(
            &mut implementer,
            &format!("crates/active-{index:03}"),
            agent(index),
            now_ms,
        )?;
        now_ms += 10;
    }
    for index in 0..HISTORY_CLAIMS {
        let claim = acquire(
            &mut implementer,
            &format!("crates/history-{index:05}"),
            agent(1_000 + index),
            now_ms,
        )?;
        now_ms += 1;
        release(&mut implementer, &claim, now_ms)?;
        now_ms += 1;
    }
    Ok((dir, implementer, now_ms))
}

fn count(connection: &Connection, sql: &str) -> Result<i64, String> {
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(text)
}

#[test]
fn claim_lifecycle_never_decodes_or_rewrites_released_history() -> Result<(), String> {
    let (dir, mut implementer, mut now_ms) = seeded()?;
    let released = count(
        &implementer.connection,
        "SELECT COUNT(*) FROM fleet_claims WHERE state = 'released'",
    )?;
    assert_eq!(released, i64::try_from(HISTORY_CLAIMS).map_err(text)?);

    // Any read of a released row through serde now fails loudly.
    implementer
        .connection
        .execute(
            "UPDATE fleet_claims SET payload_json = ?1 WHERE state = 'released'",
            [CORRUPT_PAYLOAD],
        )
        .map_err(text)?;

    // Count fleet_claims row writes performed by the measured mutations.
    let probe = Connection::open(dir.path().join("ledger.sqlite3")).map_err(text)?;
    probe
        .execute_batch(
            "CREATE TABLE _writes (n INTEGER NOT NULL);
             INSERT INTO _writes (n) VALUES (0);
             CREATE TRIGGER _writes_ins AFTER INSERT ON fleet_claims
             BEGIN UPDATE _writes SET n = n + 1; END;
             CREATE TRIGGER _writes_upd AFTER UPDATE ON fleet_claims
             BEGIN UPDATE _writes SET n = n + 1; END;
             CREATE TRIGGER _writes_del AFTER DELETE ON fleet_claims
             BEGIN UPDATE _writes SET n = n + 1; END;",
        )
        .map_err(text)?;

    let claim = acquire(&mut implementer, "crates/measured", agent(9_999), now_ms)?;
    now_ms += 5;
    let (touched, _) = implementer.fleet_claim(
        ClaimCommand::ReportTouched {
            identity: claim.identity.clone(),
            fence: claim.fence,
            files: vec!["crates/measured/src/lib.rs".to_owned()],
            pinned: Vec::new(),
        },
        now_ms,
        COORDINATOR,
        &[],
    )?;
    assert!(matches!(touched, ClaimOutcome::Touched(_)), "{touched:?}");
    now_ms += 5;
    let (renewed, _) = implementer.fleet_claim(
        ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: claim.fence,
            lease_ms: default_lease_for(&claim.scope),
        },
        now_ms,
        COORDINATOR,
        &[],
    )?;
    assert!(matches!(renewed, ClaimOutcome::Renewed(_)), "{renewed:?}");
    now_ms += 5;
    release(&mut implementer, &claim, now_ms)?;

    // One row write per mutation, independent of the history size.
    assert_eq!(count(&probe, "SELECT n FROM _writes")?, 4);
    // History rows were neither decoded nor rewritten.
    assert_eq!(
        count(
            &probe,
            &format!("SELECT COUNT(*) FROM fleet_claims WHERE payload_json = '{CORRUPT_PAYLOAD}'"),
        )?,
        i64::try_from(HISTORY_CLAIMS).map_err(text)?
    );
    Ok(())
}

#[test]
fn active_state_read_is_an_index_search_that_never_scans_history() -> Result<(), String> {
    let (_dir, implementer, _) = seeded()?;
    let connection = &implementer.connection;
    let active_id: String = connection
        .query_row(
            "SELECT claim_id FROM fleet_claims WHERE state = 'open' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .map_err(text)?;

    // Every arm is an index search; only the bounded waiter queue (and the
    // tiny meta table) may be scanned, never a claim or lease table.
    let plan = query_plan(connection, &slice_params(Some(&active_id), 1, 1, 1))?;
    for detail in plan.iter().filter(|detail| detail.starts_with("SCAN")) {
        assert!(
            detail.contains("fleet_claim_waiters") || detail.contains("fleet_meta"),
            "unexpected table scan in the claim read: {detail} (plan: {plan:?})"
        );
    }
    for expected in [
        "fleet_claims USING INDEX idx_fleet_claims_state_expires",
        "fleet_claims USING INDEX sqlite_autoindex_fleet_claims_1",
        "fleet_resource_leases USING INDEX idx_fleet_resource_leases_state_expires",
    ] {
        assert!(
            plan.iter()
                .any(|detail| detail.starts_with("SEARCH") && detail.contains(expected)),
            "plan must search `{expected}`: {plan:?}"
        );
    }

    // Executed over the large history, SQLite performs no full-scan step and
    // returns only the rows each command class asked for.
    let cases = [
        // (label, named claim, open claims, waiters, leases, rows of kind
        //  named-claim, open-claim)
        (
            "touch/release",
            Some(active_id.as_str()),
            0_i64,
            0_i64,
            0_i64,
            1_usize,
            0_usize,
        ),
        ("acquire", None, 1, 0, 0, 0, ACTIVE_CLAIMS),
        ("sweep", None, 1, 1, 1, 0, ACTIVE_CLAIMS),
    ];
    for (label, named, open, waiters, leases, named_rows, open_rows) in cases {
        let mut statement = connection.prepare(ACTIVE_STATE_SQL).map_err(text)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(slice_params(
                named, open, waiters, leases,
            )))
            .map_err(text)?;
        let (mut named_seen, mut open_seen, mut meta_seen) = (0_usize, 0_usize, 0_usize);
        while let Some(row) = rows.next().map_err(text)? {
            match row.get::<_, i64>(0).map_err(text)? {
                0 => meta_seen += 1,
                1 => named_seen += 1,
                2 => open_seen += 1,
                other => return Err(format!("{label}: unexpected row kind {other}")),
            }
        }
        drop(rows);
        assert_eq!(
            statement.get_status(StatementStatus::FullscanStep),
            0,
            "{label}: full-table scan step over {HISTORY_CLAIMS} released claims"
        );
        assert_eq!(named_seen, named_rows, "{label}: named claim rows");
        assert_eq!(open_seen, open_rows, "{label}: only open claims are read");
        assert!(meta_seen <= 5, "{label}: meta rows");
    }
    Ok(())
}

fn slice_params(named: Option<&str>, open: i64, waiters: i64, leases: i64) -> Vec<Value> {
    vec![
        Value::Text(META_KEY_SCHEMA.to_owned()),
        Value::Text(META_KEY_NORMALIZATION_VERSION.to_owned()),
        Value::Text(META_KEY_HEAD_RV.to_owned()),
        Value::Text(META_KEY_NEXT_FENCE.to_owned()),
        Value::Text(META_KEY_STATE_VERSION.to_owned()),
        Value::Text(claim_state_tag(&ClaimState::Open).to_owned()),
        named.map_or(Value::Null, |id| Value::Text(id.to_owned())),
        Value::Integer(open),
        Value::Integer(waiters),
        Value::Integer(leases),
        Value::Text(resource_lease_state_tag(&ResourceLeaseState::Open).to_owned()),
    ]
}

fn query_plan(connection: &Connection, params: &[Value]) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {ACTIVE_STATE_SQL}"))
        .map_err(text)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(3)
        })
        .map_err(text)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(text)
}

/// [`both`] when only the agreement matters, not the decision.
fn same(
    fast: &mut Implementer,
    slow: &mut Implementer,
    command: ClaimCommand,
    now_ms: u64,
) -> Result<(), String> {
    let _decision = both(fast, slow, command, now_ms)?;
    Ok(())
}

/// Run one command on both ledgers and require identical results.
fn both(
    fast: &mut Implementer,
    slow: &mut Implementer,
    command: ClaimCommand,
    now_ms: u64,
) -> Result<Result<(ClaimOutcome, Vec<ClaimEffect>), String>, String> {
    let indexed = fast.fleet_claim(command.clone(), now_ms, COORDINATOR, &[]);
    let full = slow.fleet_claim(command, now_ms, COORDINATOR, &[]);
    let rendered = format!("{indexed:?}");
    assert_eq!(
        rendered,
        format!("{full:?}"),
        "the indexed fastpath and the full-state path must decide identically"
    );
    TRACE.with_borrow_mut(|trace| trace.push(decision_kind(&rendered)));
    Ok(indexed)
}

thread_local! {
    /// Decision kinds `both` has seen on this test thread, in order.
    static TRACE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `Ok((Granted(..), ..))` -> `Granted`; an `Err(..)` -> `Err`.
fn decision_kind(rendered: &str) -> String {
    match rendered.strip_prefix("Ok((") {
        Some(rest) => rest
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default()
            .to_owned(),
        None => "Err".to_owned(),
    }
}

fn granted(result: Result<(ClaimOutcome, Vec<ClaimEffect>), String>) -> Result<FleetClaim, String> {
    match result? {
        (ClaimOutcome::Granted(claim), _) => Ok(claim),
        (other, _) => Err(format!("expected Granted, got {other:?}")),
    }
}

fn acquire_command(
    repository: &str,
    unit: &str,
    holder: FleetAgent,
) -> Result<ClaimCommand, String> {
    let scope = parse_scope(repository, unit).map_err(|error| format!("{error:?}"))?;
    let lease_ms = default_lease_for(&scope);
    Ok(ClaimCommand::Acquire {
        scope,
        holder,
        purpose: format!("parity {unit}"),
        lease_ms,
        attempt: None,
    })
}

#[test]
fn indexed_claim_mutations_match_the_full_state_path() -> Result<(), String> {
    let fast_dir = tempfile::tempdir().map_err(text)?;
    let slow_dir = tempfile::tempdir().map_err(text)?;
    let mut fast = Implementer::open_wal(&fast_dir.path().join("fast.sqlite3"), enrollment())?;
    let mut slow = Implementer::open_wal(&slow_dir.path().join("slow.sqlite3"), enrollment())?;
    slow.dual_write_mode = DualWriteMode::Enabled;
    let mut now = BASE_MS;

    let a = granted(both(
        &mut fast,
        &mut slow,
        acquire_command(REPOSITORY, "crates/a", agent(1))?,
        tick(&mut now),
    )?)?;
    let b = granted(both(
        &mut fast,
        &mut slow,
        acquire_command(REPOSITORY, "crates/b", agent(2))?,
        tick(&mut now),
    )?)?;
    // Conflict, idempotent re-acquire and an over-claim refusal.
    same(
        &mut fast,
        &mut slow,
        acquire_command(REPOSITORY, "crates/a", agent(3))?,
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        acquire_command(REPOSITORY, "crates/a", agent(1))?,
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        acquire_command(REPOSITORY, "crates", agent(1))?,
        tick(&mut now),
    )?;

    // Touch, then a waiter blocks the renewal and a narrow migrates it.
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::ReportTouched {
            identity: a.identity.clone(),
            fence: a.fence,
            files: vec!["crates/a/src/lib.rs".to_owned()],
            pinned: Vec::new(),
        },
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::RegisterWaiter {
            claim_identity: a.identity.clone(),
            waiter: agent(3),
            requested_scope: parse_scope(REPOSITORY, "crates/a")
                .map_err(|error| format!("{error:?}"))?,
        },
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::Renew {
            identity: a.identity.clone(),
            fence: a.fence,
            lease_ms: default_lease_for(&a.scope),
        },
        tick(&mut now),
    )?;
    let narrowed = both(
        &mut fast,
        &mut slow,
        ClaimCommand::Narrow {
            identity: a.identity.clone(),
            fence: a.fence,
            new_scope: parse_scope(REPOSITORY, "crates/a/src")
                .map_err(|error| format!("{error:?}"))?,
        },
        tick(&mut now),
    )?;
    let ClaimOutcome::Narrowed(a_narrow) = narrowed?.0 else {
        return Err("expected Narrowed".to_owned());
    };

    // Widening into a neighbour conflicts until the neighbour is released.
    let widen_b = |claim: &FleetClaim| -> Result<ClaimCommand, String> {
        Ok(ClaimCommand::Widen {
            identity: claim.identity.clone(),
            fence: claim.fence,
            new_scope: parse_scope(REPOSITORY, "crates").map_err(|error| format!("{error:?}"))?,
            lease_ms: default_lease_for(&claim.scope),
        })
    };
    same(&mut fast, &mut slow, widen_b(&b)?, tick(&mut now))?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::Release {
            identity: a_narrow.identity.clone(),
            fence: a_narrow.fence,
            note: "done".to_owned(),
        },
        tick(&mut now),
    )?;
    same(&mut fast, &mut slow, widen_b(&b)?, tick(&mut now))?;
    // A released claim and an unknown identity are refused the same way.
    for claim in [&a, &a_narrow] {
        same(
            &mut fast,
            &mut slow,
            ClaimCommand::Release {
                identity: claim.identity.clone(),
                fence: claim.fence,
                note: String::new(),
            },
            tick(&mut now),
        )?;
    }
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::ReportTouched {
            identity: ContentId::from_blake3_hex("0".repeat(64))
                .map_err(|error| format!("{error:?}"))?,
            fence: 1,
            files: vec!["x".to_owned()],
            pinned: Vec::new(),
        },
        tick(&mut now),
    )?;

    // An atomic set, a whole-repository claim that blocks a neighbour, its
    // auto-narrowing renewal and a mirror observation.
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::AcquireSet {
            scopes: vec![
                parse_scope(REPOSITORY, "docs/x").map_err(|error| format!("{error:?}"))?,
                parse_scope(REPOSITORY, "docs/y").map_err(|error| format!("{error:?}"))?,
            ],
            holder: agent(5),
            purpose: "parity set".to_owned(),
            lease_ms: default_lease_for(&a.scope),
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: Vec::new(),
            known_units: Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        tick(&mut now),
    )?;
    let whole = granted(both(
        &mut fast,
        &mut slow,
        acquire_command("onixresearch/other", ".", agent(6))?,
        tick(&mut now),
    )?)?;
    same(
        &mut fast,
        &mut slow,
        acquire_command("onixresearch/other", "docs/z", agent(7))?,
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::ReportTouched {
            identity: whole.identity.clone(),
            fence: whole.fence,
            files: vec!["crates/one/src/lib.rs".to_owned()],
            pinned: Vec::new(),
        },
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::Renew {
            identity: whole.identity.clone(),
            fence: whole.fence,
            lease_ms: default_lease_for(&whole.scope),
        },
        tick(&mut now),
    )?;
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::MirrorObserved {
            identity: b.identity.clone(),
            release: false,
            status: MirrorStatus::Posted {
                message_id: Some("<parity@swarm>".to_owned()),
            },
        },
        tick(&mut now),
    )?;
    // Far past every lease: the sweep expires whatever is still open.
    same(
        &mut fast,
        &mut slow,
        ClaimCommand::Sweep,
        now + 10 * 60 * 60 * 1_000,
    )?;

    let indexed_state = fast.fleet_state()?;
    let full_state = slow.fleet_state()?;
    assert_eq!(indexed_state.claims, full_state.claims);
    assert_eq!(fast.fleet_head_rv()?, slow.fleet_head_rv()?);
    assert!(indexed_state.claims.claims.len() >= 6);

    // The scenario must actually reach every decision class it claims to cover.
    let trace = TRACE.with_borrow(Clone::clone);
    for kind in [
        "Granted",
        "Existing",
        "Conflict",
        "Touched",
        "WaiterRegistered",
        "Narrowed",
        "Widened",
        "Released",
        "Recorded",
        "Swept",
        "Err",
    ] {
        assert!(
            trace.iter().any(|seen| seen == kind),
            "scenario never produced `{kind}`: {trace:?}"
        );
    }
    Ok(())
}

#[test]
fn decoded_open_claims_never_outlive_another_writers_commit() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let path = dir.path().join("shared.sqlite3");
    let mut first = Implementer::open_wal(&path, enrollment())?;
    let mut second = Implementer::open_wal(&path, enrollment())?;
    let mut now = BASE_MS;

    // `first` caches its decoded open set after this acquisition.
    let held = acquire(&mut first, "crates/shared", agent(1), tick(&mut now))?;
    // Another connection releases it and takes a different unit.
    release(&mut second, &held, tick(&mut now))?;
    acquire(&mut second, "crates/other", agent(2), tick(&mut now))?;

    // A stale cache would still see `crates/shared` held and refuse this.
    acquire(&mut first, "crates/shared", agent(3), tick(&mut now))?;
    // A stale cache would not know `crates/other` is held and grant this.
    let scope = parse_scope(REPOSITORY, "crates/other").map_err(|error| format!("{error:?}"))?;
    let lease_ms = default_lease_for(&scope);
    let (outcome, _) = first.fleet_claim(
        ClaimCommand::Acquire {
            scope,
            holder: agent(4),
            purpose: "conflict probe".to_owned(),
            lease_ms,
            attempt: None,
        },
        tick(&mut now),
        COORDINATOR,
        &[],
    )?;
    assert!(matches!(outcome, ClaimOutcome::Conflict(_)), "{outcome:?}");
    Ok(())
}

/// Closed claims accumulate for the life of a ledger and must never trip the
/// `fleet_claims` row bound: it ranges over open claims, identically on the
/// indexed fastpath and the full-state path.
#[test]
fn released_history_past_the_row_limit_never_blocks_full_state_writes() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let mut implementer = Implementer::open_wal(&dir.path().join("ledger.sqlite3"), enrollment())?;
    let mut now = BASE_MS;
    let cycles = MAX_NORMALIZED_TABLE_ROWS + 15;
    for index in 0..cycles {
        let claim = acquire(
            &mut implementer,
            &format!("crates/cycle-{index:05}"),
            agent(index),
            tick(&mut now),
        )?;
        release(&mut implementer, &claim, tick(&mut now))?;
    }
    let history = count(
        &implementer.connection,
        "SELECT COUNT(*) FROM fleet_claims WHERE state = 'released'",
    )?;
    assert_eq!(history, i64::try_from(cycles).map_err(text)?);

    // A whole-machine claim takes the full-state path, which loads and syncs
    // every row; it used to fail with `fleet_normalized_bound`.
    let scope = parse_scope("aspen9", "system").map_err(|error| format!("{error:?}"))?;
    assert!(scope.is_whole_machine());
    let lease_ms = default_lease_for(&scope);
    let (outcome, _) = implementer.fleet_claim(
        ClaimCommand::Acquire {
            scope,
            holder: agent(1),
            purpose: "deploy".to_owned(),
            lease_ms,
            attempt: None,
        },
        tick(&mut now),
        COORDINATOR,
        &[],
    )?;
    assert!(matches!(outcome, ClaimOutcome::Granted(_)), "{outcome:?}");
    // The fastpath keeps serving after the full-state write.
    acquire(&mut implementer, "crates/after", agent(2), tick(&mut now))?;
    Ok(())
}

/// Both paths call [`check_open_claim_bound`]: the limit counts open claims
/// and ignores any amount of released history.
#[test]
fn open_claim_bound_counts_only_open_claims() -> Result<(), String> {
    let (_dir, mut implementer, mut now) = seeded()?;
    let template = acquire(
        &mut implementer,
        "crates/template",
        agent(1),
        tick(&mut now),
    )?;
    let build = |open: usize, closed: usize| -> Result<_, String> {
        let mut claims = std::collections::BTreeMap::new();
        for index in 0..open + closed {
            let mut claim = template.clone();
            claim.identity = ContentId::from_blake3_hex(format!("{index:064x}"))
                .map_err(|error| format!("{error:?}"))?;
            if index >= open {
                claim.state = ClaimState::Expired { at_ms: now };
            }
            claims.insert(claim.identity.clone(), claim);
        }
        Ok(claims)
    };
    check_open_claim_bound(&build(MAX_NORMALIZED_TABLE_ROWS, 50)?)?;
    let refused = check_open_claim_bound(&build(MAX_NORMALIZED_TABLE_ROWS + 1, 0)?);
    assert!(
        refused.is_err_and(|error| error.starts_with("fleet_normalized_bound: fleet_claims")),
        "an open set past the limit must be refused"
    );
    Ok(())
}
