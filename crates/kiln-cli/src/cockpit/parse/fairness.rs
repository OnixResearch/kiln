//! Pure JSON parser for `/v1/fairness` fair-share tenant summaries.

fn tenant_row(item: &serde_json::Value) -> Option<crate::cockpit::core::model::FairnessTenantRow> {
    let tenant = item
        .get("tenant")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())?;
    Some(crate::cockpit::core::model::FairnessTenantRow {
        tenant,
        active_attempts: item
            .get("active_attempts")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        max_active_attempts: item
            .get("max_active_attempts")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        queued_work: item
            .get("queued_work")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        dominant_share_pct: item
            .get("dominant_share_pct")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    })
}

/// Pure parser for `/v1/fairness` JSON.
#[must_use]
pub(crate) fn summary(raw: &str) -> Option<crate::cockpit::core::model::FairnessSummaryRow> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let tenants = obj
        .get("tenants")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| arr.iter().filter_map(tenant_row).collect());
    Some(crate::cockpit::core::model::FairnessSummaryRow {
        total_attempt_slots: obj
            .get("total_attempt_slots")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        active_attempts: obj
            .get("active_attempts")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        total_gpu_slots: obj
            .get("total_gpu_slots")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        active_gpu_slots: obj
            .get("active_gpu_slots")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        tenants,
    })
}
