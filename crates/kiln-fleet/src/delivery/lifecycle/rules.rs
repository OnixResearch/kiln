//! Pure dependency parsing, structural gate checks, iterative cycle detection, and UTC dates.

/// Pure parser combining `dependencies.json`, optional `metadata.json`, and
/// optional `proposal.md` YAML frontmatter `depends_on` entries.
#[must_use]
pub fn parse_dependencies(
    dependencies_json: Option<&str>,
    proposal_md: &str,
    metadata_json: Option<&str>,
) -> Vec<String> {
    let mut deps = std::collections::BTreeSet::new();
    for json_text in [dependencies_json, metadata_json].into_iter().flatten() {
        collect_json_dependencies(json_text, &mut deps);
    }
    for dep in parse_frontmatter_depends_on(proposal_md) {
        if deps.len() >= super::model::MAX_CAIRN_DEPS {
            break;
        }
        deps.insert(dep);
    }
    deps.into_iter()
        .take(super::model::MAX_CAIRN_DEPS)
        .collect()
}

fn collect_json_dependencies(json_text: &str, deps: &mut std::collections::BTreeSet<String>) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return;
    };
    let Some(items) = value
        .get("depends_on")
        .and_then(serde_json::Value::as_array)
        .or_else(|| value.as_array())
    else {
        return;
    };
    for item in items {
        if deps.len() >= super::model::MAX_CAIRN_DEPS {
            break;
        }
        if let Some(raw) = item.as_str()
            && let Ok(valid) = super::guards::validate_change_id(raw)
        {
            deps.insert(valid);
        }
    }
}

struct DepCollector {
    items: Vec<String>,
}

impl DepCollector {
    fn push_valid(&mut self, candidate: &str) {
        if self.items.len() < super::model::MAX_CAIRN_DEPS
            && let Ok(valid) = super::guards::validate_change_id(candidate)
        {
            self.items.push(valid);
        }
    }
}

fn parse_frontmatter_depends_on(proposal_md: &str) -> Vec<String> {
    let mut lines = proposal_md.lines();
    if lines.next().is_none_or(|line| line.trim() != "---") {
        return Vec::new();
    }
    let mut collector = DepCollector { items: Vec::new() };
    let mut is_in_depends_list = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || collector.items.len() >= super::model::MAX_CAIRN_DEPS {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("depends_on:") {
            is_in_depends_list = parse_depends_on_value(rest.trim(), &mut collector);
        } else if is_in_depends_list {
            is_in_depends_list = parse_depends_list_line(trimmed, &mut collector);
        }
    }
    collector.items
}

fn parse_depends_on_value(value: &str, collector: &mut DepCollector) -> bool {
    if let Some(inner) = value
        .strip_prefix('[')
        .and_then(|slice| slice.strip_suffix(']'))
    {
        for token in inner.split(',') {
            if collector.items.len() >= super::model::MAX_CAIRN_DEPS {
                break;
            }
            let clean = token.trim().trim_matches('"').trim_matches('\'');
            collector.push_valid(clean);
        }
        return false;
    }
    if value.is_empty() {
        return true;
    }
    let clean = value.trim_matches('"').trim_matches('\'');
    collector.push_valid(clean);
    false
}

fn parse_depends_list_line(trimmed: &str, collector: &mut DepCollector) -> bool {
    if let Some(item) = trimmed.strip_prefix('-') {
        let clean = item.trim().trim_matches('"').trim_matches('\'');
        collector.push_valid(clean);
        return true;
    }
    trimmed.is_empty()
}

pub(super) fn count_task_progress(items: &[super::model::TaskItem]) -> (u32, u32) {
    let mut completed = 0_u32;
    let mut total = 0_u32;
    for item in items {
        total = total.saturating_add(1);
        if item.done {
            completed = completed.saturating_add(1);
        }
    }
    (completed, total)
}

/// Pure structural + dependency-graph gate validator for a Cairn change.
#[must_use]
pub fn validate_change_gates(
    detail: &super::model::CairnChangeDetail,
    active_graph: &std::collections::BTreeMap<String, Vec<String>>,
    archived_ids: &std::collections::BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if detail.archived {
        errors.push("archived changes cannot pass active gates".to_owned());
    }
    if detail.proposal.trim().is_empty() {
        errors.push("proposal.md is missing or empty".to_owned());
    }
    if detail.design.trim().is_empty() {
        errors.push("design.md is missing or empty".to_owned());
    }
    if detail.tasks.trim().is_empty() {
        errors.push("tasks.md is missing or empty".to_owned());
    } else if detail.task_items.is_empty() {
        errors.push(
            "tasks.md must contain at least 1 checklist item (`- [ ]` or `- [x]`)".to_owned(),
        );
    }

    for dep in &detail.depends_on {
        if errors.len() >= super::model::MAX_VALIDATION_DIAGNOSTICS {
            break;
        }
        if dep == &detail.change_id {
            errors.push(format!("self-dependency on `{dep}` is forbidden"));
        } else if !active_graph.contains_key(dep) && !archived_ids.contains(dep) {
            errors.push(format!("depends_on target `{dep}` does not exist"));
        }
    }

    if has_dependency_cycle(active_graph, &detail.change_id) {
        errors.push(format!(
            "dependency cycle detected involving `{}`",
            detail.change_id
        ));
    }

    if detail.specs.is_empty() {
        warnings.push("no specs/*.md delta files found".to_owned());
    }

    let (task_done, task_total) = count_task_progress(&detail.task_items);
    if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total) {
        warnings.push(format!(
            "all {task_done}/{task_total} tasks are already complete — archive instead of promoting"
        ));
    }

    (errors, warnings)
}

/// Pure iterative DFS cycle check starting from `start` over `graph`.
#[must_use]
pub fn has_dependency_cycle(
    graph: &std::collections::BTreeMap<String, Vec<String>>,
    start: &str,
) -> bool {
    let mut visiting: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut visited: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut stack: Vec<(&str, usize)> = Vec::new();
    let max_stack = graph.len().saturating_add(2);

    visiting.insert(start);
    stack.push((start, 0));

    while let Some((node, next_index)) = stack.last_mut() {
        let current = *node;
        let neighbors = graph.get(current).map_or(&[][..], Vec::as_slice);
        if let Some(neighbor) = neighbors.get(*next_index) {
            *next_index = next_index.saturating_add(1);
            let target = neighbor.as_str();
            if visiting.contains(target) {
                return true;
            }
            if !visited.contains(target) && stack.len() < max_stack {
                visiting.insert(target);
                stack.push((target, 0));
            }
        } else {
            visiting.remove(current);
            visited.insert(current);
            stack.pop();
        }
    }
    false
}

/// Pure UTC `YYYY-MM-DD` formatter from epoch milliseconds (Howard Hinnant civil-from-days).
#[must_use]
pub fn format_archive_date_utc(now_ms: u64) -> String {
    let days = now_ms / super::model::MS_PER_DAY;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + u64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// Strip an optional `YYYY-MM-DD-` archive prefix to recover the `change_id`.
#[must_use]
pub fn strip_archive_date_prefix(dir_name: &str) -> &str {
    let bytes = dir_name.as_bytes();
    if bytes.len() > 11
        && bytes
            .get(0..4)
            .is_some_and(|slice| slice.iter().all(u8::is_ascii_digit))
        && bytes.get(4) == Some(&b'-')
        && bytes
            .get(5..7)
            .is_some_and(|slice| slice.iter().all(u8::is_ascii_digit))
        && bytes.get(7) == Some(&b'-')
        && bytes
            .get(8..10)
            .is_some_and(|slice| slice.iter().all(u8::is_ascii_digit))
        && bytes.get(10) == Some(&b'-')
    {
        dir_name.get(11..).unwrap_or(dir_name)
    } else {
        dir_name
    }
}
