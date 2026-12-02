//! Pure atomic applier for incremental `/v1/watch` event batches.

fn finalizer_row_from_value(
    attempt: &str,
    value: &serde_json::Value,
) -> Option<kiln_ui_core::fleet_snapshot::FinalizerSnapshot> {
    let phase_obj = value.get("phase")?;
    let phase = phase_obj
        .get("phase")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let pending_count = value
        .get("pending")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let stuck_key = phase_obj
        .get("stuck_key")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let last_error = phase_obj
        .get("last_error")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Some(kiln_ui_core::fleet_snapshot::FinalizerSnapshot {
        attempt: attempt.to_owned(),
        phase,
        pending_count,
        stuck_key,
        last_error,
    })
}

fn upsert_claim_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "claim delta missing payload_json".to_owned())?;
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| "claim delta invalid payload_json".to_owned())?;
    let row = crate::cockpit::parse::claims::row_from_value(&val, &ev.key)
        .ok_or_else(|| "claim delta malformed".to_owned())?;
    if let Some(existing) = snapshot
        .claims
        .iter_mut()
        .find(|entry| entry.identity == row.identity)
    {
        *existing = row;
    } else {
        snapshot.claims.push(row);
    }
    Ok(())
}

fn apply_claim_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    match ev.kind.as_str() {
        "deleted" => {
            snapshot.claims.retain(|entry| entry.identity != ev.key);
            Ok(())
        }
        "added" | "modified" => upsert_claim_event(snapshot, ev),
        other => Err(format!("unsupported claim watch kind '{other}'")),
    }
}

fn apply_drift_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &mut std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "machine_drift delta missing payload_json".to_owned())?;
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|_| "machine_drift delta invalid payload_json".to_owned())?;
    if val.get("drift").is_none() {
        return Err(
            "machine spec changed; full resync required for drift classification".to_owned(),
        );
    }
    let summary = crate::cockpit::parse::drift::machine_entry(&val)
        .ok_or_else(|| "machine_drift delta malformed".to_owned())?;
    let machine = snapshot
        .machines
        .iter_mut()
        .find(|entry| entry.name == ev.key)
        .ok_or_else(|| format!("unknown machine '{}' in drift delta", ev.key))?;
    machine.drift_state.clone_from(&summary.drift_state);
    let _prev = drift_map.insert(ev.key.clone(), summary);
    Ok(())
}

fn apply_scheduling_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "machine_scheduling delta missing payload_json".to_owned())?;
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|_| "machine_scheduling delta invalid payload_json".to_owned())?;
    let machine = snapshot
        .machines
        .iter_mut()
        .find(|entry| entry.name == ev.key)
        .ok_or_else(|| format!("unknown machine '{}' in scheduling delta", ev.key))?;
    if val.as_str() == Some("Active") {
        machine.pause_reason = None;
        return Ok(());
    }
    if let Some(reason) = val
        .pointer("/Paused/reason")
        .and_then(serde_json::Value::as_str)
    {
        machine.pause_reason = Some(crate::cockpit::core::text::clean_inline(reason));
        return Ok(());
    }
    if let Some(taints) = val.as_array() {
        machine.taint_count = taints.len();
        return Ok(());
    }
    Err("unrecognized machine_scheduling payload".to_owned())
}

fn upsert_finalizer_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "finalizer delta missing payload_json".to_owned())?;
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| "finalizer delta invalid payload_json".to_owned())?;
    let row = finalizer_row_from_value(&ev.key, &val)
        .ok_or_else(|| "finalizer delta malformed".to_owned())?;
    if let Some(existing) = snapshot
        .finalizers
        .iter_mut()
        .find(|entry| entry.attempt == row.attempt)
    {
        *existing = row;
    } else {
        snapshot.finalizers.push(row);
    }
    Ok(())
}

fn apply_finalizer_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    match ev.kind.as_str() {
        "deleted" => {
            snapshot.finalizers.retain(|entry| entry.attempt != ev.key);
            Ok(())
        }
        "added" | "modified" => upsert_finalizer_event(snapshot, ev),
        other => Err(format!("unsupported finalizer watch kind '{other}'")),
    }
}

fn apply_one_event(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &mut std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
    ev: &crate::cockpit::core::model::WatchEventFrame,
) -> Result<(), String> {
    match ev.resource.as_str() {
        "claim" => apply_claim_event(snapshot, ev),
        "machine_drift" => apply_drift_event(snapshot, drift_map, ev),
        "machine_scheduling" => apply_scheduling_event(snapshot, ev),
        "finalizer" => apply_finalizer_event(snapshot, ev),
        "disruption_budget" => Ok(()),
        other => Err(format!("watch resource '{other}' requires full resync")),
    }
}

/// Pure, atomic incremental watch-delta applier for `kiln cockpit`.
///
/// Applies supported deltas (`claim`, `machine_drift`, `machine_scheduling`,
/// `finalizer`, `disruption_budget`) and advances the `Bookmark` `rv` cursor
/// without re-fetching `/v1/snapshot`. Leaves `snapshot` and `drift_map`
/// untouched and returns [`crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired`]
/// on `410` `resync_required`, RV regression/reordering, or events requiring full resync.
#[must_use]
pub(crate) fn apply_batch(
    snapshot: &mut kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &mut std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
    last_bookmark_rv: u64,
    batch: &crate::cockpit::core::model::WatchPollBatch,
    observed_at_ms: u64,
) -> crate::cockpit::core::model::DeltaApplyOutcome {
    if batch.is_resync_required {
        return crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired {
            reason: "410 resync_required".to_owned(),
        };
    }
    if batch.head_rv < last_bookmark_rv {
        return crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired {
            reason: format!(
                "watch head_rv {} regressed below bookmark rv {}",
                batch.head_rv, last_bookmark_rv
            ),
        };
    }
    let mut next_snapshot = snapshot.clone();
    let mut next_drift = drift_map.clone();
    let mut cursor_rv = last_bookmark_rv;
    let mut deltas_applied = 0usize;
    let mut was_bookmark_updated = false;
    for ev in &batch.events {
        if ev.rv < cursor_rv {
            return crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired {
                reason: format!("non-monotonic watch event rv {} < {}", ev.rv, cursor_rv),
            };
        }
        let is_bookmark = ev.kind == "bookmark" || ev.resource == "bookmark";
        if is_bookmark {
            was_bookmark_updated |= ev.rv > cursor_rv;
            cursor_rv = cursor_rv.max(ev.rv);
            continue;
        }
        if let Err(reason) = apply_one_event(&mut next_snapshot, &mut next_drift, ev) {
            return crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { reason };
        }
        cursor_rv = cursor_rv.max(ev.rv);
        deltas_applied = deltas_applied.saturating_add(1);
    }
    let next_bookmark_rv = cursor_rv.max(batch.bookmark_rv).max(batch.head_rv);
    was_bookmark_updated |= next_bookmark_rv > last_bookmark_rv;
    next_snapshot.head_rv = next_bookmark_rv;
    next_snapshot.observed_at_ms = observed_at_ms;
    next_snapshot.error = None;
    *snapshot = next_snapshot;
    *drift_map = next_drift;
    crate::cockpit::core::model::DeltaApplyOutcome::Applied {
        cursor_rv: next_bookmark_rv,
        deltas_applied,
        was_bookmark_updated,
    }
}
