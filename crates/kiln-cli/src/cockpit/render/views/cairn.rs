//! Cairn projects and open-changes tab body renderer.

const WIDE_BODY_MIN_COLS: usize = 110;
const MODE_COL_WIDTH: usize = 12;
const PERCENT_SCALE: u64 = 100;
const PROJ_WIDE: (usize, usize) = (22, 30);
const PROJ_STD: (usize, usize) = (16, 24);
const PROJ_NARROW: (usize, usize) = (13, 20);
const CHG_WIDE: (usize, usize, usize) = (26, 36, 7);
const CHG_STD: (usize, usize, usize) = (18, 22, 7);
const CHG_NARROW: (usize, usize, usize) = (13, 18, 6);

fn pad(raw: &str, cols: usize) -> String {
    crate::cockpit::core::text::pad_right_to_width(raw, cols)
}

fn plain(text: String, width: usize) -> super::super::frame::Line {
    super::super::frame::Line::plain(text, width)
}

const fn span(
    color: Option<crossterm::style::Color>,
    text: String,
) -> super::super::frame::StyledSpan {
    super::super::frame::StyledSpan { color, text }
}

fn banner_line(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
) -> super::super::frame::Line {
    let agent = state.cairn_agent_kind();
    let part = state
        .cairn_partition()
        .unwrap_or_else(|| "default".to_owned());
    let mode = match state.cairn_submode {
        crate::cockpit::core::model::CairnSubMode::Projects => "PROJECTS",
        crate::cockpit::core::model::CairnSubMode::Changes => "CHANGES",
    };
    let proj_n = state.extras.cairn_projects.len();
    let chg_n = state.extras.cairn_changes.len();
    let text = if width >= WIDE_BODY_MIN_COLS {
        format!(
            "  CAIRN [{mode}] · projects:{proj_n} changes:{chg_n} · agent:{agent} part:{part} · [v] view [a] agent [t] part [S] sync [D] dry-run [L] launch"
        )
    } else {
        format!("  CAIRN [{mode}] p:{proj_n} c:{chg_n} · {agent}/{part} · v/a/t S:sync D:dry L:run")
    };
    super::super::frame::Line::colored(crossterm::style::Color::Cyan, text, width)
}

const fn project_cols(width: usize) -> (usize, usize, bool) {
    let is_mode_shown = width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS;
    let (name_w, repo_w) = if width >= WIDE_BODY_MIN_COLS {
        PROJ_WIDE
    } else if is_mode_shown {
        PROJ_STD
    } else {
        PROJ_NARROW
    };
    (name_w, repo_w, is_mode_shown)
}

fn project_row(
    project: &crate::cockpit::core::model::CairnProjectRow,
    cols: (usize, usize, bool),
    width: usize,
    is_selected: bool,
) -> super::super::frame::Line {
    let (name_w, repo_w, is_mode_shown) = cols;
    let marker = if is_selected { ">" } else { " " };
    let color = if project.open_changes > 0 {
        crossterm::style::Color::Green
    } else {
        crossterm::style::Color::DarkGrey
    };
    let tasks = if project.tasks_total > 0 {
        let pct = project
            .tasks_done
            .saturating_mul(PERCENT_SCALE)
            .checked_div(project.tasks_total)
            .unwrap_or(0);
        if is_mode_shown {
            format!("{}/{} ({pct}%)", project.tasks_done, project.tasks_total)
        } else {
            format!("{}/{} {pct}%", project.tasks_done, project.tasks_total)
        }
    } else {
        "0/0".to_owned()
    };
    let name = pad(&project.name, name_w);
    let repo = pad(&project.repository, repo_w);
    let (lead, stats) = if is_mode_shown {
        let mode = pad(&project.mode, MODE_COL_WIDTH);
        (
            format!("{marker} {name}  {repo}  {mode}  "),
            format!("{:<5}  {tasks}", project.open_changes),
        )
    } else {
        (
            format!("{marker} {name}  {repo}  "),
            format!("{:<4}  {tasks}", project.open_changes),
        )
    };
    super::super::frame::fit_spans_to_width(vec![span(None, lead), span(Some(color), stats)], width)
}

fn build_projects(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    budget: usize,
) -> Vec<super::super::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget);
    let list = state.filtered_cairn_projects();
    let sel = state.selected();
    let pos_tag = super::super::frame::format_pos_tag(sel, list.len());
    let cols = project_cols(width);
    let (h_proj, h_repo) = (pad("PROJECT", cols.0), pad("REPOSITORY", cols.1));
    let header = if cols.2 {
        format!("  {h_proj}  {h_repo}  MODE          OPEN   TASKS  {pos_tag}")
    } else {
        format!("  {h_proj}  {h_repo}  OPEN  TASKS {pos_tag}")
    };
    lines.push(plain(header, width));
    let (start, end) =
        super::super::frame::viewport_slice(list.len(), sel, budget.saturating_sub(lines.len()));
    for (idx, project) in list.iter().enumerate().take(end).skip(start) {
        lines.push(project_row(project, cols, width, idx == sel));
    }
    if list.is_empty() && lines.len() < budget {
        lines.push(plain(
            "  (no enrolled Cairn projects — press S to sync or r to refresh)".to_owned(),
            width,
        ));
    }
    lines
}

const fn change_cols(width: usize) -> (usize, usize, usize, bool) {
    let is_standard = width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS;
    let (repo_w, cid_w, stage_w) = if width >= WIDE_BODY_MIN_COLS {
        CHG_WIDE
    } else if is_standard {
        CHG_STD
    } else {
        CHG_NARROW
    };
    (repo_w, cid_w, stage_w, is_standard)
}

fn change_row(
    change: &crate::cockpit::core::model::CairnChangeRow,
    cols: (usize, usize, usize, bool),
    width: usize,
    is_selected: bool,
) -> super::super::frame::Line {
    let (repo_w, cid_w, stage_w, is_standard) = cols;
    let marker = if is_selected { ">" } else { " " };
    let color = match change.stage.as_str() {
        "ready" | "verified" => crossterm::style::Color::Green,
        "blocked" | "failed" => crossterm::style::Color::Red,
        _ => crossterm::style::Color::Yellow,
    };
    let tasks = format!("{}/{}", change.task_done, change.task_total);
    let deps_n = change.depends_on.len();
    let tail = if is_standard {
        format!("{tasks:<7} {deps_n}")
    } else {
        format!("{tasks:<5} d:{deps_n}")
    };
    let lead = format!(
        "{marker} {}  {}  ",
        pad(&change.repository, repo_w),
        pad(&change.change_id, cid_w)
    );
    let stage = format!("{}  ", pad(&change.stage, stage_w));
    super::super::frame::fit_spans_to_width(
        vec![span(None, lead), span(Some(color), stage), span(None, tail)],
        width,
    )
}

fn build_changes(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    budget: usize,
) -> Vec<super::super::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget);
    let list = state.filtered_cairn_changes();
    let sel = state.selected();
    let pos_tag = super::super::frame::format_pos_tag(sel, list.len());
    let cols = change_cols(width);
    let (h_repo, h_cid) = (pad("REPOSITORY", cols.0), pad("CHANGE ID", cols.1));
    let header = if cols.3 {
        format!("  {h_repo}  {h_cid}  STAGE    TASKS   DEPS  {pos_tag}")
    } else {
        format!("  {h_repo}  {h_cid}  STAGE   TSK {pos_tag}")
    };
    lines.push(plain(header, width));
    let remaining = budget.saturating_sub(lines.len());
    let selected_summary = list
        .get(sel)
        .map(|chg| {
            let deps = if chg.depends_on.is_empty() {
                "none".to_owned()
            } else {
                chg.depends_on.join(", ")
            };
            format!("{} :: deps=[{deps}] :: {}", chg.change_id, chg.summary)
        })
        .filter(|text| !text.is_empty());
    let reserve = usize::from(selected_summary.is_some() && remaining >= 2);
    let (start, end) =
        super::super::frame::viewport_slice(list.len(), sel, remaining.saturating_sub(reserve));
    for (idx, change) in list.iter().enumerate().take(end).skip(start) {
        lines.push(change_row(change, cols, width, idx == sel));
    }
    if list.is_empty() && lines.len() < budget {
        lines.push(plain(
            "  (no matching open Cairn changes)".to_owned(),
            width,
        ));
    } else if let Some(summary) = selected_summary
        && lines.len() < budget
    {
        lines.push(super::super::frame::Line::colored(
            crossterm::style::Color::Cyan,
            format!(
                "  DETAIL: {}",
                crate::cockpit::core::text::clean_inline(&summary)
            ),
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
) -> Vec<super::super::frame::Line> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(banner_line(state, width));
    let remaining = body_budget.saturating_sub(lines.len());
    if remaining == 0 {
        return lines;
    }
    match state.cairn_submode {
        crate::cockpit::core::model::CairnSubMode::Projects => {
            lines.extend(build_projects(state, width, remaining));
        }
        crate::cockpit::core::model::CairnSubMode::Changes => {
            lines.extend(build_changes(state, width, remaining));
        }
    }
    lines
}
