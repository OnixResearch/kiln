//! Pure parsers and formatters for per-machine drift status and condition summaries.

fn in_sync_detail(obj: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let rev = obj
        .get("rev")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::short_rev);
    let generation = obj.get("generation").and_then(serde_json::Value::as_u64);
    match (rev, generation) {
        (Some(short), Some(gen_num)) if !short.is_empty() => {
            Some(format!("rev {short} gen {gen_num}"))
        }
        (Some(short), None) if !short.is_empty() => Some(format!("rev {short}")),
        (Some(_), Some(_) | None) | (None, Some(_) | None) => None,
    }
}

fn out_of_sync_detail(obj: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let exp_rev = obj
        .get("expected_rev")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::short_rev)
        .filter(|text| !text.is_empty());
    let obs_rev = obj
        .get("observed_rev")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::short_rev)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let exp_gen = obj
        .get("expected_generation")
        .and_then(serde_json::Value::as_u64);
    let obs_gen = obj
        .get("observed_generation")
        .and_then(serde_json::Value::as_u64);
    match (exp_rev, obs_gen, exp_gen) {
        (Some(exp), Some(og), Some(eg)) => Some(format!("rev {obs_rev}->{exp} gen {og}/{eg}")),
        (Some(exp), Some(_) | None, Some(_) | None) => Some(format!("rev {obs_rev}->{exp}")),
        (None, Some(og), Some(eg)) => Some(format!("gen {og}/{eg}")),
        (None, Some(_) | None, Some(_) | None) => None,
    }
}

fn extract_detail(
    state: Option<&str>,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<String> {
    let (Some(state), Some(obj)) = (state, obj) else {
        return None;
    };
    match state {
        "in_sync" => in_sync_detail(obj),
        "drifted" => out_of_sync_detail(obj),
        "degraded" | "unknown" => obj
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map(crate::cockpit::core::text::clean_inline)
            .filter(|text| !text.is_empty()),
        _ => None,
    }
}

fn condition_row(
    cond: &serde_json::Value,
) -> Option<crate::cockpit::core::model::MachineConditionSummary> {
    let obj = cond.as_object()?;
    let kind = obj
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())?;
    let status = obj
        .get("status")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())?;
    let reason = obj
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_default();
    Some(crate::cockpit::core::model::MachineConditionSummary {
        kind,
        status,
        reason,
    })
}

fn extract_conditions(
    entry: &serde_json::Value,
) -> Vec<crate::cockpit::core::model::MachineConditionSummary> {
    entry
        .pointer("/status/conditions")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |rows| {
            rows.iter()
                .take(crate::cockpit::core::text::MAX_CONDITIONS_SUMMARY)
                .filter_map(condition_row)
                .collect()
        })
}

/// Pure parser extracting per-machine drift detail and typed conditions from one
/// `/v1/snapshot` `drift.<host>` entry or `/v1/machines/drift` report entry.
#[must_use]
pub(crate) fn machine_entry(
    entry: &serde_json::Value,
) -> Option<crate::cockpit::core::model::MachineDriftSummary> {
    if !entry.is_object() {
        return None;
    }
    let state_obj = entry.get("drift").and_then(serde_json::Value::as_object);
    let drift_state = state_obj
        .and_then(|obj| obj.get("state"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty());
    let detail = extract_detail(drift_state.as_deref(), state_obj);
    let conditions = extract_conditions(entry);
    if drift_state.is_none() && detail.is_none() && conditions.is_empty() {
        return None;
    }
    Some(crate::cockpit::core::model::MachineDriftSummary {
        drift_state,
        detail,
        conditions,
    })
}

/// Pure parser extracting all per-machine drift and condition summaries from either
/// `/v1/snapshot` (`{"drift": {...}}`) or `/v1/machines/drift` (`{"machines": {...}}`).
#[must_use]
pub(crate) fn summaries(
    raw: &str,
) -> std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return std::collections::BTreeMap::new();
    };
    let map = value
        .get("drift")
        .and_then(serde_json::Value::as_object)
        .or_else(|| value.get("machines").and_then(serde_json::Value::as_object));
    let Some(entries) = map else {
        return std::collections::BTreeMap::new();
    };
    entries
        .iter()
        .filter_map(|(machine, entry)| {
            machine_entry(entry).map(|summary| (machine.clone(), summary))
        })
        .collect()
}

/// Pure formatter rendering compact single-line condition flags for a machine row
/// (e.g., `ready=T synced=F`).
#[must_use]
pub(crate) fn format_compact(summary: &crate::cockpit::core::model::MachineDriftSummary) -> String {
    if summary.conditions.is_empty() {
        return String::new();
    }
    summary
        .conditions
        .iter()
        .map(|cond| {
            let short_status = match cond.status.as_str() {
                "true" => "T",
                "false" => "F",
                "unknown" => "?",
                other => other,
            };
            format!("{}={short_status}", cond.kind)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const MAX_SUMMARY_PARTS: usize = 2;

/// Pure formatter rendering a human-readable machine drift and condition summary.
#[must_use]
pub(crate) fn format_summary(summary: &crate::cockpit::core::model::MachineDriftSummary) -> String {
    let mut parts = Vec::with_capacity(MAX_SUMMARY_PARTS);
    if !summary.conditions.is_empty() {
        let cond_text = summary
            .conditions
            .iter()
            .map(|cond| {
                let should_show_reason =
                    !cond.reason.is_empty() && (cond.status != "true" || cond.kind == "degraded");
                if should_show_reason {
                    format!("{}={}({})", cond.kind, cond.status, cond.reason)
                } else {
                    format!("{}={}", cond.kind, cond.status)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("cond: {cond_text}"));
    }
    if let Some(detail) = summary.detail.as_deref()
        && !detail.is_empty()
    {
        parts.push(detail.to_owned());
    }
    parts.join(" · ")
}
