//! Pure JSON parser for `/v1/merge-train/status` and `/v1/snapshot` merge train data.

const PATH_SAMPLE_LIMIT: usize = 2;

fn clean_nonempty(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
}

fn format_paths(entry: &serde_json::Value) -> String {
    let Some(arr) = entry
        .get("touched_paths")
        .and_then(serde_json::Value::as_array)
    else {
        return "0".to_owned();
    };
    if arr.is_empty() {
        return "0".to_owned();
    }
    let sample: Vec<String> = arr
        .iter()
        .take(PATH_SAMPLE_LIMIT)
        .filter_map(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .collect();
    let extra = arr.len().saturating_sub(sample.len());
    if extra > 0 {
        format!("{} ({}, +{extra})", arr.len(), sample.join(", "))
    } else {
        format!("{} ({})", arr.len(), sample.join(", "))
    }
}

fn active_batch_summary(obj: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let batch = obj
        .get("active_batch")
        .and_then(serde_json::Value::as_object)?;
    let id = batch
        .get("batch_id")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_else(|| "active".to_owned());
    let cnt = batch
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    Some(format!("{id} ({cnt} PRs)"))
}

fn entry_row(
    state: &str,
    position: Option<u64>,
    entry: &serde_json::Value,
) -> crate::cockpit::core::model::MergeQueueEntryRow {
    crate::cockpit::core::model::MergeQueueEntryRow {
        state: state.to_owned(),
        position,
        pr_number: entry
            .get("pr_number")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        author: entry
            .get("author")
            .and_then(serde_json::Value::as_str)
            .map(crate::cockpit::core::text::clean_inline)
            .unwrap_or_else(|| "unknown".to_owned()),
        fifo_skips: entry
            .get("fifo_skips")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        paths_summary: format_paths(entry),
    }
}

fn collect_entries(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Vec<crate::cockpit::core::model::MergeQueueEntryRow> {
    let active_batch = obj
        .get("active_batch")
        .and_then(serde_json::Value::as_object);
    let batch_slice = active_batch
        .and_then(|batch| batch.get("entries"))
        .and_then(serde_json::Value::as_array)
        .map_or([].as_slice(), Vec::as_slice);
    let queue_slice = obj
        .get("queue")
        .and_then(serde_json::Value::as_array)
        .map_or([].as_slice(), Vec::as_slice);
    let mut entries = Vec::with_capacity(batch_slice.len().saturating_add(queue_slice.len()));
    let is_bisect_probe = active_batch
        .and_then(|batch| batch.get("is_bisect_probe"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let batch_state = if is_bisect_probe { "BISECT" } else { "ACTIVE" };
    entries.extend(
        batch_slice
            .iter()
            .map(|entry| entry_row(batch_state, None, entry)),
    );
    entries.extend(queue_slice.iter().map(|item| {
        let pos = item.get("position").and_then(serde_json::Value::as_u64);
        let entry = item.get("entry").unwrap_or(item);
        entry_row("QUEUED", pos, entry)
    }));
    entries
}

fn metric_u64(metrics: Option<&serde_json::Map<String, serde_json::Value>>, key: &str) -> u64 {
    metrics
        .and_then(|obj| obj.get(key))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// Pure parser for `/v1/merge-train/status` or `/v1/snapshot` `merge_train` JSON.
#[must_use]
pub(crate) fn queue(raw: &str) -> Option<crate::cockpit::core::model::MergeQueueStatusRow> {
    let root: serde_json::Value = serde_json::from_str(raw).ok()?;
    let mt = root
        .get("merge_train")
        .and_then(serde_json::Value::as_object)
        .or_else(|| root.as_object())?;
    if !mt.contains_key("repository") && !mt.contains_key("queue") {
        return None;
    }
    let repository = clean_nonempty(mt, "repository").unwrap_or_else(|| "(unbound)".to_owned());
    let target_branch = clean_nonempty(mt, "target_branch").unwrap_or_else(|| "dev".to_owned());
    let target_base_sha = mt
        .get("target_base_sha")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::short_rev)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let is_paused = mt
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let paused_reason = clean_nonempty(mt, "paused_reason");
    let grouping_mode = mt
        .get("policy")
        .and_then(|policy| policy.get("grouping_mode"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "strict_fifo".to_owned());
    let bisect_phase = mt
        .get("bisect")
        .and_then(|bisect| bisect.get("phase"))
        .and_then(|phase| phase.get("kind"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty());
    let metrics = mt.get("metrics").and_then(serde_json::Value::as_object);
    Some(crate::cockpit::core::model::MergeQueueStatusRow {
        repository,
        target_branch,
        target_base_sha,
        is_paused,
        paused_reason,
        grouping_mode,
        active_batch_summary: active_batch_summary(mt),
        bisect_phase,
        enqueued_total: metric_u64(metrics, "enqueued_total"),
        landed_total: metric_u64(metrics, "landed_total"),
        ci_runs_total: metric_u64(metrics, "batch_ci_runs_total"),
        reorders_total: metric_u64(metrics, "conflict_aware_reorders_total"),
        ejected_total: metric_u64(metrics, "bisect_ejected_total")
            .saturating_add(metric_u64(metrics, "interacting_pair_ejected_total")),
        entries: collect_entries(mt),
    })
}
