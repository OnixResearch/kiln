//! Slurm cluster status, partitions, and active jobs tab body renderer.

const PART_NAME_STD: usize = 16;
const PART_STATE_STD: usize = 9;
const PART_NAME_NARROW: usize = 12;
const PART_STATE_NARROW: usize = 6;
const JOB_ID_STD: usize = 10;
const JOB_STATE_STD: usize = 9;
const JOB_PART_STD: usize = 12;
const JOB_USER_STD: usize = 10;
const JOB_ID_NARROW: usize = 6;
const JOB_STATE_NARROW: usize = 6;
const JOB_PART_NARROW: usize = 8;
const JOB_USER_NARROW: usize = 7;
const JOB_TIME_NARROW: usize = 5;

fn cluster_banner(
    status: &crate::cockpit::core::model::SlurmStatusRow,
    width: usize,
) -> crate::cockpit::render::frame::Line {
    let color = if status.is_configured && status.is_enabled {
        crossterm::style::Color::Green
    } else {
        crossterm::style::Color::Yellow
    };
    let configured_label = if status.is_configured {
        "CONFIGURED"
    } else {
        "UNCONFIGURED"
    };
    let enabled_label = if status.is_enabled {
        "ENABLED"
    } else {
        "DISABLED"
    };
    let default_part = if status.default_partition.is_empty() {
        "-"
    } else {
        status.default_partition.as_str()
    };
    crate::cockpit::render::frame::Line::colored(
        color,
        format!(
            "  SLURM: {} · {configured_label} · {enabled_label} · default={default_part} · active jobs {}/{}",
            status.cluster, status.active_jobs, status.max_in_flight,
        ),
        width,
    )
}

fn partition_row(
    part: &crate::cockpit::core::model::SlurmPartitionRow,
    width: usize,
    is_standard: bool,
) -> crate::cockpit::render::frame::Line {
    let st_color =
        if part.state.eq_ignore_ascii_case("up") || part.state.eq_ignore_ascii_case("idle") {
            crossterm::style::Color::Green
        } else {
            crossterm::style::Color::Yellow
        };
    let nodes = format!(
        "{}/{}/{}",
        part.nodes_idle, part.nodes_allocated, part.nodes_total
    );
    let (name_w, state_w, metrics) = if is_standard {
        let cpus = format!("{}/{} idle", part.cpus_idle, part.cpus_total);
        (
            PART_NAME_STD,
            PART_STATE_STD,
            format!(
                "{nodes:<23}  {cpus:<12}  {}/{}",
                part.gpus_idle, part.gpus_total
            ),
        )
    } else {
        let cpus = format!("{}/{}", part.cpus_idle, part.cpus_total);
        (
            PART_NAME_NARROW,
            PART_STATE_NARROW,
            format!(
                "{nodes:<8}  {cpus:<10}  {}/{}",
                part.gpus_idle, part.gpus_total
            ),
        )
    };
    crate::cockpit::render::frame::fit_spans_to_width(
        vec![
            crate::cockpit::render::frame::StyledSpan {
                color: None,
                text: format!(
                    "  {}  ",
                    crate::cockpit::core::text::pad_right_to_width(&part.name, name_w)
                ),
            },
            crate::cockpit::render::frame::StyledSpan {
                color: Some(st_color),
                text: format!(
                    "{}  ",
                    crate::cockpit::core::text::pad_right_to_width(&part.state, state_w)
                ),
            },
            crate::cockpit::render::frame::StyledSpan {
                color: None,
                text: metrics,
            },
        ],
        width,
    )
}

fn build_partitions(
    partitions: &[crate::cockpit::core::model::SlurmPartitionRow],
    width: usize,
    budget: usize,
    is_standard: bool,
) -> Vec<crate::cockpit::render::frame::Line> {
    if partitions.is_empty() || budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget.min(partitions.len().saturating_add(1)));
    let header = if is_standard {
        "  PARTITION         STATE      NODES (IDLE/ALLOC/TOT)   CPUS          GPUS"
    } else {
        "  PARTITION     STATE   NODES     CPUS        GPUS"
    };
    lines.push(crate::cockpit::render::frame::Line::plain(
        header.to_owned(),
        width,
    ));
    for part in partitions {
        if lines.len() >= budget {
            break;
        }
        lines.push(partition_row(part, width, is_standard));
    }
    lines
}

fn job_row(
    job: &crate::cockpit::core::model::SlurmJobRow,
    width: usize,
    is_standard: bool,
    is_selected: bool,
) -> crate::cockpit::render::frame::Line {
    let marker = if is_selected { ">" } else { " " };
    let text = if is_standard {
        format!(
            "{marker} {}  {}  {}  {}  {}/{}  {}",
            crate::cockpit::core::text::pad_right_to_width(&job.job_id, JOB_ID_STD),
            crate::cockpit::core::text::pad_right_to_width(&job.state, JOB_STATE_STD),
            crate::cockpit::core::text::pad_right_to_width(&job.partition, JOB_PART_STD),
            crate::cockpit::core::text::pad_right_to_width(&job.user, JOB_USER_STD),
            job.elapsed,
            job.time_limit,
            job.name,
        )
    } else {
        format!(
            "{marker} {}  {}  {}  {}  {}  {}",
            crate::cockpit::core::text::pad_right_to_width(&job.job_id, JOB_ID_NARROW),
            crate::cockpit::core::text::pad_right_to_width(&job.state, JOB_STATE_NARROW),
            crate::cockpit::core::text::pad_right_to_width(&job.partition, JOB_PART_NARROW),
            crate::cockpit::core::text::pad_right_to_width(&job.user, JOB_USER_NARROW),
            crate::cockpit::core::text::pad_right_to_width(&job.elapsed, JOB_TIME_NARROW),
            job.name,
        )
    };
    crate::cockpit::render::frame::Line::plain(text, width)
}

fn build_jobs(
    state: &crate::cockpit::core::store::UiState,
    width: usize,
    budget: usize,
    is_standard: bool,
) -> Vec<crate::cockpit::render::frame::Line> {
    if budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(budget);
    let jobs = state.filtered_slurm_jobs();
    let sel = state.selected();
    let pos_tag = crate::cockpit::render::frame::format_pos_tag(sel, jobs.len());
    let header = if is_standard {
        format!("  JOB ID      STATE      PARTITION     USER        ELAPSED/LIMIT  NAME  {pos_tag}")
    } else {
        format!("  JOB     STATE   PART      USER     TIME   NAME {pos_tag}")
    };
    lines.push(crate::cockpit::render::frame::Line::plain(header, width));
    let max_rows = budget.saturating_sub(lines.len());
    let (start, end) = crate::cockpit::render::frame::viewport_slice(jobs.len(), sel, max_rows);
    for (idx, job) in jobs.iter().enumerate().take(end).skip(start) {
        lines.push(job_row(job, width, is_standard, idx == sel));
    }
    if jobs.is_empty() && lines.len() < budget {
        lines.push(crate::cockpit::render::frame::Line::plain(
            "  (no active or recent Slurm jobs)".to_owned(),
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
    let Some(status) = &state.extras.slurm else {
        return vec![
            crate::cockpit::render::frame::Line::plain("  SLURM CLUSTER & QUEUE".to_owned(), width),
            crate::cockpit::render::frame::Line::plain(
                "  (Slurm cluster status unavailable)".to_owned(),
                width,
            ),
        ];
    };
    let mut lines = Vec::with_capacity(body_budget);
    lines.push(cluster_banner(status, width));
    if let Some(err) = &status.error
        && lines.len() < body_budget
    {
        lines.push(crate::cockpit::render::frame::Line::colored(
            crossterm::style::Color::Red,
            format!("  ERROR: {}", crate::cockpit::core::text::clean_inline(err)),
            width,
        ));
    }
    let is_standard = width >= crate::cockpit::core::text::STANDARD_BODY_MIN_COLS;
    let part_budget = body_budget.saturating_sub(lines.len());
    lines.extend(build_partitions(
        &status.partitions,
        width,
        part_budget,
        is_standard,
    ));
    if lines.len().saturating_add(2) <= body_budget {
        lines.push(crate::cockpit::render::frame::Line::empty());
    }
    let job_budget = body_budget.saturating_sub(lines.len());
    lines.extend(build_jobs(state, width, job_budget, is_standard));
    lines
}
