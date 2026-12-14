//! Indexed claim-mutation fastpath: work proportional to the active claims,
//! never to the claims released or expired in the past.
//!
//! The normalized `fleet_claims` rows keep every historical claim. A claim
//! mutation only needs the rows that can still change its decision:
//!
//! * acquisitions and widenings read the open claims through
//!   `idx_fleet_claims_state_expires` (their overlap, holder-bound and
//!   open-claim-limit rules range over live claims);
//! * lifecycle commands (touch, renew, release, narrow, mirror, waiter) read
//!   only the one claim they name through the primary key, plus the bounded
//!   waiter queue where the pure rules consult it;
//! * a sweep reads the open claims and open resource leases.
//!
//! The pure `kiln_fleet_core::decide` runs over that partial registry and the
//! row delta is written back, in one `IMMEDIATE` transaction, with the same row
//! writers and meta rules as the full-state sync. Every other fleet table is
//! neither read nor written. Whole-machine claims, `DualWriteMode::Enabled`
//! ledgers and databases not yet at the v2 normalization keep the full-state
//! path.
//!
//! The decoded open claims are kept between mutations, keyed by
//! `fleet_meta.state_version`: every write of a normalized fleet table bumps
//! that counter in the same transaction, so a cache whose version still equals
//! the database's is exactly the current open set, and any other writer
//! invalidates it. A stale or absent cache is rebuilt from the index.

use std::collections::BTreeMap;

use kiln_fleet_core::watch::{WatchEvent, WatchRing};
use kiln_fleet_core::{
    self as fleet, ClaimCommand, ClaimContext, ClaimEffect, ClaimOutcome, ClaimState, ClaimWaiter,
    FleetClaim, FleetClaimRegistry, ForeignClaim, ResourceLease, ResourceLeaseState,
};
use kiln_impl_core::{AttemptLedger, WorkLedger};
use kiln_types::{ContentId, Diagnostic};
use rusqlite::{Connection, Transaction};

use super::helpers::attempt_scopes;
use super::normalized_delta::sync_claim_waiters_delta;
use super::normalized_meta::{
    all_normalized_tables_exist, check_open_claim_bound, claim_state_tag, diff_map_delta,
    resource_lease_state_tag,
};
use super::normalized_sync::{
    delete_claim_row, delete_resource_lease_row, update_claim_row, upsert_claim_row,
    upsert_resource_lease_row,
};
use super::txn::begin;
use super::watch_log::record_claim_watch_events;
use super::{
    Access, DualWriteMode, FLEET_STATE_SCHEMA, MAX_DURABLE_WATCH_LOG_ROWS, META_KEY_HEAD_RV,
    META_KEY_NEXT_FENCE, META_KEY_NORMALIZATION_VERSION, META_KEY_OLDEST_RETAINED_RV,
    META_KEY_SCHEMA, META_KEY_STATE_VERSION, NORMALIZATION_VERSION_V2,
};
use crate::{ATTEMPT_KIND, Implementer, WORK_KIND, diagnostic, i64_to_u64, load, text, u64_to_i64};

/// Row kinds returned by [`ACTIVE_STATE_SQL`].
const ROW_META: i64 = 0;
const ROW_NAMED_CLAIM: i64 = 1;
const ROW_OPEN_CLAIM: i64 = 2;
const ROW_WAITER: i64 = 3;
const ROW_OPEN_LEASE: i64 = 4;

/// Everything one claim mutation reads, in a single statement.
///
/// `?1..?5` meta keys, `?6` the open-claim state tag, `?7` the named claim (or
/// NULL), `?8`/`?9`/`?10` switch the open-claim, waiter and open-lease arms on,
/// `?11` is the open-lease state tag. Every claim and lease arm is an index
/// search (`state` or primary key); the only table scan is the waiter queue,
/// bounded by `MAX_CLAIM_WAITERS` and independent of claim history. A
/// switched-off arm is a constant-false guard SQLite evaluates once before it
/// touches the table.
pub(super) const ACTIVE_STATE_SQL: &str = "
SELECT 0, meta_key, meta_value, 0 FROM fleet_meta
    WHERE meta_key IN (?1, ?2, ?3, ?4, ?5)
UNION ALL
SELECT 1, payload_json, NULL, 0 FROM fleet_claims
    WHERE claim_id = ?7
UNION ALL
SELECT 2, payload_json, NULL, 0 FROM fleet_claims
    WHERE ?8 = 1 AND state = ?6 AND claim_id IS NOT ?7
UNION ALL
SELECT 3, payload_json, NULL, ordinal FROM fleet_claim_waiters
    WHERE ?9 = 1
UNION ALL
SELECT 4, payload_json, NULL, 0 FROM fleet_resource_leases
    WHERE ?10 = 1 AND state = ?11";

/// Per-connection state of the indexed claim fastpath.
#[derive(Debug, Default)]
pub(crate) struct ClaimIndexState {
    /// Every normalized fleet table was seen to exist on this connection.
    ready: bool,
    open_claims: Option<OpenClaimCache>,
}

/// The decoded open claims as of one `fleet_meta.state_version`.
#[derive(Debug)]
struct OpenClaimCache {
    state_version: u64,
    claims: BTreeMap<ContentId, FleetClaim>,
}

/// Result of offering one claim command to the indexed fastpath.
pub(super) enum IndexedClaim {
    /// The fastpath decided and committed the command.
    Done(Box<(ClaimOutcome, Vec<ClaimEffect>)>),
    /// The fastpath cannot serve this command or database; the command is
    /// handed back untouched for the full-state path.
    Unsupported(Box<ClaimCommand>),
}

/// Which parts of the registry a command's decision can depend on.
#[derive(Clone, Copy, Default)]
struct Slice {
    open_claims: bool,
    waiters: bool,
    open_leases: bool,
}

#[derive(Default)]
struct RegistryMeta {
    schema: Option<String>,
    normalization: Option<String>,
    head_rv: Option<u64>,
    next_fence: Option<u64>,
    state_version: Option<u64>,
}

struct LoadedState {
    registry: FleetClaimRegistry,
    meta: RegistryMeta,
    /// `registry.claims` holds the complete open set (plus the named claim).
    open_complete: bool,
}

impl Implementer {
    /// Decide and persist one claim command over the active claims only.
    ///
    /// Serves only `NormalizedOnly` ledgers already at the v2 normalization and
    /// commands that need no fleet-wide admission state; everything else is
    /// handed back as [`IndexedClaim::Unsupported`].
    pub(super) fn fleet_claim_indexed(
        &mut self,
        command: ClaimCommand,
        now_ms: u64,
        coordinator: &str,
        foreign: &[ForeignClaim],
    ) -> Result<IndexedClaim, String> {
        if self.dual_write_mode != DualWriteMode::NormalizedOnly || needs_fleet_admission(&command)
        {
            return Ok(IndexedClaim::Unsupported(Box::new(command)));
        }
        run_indexed(
            &mut self.connection,
            &mut self.claim_index,
            command,
            now_ms,
            coordinator,
            foreign,
        )
    }
}

fn run_indexed(
    connection: &mut Connection,
    index: &mut ClaimIndexState,
    command: ClaimCommand,
    now_ms: u64,
    coordinator: &str,
    foreign: &[ForeignClaim],
) -> Result<IndexedClaim, String> {
    let transaction = begin(connection, Access::Write)?;
    if !index.ready {
        if !all_normalized_tables_exist(&transaction)? {
            return Ok(IndexedClaim::Unsupported(Box::new(command)));
        }
        index.ready = true;
    }

    let named = named_claim(&command);
    let mut slice = slice_for(&command);
    let mut loaded = load_registry(&transaction, index, named, slice)?;
    if loaded.meta.normalization.as_deref() != Some(NORMALIZATION_VERSION_V2) {
        return Ok(IndexedClaim::Unsupported(Box::new(command)));
    }
    if let Some(schema) = &loaded.meta.schema
        && schema != FLEET_STATE_SCHEMA
    {
        return Err(diagnostic(Diagnostic::new(
            "fleet_state_schema",
            "fleet.schema",
            "fleet state schema is unsupported",
        )));
    }
    // Renewing a whole-repository claim may auto-narrow it against every
    // other live claim.
    if let ClaimCommand::Renew { identity, .. } = &command
        && !slice.open_claims
        && loaded
            .registry
            .claims
            .get(identity)
            .is_some_and(|claim| claim.scope.is_whole_repo())
    {
        slice.open_claims = true;
        loaded = load_registry(&transaction, index, named, slice)?;
    }
    let LoadedState {
        mut registry,
        meta,
        open_complete,
    } = loaded;
    if let Some(next_fence) = meta.next_fence {
        registry.next_fence = next_fence;
    }

    let attempts = if matches!(
        command,
        ClaimCommand::Acquire { .. } | ClaimCommand::AcquireSet { .. }
    ) {
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        attempt_scopes(&work, &attempts, now_ms)
    } else {
        Vec::new()
    };
    let context = ClaimContext {
        now_ms,
        attempts: &attempts,
        foreign,
        coordinator,
    };
    let (next, outcome, effects) =
        fleet::decide(&registry, command, &context).map_err(diagnostic)?;
    // Only the commands that load the whole open set can add an open claim, so
    // this is the same `fleet_claims` bound the full-state sync enforces.
    if open_complete {
        check_open_claim_bound(&next.claims)?;
    }
    let (version, changed) =
        persist_delta(&transaction, &registry, &next, &outcome, now_ms, &meta)?;
    transaction.commit().map_err(text)?;

    refresh_cache(
        index,
        open_complete,
        meta.state_version,
        next,
        version,
        changed,
    );
    Ok(IndexedClaim::Done(Box::new((outcome, effects))))
}

/// Keep the decoded open set in step with the committed delta.
fn refresh_cache(
    index: &mut ClaimIndexState,
    open_complete: bool,
    loaded_version: Option<u64>,
    next: FleetClaimRegistry,
    version: u64,
    changed: Vec<ContentId>,
) {
    if open_complete {
        let mut claims = next.claims;
        claims.retain(|_, claim| claim.state == ClaimState::Open);
        index.open_claims = Some(OpenClaimCache {
            state_version: version,
            claims,
        });
    } else if let Some(cache) = index.open_claims.as_mut()
        && Some(cache.state_version) == loaded_version
    {
        for identity in changed {
            match next.claims.get(&identity) {
                Some(claim) if claim.state == ClaimState::Open => {
                    cache.claims.insert(identity, claim.clone());
                }
                _ => {
                    cache.claims.remove(&identity);
                }
            }
        }
        cache.state_version = version;
    } else {
        index.open_claims = None;
    }
}

/// Whole-machine claims are admitted against fleet disruption budgets, which
/// read the machine tables; those claims keep the full-state path.
fn needs_fleet_admission(command: &ClaimCommand) -> bool {
    match command {
        ClaimCommand::Acquire { scope, .. } => scope.is_whole_machine(),
        ClaimCommand::AcquireSet { scopes, .. } => {
            scopes.iter().any(|scope| scope.is_whole_machine())
        }
        _ => false,
    }
}

/// The claim a lifecycle command targets, which may no longer be open.
const fn named_claim(command: &ClaimCommand) -> Option<&ContentId> {
    match command {
        ClaimCommand::ReportTouched { identity, .. }
        | ClaimCommand::Renew { identity, .. }
        | ClaimCommand::Release { identity, .. }
        | ClaimCommand::Widen { identity, .. }
        | ClaimCommand::Narrow { identity, .. }
        | ClaimCommand::MirrorObserved { identity, .. } => Some(identity),
        ClaimCommand::RegisterWaiter { claim_identity, .. } => Some(claim_identity),
        ClaimCommand::Acquire { .. }
        | ClaimCommand::AcquireSet { .. }
        | ClaimCommand::Sweep
        | ClaimCommand::ReportLiveness { .. } => None,
    }
}

/// The registry parts each command's pure decision reads: overlap, holder
/// bound and open-claim-limit rules range over live claims; waiter rules over
/// the waiter queue; only a sweep expires resource leases.
const fn slice_for(command: &ClaimCommand) -> Slice {
    match command {
        ClaimCommand::Acquire { .. } | ClaimCommand::AcquireSet { .. } => Slice {
            open_claims: true,
            waiters: false,
            open_leases: false,
        },
        ClaimCommand::Widen { .. } => Slice {
            open_claims: true,
            waiters: true,
            open_leases: false,
        },
        ClaimCommand::Sweep => Slice {
            open_claims: true,
            waiters: true,
            open_leases: true,
        },
        ClaimCommand::ReportLiveness { .. } => Slice {
            open_claims: true,
            waiters: true,
            open_leases: false,
        },
        ClaimCommand::Renew { .. }
        | ClaimCommand::Release { .. }
        | ClaimCommand::Narrow { .. }
        | ClaimCommand::RegisterWaiter { .. } => Slice {
            open_claims: false,
            waiters: true,
            open_leases: false,
        },
        ClaimCommand::ReportTouched { .. } | ClaimCommand::MirrorObserved { .. } => Slice {
            open_claims: false,
            waiters: false,
            open_leases: false,
        },
    }
}

/// Read `slice`, serving the open-claim arm from the decoded cache when its
/// version is still the database's.
fn load_registry(
    transaction: &Transaction<'_>,
    index: &mut ClaimIndexState,
    named: Option<&ContentId>,
    slice: Slice,
) -> Result<LoadedState, String> {
    if !slice.open_claims {
        return read_slice(transaction, named, slice);
    }
    let Some(cache) = index.open_claims.take() else {
        let mut loaded = read_slice(transaction, named, slice)?;
        loaded.open_complete = true;
        return Ok(loaded);
    };
    let mut loaded = read_slice(
        transaction,
        named,
        Slice {
            open_claims: false,
            ..slice
        },
    )?;
    if Some(cache.state_version) == loaded.meta.state_version {
        let mut claims = cache.claims;
        claims.append(&mut loaded.registry.claims);
        loaded.registry.claims = claims;
    } else {
        loaded = read_slice(transaction, named, slice)?;
    }
    loaded.open_complete = true;
    Ok(loaded)
}

fn read_slice(
    transaction: &Transaction<'_>,
    named: Option<&ContentId>,
    slice: Slice,
) -> Result<LoadedState, String> {
    let mut registry = FleetClaimRegistry::default();
    let mut meta = RegistryMeta::default();
    let mut waiters: Vec<(i64, ClaimWaiter)> = Vec::new();

    let mut statement = transaction.prepare(ACTIVE_STATE_SQL).map_err(text)?;
    let mut rows = statement
        .query(rusqlite::params![
            META_KEY_SCHEMA,
            META_KEY_NORMALIZATION_VERSION,
            META_KEY_HEAD_RV,
            META_KEY_NEXT_FENCE,
            META_KEY_STATE_VERSION,
            claim_state_tag(&ClaimState::Open),
            named.map(ContentId::as_str),
            i64::from(slice.open_claims),
            i64::from(slice.waiters),
            i64::from(slice.open_leases),
            resource_lease_state_tag(&ResourceLeaseState::Open),
        ])
        .map_err(text)?;
    while let Some(row) = rows.next().map_err(text)? {
        match row.get::<_, i64>(0).map_err(text)? {
            ROW_META => {
                let key: String = row.get(1).map_err(text)?;
                let value: String = row.get(2).map_err(text)?;
                match key.as_str() {
                    META_KEY_SCHEMA => meta.schema = Some(value),
                    META_KEY_NORMALIZATION_VERSION => meta.normalization = Some(value),
                    META_KEY_HEAD_RV => meta.head_rv = Some(parse_meta_u64(&key, &value)?),
                    META_KEY_NEXT_FENCE => meta.next_fence = Some(parse_meta_u64(&key, &value)?),
                    META_KEY_STATE_VERSION => {
                        meta.state_version = Some(parse_meta_u64(&key, &value)?);
                    }
                    _ => {}
                }
            }
            ROW_NAMED_CLAIM | ROW_OPEN_CLAIM => {
                let claim: FleetClaim = decode_payload(row)?;
                registry.claims.insert(claim.identity.clone(), claim);
            }
            ROW_WAITER => {
                let ordinal: i64 = row.get(3).map_err(text)?;
                waiters.push((ordinal, decode_payload(row)?));
            }
            ROW_OPEN_LEASE => {
                let lease: ResourceLease = decode_payload(row)?;
                registry
                    .resource_leases
                    .insert(lease.identity.clone(), lease);
            }
            other => return Err(format!("fleet_claim_index: unexpected row kind {other}")),
        }
    }
    waiters.sort_by_key(|(ordinal, _)| *ordinal);
    registry
        .waiters
        .extend(waiters.into_iter().map(|(_, waiter)| waiter));
    Ok(LoadedState {
        registry,
        meta,
        open_complete: false,
    })
}

fn decode_payload<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>) -> Result<T, String> {
    let payload = row.get_ref(1).map_err(text)?.as_str().map_err(text)?;
    serde_json::from_str(payload).map_err(text)
}

fn parse_meta_u64(key: &str, raw: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|error| format!("fleet_meta.{key}: invalid integer `{raw}`: {error}"))
}

/// Write the registry delta, the watch events the outcome produces and the
/// changed meta keys, with the same change-detection and state-version rules as
/// `sync_normalized_fleet_tables_delta`. Returns the resulting state version
/// and the claims whose rows were written or deleted.
fn persist_delta(
    transaction: &Transaction<'_>,
    before: &FleetClaimRegistry,
    after: &FleetClaimRegistry,
    outcome: &ClaimOutcome,
    now_ms: u64,
    meta: &RegistryMeta,
) -> Result<(u64, Vec<ContentId>), String> {
    let mut watch = WatchRing {
        head_rv: meta.head_rv.unwrap_or(0),
        ..WatchRing::default()
    };
    let events = record_claim_watch_events(&mut watch, outcome, now_ms);
    let head_rv = watch.head_rv();
    for event in &events {
        insert_watch_row(transaction, event)?;
    }
    let mut meta_rows: Vec<(&str, String)> = Vec::new();
    if let Some(last) = events.last()
        && last.rv > MAX_DURABLE_WATCH_LOG_ROWS
    {
        let oldest = prune_watch_log(transaction, last.rv)?;
        meta_rows.push((META_KEY_OLDEST_RETAINED_RV, oldest.to_string()));
    }

    let mut changed = Vec::new();
    for identity in before.claims.keys() {
        if !after.claims.contains_key(identity) {
            delete_claim_row(transaction, identity)?;
            changed.push(identity.clone());
        }
    }
    for (identity, claim) in &after.claims {
        match before.claims.get(identity) {
            Some(previous) if previous == claim => {}
            Some(previous) => {
                update_claim_row(transaction, identity, previous, claim)?;
                changed.push(identity.clone());
            }
            None => {
                upsert_claim_row(transaction, identity, claim)?;
                changed.push(identity.clone());
            }
        }
    }
    let mut any_changed = !changed.is_empty();
    any_changed |= sync_claim_waiters_delta(transaction, &before.waiters, &after.waiters, None)?;
    any_changed |= diff_map_delta(
        &before.resource_leases,
        &after.resource_leases,
        None,
        |lease_id| delete_resource_lease_row(transaction, lease_id),
        |lease_id, lease| upsert_resource_lease_row(transaction, lease_id, lease),
    )?;

    if meta.schema.as_deref() != Some(FLEET_STATE_SCHEMA) {
        meta_rows.push((META_KEY_SCHEMA, FLEET_STATE_SCHEMA.to_owned()));
    }
    if meta.head_rv != Some(head_rv) {
        meta_rows.push((META_KEY_HEAD_RV, head_rv.to_string()));
        any_changed = true;
    }
    if meta.next_fence != Some(after.next_fence) {
        meta_rows.push((META_KEY_NEXT_FENCE, after.next_fence.to_string()));
        any_changed = true;
    }
    let version = if any_changed {
        meta.state_version
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("fleet state version exhausted")?
    } else {
        meta.state_version.unwrap_or(0)
    };
    if any_changed || meta.state_version.is_none() {
        meta_rows.push((META_KEY_STATE_VERSION, version.to_string()));
    }
    upsert_meta_rows(transaction, &meta_rows)?;
    Ok((version, changed))
}

fn insert_watch_row(transaction: &Transaction<'_>, event: &WatchEvent) -> Result<(), String> {
    transaction
        .execute(
            "INSERT OR REPLACE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                u64_to_i64(event.rv)?,
                crate::ledger_access::encode_enum_tag(event.kind, "watch kind")?,
                crate::ledger_access::encode_enum_tag(event.resource, "watch resource")?,
                event.key,
                u64_to_i64(event.observed_ms)?,
                event.payload_json,
            ],
        )
        .map_err(text)?;
    Ok(())
}

/// Drop watch-log rows older than the retention window ending at `head_rv`;
/// returns the oldest retained resource version.
fn prune_watch_log(transaction: &Transaction<'_>, head_rv: u64) -> Result<u64, String> {
    let prune_through = head_rv.saturating_sub(MAX_DURABLE_WATCH_LOG_ROWS);
    transaction
        .execute(
            "DELETE FROM fleet_watch_log WHERE rv <= ?1",
            rusqlite::params![u64_to_i64(prune_through)?],
        )
        .map_err(text)?;
    let min_rv: Option<i64> = transaction
        .query_row("SELECT MIN(rv) FROM fleet_watch_log", [], |row| row.get(0))
        .map_err(text)?;
    Ok(match min_rv {
        Some(rv) => i64_to_u64(rv)?,
        None => prune_through.saturating_add(1),
    })
}

fn upsert_meta_rows(transaction: &Transaction<'_>, rows: &[(&str, String)]) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let placeholders = vec!["(?,?)"; rows.len()].join(",");
    let sql = format!(
        "INSERT INTO fleet_meta (meta_key, meta_value) VALUES {placeholders} \
         ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value"
    );
    let params = rows.iter().flat_map(|(key, value)| [*key, value.as_str()]);
    transaction
        .execute(&sql, rusqlite::params_from_iter(params))
        .map_err(text)?;
    Ok(())
}
