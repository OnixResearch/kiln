/// Render the Work Queue & Fair-Share cockpit panel (pure HTML, bounded to
/// `MAX_DISPLAYED_WORK_ITEMS` rows and `MAX_DISPLAYED_FAIRNESS_TENANTS`
/// tenant pills, strict escaping, zero inline JS).
#[must_use]
pub fn render_work_section(
    work_json: Option<&serde_json::Value>,
    fairness_json: Option<&serde_json::Value>,
) -> String {
    let ranked = work_json
        .and_then(|v| v.get("ranked"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let blocked = work_json
        .and_then(|v| v.get("blocked"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total_ranked = work_json
        .and_then(|v| v.get("total_ranked"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(ranked.len() as u64);
    let total_blocked = work_json
        .and_then(|v| v.get("total_blocked"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(blocked.len() as u64);
    let ready_unclaimed = work_json
        .and_then(|v| v.get("ready_unclaimed"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut body = render_fairness_strip(fairness_json);
    if ranked.is_empty() && blocked.is_empty() {
        let empty_msg = if work_json.is_some() {
            "Work queue is empty."
        } else {
            "Work queue telemetry unavailable."
        };
        body.push_str(&format!("<div class=\"muted\">{empty_msg}</div>"));
    } else {
        let total_items = total_ranked.saturating_add(total_blocked);
        body.push_str(&super::entries::render_work_table(
            ranked,
            blocked,
            total_items,
        ));
    }
    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">WORK QUEUE &amp; FAIR-SHARE ({total_ranked})</div><span class=\"pill ok\">READY UNCLAIMED: {ready_unclaimed}</span><span class=\"pill\">BLOCKED: {total_blocked}</span></div></div>{body}</section>"
    )
}

fn render_fairness_strip(fairness_json: Option<&serde_json::Value>) -> String {
    let Some(fair) = fairness_json.and_then(serde_json::Value::as_object) else {
        return String::new();
    };
    let active_slots = fair
        .get("active_attempts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total_slots = fair
        .get("total_attempt_slots")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let active_gpus = fair
        .get("active_gpu_slots")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total_gpus = fair
        .get("total_gpu_slots")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let gpu_pill = if total_gpus > 0 || active_gpus > 0 {
        format!(" <span class=\"pill\">GPU SLOTS {active_gpus}/{total_gpus}</span>")
    } else {
        String::new()
    };
    let tenants = fair
        .get("tenants")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut tenant_pills = String::new();
    for tenant in tenants
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_FAIRNESS_TENANTS)
    {
        tenant_pills.push_str(&render_tenant_pill(tenant));
    }
    let tenants_html = if tenant_pills.is_empty() {
        String::new()
    } else {
        format!("<div class=\"tenant-strip\">{tenant_pills}</div>")
    };
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"sub-title\">FAIR-SHARE</span><span class=\"pill ok\">SLOTS {active_slots}/{total_slots}</span>{gpu_pill}<span class=\"pill\">{} TENANTS</span></div>{tenants_html}</div></div>",
        tenants.len(),
    )
}

fn render_tenant_pill(tenant: &serde_json::Value) -> String {
    let tname = tenant
        .get("tenant")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("tenant");
    let active = tenant
        .get("active_attempts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let max_active = tenant
        .get("max_active_attempts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let queued = tenant
        .get("queued_work")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let share = tenant
        .get("dominant_share_pct")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let cls = if max_active > 0 && active >= max_active {
        "pill warn"
    } else if active > 0 {
        "pill ok"
    } else {
        "pill"
    };
    let share_txt = if share > 0 {
        format!(" · {share}%")
    } else {
        String::new()
    };
    format!(
        "<span class=\"{cls}\">{} · {active}/{max_active} · {queued}q{share_txt}</span>",
        crate::cockpit::core::util::escape_html(tname),
    )
}
