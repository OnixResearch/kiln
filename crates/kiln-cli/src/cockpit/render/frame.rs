//! Pure screen layout, bounded line spans, viewport slicing, and buffered terminal drawing.

use std::io::Write;

const DRAW_BUF_SLACK: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StyledSpan {
    pub(crate) color: Option<crossterm::style::Color>,
    pub(crate) text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Line {
    pub(crate) spans: Vec<StyledSpan>,
}

impl Line {
    #[must_use]
    pub(crate) fn empty() -> Self {
        Self { spans: Vec::new() }
    }

    #[must_use]
    pub(crate) fn plain(text: String, max_cols: usize) -> Self {
        fit_spans_to_width(vec![StyledSpan { color: None, text }], max_cols)
    }

    #[must_use]
    pub(crate) fn colored(color: crossterm::style::Color, text: String, max_cols: usize) -> Self {
        fit_spans_to_width(
            vec![StyledSpan {
                color: Some(color),
                text,
            }],
            max_cols,
        )
    }

    #[must_use]
    pub(crate) fn display_width(&self) -> usize {
        self.spans
            .iter()
            .map(|span| crate::cockpit::core::text::display_width(&span.text))
            .sum()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn plain_text(&self) -> String {
        let total_len: usize = self.spans.iter().map(|span| span.text.len()).sum();
        let mut out = String::with_capacity(total_len);
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }
}

#[must_use]
pub(crate) fn viewport_slice(total: usize, selected: usize, max_rows: usize) -> (usize, usize) {
    if max_rows == 0 || total == 0 {
        return (0, 0);
    }
    if total <= max_rows {
        return (0, total);
    }
    let half = max_rows.checked_div(2).unwrap_or(0);
    let start = selected
        .saturating_sub(half)
        .min(total.saturating_sub(max_rows));
    (start, start.saturating_add(max_rows).min(total))
}

/// Enforce the hard viewport invariant: strip control characters from every span
/// and clamp total display width across all spans to `max_cols`.
#[must_use]
pub(crate) fn fit_spans_to_width(spans: Vec<StyledSpan>, max_cols: usize) -> Line {
    let mut fitted = Vec::with_capacity(spans.len());
    let mut remaining = max_cols;
    for span in spans {
        if remaining == 0 {
            break;
        }
        let text = crate::cockpit::core::text::truncate_to_width(&span.text, remaining);
        let used = crate::cockpit::core::text::display_width(&text);
        if !text.is_empty() {
            fitted.push(StyledSpan {
                color: span.color,
                text,
            });
            remaining = remaining.saturating_sub(used);
        }
    }
    Line { spans: fitted }
}

#[must_use]
pub(crate) fn format_pos_tag(selected: usize, total: usize) -> String {
    if total == 0 {
        "[0/0]".to_owned()
    } else {
        let current = selected.min(total.saturating_sub(1)).saturating_add(1);
        format!("[{current}/{total}]")
    }
}

fn build_tab_body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<Line> {
    match state.view {
        crate::cockpit::core::args::Tab::Machines => {
            super::views::machines::body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Claims => {
            super::views::fleet::claims_body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Work => {
            super::views::fleet::work_body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Panes => {
            super::views::panes::body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Cairn => {
            super::views::cairn::body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Slurm => {
            super::views::slurm::body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Merge => {
            super::views::queue::merge_body(state, width, body_budget)
        }
        crate::cockpit::core::args::Tab::Egglog => {
            super::views::queue::egglog_body(state, width, body_budget)
        }
    }
}

/// Pure screen builder that maps `state` into strictly bounded terminal lines:
/// - `lines.len() <= usize::from(rows)`
/// - every line's terminal display width is `<= usize::from(cols)`
/// - zero raw control characters or ANSI escapes inside text spans.
#[must_use]
pub(crate) fn build_screen(
    state: &crate::cockpit::core::store::UiState,
    cols: u16,
    rows: u16,
    now_ms: u64,
    is_osc7577_active: bool,
) -> Vec<Line> {
    let width = usize::from(cols).max(1);
    let height = usize::from(rows).max(1);

    let header_lines = super::chrome::build_header(state, width, now_ms, is_osc7577_active);
    let footer_lines = super::chrome::build_footer(state, width);
    let chrome_rows = header_lines.len().saturating_add(footer_lines.len());
    let body_budget = height.saturating_sub(chrome_rows);

    let mut body_lines = build_tab_body(state, width, body_budget);
    body_lines.truncate(body_budget);

    let mut lines = Vec::with_capacity(height);
    lines.extend(header_lines);
    lines.extend(body_lines);
    if lines.len().saturating_add(footer_lines.len()) < height {
        lines.push(Line::empty());
    }
    lines.extend(footer_lines);
    lines.truncate(height);
    lines
}

fn write_span(buf: &mut impl std::io::Write, span: &StyledSpan) -> std::io::Result<()> {
    if let Some(color) = span.color {
        crossterm::queue!(
            buf,
            crossterm::style::SetForegroundColor(color),
            crossterm::style::Print(&span.text),
            crossterm::style::ResetColor
        )
    } else {
        crossterm::queue!(buf, crossterm::style::Print(&span.text))
    }
}

fn write_row(
    buf: &mut impl std::io::Write,
    row_idx: u16,
    line: Option<&Line>,
    width: usize,
) -> std::io::Result<()> {
    crossterm::queue!(buf, crossterm::cursor::MoveTo(0, row_idx))?;
    let written_cols = if let Some(row_line) = line {
        for span in &row_line.spans {
            write_span(buf, span)?;
        }
        row_line.display_width()
    } else {
        0
    };
    // Avoid CSI 0 K when the cursor is in pending-wrap state at the final column,
    // which would erase the last rendered cell on full-width lines.
    if written_cols < width {
        crossterm::queue!(
            buf,
            crossterm::terminal::Clear(crossterm::terminal::ClearType::UntilNewLine)
        )?;
    }
    Ok(())
}

pub(crate) fn draw_screen(
    stdout: &mut std::io::Stdout,
    state: &crate::cockpit::core::store::UiState,
    is_osc7577_active: bool,
    size: (u16, u16),
    now_ms: u64,
) -> std::io::Result<()> {
    let (cols, rows) = size;
    let lines = build_screen(state, cols, rows, now_ms, is_osc7577_active);
    let width = usize::from(cols);
    let capacity = width
        .saturating_mul(usize::from(rows))
        .saturating_add(DRAW_BUF_SLACK);
    let mut buf: Vec<u8> = Vec::with_capacity(capacity);
    for row_idx in 0..rows {
        write_row(&mut buf, row_idx, lines.get(usize::from(row_idx)), width)?;
    }
    stdout.write_all(&buf)?;
    stdout.flush()
}
