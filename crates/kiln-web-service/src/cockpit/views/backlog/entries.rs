fn work_item_activity_rank(item: &serde_json::Value, is_from_blocked: bool) -> u8 {
    let is_blocked = is_from_blocked
        || item
            .get("blocked")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    if is_blocked {
        return 4;
    }
    let is_exhausted = item
        .get("exhausted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if is_exhausted {
        return 3;
    }
    let state = item
        .get("state")
        .or_else(|| item.get("status"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if matches!(
        state.to_ascii_lowercase().as_str(),
        "in_progress" | "in-progress" | "active" | "running" | "claimed"
    ) {
        return 0;
    }
    let has_deferral = item
        .get("deferral_reason")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if has_deferral {
        return 2;
    }
    1
}

pub(super) fn render_work_table(
    ranked: &[serde_json::Value],
    blocked: &[serde_json::Value],
    total_items: u64,
) -> String {
    let mut ordered: Vec<(&serde_json::Value, bool)> = ranked
        .iter()
        .map(|i| (i, false))
        .chain(blocked.iter().map(|i| (i, true)))
        .collect();
    ordered.sort_by_key(|(item, is_blocked)| work_item_activity_rank(item, *is_blocked));
    let mut rows_html = String::new();
    let mut displayed_rows = 0usize;
    for (item, is_from_blocked) in ordered
        .into_iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_WORK_ITEMS)
    {
        displayed_rows += 1;
        rows_html.push_str(&render_work_row(item, is_from_blocked));
    }
    let overflow_note = if total_items > displayed_rows as u64 {
        format!(
            "<div class=\"row-head\"><span class=\"pill\">Showing {displayed_rows} of {total_items} total</span><span class=\"muted mono\">Showing {displayed_rows} of {total_items} work items.</span></div>"
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Pri</th><th>State</th><th>Repository</th><th>Title</th><th>Target / Deferral</th></tr></thead><tbody>{rows_html}</tbody></table></div>{overflow_note}"
    )
}

fn render_work_row(item: &serde_json::Value, is_from_blocked: bool) -> String {
    let pri = item
        .get("priority")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let repo = item
        .get("repository")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("-");
    let title = item
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("-");
    let is_blocked = is_from_blocked
        || item
            .get("blocked")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let is_exhausted = item
        .get("exhausted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let is_interactive = item
        .get("interactive")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let deferral = item
        .get("deferral_reason")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let target = item
        .get("dispatch_target")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("fleet");
    let (status_cls, status_txt) =
        work_status_badge(is_blocked, is_exhausted, deferral.is_some(), is_interactive);
    let detail = format_work_detail(item, is_blocked, target, deferral);
    let source_badge = format_work_source_badge(item);
    format!(
        "<tr><td class=\"col-nowrap\">p{pri}</td><td class=\"col-nowrap\"><span class=\"{status_cls}\">{status_txt}</span></td><td>{}</td><td><strong>{}</strong>{source_badge}</td><td class=\"muted\">{}</td></tr>",
        crate::cockpit::core::util::escape_html(repo),
        crate::cockpit::core::util::escape_html(title),
        crate::cockpit::core::util::escape_html(&detail),
    )
}

const fn work_status_badge(
    is_blocked: bool,
    is_exhausted: bool,
    has_deferral: bool,
    is_interactive: bool,
) -> (&'static str, &'static str) {
    if is_blocked {
        return ("pill danger", "BLOCKED");
    }
    if is_exhausted {
        return ("pill danger", "EXHAUSTED");
    }
    if has_deferral {
        return ("pill warn", "DEFERRED");
    }
    if is_interactive {
        return ("pill", "INTERACT");
    }
    ("pill ok", "READY")
}

fn format_work_detail(
    item: &serde_json::Value,
    is_blocked: bool,
    target: &str,
    deferral: Option<&str>,
) -> String {
    if !is_blocked {
        return match deferral {
            Some(reason) => format!("{target} · {reason}"),
            None => target.to_owned(),
        };
    }
    let reasons = item
        .get("reasons")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(3)
                .filter_map(|r| {
                    r.as_str().map(str::to_owned).or_else(|| {
                        r.get("state")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if !reasons.is_empty() {
        format!("{target} · {reasons}")
    } else if let Some(reason) = deferral {
        format!("{target} · {reason}")
    } else {
        target.to_owned()
    }
}

fn format_work_source_badge(item: &serde_json::Value) -> String {
    let Some(kind) = item
        .get("source_kind")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            item.get("sources")
                .and_then(serde_json::Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|s| s.get("kind"))
                .and_then(serde_json::Value::as_str)
        })
        .filter(|kind| !kind.trim().is_empty())
    else {
        return String::new();
    };
    let label = match kind {
        "linear_issue" => "Linear",
        "github_issue" => "GitHub",
        "cairn_task" => "Cairn",
        "cairn_artifact" => "Cairn artifact",
        other => other,
    };
    let native_id = item
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|s| s.get("native_id"))
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.trim().is_empty());
    match native_id {
        Some(id) if kind == "linear_issue" => format!(
            " <span class=\"pill\">{label}: {}</span>",
            crate::cockpit::core::util::escape_html(id),
        ),
        _ => format!(
            " <span class=\"pill\">{}</span>",
            crate::cockpit::core::util::escape_html(label),
        ),
    }
}
