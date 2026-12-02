pub(super) fn truncate_sha(sha: &str) -> String {
    sha.chars()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_SHA_CHARS)
        .collect()
}

pub(super) fn format_pr_list(prs: &[serde_json::Value]) -> String {
    let items: Vec<String> = prs
        .iter()
        .filter_map(serde_json::Value::as_u64)
        .map(|pr| format!("#{pr}"))
        .collect();
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

pub(super) fn format_touched_paths_summary(paths: Option<&[serde_json::Value]>) -> String {
    let Some(paths) = paths else {
        return "0".to_owned();
    };
    let total = paths.len();
    if total == 0 {
        return "0".to_owned();
    }
    let sample: Vec<String> = paths
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW)
        .filter_map(serde_json::Value::as_str)
        .map(crate::cockpit::core::util::escape_html)
        .collect();
    if sample.is_empty() {
        return format!("{total}");
    }
    let remainder = total.saturating_sub(sample.len());
    if remainder > 0 {
        format!("{total} ({}, +{remainder})", sample.join(", "))
    } else {
        format!("{total} ({})", sample.join(", "))
    }
}

pub(super) fn render_merge_queue_preview(
    preview: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let planned_txt = preview
        .get("planned_prs")
        .and_then(serde_json::Value::as_array)
        .map_or_else(|| "none".to_owned(), |arr| format_pr_list(arr));
    let skipped = preview
        .get("skipped_prs")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let barrier_badge = preview
        .get("barrier_pr")
        .and_then(serde_json::Value::as_u64)
        .map(|pr| format!(" <span class=\"pill warn\">BARRIER: #{pr}</span>"))
        .unwrap_or_default();
    let is_flush_ready = preview
        .get("flush_ready")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let wait_ms = preview
        .get("wait_remaining_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let readiness_badge = if is_flush_ready {
        "<span class=\"pill ok\">FLUSH READY</span>".to_owned()
    } else if wait_ms > 0 {
        let secs = wait_ms.div_ceil(1_000);
        format!("<span class=\"pill\">WAIT {secs}s</span>")
    } else {
        String::new()
    };
    let skipped_html = render_skipped_preview(skipped);
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"card-title\">NEXT BATCH PREVIEW</span><span class=\"mono\">planned: {planned_txt}</span>{barrier_badge}</div>{skipped_html}</div><div class=\"actions\">{readiness_badge}</div></div>"
    )
}

fn render_skipped_preview(skipped: &[serde_json::Value]) -> String {
    if skipped.is_empty() {
        return String::new();
    }
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_SKIPPED;
    let paths_limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW;
    let mut items = Vec::with_capacity(skipped.len().min(limit));
    for item in skipped.iter().take(limit) {
        let pr = item
            .get("pr_number")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let skips = item
            .get("fifo_skips")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let paths = item
            .get("overlapping_paths")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .take(paths_limit)
                    .filter_map(serde_json::Value::as_str)
                    .map(crate::cockpit::core::util::escape_html)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        if paths.is_empty() {
            items.push(format!("#{pr} (skips:{skips})"));
        } else {
            items.push(format!("#{pr} (skips:{skips}, overlap: {paths})"));
        }
    }
    format!(
        "<div class=\"muted mono\">skipped ({}): {}</div>",
        skipped.len(),
        items.join(" · "),
    )
}

pub(super) fn render_merge_queue_metrics(
    mt: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let m = mt.get("metrics").and_then(serde_json::Value::as_object);
    let metric = |key: &str| -> u64 {
        m.and_then(|obj| obj.get(key))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let enqueued = metric("enqueued_total");
    let landed = metric("landed_total");
    let ci_runs = metric("batch_ci_runs_total");
    let reorders = metric("conflict_aware_reorders_total");
    let autofix = metric("mechanical_autofix_total");
    let kickbacks = metric("logic_kickback_total");
    let ejected =
        metric("bisect_ejected_total").saturating_add(metric("interacting_pair_ejected_total"));
    let drift = metric("target_drift_invalidations_total");
    let policy_note = mt
        .get("policy")
        .and_then(serde_json::Value::as_object)
        .map(|pol| {
            let max_batch = pol
                .get("max_batch_size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let max_skips = pol
                .get("max_fifo_skips")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let allowlist = pol
                .get("allowlist_rules_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            format!(" · max_batch:{max_batch} · max_skips:{max_skips} · allowlist:{allowlist}")
        })
        .unwrap_or_default();
    format!(
        "<div class=\"row\"><div class=\"muted mono\">METRICS: enqueued:{enqueued} · landed:{landed} · ci_runs:{ci_runs} · reorders:{reorders} · autofix:{autofix} · kickbacks:{kickbacks} · ejected:{ejected} · drift:{drift}{policy_note}</div></div>"
    )
}
