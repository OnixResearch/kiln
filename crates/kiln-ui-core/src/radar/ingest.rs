//! Parsers for machines, claims, finalizers, watch deltas, and unified `/v1/snapshot`.

use alloc::string::ToString;

fn clamp_permille_pct(pressure: Option<&crate::doc::JsonValue>, key: &str) -> Option<u64> {
    pressure
        .and_then(|p| p.get(key))
        .and_then(crate::doc::JsonValue::as_u64)
        .map(|v| (v / super::PERMILLE_DIVISOR).min(super::MAX_PRESSURE_PCT))
}

fn parse_machines_from_value(
    value: &crate::doc::JsonValue,
) -> alloc::vec::Vec<super::MachineSnapshot> {
    let Some(rows) = value
        .get("machines")
        .and_then(crate::doc::JsonValue::as_array)
    else {
        return alloc::vec::Vec::new();
    };
    rows.iter()
        .filter(|m| m.as_object().is_some())
        .map(|m| {
            let name = m
                .get("machine")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let health = m
                .get("health")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let is_draining = m
                .get("draining")
                .and_then(crate::doc::JsonValue::as_bool)
                .unwrap_or(false);
            let pressure = m.get("pressure").filter(|p| p.as_object().is_some());
            let cpu_pct = clamp_permille_pct(pressure, "cpu_permille");
            let mem_pct = clamp_permille_pct(pressure, "memory_permille");
            let gpu_pct = clamp_permille_pct(pressure, "gpu_permille");
            let is_overloaded = pressure
                .and_then(|p| p.get("overloaded"))
                .and_then(crate::doc::JsonValue::as_bool)
                .unwrap_or(false);
            let drift_state = m
                .get("drift")
                .and_then(|d| d.get("state"))
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            let pause_reason = m
                .get("pause")
                .and_then(|c| c.get("Paused"))
                .and_then(|c| c.get("reason"))
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            let taint_count = m
                .get("taints")
                .and_then(crate::doc::JsonValue::as_array)
                .map_or(0, |arr| arr.len());
            super::MachineSnapshot {
                name,
                health,
                draining: is_draining,
                cpu_pct,
                mem_pct,
                gpu_pct,
                overloaded: is_overloaded,
                drift_state,
                pause_reason,
                taint_count,
            }
        })
        .collect()
}

/// Parse `/v1/machines` or `/api/fleet/machines` JSON into typed [`super::MachineSnapshot`]s.
#[must_use]
pub fn parse_machines_json(raw: &str) -> alloc::vec::Vec<super::MachineSnapshot> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    parse_machines_from_value(&value)
}

fn parse_finalizers_from_value(
    value: &crate::doc::JsonValue,
) -> alloc::vec::Vec<super::FinalizerSnapshot> {
    let Some(map) = value
        .get("finalizers")
        .and_then(crate::doc::JsonValue::as_object)
    else {
        return alloc::vec::Vec::new();
    };
    map.iter()
        .filter_map(|(attempt, state)| {
            let phase_obj = state.get("phase")?;
            let phase = phase_obj
                .get("phase")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let pending_count = state
                .get("pending")
                .and_then(crate::doc::JsonValue::as_array)
                .map_or(0, |arr| arr.len());
            let stuck_key = phase_obj
                .get("stuck_key")
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            let last_error = phase_obj
                .get("last_error")
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            Some(super::FinalizerSnapshot {
                attempt: attempt.clone(),
                phase,
                pending_count,
                stuck_key,
                last_error,
            })
        })
        .collect()
}

/// Parse `/v1/finalizers` JSON into typed [`super::FinalizerSnapshot`] rows.
#[must_use]
pub fn parse_finalizers_json(raw: &str) -> alloc::vec::Vec<super::FinalizerSnapshot> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    parse_finalizers_from_value(&value)
}

/// Parse `/v1/watch?since=<rv>` JSON (including `410` `resync_required` payloads).
#[must_use]
pub fn parse_watch_json(raw: &str) -> Option<super::WatchBatch> {
    let value = crate::doc::parse_json(raw).ok()?;
    if value.get("code").and_then(crate::doc::JsonValue::as_str) == Some("resync_required") {
        let head_rv = value
            .get("current_head_rv")
            .and_then(crate::doc::JsonValue::as_u64)
            .unwrap_or(0);
        return Some(super::WatchBatch {
            head_rv,
            events: alloc::vec::Vec::new(),
            resync_required: true,
        });
    }
    let head_rv = value
        .get("head_rv")
        .and_then(crate::doc::JsonValue::as_u64)?;
    let events = value
        .get("events")
        .and_then(crate::doc::JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    Some(super::WatchDelta {
                        rv: e.get("rv").and_then(crate::doc::JsonValue::as_u64)?,
                        kind: e
                            .get("kind")
                            .and_then(crate::doc::JsonValue::as_str)?
                            .to_string(),
                        resource: e
                            .get("resource")
                            .and_then(crate::doc::JsonValue::as_str)?
                            .to_string(),
                        key: e
                            .get("key")
                            .and_then(crate::doc::JsonValue::as_str)?
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(super::WatchBatch {
        head_rv,
        events,
        resync_required: false,
    })
}

/// Parse a unified `/v1/snapshot` response into a complete [`super::CockpitSnapshot`] in one pass.
#[must_use]
pub fn parse_unified_snapshot_json(
    raw: &str,
    observed_at_ms: u64,
) -> Option<super::CockpitSnapshot> {
    let value = crate::doc::parse_json(raw).ok()?;
    let machines_val = value.get("machines")?;
    let mut machines = parse_machines_from_value(machines_val);
    if let Some(drift_map) = value
        .get("drift")
        .and_then(crate::doc::JsonValue::as_object)
    {
        for machine in &mut machines {
            if machine.drift_state.is_none()
                && let Some(entry) = drift_map.get(&machine.name)
                && let Some(state) = entry
                    .get("drift")
                    .and_then(|d| d.get("state"))
                    .and_then(crate::doc::JsonValue::as_str)
            {
                machine.drift_state = Some(state.to_string());
            }
        }
    }
    let claims = value
        .get("claims")
        .map(super::leases::parse_claims_from_value)
        .unwrap_or_default();
    let work_val = value.get("work");
    let work = work_val
        .map(super::queue::parse_work_from_value)
        .unwrap_or_default();
    let (work_ready_unclaimed, work_total_ranked, work_truncated) =
        work_val.map_or((0, 0, false), super::queue::parse_work_summary_from_value);
    let finalizers = parse_finalizers_from_value(&value);
    let head_rv = value
        .get("head_rv")
        .and_then(crate::doc::JsonValue::as_u64)
        .unwrap_or(0);
    Some(super::CockpitSnapshot {
        machines,
        claims,
        work,
        panes: alloc::vec::Vec::new(),
        dispatch_state: "running".to_string(),
        error: None,
        observed_at_ms,
        head_rv,
        finalizers,
        work_ready_unclaimed,
        work_total_ranked,
        work_truncated,
    })
}
