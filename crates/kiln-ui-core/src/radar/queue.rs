//! Parsers for `/v1/work`, `/v1/machines/<host>/windows`, and `/v1/dispatch/status`.

use alloc::string::ToString;

pub(super) fn parse_work_summary_from_value(value: &crate::doc::JsonValue) -> (u32, u32, bool) {
    let ready_unclaimed = value
        .get("ready_unclaimed")
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let total_ranked = value
        .get("total_ranked")
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_else(|| {
            value
                .get("ranked")
                .and_then(crate::doc::JsonValue::as_array)
                .and_then(|arr| u32::try_from(arr.len()).ok())
                .unwrap_or(0)
        });
    let is_truncated = value
        .get("truncated")
        .and_then(crate::doc::JsonValue::as_bool)
        .unwrap_or(false);
    (ready_unclaimed, total_ranked, is_truncated)
}

/// Parse `/v1/work` summary counts `(ready_unclaimed, total_ranked, truncated)`.
#[must_use]
pub fn parse_work_summary_json(raw: &str) -> (u32, u32, bool) {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return (0, 0, false);
    };
    parse_work_summary_from_value(&value)
}

fn parse_work_source_kind(w: &crate::doc::JsonValue) -> alloc::string::String {
    w.get("source_kind")
        .and_then(crate::doc::JsonValue::as_str)
        .map(ToString::to_string)
        .or_else(|| {
            w.get("sources")
                .and_then(crate::doc::JsonValue::as_array)
                .and_then(|arr| arr.first())
                .and_then(|src| src.get("kind"))
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string)
        })
        .unwrap_or_default()
}

fn parse_one_work_item(w: &crate::doc::JsonValue, is_blocked: bool) -> super::WorkSnapshot {
    let repository = w
        .get("repository")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("repo")
        .to_string();
    let title = w
        .get("title")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("(untitled)")
        .to_string();
    let priority = w
        .get("priority")
        .and_then(crate::doc::JsonValue::as_u64)
        .unwrap_or(0);
    let is_interactive = w
        .get("interactive")
        .and_then(crate::doc::JsonValue::as_bool)
        .unwrap_or(false);
    let is_exhausted = w
        .get("exhausted")
        .and_then(crate::doc::JsonValue::as_bool)
        .unwrap_or(false);
    let attempt_count = w
        .get("attempt_count")
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let dispatch_target = w
        .get("dispatch_target")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let deferral_reason = opt_str(w, "deferral_reason");
    let permitted_paths = w
        .get("permitted_paths")
        .and_then(crate::doc::JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(crate::doc::JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    super::WorkSnapshot {
        repository,
        title,
        priority,
        blocked: is_blocked,
        interactive: is_interactive,
        exhausted: is_exhausted,
        attempt_count,
        dispatch_target,
        deferral_reason,
        permitted_paths,
        source_kind: parse_work_source_kind(w),
    }
}

pub(super) fn parse_work_from_value(
    value: &crate::doc::JsonValue,
) -> alloc::vec::Vec<super::WorkSnapshot> {
    let ranked = value
        .get("ranked")
        .and_then(crate::doc::JsonValue::as_array)
        .unwrap_or(&[]);
    let blocked = value
        .get("blocked")
        .and_then(crate::doc::JsonValue::as_array)
        .unwrap_or(&[]);
    let mut out = alloc::vec::Vec::with_capacity(ranked.len().saturating_add(blocked.len()));
    for (rows, is_blocked) in [(ranked, false), (blocked, true)] {
        for w in rows {
            if w.as_object().is_some() {
                out.push(parse_one_work_item(w, is_blocked));
            }
        }
    }
    out
}

/// Parse `/v1/work` or `/api/fleet/work` JSON into typed [`super::WorkSnapshot`]s.
#[must_use]
pub fn parse_work_json(raw: &str) -> alloc::vec::Vec<super::WorkSnapshot> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    parse_work_from_value(&value)
}

fn parse_one_window(machine: &str, w: &crate::doc::JsonValue) -> super::PaneSnapshot {
    let pane_id = w
        .get("pane_id")
        .or_else(|| w.get("id"))
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("pane")
        .to_string();
    let scroll = w.get("scroll").filter(|s| s.as_object().is_some());
    let scroll_offset_from_bottom = scroll
        .and_then(|s| s.get("offset_from_bottom"))
        .or_else(|| w.get("scroll_offset_from_bottom"))
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let scroll_max_offset = scroll
        .and_then(|s| s.get("max_offset_from_bottom"))
        .or_else(|| w.get("scroll_max_offset"))
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let viewport_rows = scroll
        .and_then(|s| s.get("viewport_rows"))
        .or_else(|| w.get("viewport_rows"))
        .and_then(crate::doc::JsonValue::as_u64)
        .and_then(|n| u16::try_from(n).ok());
    let title = w
        .get("title")
        .or_else(|| w.get("name"))
        .or_else(|| w.get("terminal_title_stripped"))
        .or_else(|| w.get("pane_label"))
        .or_else(|| w.get("label"))
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let command = w
        .get("command")
        .or_else(|| w.get("current_command"))
        .or_else(|| w.get("agent"))
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let is_focused = w
        .get("focused")
        .and_then(crate::doc::JsonValue::as_bool)
        .unwrap_or(false);
    super::PaneSnapshot {
        machine: machine.to_string(),
        pane_id,
        title,
        command,
        workspace_id: opt_str(w, "workspace_id"),
        tab_id: opt_str(w, "tab_id"),
        agent_status: opt_str(w, "agent_status"),
        agent: opt_str(w, "agent"),
        pane_label: opt_str(w, "pane_label").or_else(|| opt_str(w, "label")),
        cwd: opt_str(w, "cwd").or_else(|| opt_str(w, "foreground_cwd")),
        focused: is_focused,
        seen: w.get("seen").and_then(crate::doc::JsonValue::as_bool),
        terminal_title_stripped: opt_str(w, "terminal_title_stripped"),
        scroll_offset_from_bottom,
        scroll_max_offset,
        viewport_rows,
    }
}

fn opt_str(obj: &crate::doc::JsonValue, key: &str) -> Option<alloc::string::String> {
    obj.get(key)
        .and_then(crate::doc::JsonValue::as_str)
        .map(ToString::to_string)
}

/// Parse `/v1/machines/<host>/windows` JSON into typed [`super::PaneSnapshot`]s.
#[must_use]
pub fn parse_windows_json(machine: &str, raw: &str) -> alloc::vec::Vec<super::PaneSnapshot> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    let Some(rows) = value
        .get("windows")
        .and_then(crate::doc::JsonValue::as_array)
    else {
        return alloc::vec::Vec::new();
    };
    rows.iter()
        .filter(|w| w.as_object().is_some())
        .map(|w| parse_one_window(machine, w))
        .collect()
}

/// Parse `/v1/dispatch/status` or `/api/fleet/dispatch/status` JSON `state` field.
#[must_use]
pub fn parse_dispatch_state_json(raw: &str) -> Option<alloc::string::String> {
    crate::doc::parse_json(raw).ok().and_then(|v| {
        v.get("state")
            .and_then(crate::doc::JsonValue::as_str)
            .map(ToString::to_string)
    })
}
