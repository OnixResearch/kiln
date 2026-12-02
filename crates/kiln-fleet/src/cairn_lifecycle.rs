//! Full Cairn Lifecycle Management (`/v1/cairn/*`).
//!
//! Pure functional core for `change_id` / artifact validation, `.cairn/`
//! markdown & task checklist parsing, stage classification, acyclic dependency
//! graph checks, and structural gate validation, paired with a thin filesystem /
//! subprocess shell strictly confined to resolved enrolled project checkouts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::exec::Child;
use crate::projects::{ProjectRecord, validate_repo_name};

pub const MAX_CAIRN_CHANGE_ID_BYTES: usize = 96;
pub const MAX_CAIRN_ARTIFACT_BYTES: usize = 256 * 1_024;
pub const MAX_CAIRN_REQUEST_BYTES: usize = 16 * 1_024;
pub const MAX_CAIRN_DOMAIN_BYTES: usize = 96;
pub const MAX_CAIRN_SUMMARY_BYTES: usize = 200;
pub const MAX_CAIRN_CHANGES_SCAN: usize = 512;
pub const MAX_CAIRN_SPECS_SCAN: usize = 128;
pub const MAX_CAIRN_DEPS: usize = 64;
const CAIRN_EXEC_TIMEOUT_MS: u64 = 15_000;
const CAIRN_EXEC_MAX_OUTPUT_BYTES: usize = 256 * 1_024;
const MS_PER_DAY: u64 = 86_400_000;

/// Lifecycle stage of a Cairn change package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnStage {
    Proposal,
    Design,
    Tasks,
    Ready,
    Archived,
}

/// Editable markdown artifact inside a Cairn change directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnArtifactKind {
    Proposal,
    Design,
    Tasks,
}

impl CairnArtifactKind {
    /// Canonical relative filename inside `.cairn/changes/<change_id>/`.
    #[must_use]
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Proposal => "proposal.md",
            Self::Design => "design.md",
            Self::Tasks => "tasks.md",
        }
    }
}

/// Dependency mutation operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnDependAction {
    Add,
    Remove,
}

/// One parsed markdown checklist item from `tasks.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskItem {
    pub index: usize,
    pub done: bool,
    pub text: String,
}

/// Summary row returned by `GET /v1/cairn/changes` and mutation endpoints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CairnChangeSummary {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    pub archived: bool,
    pub has_proposal: bool,
    pub has_design: bool,
    pub has_tasks: bool,
    pub task_done: u32,
    pub task_total: u32,
    #[serde(default)]
    pub tasks_complete: bool,
    #[serde(default)]
    pub launchable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_block_reason: Option<String>,
    pub depends_on: Vec<String>,
    pub summary: String,
    pub updated_ms: u64,
}

/// Full change inspection payload returned by `GET /v1/cairn/detail`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CairnChangeDetail {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    pub archived: bool,
    #[serde(default)]
    pub tasks_complete: bool,
    pub proposal: String,
    pub design: String,
    pub tasks: String,
    pub task_items: Vec<TaskItem>,
    pub depends_on: Vec<String>,
    pub specs: Vec<String>,
    #[serde(default)]
    pub proposal_blake3: String,
    #[serde(default)]
    pub design_blake3: String,
    #[serde(default)]
    pub tasks_blake3: String,
    #[serde(default)]
    pub content_blake3: String,
}

/// Gate validation result returned by `POST /v1/cairn/validate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CairnValidationResult {
    pub repository: String,
    pub change_id: String,
    pub passed: bool,
    pub stage: CairnStage,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub task_done: u32,
    pub task_total: u32,
    #[serde(default)]
    pub tasks_complete: bool,
}

/// Typed failure returned by Cairn lifecycle operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CairnError {
    Invalid {
        code: &'static str,
        message: String,
    },
    Forbidden {
        code: &'static str,
        message: String,
    },
    NotFound {
        code: &'static str,
        message: String,
    },
    Conflict {
        code: &'static str,
        message: String,
    },
    CasConflict {
        code: &'static str,
        message: String,
        expected_blake3: String,
        current_blake3: String,
    },
    Internal {
        code: &'static str,
        message: String,
    },
}

impl CairnError {
    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code,
            message: message.into(),
        }
    }

    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
        }
    }

    fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self::Internal {
            code,
            message: message.into(),
        }
    }
}

/// Validate a Cairn `change_id`: `[a-z0-9][a-z0-9-]{0,95}`, no `/`, no `..`, no control chars.
///
/// # Errors
/// Returns a diagnostic when `raw` violates naming or length bounds.
pub fn validate_change_id(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_CAIRN_CHANGE_ID_BYTES {
        return Err(format!(
            "change_id must be 1..={MAX_CAIRN_CHANGE_ID_BYTES} bytes"
        ));
    }
    if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
        return Err("change_id must not contain path separators or `..`".to_owned());
    }
    let first_ok = raw
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let rest_ok = raw
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !first_ok || !rest_ok {
        return Err("change_id must match `[a-z0-9][a-z0-9-]{0,95}`".to_owned());
    }
    Ok(raw.to_owned())
}

/// Validate markdown artifact body content (bounded to 256 KiB and free of NUL).
///
/// # Errors
/// Returns a diagnostic when `content` exceeds [`MAX_CAIRN_ARTIFACT_BYTES`] or contains NUL.
pub fn validate_artifact_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_CAIRN_ARTIFACT_BYTES {
        return Err(format!(
            "artifact content exceeds {MAX_CAIRN_ARTIFACT_BYTES} bytes"
        ));
    }
    if content.contains('\0') {
        return Err("artifact content must not contain NUL bytes".to_owned());
    }
    Ok(())
}

/// Validate change request text for scaffolding.
///
/// # Errors
/// Returns a diagnostic when `request` is empty, oversized, or contains NUL/control bytes.
pub fn validate_change_request(request: &str) -> Result<String, String> {
    let trimmed = request.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CAIRN_REQUEST_BYTES {
        return Err(format!(
            "request must be non-empty and at most {MAX_CAIRN_REQUEST_BYTES} bytes"
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("request must not contain control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Validate an optional domain label for `cairn scaffold change`.
///
/// # Errors
/// Returns a diagnostic when `domain` is empty, oversized, or unsafe.
pub fn validate_domain(domain: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = domain else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CAIRN_DOMAIN_BYTES {
        return Err(format!("domain must be 1..={MAX_CAIRN_DOMAIN_BYTES} bytes"));
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || trimmed.contains("..")
    {
        return Err("domain must contain only `[A-Za-z0-9._-]` without `..`".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

/// Pure task checklist parser extracting markdown task lines (`- [x]`, `* [ ]`,
/// `+ [X]`, `1. [ ]`, `1) [x]`) from `tasks.md` while ignoring fenced code blocks.
#[must_use]
pub fn parse_task_items(markdown: &str) -> Vec<TaskItem> {
    let mut items = Vec::new();
    let mut active_fence: Option<(u8, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some((fence_byte, fence_len)) = detect_fence_marker(trimmed) {
            match active_fence {
                Some((open_byte, open_len)) if open_byte == fence_byte && fence_len >= open_len => {
                    active_fence = None;
                }
                None => {
                    active_fence = Some((fence_byte, fence_len));
                }
                _ => {}
            }
            continue;
        }
        if active_fence.is_some() {
            continue;
        }
        if let Some((done, text)) = parse_task_checkbox_line(trimmed) {
            let index = items.len();
            items.push(TaskItem { index, done, text });
        }
    }
    items
}

fn detect_fence_marker(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first).count();
    (len >= 3).then_some((first, len))
}

fn strip_list_marker(trimmed: &str) -> Option<&str> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if matches!(first, b'-' | b'*' | b'+') {
        let after = trimmed.get(1..)?;
        if after.starts_with(char::is_whitespace) {
            return Some(after.trim_start());
        }
        return None;
    }
    if first.is_ascii_digit() {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 6 {
            return None;
        }
        let delim = *bytes.get(digits)?;
        if delim == b'.' || delim == b')' {
            let after = trimmed.get(digits + 1..)?;
            if after.starts_with(char::is_whitespace) {
                return Some(after.trim_start());
            }
        }
    }
    None
}

fn parse_task_checkbox_line(trimmed: &str) -> Option<(bool, String)> {
    let after_marker = strip_list_marker(trimmed)?;
    let (done, rest) = if let Some(rest) = after_marker
        .strip_prefix("[x]")
        .or_else(|| after_marker.strip_prefix("[X]"))
    {
        (true, rest)
    } else {
        let rest = after_marker.strip_prefix("[ ]")?;
        (false, rest)
    };
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some((done, rest.trim().to_owned()))
    } else {
        None
    }
}

/// Pure stage classifier matching Cairn lifecycle progression.
#[must_use]
pub fn classify_stage(
    archived: bool,
    proposal: &str,
    design: &str,
    tasks: &str,
    task_total: u32,
) -> CairnStage {
    if archived {
        return CairnStage::Archived;
    }
    let has_proposal = !proposal.trim().is_empty();
    let has_design = !design.trim().is_empty();
    let has_tasks = !tasks.trim().is_empty();
    if has_proposal && has_design && has_tasks && task_total > 0 {
        CairnStage::Ready
    } else if has_tasks {
        CairnStage::Tasks
    } else if has_design {
        CairnStage::Design
    } else {
        CairnStage::Proposal
    }
}

/// Extract a bounded single-line summary from `proposal.md`.
#[must_use]
pub fn extract_summary(proposal: &str, fallback_change_id: &str) -> String {
    let mut lines = proposal.lines().peekable();
    // Skip optional YAML frontmatter block.
    if lines.peek().is_some_and(|line| line.trim() == "---") {
        let _ = lines.next();
        for line in &mut lines {
            if line.trim() == "---" {
                break;
            }
        }
    }
    let mut heading_fallback: Option<String> = None;
    for raw_line in lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            let clean = heading.trim_start_matches('#').trim();
            if !clean.is_empty() && heading_fallback.is_none() {
                heading_fallback = Some(clean.to_owned());
            }
            continue;
        }
        return truncate_summary(trimmed, fallback_change_id);
    }
    heading_fallback
        .map(|h| truncate_summary(&h, fallback_change_id))
        .unwrap_or_else(|| fallback_change_id.to_owned())
}

fn truncate_summary(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return fallback.to_owned();
    }
    if cleaned.len() <= MAX_CAIRN_SUMMARY_BYTES {
        return cleaned;
    }
    let mut end = MAX_CAIRN_SUMMARY_BYTES;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    cleaned.get(..end).unwrap_or(fallback).trim().to_owned()
}

/// Pure parser combining `dependencies.json`, optional `metadata.json`, and
/// optional `proposal.md` YAML frontmatter `depends_on` entries.
#[must_use]
pub fn parse_dependencies(
    dependencies_json: Option<&str>,
    proposal_md: &str,
    metadata_json: Option<&str>,
) -> Vec<String> {
    let mut deps = BTreeSet::new();
    for json_text in [dependencies_json, metadata_json].into_iter().flatten() {
        if let Ok(value) = serde_json::from_str::<Value>(json_text) {
            let array_opt = value
                .get("depends_on")
                .and_then(Value::as_array)
                .or_else(|| value.as_array());
            if let Some(items) = array_opt {
                for item in items {
                    if let Some(raw) = item.as_str()
                        && let Ok(valid) = validate_change_id(raw)
                    {
                        deps.insert(valid);
                    }
                }
            }
        }
    }
    for dep in parse_frontmatter_depends_on(proposal_md) {
        deps.insert(dep);
    }
    deps.into_iter().take(MAX_CAIRN_DEPS).collect()
}

fn parse_frontmatter_depends_on(proposal_md: &str) -> Vec<String> {
    let mut lines = proposal_md.lines();
    if lines.next().is_none_or(|line| line.trim() != "---") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut in_depends_list = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("depends_on:") {
            let value = rest.trim();
            if let Some(inner) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                for token in inner.split(',') {
                    let clean = token.trim().trim_matches('"').trim_matches('\'');
                    if let Ok(valid) = validate_change_id(clean) {
                        out.push(valid);
                    }
                }
                in_depends_list = false;
            } else if value.is_empty() {
                in_depends_list = true;
            } else {
                let clean = value.trim_matches('"').trim_matches('\'');
                if let Ok(valid) = validate_change_id(clean) {
                    out.push(valid);
                }
                in_depends_list = false;
            }
        } else if in_depends_list {
            if let Some(item) = trimmed.strip_prefix('-') {
                let clean = item.trim().trim_matches('"').trim_matches('\'');
                if let Ok(valid) = validate_change_id(clean) {
                    out.push(valid);
                }
            } else if !trimmed.is_empty() {
                in_depends_list = false;
            }
        }
    }
    out
}

/// Pure structural + dependency-graph gate validator for a Cairn change.
#[must_use]
pub fn validate_change_gates(
    detail: &CairnChangeDetail,
    active_graph: &BTreeMap<String, Vec<String>>,
    archived_ids: &BTreeSet<String>,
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

    let task_total = u32::try_from(detail.task_items.len()).unwrap_or(u32::MAX);
    let task_done = u32::try_from(detail.task_items.iter().filter(|item| item.done).count())
        .unwrap_or(u32::MAX);
    if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total) {
        warnings.push(format!(
            "all {task_done}/{task_total} tasks are already complete — archive instead of promoting"
        ));
    }

    (errors, warnings)
}

/// Pure DFS cycle check starting from `start` over `graph`.
#[must_use]
pub fn has_dependency_cycle(graph: &BTreeMap<String, Vec<String>>, start: &str) -> bool {
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    dfs_cycle(graph, start, &mut visiting, &mut visited)
}

fn dfs_cycle(
    graph: &BTreeMap<String, Vec<String>>,
    node: &str,
    visiting: &mut BTreeSet<String>,
    visited: &mut BTreeSet<String>,
) -> bool {
    if visited.contains(node) {
        return false;
    }
    if !visiting.insert(node.to_owned()) {
        return true;
    }
    if let Some(neighbors) = graph.get(node) {
        for next in neighbors {
            if dfs_cycle(graph, next, visiting, visited) {
                return true;
            }
        }
    }
    visiting.remove(node);
    visited.insert(node.to_owned());
    false
}

/// Pure UTC `YYYY-MM-DD` formatter from epoch milliseconds (Howard Hinnant civil-from-days).
#[must_use]
pub fn format_archive_date_utc(now_ms: u64) -> String {
    let days = i64::try_from(now_ms / MS_PER_DAY).unwrap_or(0);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// Strip an optional `YYYY-MM-DD-` archive prefix to recover the `change_id`.
#[must_use]
pub fn strip_archive_date_prefix(dir_name: &str) -> &str {
    let bytes = dir_name.as_bytes();
    if bytes.len() > 11
        && bytes
            .get(0..4)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && bytes.get(4) == Some(&b'-')
        && bytes
            .get(5..7)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && bytes.get(7) == Some(&b'-')
        && bytes
            .get(8..10)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && bytes.get(10) == Some(&b'-')
    {
        dir_name.get(11..).unwrap_or(dir_name)
    } else {
        dir_name
    }
}

/// Deterministic native scaffold template for `proposal.md`.
#[must_use]
pub fn render_native_proposal(change_id: &str, request: &str, domain: Option<&str>) -> String {
    match domain {
        Some(domain) => {
            format!("---\ndomain: {domain}\n---\n\n# Proposal: {change_id}\n\n## Why\n{request}\n")
        }
        None => format!("# Proposal: {change_id}\n\n## Why\n{request}\n"),
    }
}

fn require_checkout(project: &ProjectRecord) -> Result<&Path, CairnError> {
    let Some(checkout) = project.checkout.as_deref() else {
        return Err(CairnError::invalid(
            "cairn_checkout_missing",
            format!(
                "project `{}` has no configured local checkout path",
                project.repository
            ),
        ));
    };
    let meta = fs::symlink_metadata(checkout).map_err(|err| {
        CairnError::invalid(
            "cairn_checkout_unavailable",
            format!(
                "checkout `{}` for `{}` is unavailable: {err}",
                checkout.display(),
                project.repository
            ),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(CairnError::invalid(
            "cairn_checkout_unavailable",
            format!(
                "checkout `{}` for `{}` must be a plain directory",
                checkout.display(),
                project.repository
            ),
        ));
    }
    Ok(checkout)
}

fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

fn read_optional_bounded(path: &Path) -> Result<Option<String>, CairnError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(CairnError::invalid(
                    "cairn_unsafe_file",
                    format!("cairn artifact `{}` must be a regular file", path.display()),
                ));
            }
            if meta.len() > u64::try_from(MAX_CAIRN_ARTIFACT_BYTES).unwrap_or(u64::MAX) {
                return Err(CairnError::invalid(
                    "cairn_artifact_oversized",
                    format!(
                        "cairn artifact `{}` exceeds {MAX_CAIRN_ARTIFACT_BYTES} bytes",
                        path.display()
                    ),
                ));
            }
            let text = fs::read_to_string(path).map_err(|err| {
                CairnError::internal(
                    "cairn_read_failed",
                    format!("cannot read `{}`: {err}", path.display()),
                )
            })?;
            Ok(Some(text))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CairnError::internal(
            "cairn_read_failed",
            format!("cannot inspect `{}`: {err}", path.display()),
        )),
    }
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}

fn collect_specs(change_dir: &Path) -> Vec<String> {
    let specs_dir = change_dir.join("specs");
    if !is_plain_dir(&specs_dir) {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_specs_recursive(&specs_dir, &specs_dir, &mut out);
    out.sort();
    out.truncate(MAX_CAIRN_SPECS_SCAN);
    out
}

fn collect_specs_recursive(root: &Path, current: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_CAIRN_SPECS_SCAN {
        return;
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|v| v.path())).collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_CAIRN_SPECS_SCAN {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_specs_recursive(root, &path, out);
        } else if meta.is_file()
            && path.extension().is_some_and(|ext| ext == "md")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(format!("specs/{}", rel.to_string_lossy()));
        }
    }
}

fn read_change_summary(
    repository: &str,
    change_id: &str,
    dir: &Path,
    archived: bool,
) -> Result<CairnChangeSummary, CairnError> {
    let proposal_path = dir.join("proposal.md");
    let design_path = dir.join("design.md");
    let tasks_path = dir.join("tasks.md");
    let deps_path = dir.join("dependencies.json");
    let metadata_path = dir.join("metadata.json");

    let proposal = read_optional_bounded(&proposal_path)?.unwrap_or_default();
    let design = read_optional_bounded(&design_path)?.unwrap_or_default();
    let tasks = read_optional_bounded(&tasks_path)?.unwrap_or_default();
    let deps_raw = read_optional_bounded(&deps_path)?;
    let meta_raw = read_optional_bounded(&metadata_path)?;

    let task_items = parse_task_items(&tasks);
    let task_total = u32::try_from(task_items.len()).unwrap_or(u32::MAX);
    let task_done =
        u32::try_from(task_items.iter().filter(|item| item.done).count()).unwrap_or(u32::MAX);
    let stage = classify_stage(archived, &proposal, &design, &tasks, task_total);
    let depends_on = parse_dependencies(deps_raw.as_deref(), &proposal, meta_raw.as_deref());
    let summary_text = extract_summary(&proposal, change_id);

    let updated_ms = [
        file_mtime_ms(dir),
        file_mtime_ms(&proposal_path),
        file_mtime_ms(&design_path),
        file_mtime_ms(&tasks_path),
        file_mtime_ms(&deps_path),
    ]
    .into_iter()
    .max()
    .unwrap_or(0);

    let tasks_complete =
        kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total);
    let (launchable, launch_block_reason) = if archived {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::RootArchived
                .block_reason()
                .map(str::to_owned),
        )
    } else if tasks_complete {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::AllTasksCompleted {
                active_nodes: 1,
            }
            .block_reason()
            .map(str::to_owned),
        )
    } else {
        (true, None)
    };

    Ok(CairnChangeSummary {
        repository: repository.to_owned(),
        change_id: change_id.to_owned(),
        stage,
        archived,
        has_proposal: !proposal.trim().is_empty(),
        has_design: !design.trim().is_empty(),
        has_tasks: !tasks.trim().is_empty(),
        task_done,
        task_total,
        tasks_complete,
        launchable,
        launch_block_reason,
        depends_on,
        summary: summary_text,
        updated_ms,
    })
}

fn read_change_dir(
    repository: &str,
    change_id: &str,
    dir: &Path,
    archived: bool,
) -> Result<(CairnChangeSummary, CairnChangeDetail), CairnError> {
    let proposal_path = dir.join("proposal.md");
    let design_path = dir.join("design.md");
    let tasks_path = dir.join("tasks.md");
    let deps_path = dir.join("dependencies.json");
    let metadata_path = dir.join("metadata.json");

    let proposal = read_optional_bounded(&proposal_path)?.unwrap_or_default();
    let design = read_optional_bounded(&design_path)?.unwrap_or_default();
    let tasks = read_optional_bounded(&tasks_path)?.unwrap_or_default();
    let deps_raw = read_optional_bounded(&deps_path)?;
    let meta_raw = read_optional_bounded(&metadata_path)?;

    let task_items = parse_task_items(&tasks);
    let task_total = u32::try_from(task_items.len()).unwrap_or(u32::MAX);
    let task_done =
        u32::try_from(task_items.iter().filter(|item| item.done).count()).unwrap_or(u32::MAX);
    let stage = classify_stage(archived, &proposal, &design, &tasks, task_total);
    let depends_on = parse_dependencies(deps_raw.as_deref(), &proposal, meta_raw.as_deref());
    let specs = collect_specs(dir);
    let summary_text = extract_summary(&proposal, change_id);
    let tasks_complete =
        kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total);
    let (launchable, launch_block_reason) = if archived {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::RootArchived
                .block_reason()
                .map(str::to_owned),
        )
    } else if tasks_complete {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::AllTasksCompleted {
                active_nodes: 1,
            }
            .block_reason()
            .map(str::to_owned),
        )
    } else {
        (true, None)
    };

    let updated_ms = [
        file_mtime_ms(dir),
        file_mtime_ms(&proposal_path),
        file_mtime_ms(&design_path),
        file_mtime_ms(&tasks_path),
        file_mtime_ms(&deps_path),
    ]
    .into_iter()
    .max()
    .unwrap_or(0);

    let summary = CairnChangeSummary {
        repository: repository.to_owned(),
        change_id: change_id.to_owned(),
        stage,
        archived,
        has_proposal: !proposal.trim().is_empty(),
        has_design: !design.trim().is_empty(),
        has_tasks: !tasks.trim().is_empty(),
        task_done,
        task_total,
        tasks_complete,
        launchable,
        launch_block_reason,
        depends_on: depends_on.clone(),
        summary: summary_text,
        updated_ms,
    };

    let proposal_blake3 = blake3::hash(proposal.as_bytes()).to_hex().to_string();
    let design_blake3 = blake3::hash(design.as_bytes()).to_hex().to_string();
    let tasks_blake3 = blake3::hash(tasks.as_bytes()).to_hex().to_string();
    let mut combined = blake3::Hasher::new();
    combined.update(proposal_blake3.as_bytes());
    combined.update(b"\n");
    combined.update(design_blake3.as_bytes());
    combined.update(b"\n");
    combined.update(tasks_blake3.as_bytes());
    let content_blake3 = combined.finalize().to_hex().to_string();

    let detail = CairnChangeDetail {
        repository: repository.to_owned(),
        change_id: change_id.to_owned(),
        stage,
        archived,
        tasks_complete,
        proposal,
        design,
        tasks,
        task_items,
        depends_on,
        specs,
        proposal_blake3,
        design_blake3,
        tasks_blake3,
        content_blake3,
    };

    Ok((summary, detail))
}

fn populate_repo_launchability(repository: &str, items: &mut [CairnChangeSummary]) {
    let verdicts: Vec<(bool, Option<String>)> = {
        let candidates: Vec<kiln_fleet_core::cairn_dag::CairnLaunchCandidate<'_>> = items
            .iter()
            .map(|c| kiln_fleet_core::cairn_dag::CairnLaunchCandidate {
                repository: c.repository.as_str(),
                change_id: c.change_id.as_str(),
                archived: c.archived,
                task_done: c.task_done,
                task_total: c.task_total,
                depends_on: c.depends_on.as_slice(),
            })
            .collect();
        items
            .iter()
            .map(|c| {
                let verdict = kiln_fleet_core::cairn_dag::evaluate_cairn_dag_launchability(
                    &candidates,
                    repository,
                    Some(c.change_id.as_str()),
                );
                (
                    verdict.is_launchable(),
                    verdict.block_reason().map(str::to_owned),
                )
            })
            .collect()
    };
    for (item, (launchable, reason)) in items.iter_mut().zip(verdicts) {
        item.launchable = launchable;
        item.launch_block_reason = reason;
    }
}

fn scan_repo_change_summaries(
    project: &ProjectRecord,
    include_archived: bool,
) -> Result<Vec<CairnChangeSummary>, CairnError> {
    let checkout = require_checkout(project)?;
    let cairn_root = checkout.join(".cairn");
    if !is_plain_dir(&cairn_root) {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let changes_dir = cairn_root.join("changes");
    if is_plain_dir(&changes_dir) {
        collect_dir_change_summaries(&project.repository, &changes_dir, false, &mut out)?;
    }
    if include_archived {
        let archive_dir = cairn_root.join("archive");
        if is_plain_dir(&archive_dir) {
            collect_dir_change_summaries(&project.repository, &archive_dir, true, &mut out)?;
        }
    }
    out.sort_by(|a, b| {
        a.archived
            .cmp(&b.archived)
            .then_with(|| a.change_id.cmp(&b.change_id))
    });
    populate_repo_launchability(&project.repository, &mut out);
    Ok(out)
}

fn collect_dir_change_summaries(
    repository: &str,
    parent: &Path,
    archived: bool,
    out: &mut Vec<CairnChangeSummary>,
) -> Result<(), CairnError> {
    let entries = fs::read_dir(parent).map_err(|err| {
        CairnError::internal(
            "cairn_scan_failed",
            format!("cannot read `{}`: {err}", parent.display()),
        )
    })?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|v| v.path())).collect();
    dirs.sort();
    for path in dirs.into_iter().take(MAX_CAIRN_CHANGES_SCAN) {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let raw_id = if archived {
            strip_archive_date_prefix(name)
        } else {
            name
        };
        let Ok(change_id) = validate_change_id(raw_id) else {
            continue;
        };
        if let Ok(summary) = read_change_summary(repository, &change_id, &path, archived) {
            out.push(summary);
        }
    }
    Ok(())
}

fn scan_repo_changes(
    project: &ProjectRecord,
    include_archived: bool,
) -> Result<Vec<(CairnChangeSummary, CairnChangeDetail)>, CairnError> {
    let checkout = require_checkout(project)?;
    let cairn_root = checkout.join(".cairn");
    if !is_plain_dir(&cairn_root) {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let changes_dir = cairn_root.join("changes");
    if is_plain_dir(&changes_dir) {
        collect_dir_changes(&project.repository, &changes_dir, false, &mut out)?;
    }
    if include_archived {
        let archive_dir = cairn_root.join("archive");
        if is_plain_dir(&archive_dir) {
            collect_dir_changes(&project.repository, &archive_dir, true, &mut out)?;
        }
    }
    out.sort_by(|a, b| {
        a.0.archived
            .cmp(&b.0.archived)
            .then_with(|| a.0.change_id.cmp(&b.0.change_id))
    });
    Ok(out)
}

fn collect_dir_changes(
    repository: &str,
    parent: &Path,
    archived: bool,
    out: &mut Vec<(CairnChangeSummary, CairnChangeDetail)>,
) -> Result<(), CairnError> {
    let entries = fs::read_dir(parent).map_err(|err| {
        CairnError::internal(
            "cairn_scan_failed",
            format!("cannot read `{}`: {err}", parent.display()),
        )
    })?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|v| v.path())).collect();
    dirs.sort();
    for path in dirs.into_iter().take(MAX_CAIRN_CHANGES_SCAN) {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let raw_id = if archived {
            strip_archive_date_prefix(name)
        } else {
            name
        };
        let Ok(change_id) = validate_change_id(raw_id) else {
            continue;
        };
        if let Ok(parsed) = read_change_dir(repository, &change_id, &path, archived) {
            out.push(parsed);
        }
    }
    Ok(())
}

fn resolve_change_dir(
    checkout: &Path,
    change_id: &str,
    archived: bool,
) -> Result<PathBuf, CairnError> {
    let cairn_root = checkout.join(".cairn");
    if !archived {
        let dir = cairn_root.join("changes").join(change_id);
        if is_plain_dir(&dir) {
            return Ok(dir);
        }
        return Err(CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    }

    let archive_root = cairn_root.join("archive");
    if !is_plain_dir(&archive_root) {
        return Err(CairnError::not_found(
            "cairn_change_unknown",
            format!("archived cairn change `{change_id}` was not found"),
        ));
    }
    let exact = archive_root.join(change_id);
    if is_plain_dir(&exact) {
        return Ok(exact);
    }
    if let Ok(entries) = fs::read_dir(&archive_root) {
        let mut matches: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|v| v.path()))
            .filter(|path| {
                is_plain_dir(path)
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| strip_archive_date_prefix(name) == change_id)
            })
            .collect();
        matches.sort();
        if let Some(latest) = matches.pop() {
            return Ok(latest);
        }
    }
    Err(CairnError::not_found(
        "cairn_change_unknown",
        format!("archived cairn change `{change_id}` was not found"),
    ))
}

fn find_existing_archived_dir(checkout: &Path, change_id: &str) -> Option<String> {
    let archive_root = checkout.join(".cairn").join("archive");
    let entries = fs::read_dir(archive_root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if is_plain_dir(&path)
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name == change_id || strip_archive_date_prefix(name) == change_id)
        {
            return Some(name.to_owned());
        }
    }
    None
}

fn map_io_write_error(
    fallback_code: &'static str,
    context: String,
    err: &std::io::Error,
) -> CairnError {
    if matches!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    ) {
        CairnError::forbidden(
            "cairn_checkout_readonly",
            format!("{context}: checkout is read-only or not writable ({err})"),
        )
    } else {
        CairnError::internal(fallback_code, format!("{context}: {err}"))
    }
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), CairnError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(CairnError::invalid(
            "cairn_unsafe_file",
            format!("refusing to overwrite symlink `{}`", path.display()),
        ));
    }
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|err| {
        map_io_write_error(
            "cairn_write_failed",
            format!("cannot create directory `{}`", parent.display()),
            &err,
        )
    })?;
    let leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CairnError::invalid("cairn_unsafe_file", "invalid target filename"))?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&temp_path);

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            map_io_write_error(
                "cairn_write_failed",
                format!("cannot stage `{}`", temp_path.display()),
                &err,
            )
        })?;
    let res = (|| -> Result<(), std::io::Error> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = res {
        let _ = fs::remove_file(&temp_path);
        return Err(map_io_write_error(
            "cairn_write_failed",
            format!("cannot write `{}`", path.display()),
            &err,
        ));
    }
    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(map_io_write_error(
            "cairn_write_failed",
            format!("cannot rename `{}`", path.display()),
            &err,
        ));
    }
    Ok(())
}

/// List Cairn changes across enrolled projects (or one filtered repository).
///
/// # Errors
/// Returns `Invalid` for a malformed repository filter, or `NotFound` if the
/// requested repository is not enrolled.
pub fn list_changes(
    projects: &[ProjectRecord],
    filter_repo: Option<&str>,
    include_archived: bool,
) -> Result<(Vec<CairnChangeSummary>, Vec<String>), CairnError> {
    let mut changes = Vec::new();
    let mut repositories = Vec::new();

    if let Some(raw_repo) = filter_repo {
        let canonical = validate_repo_name(raw_repo)
            .map_err(|msg| CairnError::invalid("cairn_repository_invalid", msg))?;
        let Some(project) = projects.iter().find(|p| p.repository == canonical) else {
            return Err(CairnError::not_found(
                "cairn_repository_unknown",
                format!("project `{canonical}` is not enrolled"),
            ));
        };
        repositories.push(project.repository.clone());
        changes.extend(scan_repo_change_summaries(project, include_archived)?);
    } else {
        for project in projects {
            if project.checkout.is_none() {
                continue;
            }
            if let Ok(items) = scan_repo_change_summaries(project, include_archived) {
                repositories.push(project.repository.clone());
                changes.extend(items);
            }
        }
    }

    changes.sort_by(|a, b| {
        a.repository
            .cmp(&b.repository)
            .then_with(|| a.archived.cmp(&b.archived))
            .then_with(|| a.change_id.cmp(&b.change_id))
    });

    Ok((changes, repositories))
}

/// Inspect one Cairn change in detail (`proposal.md`, `design.md`, `tasks.md`,
/// parsed task checklist, dependencies, and specs).
///
/// # Errors
/// Returns `Invalid` for bad inputs or unsafe paths, `NotFound` when missing.
pub fn get_detail(
    project: &ProjectRecord,
    raw_change_id: &str,
    archived: bool,
) -> Result<CairnChangeDetail, CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = require_checkout(project)?;
    let dir = resolve_change_dir(checkout, &change_id, archived)?;
    let (_, detail) = read_change_dir(&project.repository, &change_id, &dir, archived)?;
    Ok(detail)
}

/// Scaffold a new Cairn change under `<checkout>/.cairn/changes/<change_id>/`.
///
/// Uses `cairn_executable` (`cairn scaffold change ...`) when configured, or
/// deterministic native scaffolding otherwise.
///
/// # Errors
/// Returns `Invalid` for bad inputs, `Conflict` if the change already exists,
/// or `Internal` on filesystem / subprocess failures.
pub fn create_change(
    project: &ProjectRecord,
    raw_change_id: &str,
    raw_request: &str,
    raw_domain: Option<&str>,
    cairn_executable: Option<&Path>,
) -> Result<CairnChangeSummary, CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    let request = validate_change_request(raw_request)
        .map_err(|msg| CairnError::invalid("cairn_request_invalid", msg))?;
    let domain = validate_domain(raw_domain)
        .map_err(|msg| CairnError::invalid("cairn_domain_invalid", msg))?;
    let checkout = require_checkout(project)?;

    let change_dir = checkout.join(".cairn").join("changes").join(&change_id);
    if fs::symlink_metadata(&change_dir).is_ok() {
        return Err(CairnError::conflict(
            "cairn_change_exists",
            format!("cairn change `{change_id}` already exists"),
        ));
    }

    if let Some(cairn_bin) = cairn_executable {
        let mut child = Child::new(
            cairn_bin,
            checkout,
            CAIRN_EXEC_TIMEOUT_MS,
            CAIRN_EXEC_MAX_OUTPUT_BYTES,
        )
        .arg("scaffold")
        .arg("change")
        .arg(&change_id)
        .arg("--request")
        .arg(&request);
        if let Some(domain_val) = &domain {
            child = child.arg("--domain").arg(domain_val);
        }
        child = child.arg("--root").arg(checkout).arg("--execute");
        if let Some(path_env) = std::env::var_os("PATH") {
            child = child.env("PATH", path_env);
        }
        if let Some(home_env) = std::env::var_os("HOME") {
            child = child.env("HOME", home_env);
        }
        let finished = child
            .run()
            .and_then(|out| out.require_success())
            .map_err(|err| CairnError::internal("cairn_scaffold_failed", err))?;
        let _ = finished;
        if !is_plain_dir(&change_dir) {
            return Err(CairnError::internal(
                "cairn_scaffold_failed",
                "cairn scaffold change did not create the change directory",
            ));
        }
        for filename in ["proposal.md", "design.md", "tasks.md"] {
            let file_path = change_dir.join(filename);
            if fs::symlink_metadata(&file_path).is_err() {
                write_file_atomic(&file_path, b"")?;
            }
        }
    } else {
        fs::create_dir_all(change_dir.join("specs")).map_err(|err| {
            map_io_write_error(
                "cairn_write_failed",
                format!("cannot create `{}`", change_dir.display()),
                &err,
            )
        })?;
        let proposal = render_native_proposal(&change_id, &request, domain.as_deref());
        write_file_atomic(&change_dir.join("proposal.md"), proposal.as_bytes())?;
        write_file_atomic(&change_dir.join("design.md"), b"")?;
        write_file_atomic(&change_dir.join("tasks.md"), b"")?;
    }

    let (summary, _) = read_change_dir(&project.repository, &change_id, &change_dir, false)?;
    Ok(summary)
}

/// Atomically write one markdown artifact (`proposal.md`, `design.md`, or `tasks.md`).
///
/// # Errors
/// Returns `Invalid` for oversized/invalid inputs, `NotFound` when the change
/// does not exist, or `Internal` on I/O failure.
pub fn update_artifact(
    project: &ProjectRecord,
    raw_change_id: &str,
    artifact: CairnArtifactKind,
    content: &str,
) -> Result<CairnChangeSummary, CairnError> {
    update_artifact_cas(project, raw_change_id, artifact, content, None).map(|(summary, _)| summary)
}

/// Atomically write one markdown artifact with optional optimistic concurrency
/// verification (`expected_blake3`), returning `(summary, new_content_blake3)`.
///
/// # Errors
/// Returns `CasConflict` when `expected_blake3` is supplied and does not match
/// the current on-disk BLAKE3 digest, `Invalid` for invalid inputs, `NotFound`
/// when the change is missing, or `Internal` on I/O failure.
pub fn update_artifact_cas(
    project: &ProjectRecord,
    raw_change_id: &str,
    artifact: CairnArtifactKind,
    content: &str,
    expected_blake3: Option<&str>,
) -> Result<(CairnChangeSummary, String), CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    validate_artifact_content(content)
        .map_err(|msg| CairnError::invalid("cairn_artifact_invalid", msg))?;
    let checkout = require_checkout(project)?;
    let change_dir = resolve_change_dir(checkout, &change_id, false)?;
    let target = change_dir.join(artifact.filename());
    if let Some(expected_raw) = expected_blake3 {
        let expected = expected_raw.trim();
        let existing = read_optional_bounded(&target)?;
        let current_blake3 = blake3::hash(existing.as_deref().unwrap_or("").as_bytes())
            .to_hex()
            .to_string();
        if !current_blake3.eq_ignore_ascii_case(expected) {
            return Err(CairnError::CasConflict {
                code: "cairn_cas_conflict",
                message: format!(
                    "cairn artifact `{}` was modified concurrently (expected {expected}, current {current_blake3})",
                    artifact.filename()
                ),
                expected_blake3: expected.to_owned(),
                current_blake3,
            });
        }
    }
    write_file_atomic(&target, content.as_bytes())?;
    let new_blake3 = blake3::hash(content.as_bytes()).to_hex().to_string();
    let (summary, _) = read_change_dir(&project.repository, &change_id, &change_dir, false)?;
    Ok((summary, new_blake3))
}

/// Validate structural gates and dependency graph for a Cairn change.
///
/// If `cairn_executable` is configured, also runs `cairn validate --root <checkout> --strict`
/// and merges any diagnostics into the validation result.
///
/// # Errors
/// Returns `Invalid` for malformed identifiers or `NotFound` if the change is missing.
pub fn validate_change(
    project: &ProjectRecord,
    raw_change_id: &str,
    cairn_executable: Option<&Path>,
) -> Result<CairnValidationResult, CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = require_checkout(project)?;
    let _ = resolve_change_dir(checkout, &change_id, false)?;

    let all_items = scan_repo_changes(project, true)?;
    let mut active_graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut archived_ids: BTreeSet<String> = BTreeSet::new();
    let mut target_pair: Option<(CairnChangeSummary, CairnChangeDetail)> = None;

    for (summary, detail) in all_items {
        if summary.archived {
            archived_ids.insert(summary.change_id);
        } else {
            active_graph.insert(summary.change_id.clone(), detail.depends_on.clone());
            if summary.change_id == change_id {
                target_pair = Some((summary, detail));
            }
        }
    }

    let Some((summary, detail)) = target_pair else {
        return Err(CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    };

    let (mut errors, mut warnings) = validate_change_gates(&detail, &active_graph, &archived_ids);

    if let Some(cairn_bin) = cairn_executable {
        let mut child = Child::new(
            cairn_bin,
            checkout,
            CAIRN_EXEC_TIMEOUT_MS,
            CAIRN_EXEC_MAX_OUTPUT_BYTES,
        )
        .arg("validate")
        .arg("--root")
        .arg(checkout)
        .arg("--strict");
        if let Some(path_env) = std::env::var_os("PATH") {
            child = child.env("PATH", path_env);
        }
        if let Some(home_env) = std::env::var_os("HOME") {
            child = child.env("HOME", home_env);
        }
        match child.run() {
            Ok(finished) if finished.succeeded() => {}
            Ok(finished) => {
                let mut added = false;
                for raw_bytes in [&finished.stderr, &finished.stdout] {
                    let text = String::from_utf8_lossy(raw_bytes);
                    for line in text.lines() {
                        let clean = line.trim();
                        if !clean.is_empty() {
                            if clean.to_ascii_lowercase().starts_with("warning:") {
                                warnings.push(clean.to_owned());
                            } else {
                                errors.push(clean.to_owned());
                                added = true;
                            }
                        }
                    }
                }
                if !added {
                    errors.push(format!(
                        "cairn validate --strict exited with {:?}",
                        finished.exit_code
                    ));
                }
            }
            Err(err) => {
                errors.push(format!("cairn validate --strict failed: {err}"));
            }
        }
    }

    Ok(CairnValidationResult {
        repository: project.repository.clone(),
        change_id,
        passed: errors.is_empty(),
        stage: summary.stage,
        errors,
        warnings,
        task_done: summary.task_done,
        task_total: summary.task_total,
        tasks_complete: summary.tasks_complete,
    })
}

/// Add or remove a dependency in `<change_id>/dependencies.json`, rejecting
/// self-dependencies, missing targets, and dependency cycles.
///
/// # Errors
/// Returns `Invalid`, `NotFound`, `Conflict` (cycle), or `Internal` on I/O failure.
pub fn update_dependency(
    project: &ProjectRecord,
    raw_change_id: &str,
    raw_dependency: &str,
    action: CairnDependAction,
) -> Result<Vec<String>, CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    let dependency = validate_change_id(raw_dependency)
        .map_err(|msg| CairnError::invalid("cairn_dependency_invalid", msg))?;
    let checkout = require_checkout(project)?;
    let change_dir = resolve_change_dir(checkout, &change_id, false)?;

    let all_items = scan_repo_changes(project, false)?;
    let mut active_graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (_, detail) in all_items {
        active_graph.insert(detail.change_id, detail.depends_on);
    }

    let mut current_deps: BTreeSet<String> = active_graph
        .get(&change_id)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();

    match action {
        CairnDependAction::Add => {
            if change_id == dependency {
                return Err(CairnError::invalid(
                    "cairn_depend_self",
                    format!("change `{change_id}` cannot depend on itself"),
                ));
            }
            if !active_graph.contains_key(&dependency) {
                return Err(CairnError::invalid(
                    "cairn_depend_missing",
                    format!("dependency target `{dependency}` does not exist in active changes"),
                ));
            }
            if current_deps.len() >= MAX_CAIRN_DEPS && !current_deps.contains(&dependency) {
                return Err(CairnError::invalid(
                    "cairn_depend_limit",
                    format!("dependencies cannot exceed {MAX_CAIRN_DEPS}"),
                ));
            }
            current_deps.insert(dependency);
            let updated: Vec<String> = current_deps.iter().cloned().collect();
            active_graph.insert(change_id.clone(), updated.clone());
            if has_dependency_cycle(&active_graph, &change_id) {
                return Err(CairnError::conflict(
                    "cairn_depend_cycle",
                    format!("adding dependency would introduce a cycle on `{change_id}`"),
                ));
            }
        }
        CairnDependAction::Remove => {
            current_deps.remove(&dependency);
        }
    }

    let updated: Vec<String> = current_deps.into_iter().collect();
    let encoded = serde_json::to_vec_pretty(&json!({ "depends_on": updated }))
        .map_err(|err| CairnError::internal("cairn_write_failed", err.to_string()))?;
    write_file_atomic(&change_dir.join("dependencies.json"), &encoded)?;
    Ok(updated)
}

/// Atomically archive `<checkout>/.cairn/changes/<change_id>` to
/// `<checkout>/.cairn/archive/<YYYY-MM-DD>-<change_id>`.
///
/// # Errors
/// Returns `Conflict` if already archived, `NotFound` if missing, or `Internal`
/// on filesystem failure.
pub fn archive_change(
    project: &ProjectRecord,
    raw_change_id: &str,
    now_ms: u64,
) -> Result<String, CairnError> {
    let change_id = validate_change_id(raw_change_id)
        .map_err(|msg| CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = require_checkout(project)?;
    let src_dir = checkout.join(".cairn").join("changes").join(&change_id);

    if !is_plain_dir(&src_dir) {
        if let Some(existing) = find_existing_archived_dir(checkout, &change_id) {
            return Err(CairnError::conflict(
                "cairn_already_archived",
                format!("cairn change `{change_id}` is already archived as `{existing}`"),
            ));
        }
        return Err(CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    }

    if let Some(existing) = find_existing_archived_dir(checkout, &change_id) {
        return Err(CairnError::conflict(
            "cairn_already_archived",
            format!("cairn change `{change_id}` is already archived as `{existing}`"),
        ));
    }

    let date_prefix = format_archive_date_utc(now_ms);
    let archived_id = format!("{date_prefix}-{change_id}");
    let archive_root = checkout.join(".cairn").join("archive");
    fs::create_dir_all(&archive_root).map_err(|err| {
        map_io_write_error(
            "cairn_archive_failed",
            format!("cannot create archive dir `{}`", archive_root.display()),
            &err,
        )
    })?;
    let dst_dir = archive_root.join(&archived_id);
    if fs::symlink_metadata(&dst_dir).is_ok() {
        return Err(CairnError::conflict(
            "cairn_already_archived",
            format!("archive target `{archived_id}` already exists"),
        ));
    }
    fs::rename(&src_dir, &dst_dir).map_err(|err| {
        map_io_write_error(
            "cairn_archive_failed",
            "cannot move change into archive".to_owned(),
            &err,
        )
    })?;
    Ok(archived_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{ProjectMode, ProjectSource};

    fn test_project(checkout: &Path) -> ProjectRecord {
        ProjectRecord {
            repository: "onixresearch/kiln".to_owned(),
            project: "kiln".to_owned(),
            checkout: Some(checkout.to_path_buf()),
            mode: ProjectMode::Dispatchable,
            source: ProjectSource::Dynamic,
            enabled: true,
            cairn_detected: true,
            added_at_ms: 1,
        }
    }

    #[test]
    fn change_id_and_content_validators_enforce_hygiene() {
        assert_eq!(
            validate_change_id("add-projects-api"),
            Ok("add-projects-api".to_owned())
        );
        assert_eq!(validate_change_id("v2"), Ok("v2".to_owned()));
        for bad in [
            "",
            "-starts-with-dash",
            "UpperCase",
            "../escape",
            "a/b",
            "a\\b",
            "has space",
            "has\nnewline",
            &"a".repeat(97),
        ] {
            assert!(
                validate_change_id(bad).is_err(),
                "expected error for {bad:?}"
            );
        }

        assert!(validate_artifact_content("ok markdown").is_ok());
        assert!(validate_artifact_content("bad\0nul").is_err());
        assert!(validate_artifact_content(&"x".repeat(MAX_CAIRN_ARTIFACT_BYTES + 1)).is_err());
    }

    #[test]
    fn task_parser_stage_classifier_and_dependency_cycles_work() {
        let tasks_md = "## Phase 1\n- [x] First done\n- [ ] Second todo\n* [X] Third done\n";
        let items = parse_task_items(tasks_md);
        assert_eq!(items.len(), 3);
        assert_eq!(
            items.first(),
            Some(&TaskItem {
                index: 0,
                done: true,
                text: "First done".to_owned(),
            })
        );
        assert_eq!(
            items.get(1),
            Some(&TaskItem {
                index: 1,
                done: false,
                text: "Second todo".to_owned(),
            })
        );

        assert_eq!(
            classify_stage(true, "p", "d", tasks_md, 3),
            CairnStage::Archived
        );
        assert_eq!(
            classify_stage(false, "p", "d", tasks_md, 3),
            CairnStage::Ready
        );
        assert_eq!(
            classify_stage(false, "p", "d", "notes", 0),
            CairnStage::Tasks
        );
        assert_eq!(classify_stage(false, "p", "d", "", 0), CairnStage::Design);
        assert_eq!(classify_stage(false, "p", "", "", 0), CairnStage::Proposal);

        let graph = BTreeMap::from([
            ("a".to_owned(), vec!["b".to_owned()]),
            ("b".to_owned(), vec!["c".to_owned()]),
            ("c".to_owned(), vec!["a".to_owned()]),
        ]);
        assert!(has_dependency_cycle(&graph, "a"));

        let acyclic = BTreeMap::from([
            ("a".to_owned(), vec!["b".to_owned()]),
            ("b".to_owned(), vec!["c".to_owned()]),
            ("c".to_owned(), Vec::new()),
        ]);
        assert!(!has_dependency_cycle(&acyclic, "a"));
    }

    #[test]
    fn cairn_lifecycle_end_to_end_create_edit_validate_depend_and_archive() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = test_project(dir.path());

        let created = create_change(
            &project,
            "feature-one",
            "Build dynamic projects",
            None,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(created.stage, CairnStage::Proposal);
        assert!(created.has_proposal);
        assert!(!created.has_design);
        assert!(!created.has_tasks);

        // Gates fail when design and tasks are empty.
        let fail_gate =
            validate_change(&project, "feature-one", None).map_err(|e| format!("{e:?}"))?;
        assert!(!fail_gate.passed);
        assert!(fail_gate.errors.len() >= 2);

        // Fill design.md -> stage becomes Design.
        let after_design = update_artifact(
            &project,
            "feature-one",
            CairnArtifactKind::Design,
            "# Design\nPure core.",
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(after_design.stage, CairnStage::Design);

        // Fill tasks.md -> stage becomes Ready and gates pass!
        let after_tasks = update_artifact(
            &project,
            "feature-one",
            CairnArtifactKind::Tasks,
            "- [ ] Implement\n- [x] Plan\n",
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(after_tasks.stage, CairnStage::Ready);
        assert_eq!(after_tasks.task_done, 1);
        assert_eq!(after_tasks.task_total, 2);

        let pass_gate =
            validate_change(&project, "feature-one", None).map_err(|e| format!("{e:?}"))?;
        assert!(pass_gate.passed);
        assert!(pass_gate.errors.is_empty());

        // Dependencies: create second change, add dep, reject cycle, remove dep.
        create_change(&project, "feature-two", "Second change", None, None)
            .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            update_dependency(
                &project,
                "feature-one",
                "feature-one",
                CairnDependAction::Add
            ),
            Err(CairnError::Invalid {
                code: "cairn_depend_self",
                ..
            })
        ));
        assert!(matches!(
            update_dependency(
                &project,
                "feature-one",
                "missing-target",
                CairnDependAction::Add
            ),
            Err(CairnError::Invalid {
                code: "cairn_depend_missing",
                ..
            })
        ));
        let deps = update_dependency(
            &project,
            "feature-two",
            "feature-one",
            CairnDependAction::Add,
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(deps, vec!["feature-one".to_owned()]);
        assert!(matches!(
            update_dependency(
                &project,
                "feature-one",
                "feature-two",
                CairnDependAction::Add
            ),
            Err(CairnError::Conflict {
                code: "cairn_depend_cycle",
                ..
            })
        ));

        // Archive feature-one and verify detail + duplicate archive refusal.
        let archived_id = archive_change(&project, "feature-one", 1_796_097_000_000)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(archived_id, "2026-12-01-feature-one");
        let detail = get_detail(&project, "feature-one", true).map_err(|e| format!("{e:?}"))?;
        assert_eq!(detail.stage, CairnStage::Archived);
        assert!(detail.archived);
        assert!(matches!(
            archive_change(&project, "feature-one", 1_796_097_000_000),
            Err(CairnError::Conflict {
                code: "cairn_already_archived",
                ..
            })
        ));

        Ok(())
    }

    const fn const_bytes_eq(mut a: &[u8], mut b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        while let ([ha, ra @ ..], [hb, rb @ ..]) = (a, b) {
            if *ha != *hb {
                return false;
            }
            a = ra;
            b = rb;
        }
        true
    }

    const fn const_ends_with(mut haystack: &[u8], suffix: &[u8]) -> bool {
        if haystack.len() < suffix.len() {
            return false;
        }
        let mut skip = haystack.len() - suffix.len();
        while skip > 0 {
            if let [_, rest @ ..] = haystack {
                haystack = rest;
                skip -= 1;
            } else {
                return false;
            }
        }
        const_bytes_eq(haystack, suffix)
    }

    // Compile-time invariants for Cairn lifecycle bounds and artifact filenames.
    const _: () = {
        assert!(MAX_CAIRN_CHANGE_ID_BYTES == 96);
        assert!(MAX_CAIRN_ARTIFACT_BYTES == 256 * 1_024);
        assert!(MAX_CAIRN_ARTIFACT_BYTES >= MAX_CAIRN_REQUEST_BYTES);
        assert!(MAX_CAIRN_REQUEST_BYTES > 0);
        assert!(MAX_CAIRN_DOMAIN_BYTES > 0);
        assert!(MAX_CAIRN_SUMMARY_BYTES > 0);
        assert!(MAX_CAIRN_CHANGES_SCAN > 0);
        assert!(MAX_CAIRN_SPECS_SCAN > 0);
        assert!(MAX_CAIRN_DEPS > 0);
        assert!(CAIRN_EXEC_TIMEOUT_MS > 0);
        assert!(CAIRN_EXEC_MAX_OUTPUT_BYTES > 0);
        assert!(MS_PER_DAY == 86_400_000);

        let proposal = CairnArtifactKind::Proposal.filename().as_bytes();
        let design = CairnArtifactKind::Design.filename().as_bytes();
        let tasks = CairnArtifactKind::Tasks.filename().as_bytes();
        assert!(const_ends_with(proposal, b".md"));
        assert!(const_ends_with(design, b".md"));
        assert!(const_ends_with(tasks, b".md"));
        assert!(!const_bytes_eq(proposal, design));
        assert!(!const_bytes_eq(proposal, tasks));
        assert!(!const_bytes_eq(design, tasks));
    };

    fn detail_with_deps(change_id: &str, depends_on: Vec<String>) -> CairnChangeDetail {
        let tasks = "- [ ] Complete implementation\n".to_owned();
        let task_items = parse_task_items(&tasks);
        CairnChangeDetail {
            repository: "onixresearch/kiln".to_owned(),
            change_id: change_id.to_owned(),
            stage: CairnStage::Ready,
            archived: false,
            tasks_complete: false,
            proposal: "# Proposal\nValid proposal body.\n".to_owned(),
            design: "# Design\nPure functional core.\n".to_owned(),
            tasks,
            task_items,
            depends_on,
            specs: vec!["specs/core.md".to_owned()],
            proposal_blake3: String::new(),
            design_blake3: String::new(),
            tasks_blake3: String::new(),
            content_blake3: String::new(),
        }
    }

    #[test]
    fn invariant_dependency_graph_rejects_all_cycles_and_unknown_targets() {
        // Exhaustively verify all 2^9 = 512 directed graphs on 3 nodes {a, b, c}
        // against an independent boolean-matrix reachability oracle (A | A^2 | A^3).
        let nodes = ["a", "b", "c"];
        for mask in 0_u16..512 {
            let mut adj = [[false; 3]; 3];
            let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (u, u_name) in nodes.iter().enumerate() {
                let mut edges = Vec::new();
                for (v, v_name) in nodes.iter().enumerate() {
                    let bit = u * 3 + v;
                    if (mask & (1_u16 << bit)) != 0 {
                        if let Some(row) = adj.get_mut(u)
                            && let Some(cell) = row.get_mut(v)
                        {
                            *cell = true;
                        }
                        edges.push((*v_name).to_owned());
                    }
                }
                graph.insert((*u_name).to_owned(), edges);
            }

            // Compute transitive closure reach[i][j]: non-empty path from i to j.
            let mut reach = adj;
            for k in 0..3 {
                for i in 0..3 {
                    for j in 0..3 {
                        let ik = reach
                            .get(i)
                            .and_then(|r| r.get(k))
                            .copied()
                            .unwrap_or(false);
                        let kj = reach
                            .get(k)
                            .and_then(|r| r.get(j))
                            .copied()
                            .unwrap_or(false);
                        if ik
                            && kj
                            && let Some(row) = reach.get_mut(i)
                            && let Some(cell) = row.get_mut(j)
                        {
                            *cell = true;
                        }
                    }
                }
            }

            // From start `s`, a cycle is reachable iff some vertex `x` (either `x == s`
            // or reachable from `s`) lies on a directed cycle (`reach[x][x] == true`).
            for (s, s_name) in nodes.iter().enumerate() {
                let oracle_has_cycle = (0..3).any(|x| {
                    let x_reachable = x == s
                        || reach
                            .get(s)
                            .and_then(|r| r.get(x))
                            .copied()
                            .unwrap_or(false);
                    let x_in_cycle = reach
                        .get(x)
                        .and_then(|r| r.get(x))
                        .copied()
                        .unwrap_or(false);
                    x_reachable && x_in_cycle
                });
                assert_eq!(
                    has_dependency_cycle(&graph, s_name),
                    oracle_has_cycle,
                    "cycle oracle mismatch for mask={mask:#05x} start={s_name} graph={graph:?}"
                );
            }
        }

        // Verify validate_change_gates explicitly catches self-cycle, 2-cycle, 3-cycle,
        // and unknown targets while admitting valid active & archived DAG targets.
        let archived = BTreeSet::from(["archived-base".to_owned()]);

        // Self-cycle
        let self_graph = BTreeMap::from([("a".to_owned(), vec!["a".to_owned()])]);
        let (errs, _) = validate_change_gates(
            &detail_with_deps("a", vec!["a".to_owned()]),
            &self_graph,
            &archived,
        );
        assert!(errs.iter().any(|e| e.contains("self-dependency")));
        assert!(errs.iter().any(|e| e.contains("cycle")));

        // 2-cycle
        let two_cycle = BTreeMap::from([
            ("a".to_owned(), vec!["b".to_owned()]),
            ("b".to_owned(), vec!["a".to_owned()]),
        ]);
        let (errs, _) = validate_change_gates(
            &detail_with_deps("a", vec!["b".to_owned()]),
            &two_cycle,
            &archived,
        );
        assert!(errs.iter().any(|e| e.contains("cycle")));

        // 3-cycle
        let three_cycle = BTreeMap::from([
            ("a".to_owned(), vec!["b".to_owned()]),
            ("b".to_owned(), vec!["c".to_owned()]),
            ("c".to_owned(), vec!["a".to_owned()]),
        ]);
        let (errs, _) = validate_change_gates(
            &detail_with_deps("a", vec!["b".to_owned()]),
            &three_cycle,
            &archived,
        );
        assert!(errs.iter().any(|e| e.contains("cycle")));

        // Unknown target
        let unknown_graph = BTreeMap::from([("a".to_owned(), vec!["ghost-change".to_owned()])]);
        let (errs, _) = validate_change_gates(
            &detail_with_deps("a", vec!["ghost-change".to_owned()]),
            &unknown_graph,
            &archived,
        );
        assert!(errs.iter().any(|e| e.contains("does not exist")));

        // Valid diamond DAG + archived target passes with zero errors.
        let diamond_graph = BTreeMap::from([
            (
                "a".to_owned(),
                vec!["b".to_owned(), "c".to_owned(), "archived-base".to_owned()],
            ),
            ("b".to_owned(), vec!["d".to_owned()]),
            ("c".to_owned(), vec!["d".to_owned()]),
            ("d".to_owned(), Vec::new()),
        ]);
        let (errs, warnings) = validate_change_gates(
            &detail_with_deps(
                "a",
                vec!["b".to_owned(), "c".to_owned(), "archived-base".to_owned()],
            ),
            &diamond_graph,
            &archived,
        );
        assert!(errs.is_empty(), "expected clean DAG pass, got {errs:?}");
        assert!(warnings.is_empty());
    }

    #[test]
    fn invariant_change_id_and_artifact_validators_block_all_path_traversal_and_control_vectors() {
        // Exhaustively classify every single ASCII byte 0x00..=0x7F in position 0 and position 1.
        for byte in 0_u8..=0x7F {
            let ch = char::from(byte);
            let single = ch.to_string();
            let expected_first = byte.is_ascii_lowercase() || byte.is_ascii_digit();
            assert_eq!(
                validate_change_id(&single).is_ok(),
                expected_first,
                "position-0 byte {byte:#04x} ({ch:?})"
            );

            let second = format!("a{ch}");
            let expected_rest = byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
            assert_eq!(
                validate_change_id(&second).is_ok(),
                expected_rest,
                "position-1 byte {byte:#04x} ({ch:?})"
            );
        }

        // Explicit path-traversal, separator, NUL, and control-character vectors.
        let traversal_vectors = [
            "",
            ".",
            "..",
            "../",
            "..\\",
            "../secret",
            "a/../b",
            "a/..",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "c:\\windows",
            "foo\0bar",
            "\0",
            "a\x01b",
            "a\x1fb",
            "a\x7fb",
            "a\rb",
            "a\nb",
            "a\tb",
            "-leading-dash",
            "Upper",
            "foo bar",
            "foo%2fbar",
            "foo..bar",
        ];
        for bad in traversal_vectors {
            assert!(
                validate_change_id(bad).is_err(),
                "validate_change_id must reject {bad:?}"
            );
        }

        // Exact length boundary check.
        assert!(validate_change_id(&"a".repeat(MAX_CAIRN_CHANGE_ID_BYTES)).is_ok());
        assert!(validate_change_id(&"a".repeat(MAX_CAIRN_CHANGE_ID_BYTES + 1)).is_err());

        // Artifact content blocks NUL at every position and rejects oversized payloads.
        assert!(validate_artifact_content("").is_ok());
        assert!(validate_artifact_content(&"x".repeat(MAX_CAIRN_ARTIFACT_BYTES)).is_ok());
        assert!(validate_artifact_content(&"x".repeat(MAX_CAIRN_ARTIFACT_BYTES + 1)).is_err());
        for bad_artifact in ["\0", "\0leading", "mid\0dle", "trailing\0"] {
            assert!(
                validate_artifact_content(bad_artifact).is_err(),
                "validate_artifact_content must reject NUL in {bad_artifact:?}"
            );
        }

        // Domain validator blocks traversal, separators, whitespace, and control chars.
        for bad_domain in [
            "",
            "   ",
            "..",
            "../etc",
            "a/b",
            "a\\b",
            "a\0b",
            "a\nb",
            "a\x1fb",
            "a\x7fb",
            "a b",
            &"d".repeat(MAX_CAIRN_DOMAIN_BYTES + 1),
        ] {
            assert!(
                validate_domain(Some(bad_domain)).is_err(),
                "validate_domain must reject {bad_domain:?}"
            );
        }
        assert_eq!(
            validate_domain(Some("fleet.core_v1-a")),
            Ok(Some("fleet.core_v1-a".to_owned()))
        );

        // Change request blocks all control chars except \n, \r, \t, plus empty and oversized.
        for byte in 0_u8..=0x7F {
            let ch = char::from(byte);
            if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
                let payload = format!("valid prefix {ch} suffix");
                assert!(
                    validate_change_request(&payload).is_err(),
                    "validate_change_request must reject control byte {byte:#04x}"
                );
            }
        }
        assert!(validate_change_request("   \n\t  ").is_err());
        assert!(validate_change_request(&"r".repeat(MAX_CAIRN_REQUEST_BYTES + 1)).is_err());
        assert!(validate_change_request("Build\n\tclean\r\nrequest").is_ok());
    }

    #[test]
    fn parse_task_items_supports_extended_markdown_bullets_and_skips_code_fences() {
        let md = "\
## Tasks
- [x] Dash done
*  [ ] Star multi-space todo
+ [X] Plus uppercase done
1. [ ] Ordered dot todo
2) [x] Ordered paren done
```markdown
- [ ] Not a real task inside backtick fence
+ [x] Also ignored
```
~~~
1. [x] Ignored inside tilde fence
~~~
- [x]NoSpaceAfterCheckboxIgnored
- [ ] Final real todo
";
        let items = parse_task_items(md);
        let pairs: Vec<(bool, &str)> = items.iter().map(|i| (i.done, i.text.as_str())).collect();
        assert_eq!(
            pairs,
            vec![
                (true, "Dash done"),
                (false, "Star multi-space todo"),
                (true, "Plus uppercase done"),
                (false, "Ordered dot todo"),
                (true, "Ordered paren done"),
                (false, "Final real todo"),
            ]
        );
        for (idx, item) in items.iter().enumerate() {
            assert_eq!(item.index, idx);
        }
    }

    #[test]
    fn cas_update_checks_empty_file_digest_and_missing_cairn_fails_cleanly() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = test_project(dir.path());

        // Missing .cairn: list_changes returns empty cleanly; mutations return NotFound.
        let (listed, repos) = list_changes(
            std::slice::from_ref(&project),
            Some(&project.repository),
            false,
        )
        .map_err(|e| format!("{e:?}"))?;
        assert!(listed.is_empty());
        assert_eq!(repos, vec!["onixresearch/kiln".to_owned()]);
        assert!(matches!(
            validate_change(&project, "ghost", None),
            Err(CairnError::NotFound {
                code: "cairn_change_unknown",
                ..
            })
        ));
        assert!(matches!(
            update_artifact_cas(
                &project,
                "ghost",
                CairnArtifactKind::Tasks,
                "- [ ] a\n",
                None
            ),
            Err(CairnError::NotFound {
                code: "cairn_change_unknown",
                ..
            })
        ));
        assert!(matches!(
            archive_change(&project, "ghost", 1_796_097_000_000),
            Err(CairnError::NotFound {
                code: "cairn_change_unknown",
                ..
            })
        ));

        // Create a change and remove design.md to simulate an absent artifact file.
        create_change(&project, "cas-test", "Verify empty CAS", None, None)
            .map_err(|e| format!("{e:?}"))?;
        let design_path = dir
            .path()
            .join(".cairn")
            .join("changes")
            .join("cas-test")
            .join("design.md");
        fs::remove_file(&design_path).map_err(|e| e.to_string())?;

        // Negative: bogus expected_blake3 on absent artifact must fail with CasConflict.
        let empty_digest = blake3::hash(b"").to_hex().to_string();
        assert!(matches!(
            update_artifact_cas(
                &project,
                "cas-test",
                CairnArtifactKind::Design,
                "# New Design\n",
                Some("0000000000000000000000000000000000000000000000000000000000000000"),
            ),
            Err(CairnError::CasConflict {
                code: "cairn_cas_conflict",
                ref current_blake3,
                ..
            }) if current_blake3 == &empty_digest
        ));

        // Positive: matching empty-file BLAKE3 succeeds.
        let (summary, new_hash) = update_artifact_cas(
            &project,
            "cas-test",
            CairnArtifactKind::Design,
            "# New Design\n",
            Some(&empty_digest),
        )
        .map_err(|e| format!("{e:?}"))?;
        assert!(summary.has_design);
        assert_eq!(
            new_hash,
            blake3::hash(b"# New Design\n").to_hex().to_string()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn readonly_checkout_returns_forbidden_not_internal_error() -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let checkout = dir.path().join("ro-repo");
        fs::create_dir_all(&checkout).map_err(|e| e.to_string())?;
        let project = test_project(&checkout);
        create_change(&project, "existing", "Initial", None, None).map_err(|e| format!("{e:?}"))?;

        let change_dir = checkout.join(".cairn").join("changes").join("existing");
        let changes_dir = checkout.join(".cairn").join("changes");
        let cairn_dir = checkout.join(".cairn");

        // Make directories read-only (0o555) to simulate a non-writable checkout.
        for path in [&change_dir, &changes_dir, &cairn_dir, &checkout] {
            let mut perms = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
            perms.set_mode(0o555);
            fs::set_permissions(path, perms).map_err(|e| e.to_string())?;
        }

        // Only assert Forbidden when the OS enforces read-only directory permissions
        // (root / CAP_DAC_OVERRIDE bypasses 0o555 in privileged containers).
        let can_write_probe = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(checkout.join(".probe"))
            .is_ok();
        if !can_write_probe {
            assert!(matches!(
                create_change(&project, "second", "Blocked", None, None),
                Err(CairnError::Forbidden {
                    code: "cairn_checkout_readonly",
                    ..
                })
            ));
            assert!(matches!(
                update_artifact(
                    &project,
                    "existing",
                    CairnArtifactKind::Design,
                    "# Blocked\n"
                ),
                Err(CairnError::Forbidden {
                    code: "cairn_checkout_readonly",
                    ..
                })
            ));
            assert!(matches!(
                archive_change(&project, "existing", 1_796_097_000_000),
                Err(CairnError::Forbidden {
                    code: "cairn_checkout_readonly",
                    ..
                })
            ));
        }

        // Restore writable permissions so TempDir cleanup always succeeds.
        for path in [&checkout, &cairn_dir, &changes_dir, &change_dir] {
            let mut perms = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(path, perms);
        }
        Ok(())
    }

    #[test]
    fn cairn_change_summary_wire_compat_preserves_ready_stage_and_legacy_subset_dto() {
        #[derive(Debug, Deserialize, PartialEq, Eq)]
        struct LegacySummaryDto {
            repository: String,
            change_id: String,
            stage: CairnStage,
            archived: bool,
            task_done: u32,
            task_total: u32,
        }

        let summary = CairnChangeSummary {
            repository: "onixresearch/kiln".to_owned(),
            change_id: "done-change".to_owned(),
            stage: CairnStage::Ready,
            archived: false,
            has_proposal: true,
            has_design: true,
            has_tasks: true,
            task_done: 5,
            task_total: 5,
            tasks_complete: true,
            launchable: false,
            launch_block_reason: Some("All active Cairn tasks complete.".to_owned()),
            depends_on: Vec::new(),
            summary: "Done".to_owned(),
            updated_ms: 42,
        };
        let encoded = serde_json::to_string(&summary).unwrap_or_default();
        assert!(encoded.contains("\"stage\":\"ready\""), "{encoded}");
        assert!(encoded.contains("\"tasks_complete\":true"), "{encoded}");
        assert!(encoded.contains("\"launchable\":false"), "{encoded}");
        assert!(encoded.contains("\"launch_block_reason\""), "{encoded}");

        // Legacy client DTO without the additive fields deserializes cleanly!
        let legacy: Result<LegacySummaryDto, _> = serde_json::from_str(&encoded);
        assert_eq!(
            legacy.ok(),
            Some(LegacySummaryDto {
                repository: "onixresearch/kiln".to_owned(),
                change_id: "done-change".to_owned(),
                stage: CairnStage::Ready,
                archived: false,
                task_done: 5,
                task_total: 5,
            })
        );
    }
}
