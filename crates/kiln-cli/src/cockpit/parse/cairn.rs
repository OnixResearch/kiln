//! Pure JSON parsers for enrolled Cairn projects, open changes, and sync responses.

fn clean_field(item: &serde_json::Value, key: &str) -> String {
    item.get(key)
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_default()
}

fn change_row(item: &serde_json::Value) -> Option<crate::cockpit::core::model::CairnChangeRow> {
    let is_archived = item
        .get("archived")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if is_archived {
        return None;
    }
    let repository = clean_field(item, "repository");
    let change_id = clean_field(item, "change_id");
    if repository.is_empty() || change_id.is_empty() {
        return None;
    }
    let stage = item
        .get("stage")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "open".to_owned());
    let task_done = item
        .get("task_done")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let task_total = item
        .get("task_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let depends_on = item
        .get("depends_on")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |deps| {
            deps.iter()
                .filter_map(serde_json::Value::as_str)
                .map(crate::cockpit::core::text::clean_inline)
                .filter(|text| !text.is_empty())
                .collect()
        });
    let summary = clean_field(item, "summary");
    Some(crate::cockpit::core::model::CairnChangeRow {
        repository,
        change_id,
        stage,
        task_done,
        task_total,
        depends_on,
        summary,
    })
}

fn changes_from_json(raw: &str) -> Vec<crate::cockpit::core::model::CairnChangeRow> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("changes").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(change_row).collect()
}

fn project_totals(
    repository: &str,
    changes: &[crate::cockpit::core::model::CairnChangeRow],
) -> (usize, u64, u64) {
    let mut open_changes = 0usize;
    let mut tasks_done = 0u64;
    let mut tasks_total = 0u64;
    for row in changes {
        if row.repository.eq_ignore_ascii_case(repository) {
            open_changes = open_changes.saturating_add(1);
            tasks_done = tasks_done.saturating_add(row.task_done);
            tasks_total = tasks_total.saturating_add(row.task_total);
        }
    }
    (open_changes, tasks_done, tasks_total)
}

fn project_row(
    item: &serde_json::Value,
    changes: &[crate::cockpit::core::model::CairnChangeRow],
) -> Option<crate::cockpit::core::model::CairnProjectRow> {
    let repository = item
        .get("repository")
        .or_else(|| item.get("repo"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_default();
    if repository.is_empty() {
        return None;
    }
    let name = item
        .get("project")
        .or_else(|| item.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| repository.clone());
    let mode = item
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "manual".to_owned());
    let checkout = item
        .get("checkout")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty());
    let (open_changes, tasks_done, tasks_total) = project_totals(&repository, changes);
    Some(crate::cockpit::core::model::CairnProjectRow {
        name,
        repository,
        checkout,
        mode,
        open_changes,
        tasks_done,
        tasks_total,
    })
}

fn projects_from_json(
    raw: &str,
    changes: &[crate::cockpit::core::model::CairnChangeRow],
) -> Vec<crate::cockpit::core::model::CairnProjectRow> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("projects").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| project_row(item, changes))
        .collect()
}

/// Pure parser combining `/v1/projects` and `/v1/cairn/changes` JSON into
/// project summaries and open Cairn change rows.
#[must_use]
pub(crate) fn projects_and_changes(
    projects_raw: Option<&str>,
    changes_raw: Option<&str>,
) -> (
    Vec<crate::cockpit::core::model::CairnProjectRow>,
    Vec<crate::cockpit::core::model::CairnChangeRow>,
) {
    let changes = changes_raw.map_or_else(Vec::new, changes_from_json);
    let projects = projects_raw.map_or_else(Vec::new, |raw| projects_from_json(raw, &changes));
    (projects, changes)
}

/// Pure formatter for `POST /v1/projects/sync-cairns` responses.
#[must_use]
pub(crate) fn format_sync_response(val: &serde_json::Value) -> String {
    let imported = val
        .get("total_imported")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let skipped = val
        .get("total_skipped")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let failed = val
        .get("total_failed")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let projects = val
        .get("summaries")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    format!(
        "Cairn sync complete: {imported} imported, {skipped} skipped, {failed} failed ({projects} projects)"
    )
}
