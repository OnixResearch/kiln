//! Merge-train and Egglog verifier tab body renderers.

const WIDE_BODY_MIN_COLS: usize = 110;
const MERGE_STATE_STD: usize = 8;
const MERGE_AUTHOR_STD: usize = 18;
const MERGE_STATE_NARROW: usize = 7;
const MERGE_AUTHOR_NARROW: usize = 11;

fn merge_header(
    status: &crate::cockpit::core::model::MergeQueueStatusRow,
    width: usize,
) -> crate::cockpit::render::frame::Line {
    let status_txt = if status.is_paused { "PAUSED" } else { "ACTIVE" };
    let status_color = if status.is_paused {
        crossterm::style::Color::Yellow
    } else {
        crossterm::style::Color::Green
    };
    let batch_txt = status.active_batch_summary.as_deref().unwrap_or("IDLE");
    let bisect_txt = status
        .bisect_phase
        .as_deref()
        .map_or_else(String::new, |phase| format!(" · BISECT:{phase}"));
    let text = if width >= WIDE_BODY_MIN_COLS {
        format!(
            "  MERGE QUEUE: {} -> {} @ {} · {status_txt} · {} · {batch_txt}{bisect_txt} · [m] pause/resume [F] flush",
            status.repository, status.target_branch, status.target_base_sha, status.grouping_mode
        )
    } else {
        format!(
            "  MERGE QUEUE: {} -> {} · {status_txt} · {batch_txt}{bisect_txt} · [m] pause [F] flush",
            status.repository, status.target_branch
        )
    };
    crate::cockpit::render::frame::Line::colored(status_color, text, width)
}

fn merge_entry_row(
    entry: &crate::cockpit::core::model::MergeQueueEntryRow,
    width: usize,
    is_standard: bool,
    is_selected: bool,
) -> crate::cockpit::render::frame::Line {
    let marker = if is_selected { ">" } else { " " };
    let pos_str = entry
        .position
        .map_or_else(|| "-".to_owned(), |pos| pos.to_string());
    let pr_tag = format!("#{}", entry.pr_number);
    let text = if is_standard {
        format!(
            "{marker} {}  {pos_str:<3}  {pr_tag:<7}  {}  {:<5}  {}",
            crate::cockpit::core::text::pad_right_to_width(&entry.state, MERGE_STATE_STD),
            crate::cockpit::core::text::pad_right_to_width(&entry.author, MERGE_AUTHOR_STD),
            entry.fifo_skips,
            entry.paths_summary,
        )
    } else {
        format!(
            "{marker} {} {pos_str:<3} {pr_tag:<6} {} {:<3} {}",
            crate::cockpit::core::text::pad_right_to_width(&entry.state, MERGE_STATE_NARROW),
            crate::cockpit::core::text::pad_right_to_width(&entry.author, MERGE_AUTHOR_NARROW),
            entry.fifo_skips,
            entry.paths_summary,
        )
    };
    crate::cockpit::render::frame::Line::plain(text, width)
}

fn build_merge_entries(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    budget: usize,
) -> Vec<crate::cockpit::render::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget);
    let entries = state.filtered_merge_entries();
    let sel = state.selected();
    let pos_tag = crate::cockpit::render::frame::format_pos_tag(sel, entries.len());
    let is_standard = width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS;
    let header = if is_standard {
        format!("  STATE     POS  PR       AUTHOR              SKIPS  PATHS  {pos_tag}")
    } else {
        format!("  STATE    POS PR     AUTHOR       SKP PATHS {pos_tag}")
    };
    lines.push(crate::cockpit::render::frame::Line::plain(header, width));
    let max_rows = budget.saturating_sub(lines.len());
    let (start, end) = crate::cockpit::render::frame::viewport_slice(entries.len(), sel, max_rows);
    for (idx, entry) in entries.iter().enumerate().take(end).skip(start) {
        lines.push(merge_entry_row(entry, width, is_standard, idx == sel));
    }
    if entries.is_empty() && lines.len() < budget {
        lines.push(crate::cockpit::render::frame::Line::plain(
            "  (merge queue is empty)".to_owned(),
            width,
        ));
    }
    lines
}

#[must_use]
pub(crate) fn merge_body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<crate::cockpit::render::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let Some(status) = &state.extras.merge_queue else {
        return vec![
            crate::cockpit::render::frame::Line::plain("  MERGE QUEUE".to_owned(), width),
            crate::cockpit::render::frame::Line::plain(
                "  (Merge train status unavailable)".to_owned(),
                width,
            ),
        ];
    };
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(merge_header(status, width));
    if lines.len() < body_budget {
        lines.push(crate::cockpit::render::frame::Line::plain(
            format!(
                "  METRICS: enqueued:{} · landed:{} · ci_runs:{} · reorders:{} · ejected:{}",
                status.enqueued_total,
                status.landed_total,
                status.ci_runs_total,
                status.reorders_total,
                status.ejected_total
            ),
            width,
        ));
    }
    if let Some(reason) = &status.paused_reason
        && lines.len() < body_budget
    {
        lines.push(crate::cockpit::render::frame::Line::colored(
            crossterm::style::Color::Yellow,
            format!(
                "  PAUSED REASON: {}",
                crate::cockpit::core::text::clean_inline(reason)
            ),
            width,
        ));
    }
    let remaining = body_budget.saturating_sub(lines.len());
    lines.extend(build_merge_entries(state, width, remaining));
    lines
}

fn build_egglog_hints(width: usize, budget: usize) -> Vec<crate::cockpit::render::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let hints = if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        [
            "  Press [e] for built-in equivalence + 4-version merge self-check,",
            "  or [E] to verify .kiln/egglog-*.json in current working directory.",
        ]
    } else {
        [
            "  Press [e] for built-in equivalence + 4-way merge check,",
            "  or [E] to verify .kiln/egglog-*.json in cwd.",
        ]
    };
    let mut lines = Vec::with_capacity(budget.min(hints.len()));
    for help_line in hints {
        if lines.len() >= budget {
            break;
        }
        lines.push(crate::cockpit::render::frame::Line::plain(
            help_line.to_owned(),
            width,
        ));
    }
    lines
}

#[must_use]
pub(crate) fn egglog_body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<crate::cockpit::render::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(crate::cockpit::render::frame::Line::plain(
        "EGGLOG BOUNDED EQUALITY SATURATION (kiln-adapter-egglog)".to_owned(),
        width,
    ));
    if lines.len().saturating_add(1) < body_budget {
        lines.push(crate::cockpit::render::frame::Line::empty());
    }
    if let Some(summary) = &state.egglog_summary {
        for line in summary.lines() {
            if lines.len() >= body_budget {
                break;
            }
            lines.push(crate::cockpit::render::frame::Line::colored(
                crossterm::style::Color::Green,
                format!("  {}", crate::cockpit::core::text::clean_inline(line)),
                width,
            ));
        }
    } else {
        let remaining = body_budget.saturating_sub(lines.len());
        lines.extend(build_egglog_hints(width, remaining));
    }
    lines
}
