pub(super) fn format_pressure_badge(m: &serde_json::Value) -> String {
    let Some(p) = m.get("pressure").and_then(serde_json::Value::as_object) else {
        return "<span class=\"pill\">no pressure sample</span>".to_owned();
    };
    let cpu = p
        .get("cpu_permille")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        / 10;
    let mem = p
        .get("memory_permille")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        / 10;
    let gpu = p
        .get("gpu_permille")
        .and_then(serde_json::Value::as_u64)
        .map(|g| format!(" · GPU {}%", g / 10))
        .unwrap_or_default();
    let is_overloaded = p
        .get("overloaded")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let cls = if is_overloaded || cpu >= 95 || mem >= 95 {
        "pill danger"
    } else if cpu >= 85 || mem >= 85 {
        "pill warn"
    } else {
        "pill ok"
    };
    format!("<span class=\"{cls}\">CPU {cpu}% · RAM {mem}%{gpu}</span>")
}

pub(super) fn format_slots_badges(m: &serde_json::Value) -> String {
    let Some(slots_map) = m.get("slots").and_then(serde_json::Value::as_object) else {
        return String::new();
    };
    let mut out = String::new();
    for (agent, info) in slots_map {
        let free = info
            .get("free")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let cap = info
            .get("capacity")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let cls = if free > 0 { "pill ok" } else { "pill warn" };
        out.push_str(&format!(
            " <span class=\"{cls}\">{}: {free}/{cap} FREE</span>",
            crate::cockpit::core::util::escape_html(agent),
        ));
    }
    out
}

pub(super) fn format_active_agents_badge(active_count: usize) -> String {
    if active_count == 0 {
        return String::new();
    }
    let label = if active_count == 1 {
        "1 ACTIVE AGENT".to_owned()
    } else {
        format!("{active_count} ACTIVE AGENTS")
    };
    format!(" <span class=\"pill ok\">{label}</span>")
}

pub(super) fn is_healthy_false_drift(
    m: &serde_json::Value,
    drift_json: Option<&serde_json::Value>,
    name: &str,
) -> bool {
    let drift_entry = drift_json.and_then(|d| d.get(name));
    let drift_obj = m
        .get("drift")
        .or_else(|| drift_entry.and_then(|entry| entry.get("drift")));
    if let Some(obj) = drift_obj {
        for key in ["reason", "error", "last_error", "message"] {
            if obj
                .get(key)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                return false;
            }
        }
        for key in ["drifted_units", "diffs", "mismatches"] {
            if obj
                .get(key)
                .and_then(serde_json::Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
            {
                return false;
            }
        }
    }
    let mut ready_true = bool_flag_on_machine(m, drift_entry, "ready");
    let mut smoke_true = bool_flag_on_machine(m, drift_entry, "smoke_passed");
    if let Some(conds) = m
        .pointer("/status/conditions")
        .or_else(|| m.get("conditions"))
        .or_else(|| drift_entry.and_then(|entry| entry.pointer("/status/conditions")))
        .and_then(serde_json::Value::as_array)
    {
        for cond in conds {
            let kind = cond
                .get("kind")
                .or_else(|| cond.get("type"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let status = cond
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if matches!(
                status.to_ascii_lowercase().as_str(),
                "false" | "degraded" | "failed"
            ) {
                return false;
            }
            let is_ok = matches!(status.to_ascii_lowercase().as_str(), "true" | "ok");
            if is_ok && kind.eq_ignore_ascii_case("ready") {
                ready_true = true;
            } else if is_ok
                && (kind.eq_ignore_ascii_case("smokepassed")
                    || kind.eq_ignore_ascii_case("smoke_passed"))
            {
                smoke_true = true;
            }
        }
    }
    ready_true && smoke_true
}

fn bool_flag_on_machine(
    m: &serde_json::Value,
    drift_entry: Option<&serde_json::Value>,
    key: &str,
) -> bool {
    m.get(key)
        .or_else(|| m.get("status").and_then(|s| s.get(key)))
        .or_else(|| drift_entry.and_then(|e| e.get(key)))
        .or_else(|| {
            drift_entry
                .and_then(|e| e.get("status"))
                .and_then(|s| s.get(key))
        })
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn format_drift_badge(
    drift_state: Option<&str>,
    is_healthy_override: bool,
) -> String {
    match drift_state {
        Some("in_sync") => " <span class=\"pill ok\">IN_SYNC</span>".to_owned(),
        Some("drifted") if is_healthy_override => {
            " <span class=\"pill ok\">SYNCED</span>".to_owned()
        }
        Some("drifted") => " <span class=\"pill warn\">DRIFTED</span>".to_owned(),
        Some("degraded") => " <span class=\"pill danger\">DEGRADED</span>".to_owned(),
        Some(other) => format!(
            " <span class=\"pill\">DRIFT:{}</span>",
            crate::cockpit::core::util::escape_html(other),
        ),
        None => String::new(),
    }
}

pub(super) fn format_taint_badge(
    m: &serde_json::Value,
    scheduling_json: Option<&serde_json::Value>,
    name: &str,
) -> String {
    let taint_count = m
        .get("taints")
        .and_then(serde_json::Value::as_array)
        .map(Vec::len)
        .filter(|&n| n > 0)
        .or_else(|| {
            scheduling_json
                .and_then(|s| s.get("taints"))
                .and_then(|t| t.get(name))
                .and_then(serde_json::Value::as_array)
                .map(Vec::len)
        })
        .unwrap_or(0);
    if taint_count > 0 {
        format!(" <span class=\"pill\">TAINTS:{taint_count}</span>")
    } else {
        String::new()
    }
}

pub(super) fn format_conditions_badges(
    m: &serde_json::Value,
    drift_json: Option<&serde_json::Value>,
    name: &str,
) -> String {
    let Some(conds) = m
        .pointer("/status/conditions")
        .or_else(|| m.get("conditions"))
        .or_else(|| {
            drift_json
                .and_then(|d| d.get(name))
                .and_then(|entry| entry.pointer("/status/conditions"))
        })
        .and_then(serde_json::Value::as_array)
    else {
        return String::new();
    };
    let mut out = String::new();
    for cond in conds
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_CONDITIONS)
    {
        let kind = cond
            .get("kind")
            .or_else(|| cond.get("type"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("condition");
        let status = cond
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let cls = match status.to_ascii_lowercase().as_str() {
            "true" | "ok" => "pill ok",
            "false" | "degraded" | "failed" => "pill danger",
            _ => "pill warn",
        };
        out.push_str(&format!(
            " <span class=\"{cls}\">{}:{}</span>",
            crate::cockpit::core::util::escape_html(kind),
            crate::cockpit::core::util::escape_html(status),
        ));
    }
    out
}
