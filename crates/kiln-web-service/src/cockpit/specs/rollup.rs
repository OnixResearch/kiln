pub(super) struct OwnedCandidate {
    repository: String,
    change_id: String,
    is_archived: bool,
    task_done: u32,
    task_total: u32,
    depends_on: Vec<String>,
}

impl OwnedCandidate {
    pub(super) fn as_candidate(&self) -> kiln_core::fleet::cairn_dag::CairnLaunchCandidate<'_> {
        kiln_core::fleet::cairn_dag::CairnLaunchCandidate {
            repository: self.repository.as_str(),
            change_id: self.change_id.as_str(),
            archived: self.is_archived,
            task_done: self.task_done,
            task_total: self.task_total,
            depends_on: self.depends_on.as_slice(),
        }
    }
}

pub(super) fn build_cairn_candidates(
    all_changes: Option<&[serde_json::Value]>,
) -> Vec<OwnedCandidate> {
    let Some(changes) = all_changes else {
        return Vec::new();
    };
    changes
        .iter()
        .filter_map(|c| {
            let repo = c.get("repository").and_then(serde_json::Value::as_str)?;
            let cid = c.get("change_id").and_then(serde_json::Value::as_str)?;
            let is_archived = c
                .get("archived")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let task_done = match c.get("task_done").and_then(serde_json::Value::as_u64) {
                Some(raw) => u32::try_from(raw).ok()?,
                None => 0,
            };
            let task_total = match c.get("task_total").and_then(serde_json::Value::as_u64) {
                Some(raw) => u32::try_from(raw).ok()?,
                None => 0,
            };
            let depends_on: Vec<String> = c
                .get("depends_on")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(OwnedCandidate {
                repository: repo.to_owned(),
                change_id: cid.to_owned(),
                is_archived,
                task_done,
                task_total,
                depends_on,
            })
        })
        .collect()
}

pub(super) fn summarize_cairn_project(
    proj: &serde_json::Value,
    repository: &str,
    top_changes: Option<&[serde_json::Value]>,
) -> (u64, Option<u64>, Option<u64>, Option<u64>) {
    if let Some(direct) = summarize_direct_fields(proj) {
        return direct;
    }
    if let Some(all_changes) = top_changes
        && !repository.is_empty()
    {
        return summarize_from_changes(all_changes, repository);
    }
    (0, None, None, None)
}

type ProjectCounts = (u64, Option<u64>, Option<u64>, Option<u64>);

fn summarize_direct_fields(proj: &serde_json::Value) -> Option<ProjectCounts> {
    let direct_open = proj
        .get("open_changes")
        .or_else(|| proj.get("open_change_count"))
        .or_else(|| proj.get("active_changes"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            proj.get("changes")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|c| {
                            !c.get("archived")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false)
                        })
                        .count() as u64
                })
        });
    let direct_specs = proj
        .get("spec_count")
        .or_else(|| proj.get("specs_count"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            proj.get("specs").and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_array().map(|arr| arr.len() as u64))
            })
        });
    let direct_done = proj
        .get("tasks_done")
        .or_else(|| proj.get("task_done"))
        .and_then(serde_json::Value::as_u64);
    let direct_total = proj
        .get("tasks_total")
        .or_else(|| proj.get("task_total"))
        .and_then(serde_json::Value::as_u64);
    if direct_open.is_some() || direct_specs.is_some() || direct_total.is_some() {
        Some((
            direct_open.unwrap_or(0),
            direct_specs,
            direct_done,
            direct_total,
        ))
    } else {
        None
    }
}

fn summarize_from_changes(
    all_changes: &[serde_json::Value],
    repository: &str,
) -> (u64, Option<u64>, Option<u64>, Option<u64>) {
    let mut open = 0u64;
    let mut specs = 0u64;
    let mut done = 0u64;
    let mut total = 0u64;
    for ch in all_changes {
        let is_repo_match = ch
            .get("repository")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|r| r.eq_ignore_ascii_case(repository));
        if !is_repo_match {
            continue;
        }
        if ch
            .get("archived")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        open = open.saturating_add(1);
        if ch
            .get("has_proposal")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || ch
                .get("has_design")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        {
            specs = specs.saturating_add(1);
        }
        done = done.saturating_add(
            ch.get("task_done")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
        total = total.saturating_add(
            ch.get("task_total")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
    }
    (open, Some(specs), Some(done), Some(total))
}

pub(super) fn format_cairn_progress(
    spec_count: Option<u64>,
    tasks_done: Option<u64>,
    tasks_total: Option<u64>,
) -> String {
    let mut parts = Vec::new();
    if let Some(specs) = spec_count {
        parts.push(if specs == 1 {
            "1 spec".to_owned()
        } else {
            format!("{specs} specs")
        });
    }
    match (tasks_done, tasks_total) {
        (Some(done), Some(total)) => {
            if let Some(pct) = done.saturating_mul(100).checked_div(total) {
                parts.push(format!("{done}/{total} tasks ({pct}%)"));
            } else {
                parts.push(format!("{done}/{total} tasks"));
            }
        }
        (None, Some(total)) => {
            parts.push(format!("0/{total} tasks"));
        }
        (Some(_), None) | (None, None) => {}
    }
    if parts.is_empty() {
        "no tasks reported".to_owned()
    } else {
        parts.join(" · ")
    }
}
