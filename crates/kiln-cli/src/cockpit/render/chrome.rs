//! Responsive header, tab strip, filter banner, status notice, and footer builders.

const MS_PER_SECOND: u64 = 1_000;
const HEADER_MAX_LINES: usize = 6;
const FOOTER_MAX_LINES: usize = 4;

fn clean(raw: &str) -> String {
    crate::cockpit::core::text::clean_inline(raw)
}

fn plain(text: String, width: usize) -> super::frame::Line {
    super::frame::Line::plain(text, width)
}

fn title_parts(
    state: &crate::cockpit::core::store::UiState,
    fresh_tag: &str,
    width: usize,
    is_osc7577_active: bool,
) -> (&'static str, String) {
    let dispatch = clean(&state.snapshot.dispatch_state).to_uppercase();
    let url = clean(&state.url);
    let head_rv = state.snapshot.head_rv;
    if width >= crate::cockpit::core::text::WIDE_HEADER_MIN_COLS {
        let osc = if is_osc7577_active {
            "SIGNED"
        } else {
            "STANDBY"
        };
        let detail = format!(
            "  {url}  |  DISPATCH: {dispatch}  |  RV:{head_rv}  |  {fresh_tag}  |  OSC7501:ON  OSC7577:{osc}"
        );
        ("KILN FACTORY STEERING COCKPIT", detail)
    } else if width >= crate::cockpit::core::text::MEDIUM_HEADER_MIN_COLS {
        (
            "KILN COCKPIT",
            format!("  {url} | DISPATCH: {dispatch} | RV:{head_rv} | {fresh_tag}"),
        )
    } else if width >= crate::cockpit::core::text::STANDARD_HEADER_MIN_COLS {
        (
            "KILN COCKPIT",
            format!(" | DISPATCH: {dispatch} | RV:{head_rv} | {fresh_tag} | {url}"),
        )
    } else {
        (
            "KILN",
            format!(" | DISPATCH: {dispatch} | RV:{head_rv} | {fresh_tag}"),
        )
    }
}

fn build_title_row(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    now_ms: u64,
    is_osc7577_active: bool,
) -> super::frame::Line {
    let age_secs = if state.snapshot.observed_at_ms > 0 {
        now_ms
            .saturating_sub(state.snapshot.observed_at_ms)
            .checked_div(MS_PER_SECOND)
            .unwrap_or(0)
    } else {
        0
    };
    let fresh_tag = if state.is_fresh(now_ms) {
        format!("FRESH {age_secs}s")
    } else {
        format!("STALE {age_secs}s")
    };
    let (title, detail) = title_parts(state, &fresh_tag, width, is_osc7577_active);
    let span = |color, text| super::frame::StyledSpan { color, text };
    let cyan = Some(crossterm::style::Color::Cyan);
    super::frame::fit_spans_to_width(
        vec![span(cyan, title.to_owned()), span(None, detail)],
        width,
    )
}

fn build_tab_row(state: &crate::cockpit::core::store::UiState, width: usize) -> super::frame::Line {
    let snap = &state.snapshot;
    let fin_n = snap
        .finalizers
        .iter()
        .filter(|f| f.phase != "terminal")
        .count();
    let active = state.view.as_str().to_uppercase();
    let (m_n, c_n, w_n, p_n) = (
        snap.machines.len(),
        snap.claims.len(),
        snap.work.len(),
        snap.panes.len(),
    );
    let (cp_n, cc_n) = (
        state.extras.cairn_projects.len(),
        state.extras.cairn_changes.len(),
    );
    let slurm_n = state.extras.slurm.as_ref().map_or(0, |st| st.active_jobs);
    let merge_n = state
        .extras
        .merge_queue
        .as_ref()
        .map_or(0, |mq| mq.entries.len());
    let ultra = format!("[1]M [2]C [3]W [4]P [5]R [6]S [7]Q [8]E | Active: {active}");
    let candidate = if width >= crate::cockpit::core::text::WIDE_TABS_MIN_COLS {
        format!(
            "[1]Machines({m_n}) [2]Claims({c_n}) [3]Work({w_n}) [4]Panes({p_n}) [5]Cairn({cp_n}/{cc_n}) [6]Slurm({slurm_n}) [7]Merge({merge_n}) [8]Egglog | Fin:{fin_n} | Active: {active}"
        )
    } else if width >= crate::cockpit::core::text::MEDIUM_TABS_MIN_COLS {
        format!(
            "[1]Mach({m_n}) [2]Clm({c_n}) [3]Wrk({w_n}) [4]Pane({p_n}) [5]Crn({cc_n}) [6]Slm({slurm_n}) [7]Mrg({merge_n}) [8]Egg | Active: {active}"
        )
    } else if width >= crate::cockpit::core::text::STANDARD_TABS_MIN_COLS {
        format!("[1]M [2]C [3]W [4]P [5]Cr [6]S [7]Mq [8]E | W:{w_n} Cr:{cc_n} | Active: {active}")
    } else {
        return plain(ultra, width);
    };
    let text = if crate::cockpit::core::text::display_width(&candidate) <= width {
        candidate
    } else {
        ultra
    };
    plain(text, width)
}

fn build_filter_row(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
) -> super::frame::Line {
    let prefix = "FILTER: /";
    let cursor = if state.is_editing_filter { "_" } else { "" };
    let avail = width
        .saturating_sub(prefix.len())
        .saturating_sub(cursor.len());
    let visible = if state.is_editing_filter {
        crate::cockpit::core::text::tail_to_width(&state.filter, avail)
    } else {
        crate::cockpit::core::text::truncate_to_width(&state.filter, avail)
    };
    super::frame::Line::colored(
        crossterm::style::Color::Yellow,
        format!("{prefix}{visible}{cursor}"),
        width,
    )
}

fn build_mantle_row(
    mantle: &kiln_ui_core::mantle_snapshot::MantleStatusSnapshot,
    width: usize,
) -> super::frame::Line {
    let color = if mantle.is_healthy() {
        crossterm::style::Color::Green
    } else if mantle.available {
        crossterm::style::Color::Yellow
    } else {
        crossterm::style::Color::Red
    };
    let compact = clean(&mantle.format_compact_status());
    let text = if width >= crate::cockpit::core::text::STANDARD_HEADER_MIN_COLS {
        let rc = if mantle.rust_cache_online { "ON" } else { "OFF" };
        format!("{compact} | RUST-CACHE:{rc}")
    } else {
        compact
    };
    super::frame::Line::colored(color, text, width)
}

#[must_use]
pub(crate) fn build_header(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    now_ms: u64,
    is_osc7577_active: bool,
) -> Vec<super::frame::Line> {
    let mut lines = Vec::with_capacity(HEADER_MAX_LINES);
    lines.push(build_title_row(state, width, now_ms, is_osc7577_active));
    lines.push(build_tab_row(state, width));
    if state.is_editing_filter || !state.filter.is_empty() {
        lines.push(build_filter_row(state, width));
    }
    if let Some(mantle) = &state.extras.mantle {
        lines.push(build_mantle_row(mantle, width));
    }
    lines.push(plain("-".repeat(width), width));
    if let Some(err) = &state.snapshot.error {
        lines.push(super::frame::Line::colored(
            crossterm::style::Color::Red,
            format!("COORDINATOR ERROR: {}", clean(err)),
            width,
        ));
    }
    lines
}

/// Format a status line while guaranteeing a trailing `[y/n]` confirmation prompt
/// is never truncated off the right edge on narrow terminals.
#[must_use]
pub(crate) fn format_status_notice(
    notice: &str,
    has_pending_confirm: bool,
    width: usize,
) -> String {
    let dwidth = crate::cockpit::core::text::display_width;
    let trunc = crate::cockpit::core::text::truncate_to_width;
    let sanitized = clean(notice);
    let full = format!("STATUS: {sanitized}");
    if !has_pending_confirm || dwidth(&full) <= width {
        return full;
    }
    let suffix = " [y/n]";
    let trimmed_body = sanitized
        .trim_end()
        .strip_suffix("[y/n]")
        .unwrap_or(&sanitized)
        .trim_end_matches([' ', '?']);
    let suffix_w = dwidth(suffix);
    if width <= suffix_w {
        return trunc(suffix.trim_start(), width);
    }
    let prefix = "STATUS: ";
    let fixed_w = dwidth(prefix).saturating_add(suffix_w).saturating_add(1);
    if width <= fixed_w {
        return format!(
            "{}{suffix}",
            trunc(trimmed_body, width.saturating_sub(suffix_w))
        );
    }
    format!(
        "{prefix}{}~{suffix}",
        trunc(trimmed_body, width.saturating_sub(fixed_w))
    )
}

fn build_help_lines(width: usize) -> Vec<super::frame::Line> {
    let rows: &[&str] = if width >= crate::cockpit::core::text::WIDE_HELP_MIN_COLS {
        &[
            "KEYS: 1-8/Tab views | / filter | j/k/PgUp/PgDn/g/G scroll | d/P host | p dispatch | R/x claim | Cairn: v/a/t/S/D/L | Merge: m/F | e/E egglog | q quit",
        ]
    } else if width >= crate::cockpit::core::text::STANDARD_HELP_MIN_COLS {
        &[
            "OPS: d/P host | p disp | R/x clm | Cairn: v/a/t/S/D/L | Merge: m/F | e/E egg",
            "KEYS: 1-8/Tab | / filter | j/k/PgUp/PgDn/g/G | r refresh | ? close | q quit",
        ]
    } else {
        &[
            "OPS: d/P host | p disp | R/x clm | v/a/t/S/D/L | m/F | e/E",
            "KEYS: 1-8/Tab | / filt | j/k/PgDn/G | r | ? close | q quit",
        ]
    };
    rows.iter()
        .map(|row| plain((*row).to_owned(), width))
        .collect()
}

fn build_hint_line(width: usize) -> super::frame::Line {
    let text = if width >= crate::cockpit::core::text::WIDE_FOOTER_MIN_COLS {
        "1-8/Tab views · / filter · j/k/PgUp/Dn/g/G scroll · Cairn: v/a/t/S/D/L · Merge: m/F · ? help · q quit"
    } else if width >= crate::cockpit::core::text::STANDARD_FOOTER_MIN_COLS {
        "1-8/Tab views · / filter · j/k/PgDn/G · r refresh · ? help · q quit"
    } else {
        "1-8/Tab · / filter · j/k/G · r refr · ? help · q quit"
    };
    plain(text.to_owned(), width)
}

#[must_use]
pub(crate) fn build_footer(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
) -> Vec<super::frame::Line> {
    let mut lines = Vec::with_capacity(FOOTER_MAX_LINES);
    lines.push(plain("-".repeat(width), width));
    if let Some(notice) = &state.notice {
        lines.push(super::frame::Line::colored(
            crossterm::style::Color::Yellow,
            format_status_notice(notice, state.pending.is_some(), width),
            width,
        ));
    }
    if state.is_help_visible {
        lines.extend(build_help_lines(width));
    } else {
        lines.push(build_hint_line(width));
    }
    lines
}
