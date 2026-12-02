//! Claims and work-queue tab body renderers with fair-share telemetry banner.

const EXTRA_WIDE_CLAIMS_MIN_COLS: usize = 140;
const WIDE_BODY_MIN_COLS: usize = 110;
const SCOPE_COL_XL: usize = 48;
const SCOPE_COL_WIDE: usize = 36;
const SCOPE_COL_STD: usize = 28;
const SCOPE_COL_NARROW: usize = 20;
const HOLDER_COL_WIDE: usize = 22;
const HOLDER_COL_STD: usize = 18;
const HOLDER_COL_NARROW: usize = 12;
const REPO_COL_WIDE: usize = 28;
const REPO_COL_STD: usize = 22;
const REPO_COL_NARROW: usize = 16;
const TOP_FAIRNESS_TENANTS: usize = 3;
const MIN_BUDGET_FOR_FAIRNESS: usize = 3;
const MAX_WORK_DETAIL_PARTS: usize = 4;

fn pad(raw: &str, cols: usize) -> String {
    crate::cockpit::core::text::pad_right_to_width(raw, cols)
}

fn clean(raw: &str) -> String {
    crate::cockpit::core::text::clean_inline(raw)
}

const fn claims_col_widths(width: usize) -> (usize, usize) {
    let scope_w = if width >= EXTRA_WIDE_CLAIMS_MIN_COLS {
        SCOPE_COL_XL
    } else if width >= WIDE_BODY_MIN_COLS {
        SCOPE_COL_WIDE
    } else if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        SCOPE_COL_STD
    } else {
        SCOPE_COL_NARROW
    };
    let holder_w = if width >= WIDE_BODY_MIN_COLS {
        HOLDER_COL_WIDE
    } else if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        HOLDER_COL_STD
    } else {
        HOLDER_COL_NARROW
    };
    (scope_w, holder_w)
}

#[must_use]
pub(crate) fn claims_body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<super::super::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let list = state.filtered_claims();
    let sel = state.selected();
    let pos_tag = super::super::frame::format_pos_tag(sel, list.len());
    let (scope_w, holder_w) = claims_col_widths(width);
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(super::super::frame::Line::plain(
        format!(
            "  FENCE  {}  {}  PURPOSE {pos_tag}",
            pad("SCOPE", scope_w),
            pad("HOLDER", holder_w),
        ),
        width,
    ));

    let (start, end) =
        super::super::frame::viewport_slice(list.len(), sel, body_budget.saturating_sub(1));
    for (idx, claim) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
        lines.push(super::super::frame::Line::plain(
            format!(
                "{marker} {:<5}  {}  {}  {}",
                claim.fence,
                pad(&claim.scope, scope_w),
                pad(&claim.holder, holder_w),
                clean(&claim.purpose),
            ),
            width,
        ));
    }
    if list.is_empty() && lines.len() < body_budget {
        lines.push(super::super::frame::Line::plain(
            "  (no matching fleet claims)".to_owned(),
            width,
        ));
    }
    lines
}

fn fairness_banner(
    fair: &crate::cockpit::core::model::FairnessSummaryRow,
    width: usize,
) -> super::super::frame::Line {
    let mut top_tenants: Vec<&crate::cockpit::core::model::FairnessTenantRow> =
        fair.tenants.iter().collect();
    top_tenants.sort_by(|left, right| {
        right
            .active_attempts
            .cmp(&left.active_attempts)
            .then_with(|| right.queued_work.cmp(&left.queued_work))
    });
    let top_txt = top_tenants
        .iter()
        .take(TOP_FAIRNESS_TENANTS)
        .map(|tenant| {
            format!(
                "{}({}/{} {}q)",
                tenant.tenant,
                tenant.active_attempts,
                tenant.max_active_attempts,
                tenant.queued_work
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    super::super::frame::Line::colored(
        crossterm::style::Color::Cyan,
        format!(
            "  FAIR-SHARE: slots {}/{} · {} tenants · {top_txt}",
            fair.active_attempts,
            fair.total_attempt_slots,
            fair.tenants.len()
        ),
        width,
    )
}

const fn work_repo_width(width: usize) -> usize {
    if width >= WIDE_BODY_MIN_COLS {
        REPO_COL_WIDE
    } else if width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS {
        REPO_COL_STD
    } else {
        REPO_COL_NARROW
    }
}

fn work_detail(
    item: &kiln_ui_core::fleet_snapshot::WorkSnapshot,
) -> (String, crossterm::style::Color) {
    let mut parts = Vec::with_capacity(MAX_WORK_DETAIL_PARTS);
    if !item.dispatch_target.is_empty() {
        parts.push(format!("target={}", clean(&item.dispatch_target)));
    }
    if !item.source_kind.is_empty() {
        parts.push(format!("source={}", clean(&item.source_kind)));
    }
    parts.push(format!("attempts={}", item.attempt_count));
    if let Some(reason) = item.deferral_reason.as_deref()
        && !reason.trim().is_empty()
    {
        parts.push(format!("deferred: {}", clean(reason)));
    }
    let color = if item.blocked || item.exhausted {
        crossterm::style::Color::Red
    } else if item.deferral_reason.is_some() {
        crossterm::style::Color::Yellow
    } else {
        crossterm::style::Color::Cyan
    };
    (parts.join(" · "), color)
}

const fn work_status_style(
    item: &kiln_ui_core::fleet_snapshot::WorkSnapshot,
) -> (&'static str, crossterm::style::Color) {
    if item.blocked {
        return ("BLOCKED", crossterm::style::Color::Red);
    }
    if item.exhausted {
        return ("EXHAUST", crossterm::style::Color::Red);
    }
    if item.deferral_reason.is_some() {
        return ("DEFERRED", crossterm::style::Color::Yellow);
    }
    if item.interactive {
        return ("INTERACT", crossterm::style::Color::Cyan);
    }
    ("READY", crossterm::style::Color::Green)
}

fn work_row(
    item: &kiln_ui_core::fleet_snapshot::WorkSnapshot,
    repo_w: usize,
    width: usize,
    is_selected: bool,
) -> super::super::frame::Line {
    let marker = if is_selected { ">" } else { " " };
    let (tag, color) = work_status_style(item);
    super::super::frame::fit_spans_to_width(
        vec![
            super::super::frame::StyledSpan {
                color: None,
                text: format!("{marker} p{:<2}  ", item.priority),
            },
            super::super::frame::StyledSpan {
                color: Some(color),
                text: format!("{tag:<8} "),
            },
            super::super::frame::StyledSpan {
                color: None,
                text: format!("{}  {}", pad(&item.repository, repo_w), clean(&item.title)),
            },
        ],
        width,
    )
}

#[must_use]
pub(crate) fn work_body(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    body_budget: usize,
) -> Vec<super::super::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(body_budget);
    if let Some(fair) = &state.extras.fairness
        && body_budget >= MIN_BUDGET_FOR_FAIRNESS
    {
        lines.push(fairness_banner(fair, width));
    }

    let list = state.filtered_work();
    let sel = state.selected();
    let pos_tag = super::super::frame::format_pos_tag(sel, list.len());
    let repo_w = work_repo_width(width);
    lines.push(super::super::frame::Line::plain(
        format!(
            "  PRI  STATUS   {}  TITLE  {pos_tag}",
            pad("REPOSITORY", repo_w)
        ),
        width,
    ));

    let remaining = body_budget.saturating_sub(lines.len());
    let selected_detail = list.get(sel).map(|item| work_detail(item));
    let reserve = usize::from(selected_detail.is_some() && remaining >= 2);
    let (start, end) =
        super::super::frame::viewport_slice(list.len(), sel, remaining.saturating_sub(reserve));
    for (idx, item) in list.iter().enumerate().take(end).skip(start) {
        lines.push(work_row(item, repo_w, width, idx == sel));
    }

    if list.is_empty() && lines.len() < body_budget {
        lines.push(super::super::frame::Line::plain(
            "  (no matching work items in queue)".to_owned(),
            width,
        ));
    } else if let Some((detail, color)) = selected_detail
        && lines.len() < body_budget
    {
        lines.push(super::super::frame::Line::colored(
            color,
            format!("  DETAIL: {detail}"),
            width,
        ));
    }
    lines
}
