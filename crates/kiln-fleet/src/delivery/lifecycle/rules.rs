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

/// Embedded canonical Cairn default policy JSON (from unified `vendor/cairn`)
/// used as a deterministic fallback whenever a repository checkout does not
/// carry its own `cairn-policy/generated/cairn-policy.json`.
pub const EMBEDDED_DEFAULT_CAIRN_POLICY_JSON: &str =
    include_str!("../../../../../vendor/cairn/cairn-policy/generated/cairn-policy.json");

/// Relative path where repositories ship their generated Cairn policy JSON.
pub const REPO_CAIRN_POLICY_REL_PATH: &str = "cairn-policy/generated/cairn-policy.json";

/// Maximum policy JSON file size admitted from a repository checkout (2 MiB).
const MAX_REPO_CAIRN_POLICY_BYTES: u64 = 2 * 1_024 * 1_024;

/// Parse the embedded canonical Cairn default policy via `cairn-core`.
///
/// # Errors
/// Returns an error if the vendored embedded policy fails `cairn-core` parsing.
pub fn parse_embedded_default_cairn_policy() -> Result<cairn_core::Policy, String> {
    cairn_core::parse_policy_json(EMBEDDED_DEFAULT_CAIRN_POLICY_JSON)
        .map_err(|err| format!("failed to parse embedded default cairn policy: {err}"))
}

/// Load the effective `cairn-core` policy for `checkout`: uses the repository's
/// `cairn-policy/generated/cairn-policy.json` when present (failing closed if
/// unreadable or malformed), or falls back to the embedded canonical Cairn
/// default policy when absent.
///
/// # Errors
/// Returns a diagnostic if a present repo policy is unsafe, oversized,
/// unreadable, or rejected by `cairn-core::parse_policy_json`.
pub fn load_effective_cairn_policy(
    checkout: &std::path::Path,
) -> Result<cairn_core::Policy, String> {
    let repo_policy_path = checkout.join(REPO_CAIRN_POLICY_REL_PATH);
    match std::fs::symlink_metadata(&repo_policy_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!(
                    "repository cairn policy `{}` must be a regular file",
                    repo_policy_path.display()
                ));
            }
            if meta.len() > MAX_REPO_CAIRN_POLICY_BYTES {
                return Err(format!(
                    "repository cairn policy `{}` exceeds {} bytes",
                    repo_policy_path.display(),
                    MAX_REPO_CAIRN_POLICY_BYTES
                ));
            }
            let raw = std::fs::read_to_string(&repo_policy_path).map_err(|err| {
                format!(
                    "failed to read repository cairn policy `{}`: {err}",
                    repo_policy_path.display()
                )
            })?;
            cairn_core::parse_policy_json(&raw).map_err(|err| {
                format!(
                    "repository cairn policy `{}` failed cairn-core validation: {err}",
                    repo_policy_path.display()
                )
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            parse_embedded_default_cairn_policy()
        }
        Err(err) => Err(format!(
            "failed to inspect repository cairn policy `{}`: {err}",
            repo_policy_path.display()
        )),
    }
}

/// Pure output from real `cairn-core` change gate validation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CairnCoreValidationOutcome {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub unresolved_external_deps: Vec<String>,
}

/// Build a canonical `cairn-core` [`cairn_core::ChangeStatus`] from a loaded
/// [`super::model::CairnChangeDetail`].
#[must_use]
pub fn detail_to_cairn_change_status(
    detail: &super::model::CairnChangeDetail,
) -> cairn_core::ChangeStatus {
    cairn_core::build_change_status(cairn_core::ChangeSource {
        name: detail.change_id.clone(),
        path: format!(".cairn/changes/{}", detail.change_id),
        has_proposal: !detail.proposal.trim().is_empty(),
        has_design: !detail.design.trim().is_empty(),
        has_tasks: !detail.tasks.trim().is_empty(),
        delta_specs: detail.specs.clone(),
        executable_contracts: Vec::new(),
        tasks_markdown: (!detail.tasks.trim().is_empty()).then(|| detail.tasks.clone()),
        metadata_json: detail.metadata_json.clone(),
    })
}

/// Real `cairn-core` structural, substance, metadata, task-marker, and
/// dependency-graph validator (including fail-closed `external_depends_on`
/// blocker enforcement).
#[must_use]
pub fn validate_change_with_cairn_core(
    detail: &super::model::CairnChangeDetail,
    active_details: &[super::model::CairnChangeDetail],
    active_graph: &std::collections::BTreeMap<String, Vec<String>>,
    archived_ids: &std::collections::BTreeSet<String>,
    resolved_external_deps: &std::collections::BTreeSet<String>,
    policy: &cairn_core::Policy,
) -> CairnCoreValidationOutcome {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut unresolved_external_deps = Vec::new();

    if detail.archived {
        errors.push("archived changes cannot pass active gates".to_owned());
        return CairnCoreValidationOutcome {
            errors,
            warnings,
            unresolved_external_deps,
        };
    }

    let target_status = detail_to_cairn_change_status(detail);

    // 1. Fail-closed metadata schema issues from `cairn-core` (e.g. unknown keys like `depend_on`).
    for issue in &target_status.metadata_issues {
        push_bounded_unique(&mut errors, issue.clone());
    }

    // 2. Full `cairn-core` change & dependency-graph validation over all active + archived changes.
    let mut statuses: Vec<cairn_core::ChangeStatus> =
        Vec::with_capacity(active_details.len().max(1));
    let mut saw_target = false;
    for active in active_details {
        if active.change_id == detail.change_id {
            statuses.push(target_status.clone());
            saw_target = true;
        } else {
            statuses.push(detail_to_cairn_change_status(active));
        }
    }
    if !saw_target {
        statuses.push(target_status.clone());
    }
    let archived_list: Vec<String> = archived_ids.iter().cloned().collect();
    let change_prefix = format!("{}:", detail.change_id);
    for issue in cairn_core::validate_changes_with_archives(&statuses, &archived_list, policy) {
        if issue.starts_with(&change_prefix) || issue.contains(&detail.change_id) {
            push_bounded_unique(&mut errors, issue);
        }
    }

    // 3. Real `cairn-core` lifecycle gate evaluation (`proposal.md`, `design.md`,
    //    `tasks.md` `[serial]`/`[parallel]` markers + `r[...]` links, and delta specs).
    let delta_specs: Vec<cairn_core::GateArtifact> = detail
        .delta_spec_docs
        .iter()
        .map(|(rel, markdown)| cairn_core::GateArtifact {
            path: format!(".cairn/changes/{}/{rel}", detail.change_id),
            markdown: markdown.clone(),
        })
        .collect();
    let gate_snapshot = cairn_core::GateSnapshot {
        change: target_status.clone(),
        proposal: (!detail.proposal.trim().is_empty()).then(|| cairn_core::GateArtifact {
            path: format!(".cairn/changes/{}/proposal.md", detail.change_id),
            markdown: detail.proposal.clone(),
        }),
        design: (!detail.design.trim().is_empty()).then(|| cairn_core::GateArtifact {
            path: format!(".cairn/changes/{}/design.md", detail.change_id),
            markdown: detail.design.clone(),
        }),
        tasks: (!detail.tasks.trim().is_empty()).then(|| cairn_core::GateArtifact {
            path: format!(".cairn/changes/{}/tasks.md", detail.change_id),
            markdown: detail.tasks.clone(),
        }),
        delta_specs,
    };
    let gate_report =
        cairn_core::evaluate_gate_snapshot(&gate_snapshot, cairn_core::GateStage::Tasks, policy);
    for issue in gate_report.issues {
        push_bounded_unique(&mut errors, issue.message);
    }

    // 4. Enforce `dependencies.json` + frontmatter + metadata dependency DAG invariants.
    for dep in &detail.depends_on {
        if dep == &detail.change_id {
            push_bounded_unique(
                &mut errors,
                format!("self-dependency on `{dep}` is forbidden"),
            );
        } else if !active_graph.contains_key(dep) && !archived_ids.contains(dep) {
            push_bounded_unique(
                &mut errors,
                format!("depends_on target `{dep}` does not exist"),
            );
        }
    }
    if has_dependency_cycle(active_graph, &detail.change_id) {
        push_bounded_unique(
            &mut errors,
            format!("dependency cycle detected involving `{}`", detail.change_id),
        );
    }

    // 5. Enforce `external_depends_on` blockers fail-closed.
    let mut external_deps: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for ext in &target_status.metadata.external_depends_on {
        external_deps.insert(ext.as_str());
    }
    for ext in &detail.external_depends_on {
        external_deps.insert(ext.as_str());
    }
    for ext_dep in external_deps {
        if !resolved_external_deps.contains(ext_dep) {
            unresolved_external_deps.push(ext_dep.to_owned());
            push_bounded_unique(
                &mut errors,
                format!(
                    "{}: external_depends_on blocker unresolved: `{ext_dep}`",
                    detail.change_id
                ),
            );
        }
    }

    let (task_done, task_total) = count_task_progress(&detail.task_items);
    if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total) {
        push_bounded_unique(
            &mut warnings,
            format!(
                "all {task_done}/{task_total} tasks are already complete — archive instead of promoting"
            ),
        );
    }

    CairnCoreValidationOutcome {
        errors,
        warnings,
        unresolved_external_deps,
    }
}

fn push_bounded_unique(list: &mut Vec<String>, message: String) {
    if list.len() < super::model::MAX_VALIDATION_DIAGNOSTICS && !list.contains(&message) {
        list.push(message);
    }
}

/// Pure structural + dependency-graph gate validator for a Cairn change, backed
/// by `cairn-core` and Cairn's embedded default policy.
#[must_use]
pub fn validate_change_gates(
    detail: &super::model::CairnChangeDetail,
    active_graph: &std::collections::BTreeMap<String, Vec<String>>,
    archived_ids: &std::collections::BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let policy = match parse_embedded_default_cairn_policy() {
        Ok(policy) => policy,
        Err(err) => return (vec![err], Vec::new()),
    };
    let resolved_external = std::collections::BTreeSet::new();
    let outcome = validate_change_with_cairn_core(
        detail,
        std::slice::from_ref(detail),
        active_graph,
        archived_ids,
        &resolved_external,
        &policy,
    );
    (outcome.errors, outcome.warnings)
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
