//! Durable watch log encoding, append and query helpers.

use kiln_fleet_core::ClaimOutcome;
use kiln_fleet_core::watch::{WatchEvent, WatchEventKind, WatchResourceKind, WatchRing};
use rusqlite::Transaction;

use super::normalized_meta::{read_meta_u64, table_exists, upsert_fleet_meta};
use super::{
    FleetState, MAX_DURABLE_WATCH_LOG_ROWS, META_KEY_HEAD_RV, META_KEY_OLDEST_RETAINED_RV,
};
use crate::{i64_to_u64, text, u64_to_i64};

pub(super) fn encode_watch_kind(kind: WatchEventKind) -> Result<String, String> {
    match serde_json::to_value(kind).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch kind: {other}")),
    }
}

pub(super) fn decode_watch_kind(raw: &str) -> Result<WatchEventKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

pub(super) fn encode_watch_resource(resource: WatchResourceKind) -> Result<String, String> {
    match serde_json::to_value(resource).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch resource: {other}")),
    }
}

pub(super) fn decode_watch_resource(raw: &str) -> Result<WatchResourceKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

pub(super) fn append_watch_log_row(
    transaction: &Transaction<'_>,
    event: &WatchEvent,
) -> Result<(), String> {
    let rv = u64_to_i64(event.rv)?;
    let observed_ms = u64_to_i64(event.observed_ms)?;
    let kind = encode_watch_kind(event.kind)?;
    let resource = encode_watch_resource(event.resource)?;
    transaction
        .execute(
            "INSERT OR REPLACE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                rv,
                kind,
                resource,
                event.key,
                observed_ms,
                event.payload_json
            ],
        )
        .map_err(text)?;
    let has_meta = table_exists(transaction, "fleet_meta")?;
    if has_meta {
        let current_head = read_meta_u64(transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
        if event.rv > current_head {
            upsert_fleet_meta(transaction, META_KEY_HEAD_RV, &event.rv.to_string())?;
        }
    }
    if event.rv > MAX_DURABLE_WATCH_LOG_ROWS {
        let prune_through_u64 = event.rv.saturating_sub(MAX_DURABLE_WATCH_LOG_ROWS);
        let prune_through = u64_to_i64(prune_through_u64)?;
        transaction
            .execute(
                "DELETE FROM fleet_watch_log WHERE rv <= ?1",
                rusqlite::params![prune_through],
            )
            .map_err(text)?;
        if has_meta {
            let min_rv: Option<i64> = transaction
                .query_row("SELECT MIN(rv) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(text)?;
            let oldest_retained = match min_rv {
                Some(rv) => i64_to_u64(rv)?,
                None => prune_through_u64.saturating_add(1),
            };
            upsert_fleet_meta(
                transaction,
                META_KEY_OLDEST_RETAINED_RV,
                &oldest_retained.to_string(),
            )?;
        }
    }
    Ok(())
}

pub(super) fn insert_watch_log_row_if_missing(
    transaction: &Transaction<'_>,
    event: &WatchEvent,
) -> Result<bool, String> {
    let rv = u64_to_i64(event.rv)?;
    let observed_ms = u64_to_i64(event.observed_ms)?;
    let kind = encode_watch_kind(event.kind)?;
    let resource = encode_watch_resource(event.resource)?;
    let changed = transaction
        .execute(
            "INSERT OR IGNORE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                rv,
                kind,
                resource,
                event.key,
                observed_ms,
                event.payload_json
            ],
        )
        .map_err(text)?;
    Ok(changed > 0)
}

pub(super) fn record_watch_event(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    kind: WatchEventKind,
    resource: WatchResourceKind,
    key: String,
    observed_ms: u64,
    payload_json: Option<String>,
) -> Result<WatchEvent, String> {
    let event = fleet
        .watch
        .record(kind, resource, key, observed_ms, payload_json)
        .map_err(|error| format!("fleet_watch_record: {error}"))?;
    append_watch_log_row(transaction, &event)?;
    Ok(event)
}

pub(super) fn record_claim_watch_outcome(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    outcome: &ClaimOutcome,
    now_ms: u64,
) -> Result<(), String> {
    for event in record_claim_watch_events(&mut fleet.watch, outcome, now_ms) {
        append_watch_log_row(transaction, &event)?;
    }
    Ok(())
}

/// Record the watch events one claim outcome produces on `watch`, in order,
/// without persisting them.
pub(super) fn record_claim_watch_events(
    watch: &mut WatchRing,
    outcome: &ClaimOutcome,
    now_ms: u64,
) -> Vec<WatchEvent> {
    let mut events = Vec::new();
    let single = match outcome {
        ClaimOutcome::Granted(claim) => Some((
            WatchEventKind::Added,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Renewed(claim)
        | ClaimOutcome::Widened(claim)
        | ClaimOutcome::Narrowed(claim)
        | ClaimOutcome::Touched(claim) => Some((
            WatchEventKind::Modified,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Released(claim) => Some((
            WatchEventKind::Deleted,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Swept(swept) => {
            for claim_id in swept {
                if let Ok(event) = watch.record(
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    claim_id.as_str().to_owned(),
                    now_ms,
                    None,
                ) {
                    events.push(event);
                }
            }
            None
        }
        ClaimOutcome::LivenessEvaluated(eval) => {
            for claim_id in &eval.orphaned {
                if let Ok(event) = watch.record(
                    WatchEventKind::Modified,
                    WatchResourceKind::Claim,
                    claim_id.as_str().to_owned(),
                    now_ms,
                    None,
                ) {
                    events.push(event);
                }
            }
            for claim_id in &eval.reaped {
                if let Ok(event) = watch.record(
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    claim_id.as_str().to_owned(),
                    now_ms,
                    None,
                ) {
                    events.push(event);
                }
            }
            None
        }
        _ => None,
    };
    if let Some((kind, key, payload)) = single
        && let Ok(event) = watch.record(kind, WatchResourceKind::Claim, key, now_ms, payload)
    {
        events.push(event);
    }
    events
}

pub(super) fn watch_log_table_exists(transaction: &Transaction<'_>) -> Result<bool, String> {
    match transaction.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fleet_watch_log' LIMIT 1",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

pub(super) fn watch_log_bounds(
    transaction: &Transaction<'_>,
) -> Result<Option<(u64, u64)>, String> {
    if !watch_log_table_exists(transaction)? {
        return Ok(None);
    }
    let (oldest, head): (Option<i64>, Option<i64>) = transaction
        .query_row("SELECT MIN(rv), MAX(rv) FROM fleet_watch_log", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(text)?;
    match (oldest, head) {
        (Some(oldest), Some(head)) => Ok(Some((
            u64::try_from(oldest).map_err(text)?,
            u64::try_from(head).map_err(text)?,
        ))),
        (None, None) => Ok(None),
        _ => Err("fleet_watch_log bounds were inconsistent".to_owned()),
    }
}

pub(super) fn query_watch_log_since(
    transaction: &Transaction<'_>,
    cursor_rv: u64,
    limit: usize,
) -> Result<Vec<WatchEvent>, String> {
    let cursor = i64::try_from(cursor_rv).map_err(text)?;
    let limit = i64::try_from(limit).map_err(text)?;
    let mut statement = transaction
        .prepare(
            "SELECT rv, kind, resource, key, observed_ms, payload_json
             FROM fleet_watch_log
             WHERE rv > ?1
             ORDER BY rv ASC
             LIMIT ?2",
        )
        .map_err(text)?;
    let mut rows = statement
        .query(rusqlite::params![cursor, limit])
        .map_err(text)?;
    let mut events = Vec::new();
    while let Some(row) = rows.next().map_err(text)? {
        let rv = u64::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
        let kind_raw: String = row.get(1).map_err(text)?;
        let resource_raw: String = row.get(2).map_err(text)?;
        let key: String = row.get(3).map_err(text)?;
        let observed_ms = u64::try_from(row.get::<_, i64>(4).map_err(text)?).map_err(text)?;
        let payload_json: Option<String> = row.get(5).map_err(text)?;
        events.push(WatchEvent {
            rv,
            kind: decode_watch_kind(&kind_raw)?,
            resource: decode_watch_resource(&resource_raw)?,
            key,
            observed_ms,
            payload_json,
        });
    }
    Ok(events)
}
