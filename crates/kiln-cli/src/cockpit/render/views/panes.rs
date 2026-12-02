//! Herdr panes tab body renderer with live capture preview and OSC 7501 status summary.

const WIDE_BODY_MIN_COLS: usize = 110;
const HOST_COL_WIDE: usize = 18;
const HOST_COL_STD: usize = 15;
const HOST_COL_NARROW: usize = 12;
const ID_COL_WIDE: usize = 12;
const ID_COL_STD: usize = 9;
const ID_COL_NARROW: usize = 6;
const CMD_COL_WIDE: usize = 20;
const CMD_COL_STD: usize = 13;
const CMD_COL_NARROW: usize = 10;

#[derive(Clone, Copy, Debug)]
struct ColumnWidths {
    host: usize,
    id: usize,
    command: usize,
}

const fn column_widths(width: usize) -> ColumnWidths {
    if width >= WIDE_BODY_MIN_COLS {
        ColumnWidths {
            host: HOST_COL_WIDE,
            id: ID_COL_WIDE,
            command: CMD_COL_WIDE,
        }
    } else if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        ColumnWidths {
            host: HOST_COL_STD,
            id: ID_COL_STD,
            command: CMD_COL_STD,
        }
    } else {
        ColumnWidths {
            host: HOST_COL_NARROW,
            id: ID_COL_NARROW,
            command: CMD_COL_NARROW,
        }
    }
}

fn collect_preview_lines(preview: Option<&str>) -> Vec<String> {
    let Some(raw) = preview else {
        return Vec::new();
    };
    let tail: Vec<&str> = raw
        .lines()
        .rev()
        .take(crate::cockpit::core::text::MAX_PANE_PREVIEW_LINES)
        .collect();
    tail.into_iter()
        .rev()
        .map(crate::cockpit::core::text::clean_inline)
        .collect()
}

fn list_row_budget(remaining_after_header: usize, osc_needed: usize, preview_len: usize) -> usize {
    let preview_needed = if preview_len == 0 {
        0
    } else {
        preview_len.saturating_add(1)
    };
    let extras_needed = osc_needed.saturating_add(preview_needed);
    if preview_len == 0 {
        return remaining_after_header.saturating_sub(osc_needed).max(1);
    }
    if remaining_after_header > extras_needed {
        return remaining_after_header.saturating_sub(extras_needed).clamp(
            1,
            crate::cockpit::core::text::MAX_PANE_LIST_ROWS_WITH_PREVIEW,
        );
    }
    // Reserve at least the capture header + a few preview lines so short terminals
    // (60x20 / 80x24 with help or filter open) never starve the capture preview.
    let min_preview_rows =
        preview_needed.min(remaining_after_header.saturating_sub(osc_needed.saturating_add(1)));
    let half_remaining = remaining_after_header.checked_div(2).unwrap_or(0).max(1);
    let reserved_for_list = remaining_after_header
        .saturating_sub(osc_needed.saturating_add(min_preview_rows))
        .clamp(1, half_remaining);
    reserved_for_list.min(crate::cockpit::core::text::MAX_PANE_LIST_ROWS_WITH_PREVIEW)
}

fn build_capture_footer(
    osc_summary: Option<&str>,
    preview_lines: Vec<String>,
    width: usize,
    budget: usize,
) -> Vec<crate::cockpit::render::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget);
    if let Some(osc) = osc_summary
        && lines.len() < budget
    {
        if lines.len().saturating_add(2) <= budget && preview_lines.is_empty() {
            lines.push(crate::cockpit::render::frame::Line::empty());
        }
        lines.push(crate::cockpit::render::frame::Line::colored(
            crossterm::style::Color::Cyan,
            format!("  {}", crate::cockpit::core::text::clean_inline(osc)),
            width,
        ));
    }
    if preview_lines.is_empty() || lines.len() >= budget {
        return lines;
    }
    lines.push(crate::cockpit::render::frame::Line::plain(
        "  PANE CAPTURE (last 8 lines, Esc to close):".to_owned(),
        width,
    ));
    for preview_line in preview_lines {
        if lines.len() >= budget {
            break;
        }
        lines.push(crate::cockpit::render::frame::Line::plain(
            format!("  | {preview_line}"),
            width,
        ));
    }
    lines
}

#[must_use]
pub(crate) fn body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<crate::cockpit::render::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let list = state.filtered_panes();
    let sel = state.selected();
    let pos_tag = crate::cockpit::render::frame::format_pos_tag(sel, list.len());
    let cols = column_widths(width);
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(crate::cockpit::render::frame::Line::plain(
        format!(
            "  {}  {}  {}  TITLE  {pos_tag}",
            crate::cockpit::core::text::pad_right_to_width("HOST", cols.host),
            crate::cockpit::core::text::pad_right_to_width("PANE", cols.id),
            crate::cockpit::core::text::pad_right_to_width("COMMAND", cols.command),
        ),
        width,
    ));

    let remaining_after_header = body_budget.saturating_sub(1);
    let preview_lines = collect_preview_lines(state.pane_preview.as_deref());
    let osc_needed = usize::from(state.pane_osc_summary.is_some());
    let max_list_rows = list_row_budget(remaining_after_header, osc_needed, preview_lines.len());
    let (start, end) =
        crate::cockpit::render::frame::viewport_slice(list.len(), sel, max_list_rows);

    for (idx, item) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
        lines.push(crate::cockpit::render::frame::Line::plain(
            format!(
                "{marker} {}  {}  {}  {}",
                crate::cockpit::core::text::pad_right_to_width(&item.machine, cols.host),
                crate::cockpit::core::text::pad_right_to_width(&item.pane_id, cols.id),
                crate::cockpit::core::text::pad_right_to_width(&item.command, cols.command),
                crate::cockpit::core::text::clean_inline(&item.title),
            ),
            width,
        ));
    }
    if list.is_empty() && lines.len() < body_budget {
        lines.push(crate::cockpit::render::frame::Line::plain(
            "  (no active Herdr panes in kiln session — press r to refresh)".to_owned(),
            width,
        ));
    }
    let footer_budget = body_budget.saturating_sub(lines.len());
    lines.extend(build_capture_footer(
        state.pane_osc_summary.as_deref(),
        preview_lines,
        width,
        footer_budget,
    ));
    lines
}
