//! Machines tab body renderer with responsive pressure gauges, drift badges, and detail bar.

const HOST_COL_WIDE: usize = 18;
const HOST_COL_STD: usize = 16;
const HOST_COL_NARROW: usize = 13;
const STATE_COL_STD: usize = 11;
const STATE_COL_NARROW: usize = 9;
const MAX_DETAIL_PARTS: usize = 2;
const MAX_COMPACT_BADGES: usize = 2;

#[derive(Clone, Copy, Debug)]
struct RowLayout {
    width: usize,
    host_col: usize,
    state_col: usize,
    is_selected: bool,
}

fn pad(raw: &str, cols: usize) -> String {
    crate::cockpit::core::text::pad_right_to_width(raw, cols)
}

const fn host_column_width(width: usize) -> usize {
    if width >= crate::cockpit::core::text::WIDE_MACHINES_MIN_COLS {
        HOST_COL_WIDE
    } else if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        HOST_COL_STD
    } else {
        HOST_COL_NARROW
    }
}

const fn state_column_width(width: usize) -> usize {
    if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        STATE_COL_STD
    } else {
        STATE_COL_NARROW
    }
}

fn header_line(
    width: usize,
    host_col: usize,
    state_col: usize,
    pos_tag: &str,
) -> super::super::frame::Line {
    let text = if width >= crate::cockpit::core::text::WIDE_MACHINES_MIN_COLS {
        format!("  HOST                STATE        RESOURCE PRESSURE  {pos_tag}")
    } else if width >= crate::cockpit::core::text::MEDIUM_MACHINES_MIN_COLS {
        format!("  HOST              STATE        RESOURCE PRESSURE  {pos_tag}")
    } else {
        format!(
            "  {}  {}  PRESSURE  {pos_tag}",
            pad("HOST", host_col),
            pad("STATE", state_col),
        )
    };
    super::super::frame::Line::plain(text, width)
}

fn selected_detail_info(
    state: &crate::cockpit::core::store::UiState,
    selected_host: Option<&kiln_ui_core::fleet_snapshot::MachineSnapshot>,
) -> Option<(String, String, crossterm::style::Color)> {
    let host = selected_host?;
    let mut parts = Vec::with_capacity(MAX_DETAIL_PARTS);
    let mut color = crossterm::style::Color::Cyan;
    if let Some(summary) = state.machine_drift.get(&host.name) {
        let detail = crate::cockpit::parse::drift::format_summary(summary);
        if !detail.is_empty() {
            parts.push(detail);
        }
        color = match summary.drift_state.as_deref() {
            Some("degraded") => crossterm::style::Color::Red,
            Some("drifted" | "unknown") => crossterm::style::Color::Yellow,
            _ => crossterm::style::Color::Cyan,
        };
    }
    if let Some(slots) = state.extras.machine_slots.get(&host.name) {
        parts.push(format!("slots: {slots}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some((host.name.clone(), parts.join(" · "), color))
    }
}

fn format_pressure(host: &kiln_ui_core::fleet_snapshot::MachineSnapshot, width: usize) -> String {
    let bar = crate::cockpit::core::text::bar_gauge;
    let compact = crate::cockpit::core::text::compact_bar_gauge;
    if width >= crate::cockpit::core::text::WIDE_MACHINES_MIN_COLS {
        return match (host.cpu_pct, host.mem_pct, host.gpu_pct) {
            (Some(cpu), Some(mem), Some(gpu)) => format!(
                "CPU {} {cpu:>3}%  RAM {} {mem:>3}%  GPU {gpu:>3}%",
                bar(cpu),
                bar(mem)
            ),
            (Some(cpu), Some(mem), None) => {
                format!("CPU {} {cpu:>3}%  RAM {} {mem:>3}%", bar(cpu), bar(mem))
            }
            _ => "no pressure sample".to_owned(),
        };
    }
    if width >= crate::cockpit::core::text::MEDIUM_MACHINES_MIN_COLS {
        let gw = crate::cockpit::core::text::COMPACT_GAUGE_WIDTH;
        return match (host.cpu_pct, host.mem_pct, host.gpu_pct) {
            (Some(cpu), Some(mem), Some(gpu)) => format!(
                "CPU {} {cpu:>3}% RAM {} {mem:>3}% GPU {gpu:>3}%",
                compact(cpu, gw),
                compact(mem, gw)
            ),
            (Some(cpu), Some(mem), None) => format!(
                "CPU {} {cpu:>3}% RAM {} {mem:>3}%",
                compact(cpu, gw),
                compact(mem, gw)
            ),
            _ => "no pressure sample".to_owned(),
        };
    }
    match (host.cpu_pct, host.mem_pct, host.gpu_pct) {
        (Some(cpu), Some(mem), Some(gpu)) => format!("CPU {cpu:>3}% RAM {mem:>3}% GPU {gpu:>3}%"),
        (Some(cpu), Some(mem), None) => format!("CPU {cpu:>3}% RAM {mem:>3}%"),
        _ => "no sample".to_owned(),
    }
}

fn status_color(host: &kiln_ui_core::fleet_snapshot::MachineSnapshot) -> crossterm::style::Color {
    if host.overloaded || host.drift_state.as_deref() == Some("degraded") {
        crossterm::style::Color::Red
    } else if host.draining
        || host.pause_reason.is_some()
        || host.drift_state.as_deref() == Some("drifted")
        || host.health != "available"
    {
        crossterm::style::Color::Yellow
    } else {
        crossterm::style::Color::Green
    }
}

fn format_badges(host: &kiln_ui_core::fleet_snapshot::MachineSnapshot, width: usize) -> String {
    if width >= crate::cockpit::core::text::MEDIUM_MACHINES_MIN_COLS {
        return super::super::plain::machine_badges(host);
    }
    let mut compact = Vec::with_capacity(MAX_COMPACT_BADGES);
    if host.pause_reason.is_some() {
        compact.push("[PAUSED]".to_owned());
    }
    if host.overloaded {
        compact.push("[OVR]".to_owned());
    }
    if compact.is_empty() {
        String::new()
    } else {
        format!(" {}", compact.join(" "))
    }
}

fn format_inline_conditions(
    state: &crate::cockpit::core::store::UiState,
    name: &str,
    width: usize,
) -> String {
    if width < crate::cockpit::core::text::WIDE_MACHINES_MIN_COLS {
        return String::new();
    }
    state
        .machine_drift
        .get(name)
        .map(crate::cockpit::parse::drift::format_compact)
        .filter(|text| !text.is_empty())
        .map_or_else(String::new, |text| format!(" [{text}]"))
}

fn host_row(
    state: &crate::cockpit::core::store::UiState,
    host: &kiln_ui_core::fleet_snapshot::MachineSnapshot,
    layout: RowLayout,
) -> super::super::frame::Line {
    let marker = if layout.is_selected { ">" } else { " " };
    let state_label = if host.draining {
        "draining"
    } else {
        host.health.as_str()
    };
    let pressure = format_pressure(host, layout.width);
    let badges = format_badges(host, layout.width);
    let cond_inline = format_inline_conditions(state, &host.name, layout.width);
    super::super::frame::fit_spans_to_width(
        vec![
            super::super::frame::StyledSpan {
                color: None,
                text: format!("{marker} {}  ", pad(&host.name, layout.host_col)),
            },
            super::super::frame::StyledSpan {
                color: Some(status_color(host)),
                text: format!("{}  {pressure}", pad(state_label, layout.state_col)),
            },
            super::super::frame::StyledSpan {
                color: None,
                text: format!("{badges}{cond_inline}"),
            },
        ],
        layout.width,
    )
}

#[must_use]
pub(crate) fn body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<super::super::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(body_budget);
    let list = state.filtered_machines();
    let sel = state.selected();
    let pos_tag = super::super::frame::format_pos_tag(sel, list.len());
    let host_col = host_column_width(width);
    let state_col = state_column_width(width);

    lines.push(header_line(width, host_col, state_col, &pos_tag));
    let remaining = body_budget.saturating_sub(1);
    if remaining == 0 {
        return lines;
    }

    let selected_detail = selected_detail_info(state, list.get(sel).copied());
    let reserve = usize::from(selected_detail.is_some() && remaining >= 2);
    let (start, end) =
        super::super::frame::viewport_slice(list.len(), sel, remaining.saturating_sub(reserve));

    for (idx, host) in list.iter().enumerate().take(end).skip(start) {
        let layout = RowLayout {
            width,
            host_col,
            state_col,
            is_selected: idx == sel,
        };
        lines.push(host_row(state, host, layout));
    }

    if list.is_empty() && lines.len() < body_budget {
        lines.push(super::super::frame::Line::plain(
            "  (no matching enrolled machines)".to_owned(),
            width,
        ));
    } else if let Some((host_name, detail, detail_color)) = selected_detail {
        if lines.len().saturating_add(2) <= body_budget {
            lines.push(super::super::frame::Line::empty());
        }
        if lines.len() < body_budget {
            lines.push(super::super::frame::Line::colored(
                detail_color,
                format!(
                    "  DETAIL ({}) : {detail}",
                    crate::cockpit::core::text::clean_inline(&host_name)
                ),
                width,
            ));
        }
    }
    lines
}
