fn merge_train_event_class(kind: &str) -> &'static str {
    match kind {
        "batch_landed" | "resumed" | "mechanical_regenerated" => "pill ok",
        "paused" | "batch_planned" | "target_moved" | "auto_dequeued" | "dequeued" => "pill warn",
        "batch_failed_bisecting" | "culprit_ejected" | "logic_conflict_kickback" => "pill danger",
        _ => "pill",
    }
}

pub(super) fn render_merge_queue_events(mt: &serde_json::Map<String, serde_json::Value>) -> String {
    let Some(events) = mt
        .get("recent_events")
        .and_then(serde_json::Value::as_array)
    else {
        return "<div class=\"muted\">No recent merge train events.</div>".to_owned();
    };
    if events.is_empty() {
        return "<div class=\"muted\">No recent merge train events.</div>".to_owned();
    }
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_EVENTS;
    let mut rows = String::new();
    for event in events.iter().rev().take(limit) {
        rows.push_str(&render_merge_event_row(event));
    }
    format!(
        "<div class=\"row\"><div class=\"row-full\"><div class=\"sub-title\">RECENT EVENTS (LAST {})</div><div class=\"event-list\">{rows}</div></div></div>",
        events.len().min(limit),
    )
}

fn render_merge_event_row(event: &serde_json::Value) -> String {
    let kind = event
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("event");
    let cls = merge_train_event_class(kind);
    let prs = event
        .get("pr_numbers")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
        .map(|arr| format!(" {}", super::staging::format_pr_list(arr)))
        .unwrap_or_default();
    let actor = event
        .get("actor")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|a| format!(" · by {}", crate::cockpit::core::util::escape_html(a)))
        .unwrap_or_default();
    let details = event
        .get("details")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|d| format!(" · {}", crate::cockpit::core::util::escape_html(d)))
        .unwrap_or_default();
    let conflicts = format_event_conflicts(event);
    format!(
        "<div class=\"muted mono event-item\"><span class=\"{cls}\">{}</span><span>{prs}{actor}{details}{conflicts}</span></div>",
        crate::cockpit::core::util::escape_html(kind),
    )
}

fn format_event_conflicts(event: &serde_json::Value) -> String {
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_CONFLICTS_PER_EVENT;
    event
        .get("conflicts")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
        .map(|arr| {
            let items: Vec<String> = arr
                .iter()
                .take(limit)
                .filter_map(|c| {
                    let path = c.get("path").and_then(serde_json::Value::as_str)?;
                    let escaped = crate::cockpit::core::util::escape_html(path);
                    match c.get("line").and_then(serde_json::Value::as_u64) {
                        Some(line) => Some(format!("{escaped}:{line}")),
                        None => Some(escaped),
                    }
                })
                .collect();
            if items.is_empty() {
                String::new()
            } else {
                format!(" · conflicts: {}", items.join(", "))
            }
        })
        .unwrap_or_default()
}
