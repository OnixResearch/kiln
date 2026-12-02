//! Pure JSON parsers for claim scopes, disruption budgets, and machine agent slots.

type ScopeMetadata = (String, Option<u64>, Option<String>);

fn state_from_value(value: &serde_json::Value) -> Option<String> {
    match value.get("state") {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(serde_json::Value::Object(map)) => map.keys().next().cloned(),
        Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Array(_),
        )
        | None => None,
    }
}

fn scope_metadata(item: &serde_json::Value) -> ScopeMetadata {
    (
        format_scope_value(item),
        item.get("expires_ms").and_then(serde_json::Value::as_u64),
        state_from_value(item),
    )
}

fn apply_metadata(entry: &mut kiln_ui_core::fleet_snapshot::ClaimSnapshot, meta: &ScopeMetadata) {
    let (full_scope, expires_ms, state) = meta;
    entry.scope.clone_from(full_scope);
    if entry.expires_ms.is_none() {
        entry.expires_ms = *expires_ms;
    }
    if entry.state.is_none() {
        entry.state.clone_from(state);
    }
}

/// Format a claim's `/scope/target` and `/scope/path` fields into a display scope string.
#[must_use]
pub(crate) fn format_scope_value(value: &serde_json::Value) -> String {
    let target = value
        .pointer("/scope/target/repository")
        .or_else(|| value.pointer("/scope/target/machine"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("scope");
    let path = value
        .pointer("/scope/path/path")
        .or_else(|| value.pointer("/scope/path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match path {
        Some("whole") => format!("{target} ."),
        Some(segment) => format!("{target} {segment}"),
        None => target.to_owned(),
    }
}

/// Enrich parsed [`kiln_ui_core::fleet_snapshot::ClaimSnapshot`] entries with
/// `/scope/path/path` from raw `/v1/snapshot` or `/v1/claims` JSON so distinct
/// path claims on the same repository stay distinguishable.
pub(crate) fn enrich_scopes(claims: &mut [kiln_ui_core::fleet_snapshot::ClaimSnapshot], raw: &str) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return;
    };
    let arr = val
        .pointer("/claims/claims")
        .and_then(serde_json::Value::as_array)
        .or_else(|| val.get("claims").and_then(serde_json::Value::as_array));
    let Some(rows) = arr else {
        return;
    };
    let by_id: std::collections::BTreeMap<String, ScopeMetadata> = rows
        .iter()
        .filter_map(|item| {
            let id = item
                .get("identity")
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())?;
            Some((id.to_owned(), scope_metadata(item)))
        })
        .collect();
    let by_fence: std::collections::BTreeMap<u64, ScopeMetadata> = rows
        .iter()
        .filter_map(|item| {
            let fence = item
                .get("fence")
                .and_then(serde_json::Value::as_u64)
                .filter(|value| *value > 0)?;
            Some((fence, scope_metadata(item)))
        })
        .collect();
    for entry in claims {
        if let Some(meta) = by_id
            .get(&entry.identity)
            .or_else(|| by_fence.get(&entry.fence))
        {
            apply_metadata(entry, meta);
        }
    }
}

/// Decode one claim snapshot row from a JSON object payload.
#[must_use]
pub(crate) fn row_from_value(
    value: &serde_json::Value,
    fallback_key: &str,
) -> Option<kiln_ui_core::fleet_snapshot::ClaimSnapshot> {
    if !value.is_object() {
        return None;
    }
    let identity = value
        .get("identity")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback_key)
        .to_owned();
    if identity.is_empty() {
        return None;
    }
    let scope = format_scope_value(value);
    let tool = value
        .pointer("/holder/tool")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("agent");
    let host = value
        .pointer("/holder/host")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("host");
    let fence = value
        .get("fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let purpose = value
        .get("purpose")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let expires_ms = value.get("expires_ms").and_then(serde_json::Value::as_u64);
    let state = state_from_value(value);
    Some(kiln_ui_core::fleet_snapshot::ClaimSnapshot {
        identity,
        scope,
        holder: format!("{tool}@{host}"),
        fence,
        purpose,
        expires_ms,
        state,
    })
}

/// Parse `scheduling.disruption_budgets` from `/v1/snapshot` JSON.
#[must_use]
pub(crate) fn disruption_budgets(
    raw: &str,
) -> Vec<kiln_core::fleet::scheduling::FleetDisruptionBudget> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    val.pointer("/scheduling/disruption_budgets")
        .or_else(|| val.get("disruption_budgets"))
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|item| {
                    serde_json::from_value::<kiln_core::fleet::scheduling::FleetDisruptionBudget>(
                        item.clone(),
                    )
                    .ok()
                })
                .collect()
        })
}

fn slot_summary_entry(item: &serde_json::Value) -> Option<(String, String)> {
    let name = item.get("machine").and_then(serde_json::Value::as_str)?;
    let slots_obj = item.get("slots").and_then(serde_json::Value::as_object)?;
    let parts: Vec<String> = slots_obj
        .iter()
        .map(|(agent, info)| {
            let free = info
                .get("free")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let cap = info
                .get("capacity")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            format!("{agent} {free}/{cap} free")
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some((name.to_owned(), parts.join(", ")))
}

/// Parse per-machine agent slot summaries (`"aspen3" -> "omp 2/2 free"`) from
/// `/v1/snapshot` or `/v1/machines`.
#[must_use]
pub(crate) fn machine_slots(raw: &str) -> std::collections::BTreeMap<String, String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return std::collections::BTreeMap::new();
    };
    let arr = val
        .pointer("/machines/machines")
        .and_then(serde_json::Value::as_array)
        .or_else(|| val.get("machines").and_then(serde_json::Value::as_array));
    let Some(rows) = arr else {
        return std::collections::BTreeMap::new();
    };
    rows.iter().filter_map(slot_summary_entry).collect()
}
